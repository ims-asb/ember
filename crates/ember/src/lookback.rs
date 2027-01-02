// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember lookback`: the hours you worked with Claude Code before you had Ember.
//!
//! Claude Code keeps a file for each session in `~/.claude/projects`, with the
//! time of every message. This turns those into the events the hooks would have
//! logged then, and lets the usual rules count them.
//!
//! Anyone can edit those files, so these hours can never be verified. That is
//! why this only prints totals: the events stay in this file, and nothing here
//! writes to the log. Reports, syncs, goals and receipts are all made from the
//! log, so none of them can hold an hour from here. Keep it that way.
//!
//! Prompts are read to count their words, and then dropped.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ember_core::{
    blocks::agent_alone, credit, event::is_imported_tool, intervals, parse_rfc3339, pieces,
    utc_date, DiffStat, Event, EventKind, Filing, PromptStats, Rules,
};
use serde_json::Value;

use crate::{claude_code, cli, commits, control, explain, hooks, logread, store, tz};

/// Repeated prompts are told apart with this. Nothing made with it is kept.
const SALT: &[u8] = b"lookback";
/// Your commits this long before the first or after the last session still count.
const AROUND: i64 = 3_600;
/// `ember setup` doesn't mention less than this.
const WORTH_SAYING: i64 = 600;

/// What there was before Ember. Totals only.
#[derive(Debug, Default, PartialEq, Eq)]
struct Before {
    /// Project, your seconds, seconds the AI worked alone, prompts. Most time first.
    projects: Vec<(String, i64, i64, u32)>,
    /// Days with time of yours, as `YYYY-MM-DD`.
    days: BTreeSet<String>,
    /// The first day there is anything from.
    since: String,
}

impl Before {
    fn yours(&self) -> i64 {
        self.projects.iter().map(|p| p.1).sum()
    }

    fn summary(&self) -> String {
        let n = self.days.len();
        let s = if n == 1 { "" } else { "s" };
        format!("{} over {n} day{s}", cli::duration(self.yours()))
    }
}

/// `ember lookback`.
pub fn run() -> Result<(), String> {
    print!("{}", render(&look()?));
    Ok(())
}

/// One line for `ember setup`, if there is something to look back at. Only while
/// Ember has logged nothing itself: it is news once.
pub fn hint() -> Option<String> {
    if first_own(&store::load().ok()?).is_some() {
        return None;
    }
    let before = look().ok()?;
    (before.yours() >= WORTH_SAYING).then(|| {
        format!(
            "Before Ember: {} with Claude Code (not verified). `ember lookback` shows it.",
            before.summary()
        )
    })
}

fn render(b: &Before) -> String {
    if b.projects.is_empty() {
        return "Claude Code has no sessions here from before you had Ember.\n\
                It deletes them after 30 days unless told otherwise.\n"
            .into();
    }
    let mut out = String::from("From before Ember, not verified\n\n");
    out.push_str(&format!(
        "{:<24} {:>9} {:>11} {:>8}\n",
        "project", "you", "AI alone", "prompts"
    ));
    for (name, you, alone, prompts) in &b.projects {
        out.push_str(&format!(
            "{:<24} {:>9} {:>11} {:>8}\n",
            explain::trim(name, 24),
            cli::duration(*you),
            cli::duration(*alone),
            prompts
        ));
    }
    out.push_str(&format!(
        "\nNot verified: {}, since {}.\n\
         Counted from the files Claude Code keeps on this computer. Anyone can edit those, so\n\
         these hours are only for you: they are never in a report, a sync or a receipt.\n",
        b.summary(),
        b.since
    ));
    out
}

/// When Ember logged its first event itself. What it reads from other tools'
/// files can be from weeks before.
fn first_own(entries: &[ember_core::Entry]) -> Option<i64> {
    let own = entries
        .iter()
        .map(|e| &e.event)
        .filter(|e| !e.kind.is_move() && !is_imported_tool(&e.tool));
    own.map(|e| e.ts).min()
}

fn look() -> Result<Before, String> {
    let entries = store::load()?;
    let until = first_own(&entries).unwrap_or_else(store::now);
    let claude = logread::env_dir("CLAUDE_CONFIG_DIR")
        .or_else(|| logread::home().map(|h| h.join(".claude")))
        .ok_or("no home folder")?;
    let excluded: Vec<String> = control::load(&store::data_dir()?)?
        .excluded
        .into_iter()
        .map(|x| x.project)
        .collect();
    let mut names = Names::default();
    let mut events = sessions(&claude.join("projects"), &mut names);
    events.retain(|e| e.ts < until && !excluded.contains(&e.project));
    add_commits(&mut events, &names, until);
    let logged: Vec<_> = ember_core::moves::into_filed(entries)
        .into_iter()
        .filter(|e| e.ts < until)
        .collect();
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    Ok(count(&events, &logged, offset))
}

/// The usual rules over `events`. Time that is in the log already (Codex
/// sessions from before, say) is left out, so that no hour shows twice.
fn count<E: Filing>(events: &[Event], logged: &[E], offset: i64) -> Before {
    let rules = Rules::default();
    let yours = |b: &ember_core::Block| b.kind.is_credited();
    let logged = pieces(logged, rules).into_iter().filter(yours);
    let logged = intervals::merge(logged.map(|b| (b.start, b.end)).collect());
    let mut rows: BTreeMap<String, (i64, i64, u32)> = BTreeMap::new();
    let mut days = BTreeSet::new();
    for b in pieces(events, rules).into_iter().filter(yours) {
        let near = logged.partition_point(|l| l.1 <= b.start);
        let end = near + logged[near..].partition_point(|l| l.0 < b.end);
        let secs = intervals::total(&intervals::subtract(
            &[(b.start, b.end)],
            &logged[near..end],
        ));
        if secs > 0 {
            days.insert(utc_date(b.end + offset));
            rows.entry(b.project).or_default().0 += secs;
        }
    }
    for b in agent_alone(events, rules) {
        rows.entry(b.project).or_default().1 += b.end - b.start;
    }
    for (project, t) in credit(events, rules) {
        rows.entry(project).or_default().2 = t.prompts;
    }
    let mut projects: Vec<_> = rows.into_iter().map(|(p, r)| (p, r.0, r.1, r.2)).collect();
    projects.retain(|p| p.1 > 0 || p.2 > 0 || p.3 > 0);
    projects.sort_by_key(|p| std::cmp::Reverse(p.1));
    let first = events.iter().map(|e| e.ts).min();
    Before {
        projects,
        days,
        since: first.map_or_else(String::new, |t| utc_date(t + offset)),
    }
}

/// Which project a folder belongs to, asked once a folder.
#[derive(Default)]
struct Names {
    of: HashMap<(String, String), String>,
    /// The repositories that were worked in, for your commits.
    repos: BTreeSet<PathBuf>,
}

impl Names {
    /// The same choice as `claude_code::project`. A folder that is gone keeps its name.
    fn project(&mut self, cwd: &str, start: &str) -> String {
        let key = (cwd.to_string(), start.to_string());
        if let Some(name) = self.of.get(&key) {
            return name.clone();
        }
        let dir = Path::new(cwd);
        let name = control::excluded_project(dir).unwrap_or_else(|| {
            if let Some(root) = dir.ancestors().find(|d| d.join(".git").exists()) {
                self.repos.insert(root.to_path_buf());
            }
            hooks::git_project_name(dir)
                .unwrap_or_else(|| control::logged_project(Path::new(start)))
        });
        self.of.insert(key, name.clone());
        name
    }
}

/// Every session under `projects` as events, in time order.
fn sessions(projects: &Path, names: &mut Names) -> Vec<Event> {
    let mut all = Log::default();
    let mut n = 0;
    for folder in entries(projects) {
        for file in entries(&folder) {
            if file.extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            n += 1;
            let mut s = Session::new(names);
            read(&file, &mut |v| s.line(v));
            // What its subagents did, in a folder next to it.
            for sub in entries(&file.with_extension("").join("subagents")) {
                if sub.extension().is_some_and(|x| x == "jsonl") {
                    read(&sub, &mut |v| s.subagent(v));
                }
            }
            all.add(s.end(), n);
        }
    }
    all.events()
}

/// What is in a folder, in order. Links are skipped, as in `logread::files_under`.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = read
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_symlink()))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Give each line of a session file to `each`. Files can be hundreds of
/// megabytes, so they are read in pieces.
fn read(file: &Path, each: &mut dyn FnMut(&Value)) {
    let mut at = 0;
    loop {
        let before = at;
        let Ok((lines, _, _)) = logread::new_lines(file, &mut at) else {
            return;
        };
        for line in lines {
            // Copies of whole requests, which can be most of a file.
            if line.starts_with("{\"type\":\"api-request") {
                continue;
            }
            if let Ok(v) = logread::parse_json(&line) {
                each(&v);
            }
        }
        if at == before {
            return;
        }
    }
}

/// An event, and the line it came from: its time to the millisecond, and which
/// of the line's events it is.
type Found = ((i64, u8), Event);

/// Events of all sessions. Going on with a session can copy its old messages
/// into a new file, times included. Those are one session, and count once.
#[derive(Default)]
struct Log {
    found: HashMap<(i64, u8, String), Event>,
}

impl Log {
    fn add(&mut self, new: Vec<Found>, n: u32) {
        let key = |((at, nth), e): &Found| (*at, *nth, e.project.clone());
        let session = new
            .iter()
            .find_map(|f| self.found.get(&key(f))?.session)
            .unwrap_or(n);
        for f in new {
            let (k, mut e) = (key(&f), f.1);
            e.session = Some(session);
            // A copy doesn't say when a waiting prompt was typed, only when it
            // was sent, which is later.
            let old = self.found.entry(k).or_insert_with(|| e.clone());
            old.ts = old.ts.min(e.ts);
        }
    }

    fn events(self) -> Vec<Event> {
        let mut all: Vec<_> = self.found.into_iter().collect();
        all.sort_by(|(a, x), (b, y)| (x.ts, a).cmp(&(y.ts, b)));
        all.into_iter().map(|(_, e)| e).collect()
    }
}

/// The kinds of events one line can give, for [`Found`].
const PROMPT: u8 = 0;
const STOP: u8 = 1;
const TOOL: u8 = 2;

/// A tool Claude called that isn't done.
struct Call {
    at: i64,
    /// It is a question for you, or a plan to say yes to.
    asks: bool,
    /// How long it waited until you allowed it.
    waited: Option<u32>,
}

/// One session file, read line by line.
struct Session<'a> {
    names: &'a mut Names,
    out: Vec<Found>,
    /// The folder it was started in, and the one it is in.
    start: String,
    cwd: String,
    /// Where your last prompt was filed.
    project: Option<String>,
    /// Whether Claude is working, and when it last did something (milliseconds).
    working: bool,
    last: i64,
    calls: HashMap<String, Call>,
    /// Prompts typed while it worked, and when.
    queue: Vec<(i64, String)>,
}

fn string<'v>(v: &'v Value, key: &str) -> Option<&'v str> {
    v.get(key).and_then(Value::as_str)
}

fn yes(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A line's time in milliseconds.
fn time(v: &Value) -> Option<i64> {
    let text = string(v, "timestamp")?;
    let secs = parse_rfc3339(text)?;
    let part = text.split_once('.').map_or("", |p| p.1);
    let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
    let ms = format!("{digits:0<3}")[..3].parse().unwrap_or(0);
    secs.checked_mul(1_000)?.checked_add(ms)
}

fn blocks(content: &Value) -> &[Value] {
    content.as_array().map_or(&[], Vec::as_slice)
}

fn kind(block: &Value) -> &str {
    string(block, "type").unwrap_or("")
}

fn text_of(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    let texts: Vec<&str> = blocks(content)
        .iter()
        .filter(|b| kind(b) == "text")
        .filter_map(|b| string(b, "text"))
        .collect();
    texts.join("\n")
}

fn stats(text: &str) -> PromptStats {
    PromptStats::from_text_salted(text, SALT)
}

/// Your own command (`/fix the floor`) as you typed it, from what Claude Code
/// writes in its place. Its built-in ones (`/model`) start with another tag and
/// are not for Claude.
fn typed_command(text: &str) -> Option<String> {
    let inside = |tag: &str| {
        let from = text.find(&format!("<{tag}>"))? + tag.len() + 2;
        let to = text[from..].find(&format!("</{tag}>"))?;
        Some(text[from..from + to].trim())
    };
    text.starts_with("<command-message>").then(|| {
        let name = inside("command-name").unwrap_or("");
        let args = inside("command-args").unwrap_or("");
        format!("{name} {args}").trim().to_string()
    })
}

impl<'a> Session<'a> {
    fn new(names: &'a mut Names) -> Self {
        Session {
            names,
            out: Vec::new(),
            start: String::new(),
            cwd: String::new(),
            project: None,
            working: false,
            last: 0,
            calls: HashMap::new(),
            queue: Vec::new(),
        }
    }

    fn here(&mut self) -> String {
        self.names.project(&self.cwd, &self.start)
    }

    /// Log `kind` from the line of `line` ms, as having happened at `at` ms.
    fn push(&mut self, line: i64, at: i64, nth: u8, project: String, kind: EventKind) {
        self.out.push((
            (line, nth),
            Event {
                ts: at.div_euclid(1_000),
                project,
                tool: "claude-code".into(),
                kind,
                diff: None,
                session: None,
            },
        ));
    }

    fn stop(&mut self, at: i64) {
        let project = match &self.project {
            Some(p) => p.clone(),
            None => self.here(),
        };
        self.push(at, at, STOP, project, EventKind::AgentStop);
        self.working = false;
    }

    /// It stopped without a word: killed, or an older Claude Code that didn't say.
    fn stopped_silently(&mut self) {
        if self.working {
            self.stop(self.last);
        }
    }

    fn tool(&mut self, at: i64, waited: Option<u32>) {
        let project = self.here();
        self.push(at, at, TOOL, project, EventKind::AgentTool);
        if let (Some(secs), Some((_, e))) = (waited, self.out.last_mut()) {
            e.diff = Some(DiffStat {
                secs,
                ..Default::default()
            });
        }
        self.working = true;
        self.last = at;
    }

    fn end(mut self) -> Vec<Found> {
        self.stopped_silently();
        self.out
    }

    fn folder(&mut self, v: &Value) {
        if let Some(cwd) = string(v, "cwd").filter(|c| !c.is_empty()) {
            if self.start.is_empty() {
                self.start = cwd.to_string();
            }
            self.cwd = cwd.to_string();
        }
    }

    /// A line from a subagent: only that Claude was at work. Its prompts are Claude's.
    fn subagent(&mut self, v: &Value) {
        self.folder(v);
        let content = v.pointer("/message/content").unwrap_or(&Value::Null);
        let done = |b: &Value| kind(b) == "tool_result" && !yes(b, "is_error");
        if let Some(at) = time(v).filter(|_| blocks(content).iter().any(done)) {
            let project = self.here();
            self.push(at, at, TOOL, project, EventKind::AgentTool);
        }
    }

    fn line(&mut self, v: &Value) {
        let Some(at) = time(v) else { return };
        if yes(v, "isSidechain") {
            return self.subagent(v);
        }
        self.folder(v);
        match kind(v) {
            // Where you typed it. It is a line of its own once Claude gets it.
            "queue-operation" if string(v, "operation") == Some("enqueue") => {
                if let Some(text) = string(v, "content") {
                    self.queue.push((at, text.trim().to_string()));
                }
            }
            // You had to allow it first.
            "call-started" => {
                let id = string(v, "toolUseId").unwrap_or("");
                if let Some(call) = self.calls.get_mut(id) {
                    call.waited = u32::try_from((at - call.at) / 1_000).ok();
                }
            }
            "attachment" => {
                let extra = &v["attachment"];
                if kind(extra) == "queued_command" {
                    let yours = string(extra, "commandMode").is_none_or(|m| m == "prompt");
                    self.message(v, at, &extra["prompt"], &extra["origin"], yours);
                }
            }
            "assistant" => self.assistant(v, at),
            "system" => {
                let over = ["turn_duration", "stop_hook_summary"];
                if self.working && string(v, "subtype").is_some_and(|s| over.contains(&s)) {
                    self.stop(at);
                }
            }
            "user" => {
                let content = v.pointer("/message/content").unwrap_or(&Value::Null);
                if blocks(content).iter().any(|b| kind(b) == "tool_result") {
                    self.results(v, at, blocks(content));
                    return;
                }
                // Claude Code's own: a scheduled prompt, a job that is done.
                let automatic = string(v, "promptSource") == Some("system");
                let hidden = ["isMeta", "isCompactSummary", "isVisibleInTranscriptOnly"];
                if automatic || !hidden.iter().any(|key| yes(v, key)) {
                    self.message(v, at, content, &v["origin"], !automatic);
                }
            }
            _ => {}
        }
    }

    fn assistant(&mut self, v: &Value, at: i64) {
        let message = &v["message"];
        if string(message, "model") == Some("<synthetic>") {
            if yes(v, "isApiErrorMessage") {
                self.stop(at);
            } else {
                // Written when the session was opened again, maybe days later.
                self.stopped_silently();
            }
            return;
        }
        self.working = true;
        self.last = at;
        for b in blocks(&message["content"]) {
            if kind(b) != "tool_use" {
                continue;
            }
            let asks = matches!(string(b, "name"), Some("AskUserQuestion" | "ExitPlanMode"));
            if let Some(id) = string(b, "id") {
                let waited = None;
                self.calls.insert(id.into(), Call { at, asks, waited });
            }
            if asks {
                self.stop(at);
            }
        }
        let reason = string(message, "stop_reason");
        if matches!(
            reason,
            Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal")
        ) {
            self.stop(at);
        }
    }

    /// What came back from tools.
    fn results(&mut self, v: &Value, at: i64, blocks: &[Value]) {
        for b in blocks {
            let call = string(b, "tool_use_id").and_then(|id| self.calls.remove(id));
            // One that failed runs no hook either. Claude Code also says so for
            // the tools that were running when it was killed, on its next start.
            if yes(b, "is_error") {
                continue;
            }
            let waited = call.as_ref().and_then(|c| c.waited).filter(|w| *w > 0);
            let Some(call) = call.filter(|c| c.asks) else {
                self.tool(at, waited);
                continue;
            };
            let answer = match v
                .pointer("/toolUseResult/answers")
                .and_then(Value::as_object)
            {
                Some(answers) => {
                    let picked: Vec<&str> = answers.values().filter_map(Value::as_str).collect();
                    picked.join("\n")
                }
                None => String::new(),
            };
            if (at - call.at) / 1_000 < hooks::MIN_ANSWER_SECS {
                self.tool(at, None);
                continue;
            }
            let project = match &self.project {
                Some(p) => p.clone(),
                None => self.here(),
            };
            let answer = EventKind::Prompt(hooks::answer_stats(stats(&answer)));
            self.push(at, at, PROMPT, project, answer);
            self.working = true;
            self.last = at;
        }
    }

    /// A message to Claude: yours, or one that Claude Code sent itself.
    fn message(&mut self, v: &Value, at: i64, content: &Value, origin: &Value, yours: bool) {
        let text = text_of(content);
        let text = text.trim();
        if text.starts_with("[Request interrupted") {
            return self.stop(at);
        }
        let command = typed_command(text);
        let shown = [
            "<command-",
            "<local-command-",
            "<bash-",
            "<system-reminder>",
        ];
        if command.is_none() && shown.iter().any(|t| text.starts_with(t)) {
            return;
        }
        if text.is_empty() && !blocks(content).iter().any(|b| kind(b) == "image") {
            return;
        }
        if string(v, "promptSource") == Some("typed") {
            // Nothing was waiting: what is left here you took back.
            self.queue.clear();
        }
        let waiting = self.queue.iter().position(|(_, q)| q == text);
        let waiting = waiting.map(|i| self.queue.remove(i).0);
        let typed = claude_code::without_automatic(text);
        let person = string(origin, "kind").is_none_or(|k| k == "human")
            // `claude -p` and programs built on Claude Code.
            && string(v, "entrypoint").is_none_or(|e| !e.starts_with("sdk-"));
        if !yours || !person || (typed.is_empty() && !text.is_empty()) {
            if kind(v) == "user" {
                self.stopped_silently();
            }
            return self.tool(at, None);
        }
        if kind(v) == "user" {
            // Claude only gets a new message of its own when it is done.
            self.stopped_silently();
        }
        let project = self.here();
        self.project = Some(project.clone());
        let typed = command.as_deref().unwrap_or(typed);
        let prompt = EventKind::Prompt(stats(typed));
        self.push(at, waiting.unwrap_or(at), PROMPT, project, prompt);
        self.working = true;
        self.last = at;
    }
}

/// Add your own commits in the repositories you worked in. Ones an AI signed are
/// left out, and so are empty ones, like the git hook does.
fn add_commits(events: &mut Vec<Event>, names: &Names, until: i64) {
    let (Some(first), Some(last)) = (events.first(), events.last()) else {
        return;
    };
    let (from, to) = (first.ts - AROUND, (last.ts + AROUND).min(until - 1));
    let used: BTreeSet<&str> = events.iter().map(|e| e.project.as_str()).collect();
    let mut seen = BTreeSet::new();
    let mut new = Vec::new();
    for repo in &names.repos {
        let project = hooks::project_name(repo);
        if !used.contains(project.as_str()) {
            continue;
        }
        for (hash, ts, diff) in own_commits(repo, from, to) {
            // Worktrees of one repository share its commits.
            if seen.insert(hash) {
                new.push(Event {
                    ts,
                    project: project.clone(),
                    tool: "git".into(),
                    kind: EventKind::Commit,
                    diff: Some(diff),
                    session: None,
                });
            }
        }
    }
    events.extend(new);
    events.sort_by_key(|e| e.ts);
}

/// Commits by the repository's `user.email` in `[from, to]`: hash, time and size.
fn own_commits(repo: &Path, from: i64, to: i64) -> Vec<(String, i64, DiffStat)> {
    let Some(me) = commits::run_git(repo, &["config", "user.email"]) else {
        return Vec::new();
    };
    let (since, until) = (format!("--since=@{from}"), format!("--until=@{to}"));
    let log = commits::run_git(
        repo,
        &[
            "log",
            "--branches",
            "--no-merges",
            "--shortstat",
            "--format=%x1e%H%x1f%ct%x1f%ce%x1f%B%x1f",
            &since,
            &until,
        ],
    );
    let log = log.unwrap_or_default();
    log.split('\x1e')
        .filter_map(|c| {
            let mut parts = c.split('\x1f');
            let hash = parts.next()?.to_string();
            let ts = parts.next()?.parse().ok()?;
            let (by, message, stat) = (parts.next()?, parts.next()?, parts.next()?);
            let mine = by.eq_ignore_ascii_case(me.trim()) && !commits::names_ai(message);
            let size = |word: &str| {
                let part = stat.split(',').find(|p| p.contains(word))?;
                part.split_whitespace().next()?.parse().ok()
            };
            let diff = DiffStat {
                added: size("insertion").unwrap_or(0),
                removed: size("deletion").unwrap_or(0),
                files: size("changed")?,
                ..Default::default()
            };
            mine.then_some((hash, ts, diff))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    /// A Claude Code folder with sessions in it, and what Ember's hooks would
    /// have logged for the same sessions.
    struct Chat {
        dir: PathBuf,
        log: Vec<Event>,
        calls: u32,
    }

    impl Drop for Chat {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// 2026-10-01 00:00 UTC.
    const DAY: i64 = 1_790_812_800;

    impl Chat {
        fn new(name: &str) -> Chat {
            let dir =
                std::env::temp_dir().join(format!("ember-lookback-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("projects/-w-game")).unwrap();
            let (log, calls) = (Vec::new(), 0);
            Chat { dir, log, calls }
        }

        /// Add a line to session `s1`, in the shape Claude Code 2.1.358 writes it.
        fn line(&self, ts: i64, fields: Value) {
            self.line_in("s1", ts, fields);
        }

        fn line_in(&self, session: &str, ts: i64, mut fields: Value) {
            let o = fields.as_object_mut().unwrap();
            let time = ember_core::utc_rfc3339(DAY + ts).replace('Z', ".250Z");
            o.entry("timestamp").or_insert(time.into());
            o.entry("cwd").or_insert("/nowhere/w/game".into());
            o.entry("entrypoint").or_insert("cli".into());
            let file = self.dir.join(format!("projects/-w-game/{session}.jsonl"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(file)
                .unwrap();
            writeln!(file, "{fields}").unwrap();
        }

        fn hook(&mut self, ts: i64, name: &str, mut fields: Value) {
            let o = fields.as_object_mut().unwrap();
            o.insert("hook_event_name".into(), name.into());
            o.insert("session_id".into(), "s1".into());
            o.insert("cwd".into(), "/nowhere/w/game".into());
            let new = claude_code::from_hook(&fields.to_string(), DAY + ts, &self.dir, None);
            self.log.extend(new.unwrap().into_iter().map(|mut e| {
                // On a CI machine the hooks call every prompt headless.
                if let EventKind::Prompt(p) = &mut e.kind {
                    p.headless = false;
                }
                e
            }));
        }

        fn typed(&self, ts: i64, text: &str, source: &str) {
            self.line(
                ts,
                json!({"type": "user", "promptSource": source, "origin": {"kind": "human"},
                    "message": {"role": "user", "content": text}}),
            );
        }

        /// You send `text` while Claude waits.
        fn say(&mut self, ts: i64, text: &str) {
            self.typed(ts, text, "typed");
            self.hook(ts, "UserPromptSubmit", json!({ "prompt": text }));
        }

        fn reply(&self, ts: i64, content: Value, reason: &str) {
            self.line(
                ts,
                json!({"type": "assistant", "message": {"role": "assistant",
                    "model": "claude-x", "content": [content], "stop_reason": reason}}),
            );
        }

        /// Claude is done.
        fn stop(&mut self, ts: i64) {
            self.reply(ts, json!({"type": "text", "text": "Done."}), "end_turn");
            self.line(ts, json!({"type": "system", "subtype": "turn_duration"}));
            self.hook(ts, "Stop", json!({}));
        }

        fn call(&mut self, ts: i64, name: &str) -> String {
            self.calls += 1;
            let id = format!("toolu_{}", self.calls);
            let call = json!({"type": "tool_use", "id": id, "name": name, "input": {}});
            self.reply(ts, call, "tool_use");
            id
        }

        fn result(&self, ts: i64, id: &str, error: bool, result: Value) {
            self.line(
                ts,
                json!({"type": "user", "toolUseResult": result, "message": {"role": "user",
                    "content": [{"type": "tool_result", "tool_use_id": id, "is_error": error,
                        "content": "ok"}]}}),
            );
        }

        /// Claude runs a command.
        fn tool(&mut self, from: i64, to: i64) {
            let id = self.call(from, "Bash");
            self.result(to, &id, false, json!({"stdout": ""}));
            self.hook(to, "PostToolUse", json!({"tool_name": "Bash"}));
        }

        fn seen(&self) -> Vec<Event> {
            sessions(&self.dir.join("projects"), &mut Names::default())
        }

        /// What counts, without what differs by design: the salt and the number
        /// of the session.
        fn same(&self) {
            let plain = |events: &[Event]| -> Vec<Event> {
                let plain = events.iter().cloned().map(|mut e| {
                    if let EventKind::Prompt(p) = &mut e.kind {
                        (p.sim, p.bag) = (None, None);
                    }
                    e.session = None;
                    e
                });
                plain.collect()
            };
            let seen = self.seen();
            assert_eq!(plain(&seen), plain(&self.log));
            let rules = Rules::default();
            assert_eq!(credit(&seen, rules), credit(&self.log, rules));
        }

        fn before(&self) -> Before {
            count::<Event>(&self.seen(), &[], 0)
        }

        fn prompts(&self) -> u32 {
            self.before().projects.iter().map(|p| p.3).sum()
        }
    }

    const LONG: &str = "make the start button bigger and move it to the left please";

    #[test]
    fn a_session_counts_the_same_as_through_the_hooks() {
        let mut c = Chat::new("same");
        c.say(0, LONG);
        c.tool(3, 20);
        c.stop(40);
        // Reading the answer.
        c.say(75, "now do the same for the quit button and its icon");
        // Asked, and answered 30 s later.
        let id = c.call(80, "AskUserQuestion");
        c.hook(
            80,
            "PermissionRequest",
            json!({"tool_name": "AskUserQuestion"}),
        );
        let answers = json!({"answers": {"Which colour?": "the dark red one"}});
        c.result(110, &id, false, answers.clone());
        c.hook(
            110,
            "PostToolUse",
            json!({"tool_name": "AskUserQuestion", "tool_response": answers}),
        );
        c.stop(130);
        // Esc.
        c.say(150, "and now the score in the corner");
        c.typed(160, "[Request interrupted by user]", "typed");
        c.hook(160, "Interrupt", json!({}));
        c.say(190, "no the other corner");
        c.stop(200);
        c.same();
        assert_eq!(c.prompts(), 5);
        // The last two are short of a test or commit between (rule 8).
        assert_eq!(c.before().yours(), 35 + 30 + 15 + 15);
    }

    #[test]
    fn a_prompt_typed_while_claude_works_counts_when_you_typed_it() {
        let mut c = Chat::new("ahead");
        c.say(0, LONG);
        let queued = "and use the new colours for the score as well";
        let wait =
            |op: &str| json!({"type": "queue-operation", "operation": op, "content": queued});
        // Claude picks this one up between two tools.
        c.line(20, wait("enqueue"));
        c.hook(20, "UserPromptSubmit", json!({ "prompt": queued }));
        c.tool(5, 30);
        c.line(
            30,
            json!({"type": "queue-operation", "operation": "remove"}),
        );
        let at = ember_core::utc_rfc3339(DAY + 20).replace('Z', ".250Z");
        c.line(
            30,
            json!({"type": "attachment", "timestamp": at, "attachment":
            {"type": "queued_command", "prompt": queued, "commandMode": "prompt",
             "origin": {"kind": "human"}}}),
        );
        c.stop(40);
        c.say(50, LONG);
        // And this one only when it is done, 50 s after you typed it.
        c.line(60, wait("enqueue"));
        c.hook(60, "UserPromptSubmit", json!({ "prompt": queued }));
        c.stop(110);
        c.line(
            110,
            json!({"type": "queue-operation", "operation": "dequeue"}),
        );
        c.typed(110, queued, "queued");
        c.stop(140);
        // Taken back with the arrow key, and sent later.
        c.line(140, wait("enqueue"));
        c.typed(170, queued, "typed");
        c.hook(170, "UserPromptSubmit", json!({ "prompt": queued }));
        c.stop(180);
        let seen = c.seen();
        let prompts = seen.iter().filter(|e| e.kind.is_human());
        assert_eq!(
            prompts.map(|e| e.ts - DAY).collect::<Vec<_>>(),
            [0, 20, 50, 60, 170]
        );
        c.same();
    }

    #[test]
    fn what_claude_code_writes_itself_is_not_a_prompt() {
        let mut c = Chat::new("automatic");
        c.say(0, LONG);
        c.stop(10);
        let user = |more: Value, text: &str| {
            let mut v = json!({"type": "user", "message": {"role": "user", "content": text}});
            let o = v.as_object_mut().unwrap();
            o.extend(more.as_object().unwrap().clone());
            v
        };
        c.line(20, user(json!({"isMeta": true}), "Caveat: generated"));
        c.line(
            21,
            user(
                json!({"isCompactSummary": true}),
                "This session is being continued",
            ),
        );
        c.line(22, user(json!({}), "<command-name>/model</command-name>"));
        c.line(
            23,
            user(
                json!({}),
                "<local-command-stdout>Kept</local-command-stdout>",
            ),
        );
        c.line(24, user(json!({}), "<bash-input>ls</bash-input>"));
        c.line(
            25,
            user(
                json!({"isSidechain": true}),
                "Look through the tests for it",
            ),
        );
        assert_eq!(c.prompts(), 1);
        // A script, and a job in the background that is done: those run Claude,
        // but nobody typed them.
        let job = "<task-notification>\n<task-id>b1</task-id>\n</task-notification>";
        c.line(
            30,
            user(json!({"origin": {"kind": "task-notification"}}), job),
        );
        c.line(31, user(json!({}), job));
        c.line(
            32,
            user(
                json!({"entrypoint": "sdk-cli", "promptSource": "sdk"}),
                LONG,
            ),
        );
        assert_eq!(c.prompts(), 1);
        assert_eq!(c.before().yours(), 0);
    }

    #[test]
    fn your_own_commands_and_pictures_are_prompts() {
        let mut c = Chat::new("commands");
        c.typed(
            0,
            "<command-message>fix</command-message>\n<command-name>/fix</command-name>\n\
             <command-args>the floor</command-args>",
            "typed",
        );
        c.hook(0, "UserPromptSubmit", json!({"prompt": "/fix the floor"}));
        c.stop(10);
        c.line(
            20,
            json!({"type": "user", "origin": {"kind": "human"}, "message":
            {"role": "user", "content": [{"type": "image", "source": {}}]}}),
        );
        c.hook(20, "UserPromptSubmit", json!({"prompt": ""}));
        c.stop(30);
        c.same();
    }

    #[test]
    fn a_session_opened_again_was_not_busy_in_between() {
        let mut c = Chat::new("killed");
        c.say(0, LONG);
        c.stop(10);
        c.say(30, LONG);
        let id = c.call(33, "Bash");
        // Killed here. Opened the next day, Claude Code fills in the ends.
        let later = 90_000;
        c.result(later, &id, true, json!("Error"));
        c.line(
            later,
            json!({"type": "assistant", "message": {"model": "<synthetic>", "content":
                [{"type": "text", "text": "No response requested."}],
                "stop_reason": "stop_sequence"}}),
        );
        c.say(later + 5, LONG);
        c.stop(later + 15);
        let b = c.before();
        assert_eq!((b.yours(), b.projects[0].2, c.prompts()), (20, 23, 3));
        // The first 20 s, and nothing on the second day.
        assert_eq!(b.days.len(), 1);
    }

    #[test]
    fn older_claude_code_that_says_less_still_counts() {
        let c = Chat::new("old");
        let say = |ts, text: &str| {
            c.line(
                ts,
                json!({"type": "user", "message": {"role": "user", "content": text}}),
            );
        };
        let reply = |ts| {
            c.line(
                ts,
                json!({"type": "assistant", "message":
                {"content": [{"type": "text", "text": "Done."}], "stop_reason": null}}),
            );
        };
        say(0, LONG);
        reply(8);
        reply(20);
        say(50, LONG);
        reply(60);
        let b = c.before();
        assert_eq!(b.projects, [("game".to_string(), 30, 30, 2)]);
    }

    #[test]
    fn waiting_for_your_yes_is_not_the_ai_working() {
        let mut c = Chat::new("permit");
        c.say(0, LONG);
        let id = c.call(5, "Bash");
        c.line(65, json!({"type": "call-started", "toolUseId": id}));
        c.result(70, &id, false, json!({}));
        c.stop(75);
        let alone = c.before().projects[0].2;
        assert!(alone <= 15, "{alone}");
    }

    #[test]
    fn a_copied_session_counts_once() {
        let mut c = Chat::new("fork");
        c.say(0, LONG);
        c.stop(10);
        c.say(40, LONG);
        c.stop(50);
        let once = c.before();
        let projects = c.dir.join("projects/-w-game");
        // `--fork-session` starts a new file with a copy, and goes on there.
        std::fs::copy(projects.join("s1.jsonl"), projects.join("s2.jsonl")).unwrap();
        assert_eq!(c.before(), once);
        c.line_in(
            "s2",
            80,
            json!({"type": "user", "message": {"role": "user", "content": LONG}}),
        );
        assert_eq!(c.before().yours(), once.yours() + 30);
        assert_eq!(c.prompts(), 3);
        let sessions: BTreeSet<_> = c.seen().iter().map(|e| e.session).collect();
        assert_eq!(sessions.len(), 1, "one session");
    }

    #[test]
    fn subagents_keep_the_ai_busy_and_are_not_you() {
        let mut c = Chat::new("subagent");
        c.say(0, LONG);
        c.stop(5);
        let sub = |ts, v: Value| c.line_in("s1/subagents/agent-1", ts, v);
        sub(
            6,
            json!({"type": "user", "isSidechain": true, "message": {"content": LONG}}),
        );
        sub(
            50,
            json!({"type": "user", "isSidechain": true, "message": {"content":
                [{"type": "tool_result", "tool_use_id": "x", "content": "ok"}]}}),
        );
        let events = c.seen();
        assert_eq!(c.prompts(), 1);
        assert_eq!(events.last().unwrap().ts, DAY + 50);
        assert_eq!(events.last().unwrap().kind, EventKind::AgentTool);
    }

    #[test]
    fn time_that_is_in_the_log_is_left_out() {
        let mut c = Chat::new("logged");
        c.say(0, LONG);
        c.stop(10);
        c.say(40, LONG);
        c.stop(50);
        c.say(80, LONG);
        let all = c.before();
        assert_eq!(all.yours(), 60);
        // Codex sessions from before Ember are logged at once, and cover the
        // first 25 of those seconds.
        let codex = |ts: i64, kind: EventKind| Event {
            ts: DAY + ts,
            project: "other".into(),
            tool: "codex".into(),
            kind,
            diff: None,
            session: None,
        };
        let prompt = || EventKind::Prompt(stats(LONG));
        let logged = [
            codex(0, prompt()),
            codex(5, EventKind::AgentStop),
            codex(35, prompt()),
        ];
        let b = count(&c.seen(), &logged, 0);
        assert_eq!(b.yours(), 60 - 25);
        assert_eq!(count(&c.seen(), &c.log, 0).yours(), 0);
    }

    #[test]
    fn odd_files_are_skipped() {
        let mut c = Chat::new("odd");
        c.say(0, LONG);
        let odd = [
            "",
            "{",
            "null",
            "[]",
            "{}",
            "7",
            r#"{"type":"user","timestamp":"not a time","message":{"content":"hi"}}"#,
            r#"{"type":"user","timestamp":"2026-10-01T00:00:20.1Z"}"#,
            r#"{"type":"user","timestamp":"2026-10-01T00:00:20Z","message":{"content":7}}"#,
            r#"{"type":"assistant","timestamp":"2026-10-01T00:00:20Z","message":{"content":[7,{"type":"tool_use"}]}}"#,
            r#"{"type":"call-started","timestamp":"1970-01-01T00:00:20Z","toolUseId":"x"}"#,
            r#"{"type":"attachment","timestamp":"2026-10-01T00:00:21.é"}"#,
        ];
        let file = c.dir.join("projects/-w-game/s1.jsonl");
        let text = std::fs::read_to_string(&file).unwrap() + &odd.join("\n") + "\n";
        std::fs::write(&file, text + "{\"type\":\"user\",\"half").unwrap();
        std::fs::write(c.dir.join("projects/notes.txt"), "hi").unwrap();
        assert_eq!(c.prompts(), 1);
    }

    #[test]
    fn it_always_says_that_it_is_not_verified() {
        let mut c = Chat::new("says");
        assert!(render(&c.before()).contains("no sessions here"));
        c.say(0, LONG);
        c.stop(10);
        c.say(100, "fix it");
        let text = render(&c.before());
        assert!(
            text.starts_with("From before Ember, not verified\n"),
            "{text}"
        );
        assert!(
            text.contains("Not verified: 1m over 1 day, since 2026-10-01"),
            "{text}"
        );
        assert!(!text.contains("button"), "{text}");
    }
}
