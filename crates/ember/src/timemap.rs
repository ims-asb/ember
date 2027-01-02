// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember map`: which files your hours went into, and how much of that you
//! changed again later.
//!
//! Ember knows when you worked, git knows what each commit changed, and Claude
//! Code's own session files say which file it changed when. Each piece of time
//! Ember already counted is put on the files you were busy with then, in the
//! commit that holds them. `git blame` then says which of those lines are
//! still there.
//!
//! It is a guess, and only for you. It splits time that is already counted, to
//! the second, and never adds any. Nothing here writes to the log or is sent,
//! and the only thing it saves is the page, when you ask for it.
//!
//! Known to be off: see the `model` test below. Time you coded by hand goes by
//! the number of lines in the next commit, as no file name is ever logged.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use ember_core::{event::Event, parse_rfc3339, utc_date, EventKind, Rules, Why};
use serde_json::Value;

use crate::commits::run_git;
use crate::{cli, explain, hooks, logread, store, timemap_page, tz};

/// More lines than this in one file don't mean more of your time.
const ENOUGH: u32 = 300;
/// What a changed picture, sound or model weighs next to lines of code.
const BINARY: u32 = 30;
/// Files that get a row, and the lines of which are looked up.
const SHOWN: usize = 40;
/// How long before or after a prompt a changed file can still be what it was about.
const NEAR: i64 = 30 * 60;
/// The same for what you do by hand, which may well be in another file.
const HAND_NEAR: i64 = 5 * 60;
/// git stamps a commit before its hook logs it: at most this long, for a message
/// written in an editor.
const COMMITTING: i64 = 10 * 60;
/// Less than a commit for this much time makes a rough guess.
const ROUGH: i64 = 2 * 3_600;

/// One file in one commit.
#[derive(Debug, Clone, Default)]
struct Change {
    /// Its name in that commit, and the one before if it was renamed there.
    name: String,
    old: Option<String>,
    /// Its name today, if it still exists.
    now: String,
    added: u32,
    removed: u32,
    binary: bool,
}

impl Change {
    fn weight(&self) -> u32 {
        if self.binary {
            BINARY
        } else {
            (self.added + self.removed.div_ceil(4)).min(ENOUGH)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Commit {
    sha: String,
    /// When it was written, and when it got its place (later after a rebase or amend).
    at: i64,
    placed: i64,
    who: (String, String),
    pub(crate) subject: String,
    files: Vec<Change>,
}

/// Claude changed this file then.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Touch {
    ts: i64,
    file: String,
}

/// Seconds for each commit's files, by today's name. What has no commit is apart.
#[derive(Debug, Default)]
struct Shares {
    of: Vec<BTreeMap<String, i64>>,
    loose: i64,
    /// Seconds that went by what Claude changed, not by lines.
    seen: i64,
}

// ---- where the time goes ----

/// Split `secs` by `weights`, to the second.
fn split(secs: i64, weights: &[u32]) -> Vec<i64> {
    let whole: i64 = weights.iter().map(|w| i64::from(*w)).sum();
    let (mut sum, mut given) = (0, 0);
    weights
        .iter()
        .map(|w| {
            sum += i64::from(*w);
            let upto = secs * sum / whole.max(1);
            let part = upto - given;
            given = upto;
            part
        })
        .collect()
}

/// `commits` oldest first, with no commit that holds nothing. `touches` in order.
fn share(whys: &[Why], commits: &[Commit], touches: &[Touch]) -> Shares {
    let mut out = Shares {
        of: vec![BTreeMap::new(); commits.len()],
        ..Default::default()
    };
    // Which commits hold a file, by the names it had.
    let mut holds: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
    for (i, c) in commits.iter().enumerate() {
        for f in &c.files {
            for name in std::iter::once(&f.name).chain(&f.old) {
                holds.entry(name).or_default().push((i, &f.now));
            }
        }
    }
    let between = |from: i64, to: i64| {
        let first = touches.partition_point(|t| t.ts <= from);
        let end = touches.partition_point(|t| t.ts <= to);
        &touches[first..end.max(first)]
    };
    let prompts: Vec<i64> = whys
        .iter()
        .filter(|w| w.action == "prompt")
        .map(|w| w.ts)
        .collect();
    for w in whys.iter().filter(|w| w.earned > 0) {
        let (at, start) = (w.ts, w.ts - w.earned);
        let mut groups: Vec<&[Touch]> = Vec::new();
        // Time up to a commit is in that commit, though git stamped it a bit earlier.
        let mut when = at;
        if w.action == "prompt" {
            // You read what Claude did last, and say what to do next.
            let i = prompts.partition_point(|p| *p < at);
            let last = if i > 0 { prompts[i - 1] } else { i64::MIN };
            let i = prompts.partition_point(|p| *p <= at);
            let next = prompts.get(i).map_or(i64::MAX, |p| p - 1);
            groups.push(between(last.max(start - NEAR), at));
            groups.push(between(at, next.min(at + NEAR)));
            if groups.iter().all(|g| g.is_empty()) {
                // A question with no change: most likely about the same thing.
                let near = between(start - NEAR, at + NEAR);
                if let Some(i) = (0..near.len()).min_by_key(|i| (near[*i].ts - at).abs()) {
                    groups = vec![&near[i..=i]];
                }
            }
        } else {
            let n = commits.partition_point(|c| c.at <= at + 5);
            if w.action == "commit" && n > 0 && commits[n - 1].at >= at - COMMITTING {
                when = commits[n - 1].at;
            }
            let n = commits.partition_point(|c| c.at < when);
            let last = if n > 0 { commits[n - 1].at } else { i64::MIN };
            groups.push(between(last.max(start - HAND_NEAR), when));
        }
        groups.retain(|g| !g.is_empty());
        if groups.is_empty() {
            by_lines(w.earned, when, commits, touches, &mut out);
            continue;
        }
        out.seen += w.earned;
        let halves = split(w.earned, &vec![1; groups.len()]);
        for (group, secs) in groups.iter().zip(halves) {
            for (t, secs) in group.iter().zip(split(secs, &vec![1; group.len()])) {
                let in_commits = holds.get(t.file.as_str()).map_or(&[][..], Vec::as_slice);
                // The next commit with that file. After an amend that one is stamped
                // before the change, but got its place after it.
                let to = in_commits
                    .iter()
                    .find(|(i, _)| commits[*i].at >= t.ts)
                    .or_else(|| in_commits.iter().rfind(|(i, _)| commits[*i].placed >= t.ts));
                match to {
                    Some((i, now)) => *out.of[*i].entry(now.to_string()).or_default() += secs,
                    None => out.loose += secs,
                }
            }
        }
    }
    out
}

/// With nothing better to go by, time goes to the next commit, by how much
/// changed in each file. Files Claude changed already got their time, so those
/// only count if there is nothing else.
fn by_lines(secs: i64, at: i64, commits: &[Commit], touches: &[Touch], out: &mut Shares) {
    let next = commits.partition_point(|c| c.at < at);
    let amended = || commits.iter().rposition(|c| c.placed >= at);
    let Some(i) = (next < commits.len()).then_some(next).or_else(amended) else {
        out.loose += secs;
        return;
    };
    let from = if i > 0 { commits[i - 1].at } else { i64::MIN };
    let first = touches.partition_point(|t| t.ts <= from);
    let claude: HashSet<&str> = touches[first..]
        .iter()
        .take_while(|t| t.ts <= commits[i].placed)
        .map(|t| t.file.as_str())
        .collect();
    let files = &commits[i].files;
    let weigh = |all: bool| -> Vec<u32> {
        files
            .iter()
            .map(|f| match all || !claude.contains(f.name.as_str()) {
                true => f.weight(),
                false => 0,
            })
            .collect()
    };
    let mut weights = weigh(false);
    if weights.iter().all(|w| *w == 0) {
        weights = weigh(true);
    }
    for (f, secs) in files.iter().zip(split(secs, &weights)) {
        if secs > 0 {
            *out.of[i].entry(f.now.clone()).or_default() += secs;
        }
    }
}

// ---- what git knows ----

/// Files a program writes. They would swallow the time of every commit they are in.
fn is_generated(path: &str) -> bool {
    let lower = path.to_lowercase();
    let (folders, name) = lower.rsplit_once('/').unwrap_or(("", &lower));
    const FOLDERS: &[&str] = &["node_modules", "dist", "build", "target", "vendor"];
    const NAMES: &[&str] = &["package-lock.json", "pnpm-lock.yaml", "go.sum"];
    const ENDS: &[&str] = &[".lock", ".log", ".map", ".snap", ".min.js", ".min.css"];
    folders.split('/').any(|f| FOLDERS.contains(&f))
        || NAMES.contains(&name)
        || ENDS.iter().any(|e| name.ends_with(e))
}

/// Your config must not change what git prints.
const PLAIN: &[&str] = &[
    "-c",
    "core.quotePath=false",
    "-c",
    "log.showSignature=false",
];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    run_git(root, &[PLAIN, args].concat())
}

/// The commits on this branch since `since`, oldest first.
fn log(root: &Path, since: i64) -> Option<Vec<Commit>> {
    let since = format!("--since={since}");
    let text = git(
        root,
        &[
            "log",
            "--no-merges",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "-M",
            "-w",
            "--numstat",
            "-z",
            "--format=%x01%H%x02%at%x02%ct%x02%ae%x02%an%x02%s",
            &since,
        ],
    )?;
    Some(read_log(&text))
}

fn read_log(text: &str) -> Vec<Commit> {
    // Newest first, so a rename is seen before the commits that use the old name.
    let mut later: HashMap<String, String> = HashMap::new();
    let mut out = Vec::new();
    for block in text.split('\x01').skip(1) {
        let mut parts = block.split('\0');
        let head: Vec<&str> = parts.next().unwrap_or("").splitn(6, '\x02').collect();
        let [sha, at, placed, mail, name, subject] = head[..] else {
            continue;
        };
        let mut c = Commit {
            sha: sha.into(),
            at: at.parse().unwrap_or(0),
            placed: placed.parse().unwrap_or(0),
            who: (mail.to_lowercase(), name.to_lowercase()),
            subject: subject.trim().into(),
            files: Vec::new(),
        };
        while let Some(line) = parts.next() {
            let cols: Vec<&str> = line.trim_start_matches('\n').splitn(3, '\t').collect();
            let [added, removed, name] = cols[..] else {
                continue;
            };
            // A rename leaves the name empty and gives both after it.
            let (old, name) = if name.is_empty() {
                let old = parts.next().unwrap_or("");
                (Some(old.to_string()), parts.next().unwrap_or(""))
            } else {
                (None, name)
            };
            c.files.push(Change {
                name: name.into(),
                old,
                now: later.get(name).map_or(name, String::as_str).into(),
                added: added.parse().unwrap_or(0),
                removed: removed.parse().unwrap_or(0),
                binary: added == "-",
            });
        }
        for f in &c.files {
            if let Some(old) = &f.old {
                later.insert(old.clone(), f.now.clone());
            }
        }
        c.files
            .retain(|f| f.weight() > 0 && !is_generated(&f.name) && !is_generated(&f.now));
        out.push(c);
    }
    out.reverse();
    out.sort_by_key(|c| c.at);
    out
}

/// Leaves out the commits other people made, and returns their names. Yours have
/// your name or mail from git, or were logged by Ember's own commit hook.
fn only_yours(commits: &mut Vec<Commit>, me: &[String], logged: &[i64]) -> BTreeSet<String> {
    let in_log = |c: &Commit| {
        let i = logged.partition_point(|t| *t < c.placed - 1);
        logged.get(i).is_some_and(|t| *t <= c.placed + 5)
    };
    let yours: HashSet<(String, String)> = commits
        .iter()
        .filter(|c| me.contains(&c.who.0) || me.contains(&c.who.1) || in_log(c))
        .map(|c| c.who.clone())
        .collect();
    let mut others = BTreeSet::new();
    if !yours.is_empty() {
        commits.retain(|c| {
            let keep = yours.iter().any(|(m, n)| *m == c.who.0 || *n == c.who.1);
            if !keep {
                others.insert(c.who.1.clone());
            }
            keep
        });
    }
    others
}

/// For each commit, how many lines of `file` are still the ones it wrote.
fn surviving(root: &Path, file: &str) -> HashMap<String, u32> {
    let args = ["blame", "-w", "--incremental", "HEAD", "--", file];
    let mut out = HashMap::new();
    for line in git(root, &args).unwrap_or_default().lines() {
        let cols: Vec<&str> = line.split(' ').collect();
        if let [sha, _, _, n] = cols[..] {
            if let (true, Ok(n)) = (is_sha(sha), n.parse::<u32>()) {
                *out.entry(sha.to_string()).or_default() += n;
            }
        }
    }
    out
}

fn is_sha(s: &str) -> bool {
    s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `look` at each of `files`, a few at a time: git takes a while for each.
fn each<T: Send>(files: &[String], look: impl Fn(&str) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    let many = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
    std::thread::scope(|s| {
        for _ in 0..many {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { return };
                let got = look(f);
                done.lock().expect("no panics").push((i, got));
            });
        }
    });
    let mut done = done.into_inner().expect("no panics");
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

// ---- what Claude Code knows ----

/// The files of the repository at `root` that Claude Code changed since `since`,
/// from the sessions it keeps. Only names and times are taken from them.
fn claude_touches(root: &Path, since: i64) -> Vec<Touch> {
    let claude = logread::env_dir("CLAUDE_CONFIG_DIR")
        .or_else(|| logread::home().map(|h| h.join(".claude")));
    let Some(projects) = claude.map(|c| c.join("projects")) else {
        return Vec::new();
    };
    let fresh = |f: &Path| {
        let changed = std::fs::metadata(f).and_then(|m| m.modified()).ok();
        changed
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .is_none_or(|d| d.as_secs() as i64 >= since)
    };
    let mut places = Places::new(root);
    // Going on with a session can copy its old messages into a new file.
    let mut out = BTreeSet::new();
    for file in logread::files_under(&projects, "jsonl", &fresh) {
        let mut at = 0;
        loop {
            let before = at;
            let Ok((lines, _, _)) = logread::new_lines(&file, &mut at) else {
                break;
            };
            for line in lines {
                read_touches(&line, &mut places, &mut out);
            }
            if at == before {
                break;
            }
        }
    }
    out.into_iter().filter(|t| t.ts >= since).collect()
}

fn read_touches(line: &str, places: &mut Places, out: &mut BTreeSet<Touch>) {
    if !line.contains("_path\"")
        || !line.contains("\"tool_use\"")
        || line.starts_with("{\"type\":\"api-request")
    {
        return;
    }
    let Ok(v) = logread::parse_json(line) else {
        return;
    };
    let ts = v.get("timestamp").and_then(Value::as_str);
    let Some(ts) = ts.and_then(parse_rfc3339) else {
        return;
    };
    let content = v.pointer("/message/content").and_then(Value::as_array);
    for block in content.into_iter().flatten() {
        let name = block.get("name").and_then(Value::as_str).unwrap_or("");
        if !["Edit", "MultiEdit", "Write", "NotebookEdit"].contains(&name) {
            continue;
        }
        let input = |k: &str| block.get("input")?.get(k)?.as_str();
        let path = input("file_path").or_else(|| input("notebook_path"));
        if let Some(file) = path.and_then(|p| places.inside(p)) {
            out.insert(Touch { ts, file });
        }
    }
}

/// Tells whether a path is in the repository, and what git calls it.
struct Places {
    root: String,
    real: String,
    project: String,
    /// Other folders files were changed in: whether each is a worktree of this
    /// repository, and its top folder.
    other: HashMap<PathBuf, Option<String>>,
}

fn slashes(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s).trim_end_matches('/');
    s.to_string()
}

/// `path` from `root` on. Windows doesn't mind capitals.
fn under(path: &str, root: &str) -> Option<String> {
    let start = path.get(..root.len())?;
    let same = start == root || (cfg!(windows) && start.eq_ignore_ascii_case(root));
    let rest = same.then(|| path[root.len()..].strip_prefix('/'))??;
    (!rest.is_empty()).then(|| rest.to_string())
}

impl Places {
    fn new(root: &Path) -> Self {
        Places {
            root: slashes(root),
            real: slashes(&root.canonicalize().unwrap_or(root.into())),
            project: hooks::project_name(root),
            other: HashMap::new(),
        }
    }

    fn inside(&mut self, path: &str) -> Option<String> {
        let full = slashes(Path::new(path));
        if let Some(rest) = under(&full, &self.root).or_else(|| under(&full, &self.real)) {
            // Claude Code's own worktrees are inside, also once they are gone.
            let Some(tree) = rest.strip_prefix(".claude/worktrees/") else {
                return Some(rest);
            };
            return tree.split_once('/').map(|(_, rest)| rest.to_string());
        }
        let folder = Path::new(path).parent()?.to_path_buf();
        let project = &self.project;
        let top = self.other.entry(folder).or_insert_with_key(|folder| {
            let top = folder.ancestors().find(|d| d.join(".git").is_file())?;
            (hooks::project_name(top) == *project).then(|| slashes(top))
        });
        under(&full, top.as_ref()?)
    }
}

// ---- the answer ----

/// A commit's part in a file.
pub(crate) struct Part {
    pub(crate) at: i64,
    pub(crate) subject: String,
    pub(crate) secs: i64,
    /// Seconds of it in lines that are still there.
    pub(crate) kept: i64,
}

pub(crate) struct File {
    pub(crate) name: String,
    pub(crate) secs: i64,
    pub(crate) kept: i64,
    /// Whether it is still in the project.
    pub(crate) exists: bool,
    /// Newest first.
    pub(crate) parts: Vec<Part>,
}

pub(crate) struct Map {
    pub(crate) project: String,
    pub(crate) total: i64,
    /// Most time first, at most [`SHOWN`].
    pub(crate) files: Vec<File>,
    /// How many more there are, and their time.
    pub(crate) more: (usize, i64),
    pub(crate) loose: i64,
    pub(crate) notes: Vec<String>,
}

impl Map {
    /// Time in the files shown, and how much of it is in lines still there.
    pub(crate) fn kept(&self) -> (i64, i64) {
        let sum = |f: fn(&File) -> i64| self.files.iter().map(f).sum();
        (sum(|f| f.secs), sum(|f| f.kept))
    }

    /// Says so if not every file was looked up.
    pub(crate) fn looked_up(&self) -> String {
        match self.more.0 {
            0 => String::new(),
            _ => format!("In the {} files with the most time, ", self.files.len()),
        }
    }
}

/// Everything read, before any lines are looked up.
struct Found {
    root: PathBuf,
    project: String,
    total: i64,
    commits: Vec<Commit>,
    shares: Shares,
    notes: Vec<String>,
}

fn find(project: Option<&str>) -> Result<Found, String> {
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    let root = git(&here, &["rev-parse", "--show-toplevel"])
        .map(|r| PathBuf::from(r.trim_end_matches(['\n', '\r'])))
        .ok_or("run this in your project's folder (it needs git)")?;
    let project = project.map_or_else(|| hooks::project_name(&root), String::from);
    let events = store::load_filed()?;
    let whys: Vec<Why> = ember_core::explain(&events, Rules::default())
        .into_iter()
        .filter(|w| w.project == project)
        .collect();
    let total: i64 = whys.iter().map(|w| w.earned).sum();
    if total == 0 {
        return Err(format!(
            "no time for `{project}` in your log yet. `ember report` lists your projects; pick one with --project NAME"
        ));
    }
    let since = whys[0].ts - COMMITTING;
    let mut commits = log(&root, since).ok_or("git has no commits here yet")?;
    let is_commit = |e: &Event| e.kind == EventKind::Commit || e.tool == "git";
    let mut logged: Vec<i64> = events
        .iter()
        .map(|e| &**e)
        .filter(|e| is_commit(e) && e.project == project)
        .map(|e| e.ts)
        .collect();
    logged.sort_unstable();
    let me: Vec<String> = ["user.email", "user.name"]
        .iter()
        .filter_map(|k| git(&root, &["config", k]))
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty())
        .collect();
    let others = only_yours(&mut commits, &me, &logged);
    commits.retain(|c| !c.files.is_empty());
    let shares = share(&whys, &commits, &claude_touches(&root, since));

    let mut notes = Vec::new();
    let worked_on = shares.of.iter().filter(|s| !s.is_empty()).count() as i64;
    if shares.seen * 2 < total && total > ROUGH * worked_on.max(1) {
        notes.push("There are few commits for this much time, so this is a rough guess. Smaller commits make it better.".into());
    }
    if !others.is_empty() {
        let n = others.len();
        let people = if n == 1 { "person" } else { "people" };
        notes.push(format!("Commits by {n} other {people} are left out."));
    }
    if git(&root, &["rev-parse", "--is-shallow-repository"]).is_some_and(|s| s.trim() == "true") {
        notes.push("This copy doesn't have all of git's history, so older time may be off.".into());
    }
    Ok(Found {
        root,
        project,
        total,
        commits,
        shares,
        notes,
    })
}

fn kept_of(secs: i64, change: &Change, lines: u32, last: bool, exists: bool) -> i64 {
    if !exists || secs == 0 {
        0
    } else if change.binary {
        // There are no lines to look up, only the newest version.
        secs * i64::from(last)
    } else if change.added == 0 {
        // You took lines out, and they stayed out.
        secs
    } else {
        secs * i64::from(lines.min(change.added)) / i64::from(change.added)
    }
}

fn build(f: Found) -> Map {
    let Found {
        commits, shares, ..
    } = &f;
    let mut secs: BTreeMap<&str, i64> = BTreeMap::new();
    for (name, s) in shares.of.iter().flatten() {
        *secs.entry(name).or_default() += s;
    }
    let mut order: Vec<(&str, i64)> = secs.into_iter().collect();
    order.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    let rest = order.split_off(order.len().min(SHOWN));
    let names: Vec<String> = order.iter().map(|(n, _)| n.to_string()).collect();
    let tree = git(&f.root, &["ls-tree", "-r", "-z", "--name-only", "HEAD"]).unwrap_or_default();
    let tree: HashSet<&str> = tree.split('\0').collect();
    let blamed = each(&names, |n| match tree.contains(n) {
        true => surviving(&f.root, n),
        false => HashMap::new(),
    });
    let files = order.iter().zip(blamed).map(|((name, secs), lines)| {
        let exists = tree.contains(name);
        let mut parts = Vec::new();
        for (c, s) in commits.iter().zip(&shares.of).rev() {
            let Some(change) = c.files.iter().find(|x| x.now == *name) else {
                continue;
            };
            let secs = s.get(*name).copied().unwrap_or(0);
            let still = lines.get(&c.sha).copied().unwrap_or(0);
            let last = parts.is_empty();
            parts.push(Part {
                at: c.at,
                subject: c.subject.clone(),
                secs,
                kept: kept_of(secs, change, still, last, exists),
            });
        }
        parts.retain(|p| p.secs > 0);
        File {
            name: name.to_string(),
            secs: *secs,
            kept: parts.iter().map(|p| p.kept).sum(),
            exists,
            parts,
        }
    });
    Map {
        files: files.collect(),
        more: (rest.len(), rest.iter().map(|r| r.1).sum()),
        project: f.project.clone(),
        total: f.total,
        loose: shares.loose,
        notes: f.notes.clone(),
    }
}

/// Names and code can hold characters that move the cursor or change colours.
fn printable(s: &str) -> String {
    s.chars()
        .filter(|c| *c == '\t' || !c.is_control())
        .collect()
}

/// The end of a long path says more than its start.
fn tail(s: &str, n: usize) -> String {
    let len = s.chars().count();
    if len <= n {
        return s.to_string();
    }
    std::iter::once('…')
        .chain(s.chars().skip(len - n + 1))
        .collect()
}

pub(crate) const GUESS: &str =
    "A guess from your commits and the files Claude Code changed. It doesn't change your hours.";

fn render(m: &Map) -> String {
    let share = |s: i64| format!("{}%", (s * 100 + m.total / 2) / m.total.max(1));
    let mut out = format!(
        "{}: {} of your time\n\n{:<40} {:>8} {:>6}   still there\n",
        printable(&m.project),
        cli::duration(m.total),
        "file",
        "time",
        "share"
    );
    let mut row = |name: &str, secs: i64, kept: &str| {
        out.push_str(
            format!(
                "{:<40} {:>8} {:>6}   {kept}",
                tail(&printable(name), 40),
                cli::duration(secs),
                share(secs)
            )
            .trim_end(),
        );
        out.push('\n');
    };
    const ROWS: usize = 20;
    for f in m.files.iter().take(ROWS) {
        let kept = match f.exists {
            true => format!("{}%", f.kept * 100 / f.secs.max(1)),
            false => "deleted".into(),
        };
        row(&f.name, f.secs, &kept);
    }
    let cut = &m.files[m.files.len().min(ROWS)..];
    let n = cut.len() + m.more.0;
    if n > 0 {
        let secs = cut.iter().map(|f| f.secs).sum::<i64>() + m.more.1;
        let s = if n == 1 { "" } else { "s" };
        row(&format!("{n} more file{s}"), secs, "");
    }
    if m.loose > 0 {
        row("not in a commit", m.loose, "");
    }
    let (secs, kept) = m.kept();
    if secs > 0 {
        let (kept, gone) = (cli::duration(kept), cli::duration(secs - kept));
        out.push_str(&format!(
            "\n{}{kept} went into lines that are still there, {gone} into lines you changed again or deleted.\n",
            m.looked_up()
        ));
    }
    for n in &m.notes {
        out.push_str(&format!("{n}\n"));
    }
    out.push_str(&format!("{GUESS}\n"));
    out
}

/// One file, line by line, with the time and commit of each stretch.
fn render_file(f: &Found, name: &str) -> Result<String, String> {
    let here = git(
        &f.root,
        &["blame", "-w", "--line-porcelain", "HEAD", "--", name],
    )
    .ok_or(format!("git has no committed version of `{name}`"))?;
    let of: HashMap<&str, (usize, &Commit)> = f
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.sha.as_str(), (i, c)))
        .collect();
    let secs: i64 = f.shares.of.iter().filter_map(|s| s.get(name)).sum();
    let mut out = format!(
        "{}: {} of your time\n\n",
        printable(name),
        cli::duration(secs)
    );
    let (mut sha, mut last, mut n) = (String::new(), String::new(), 0);
    for line in here.lines() {
        if let Some(code) = line.strip_prefix('\t') {
            n += 1;
            let mut mark = String::new();
            if sha != last {
                if let Some((i, c)) = of.get(sha.as_str()) {
                    let secs = f.shares.of[*i].get(name).copied().unwrap_or(0);
                    let subject = explain::trim(&printable(&c.subject), 30);
                    mark = format!("{:>7}  {subject}", cli::duration(secs));
                }
            }
            last.clone_from(&sha);
            out.push_str(&format!("{mark:<39} {n:>5}  {}\n", printable(code)));
        } else if let Some(s) = line.split(' ').next().filter(|s| is_sha(s)) {
            sha = s.to_string();
        }
    }
    out.push_str(&format!(
        "\nThe time is for the whole commit in this file, once for each stretch of its lines.\n{GUESS}\n"
    ));
    Ok(out)
}

/// `ember map [FILE] [--project NAME] [--web] [--out FILE]`.
pub fn run(
    file: Option<&str>,
    project: Option<&str>,
    web: bool,
    to: Option<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    if file.is_some() && web {
        return Err("--web shows all files, so leave out the file".into());
    }
    if to.is_some() && !web {
        return Err("--out goes with --web".into());
    }
    let found = find(project)?;
    if let Some(file) = file {
        // What git calls it, from the top of the repository.
        let here = std::env::current_dir().map_err(|e| e.to_string())?;
        let name = git(&here, &["ls-files", "-z", "--full-name", "--", file]).unwrap_or_default();
        let name = match name
            .split('\0')
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()[..]
        {
            [one] => one.to_string(),
            _ => return Err(format!("`{file}` isn't one file that git knows")),
        };
        print!("{}", render_file(&found, &name)?);
        return Ok(None);
    }
    let map = build(found);
    if !web {
        print!("{}", render(&map));
        return Ok(None);
    }
    let offset = i64::from(tz::utc_offset_minutes()) * 60;
    let day = |ts: i64| utc_date(ts + offset);
    let path = match to {
        Some(p) => p,
        None => store::ensure_dir()?.join("map.html"),
    };
    store::write_private(&path, &timemap_page::render(&map, &day))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ember_core::Reason;

    fn why(ts: i64, earned: i64, action: &'static str) -> Why {
        Why {
            ts,
            project: "game".into(),
            tool: "claude-code".into(),
            action,
            earned,
            uncapped: earned,
            reason: Reason::Working,
            inferred: false,
        }
    }

    fn commit(at: i64, files: &[(&str, u32)]) -> Commit {
        let change = |(name, added): &(&str, u32)| Change {
            name: name.to_string(),
            now: name.to_string(),
            added: *added,
            ..Default::default()
        };
        Commit {
            at,
            placed: at,
            files: files.iter().map(change).collect(),
            ..Default::default()
        }
    }

    fn touch(ts: i64, file: &str) -> Touch {
        Touch {
            ts,
            file: file.into(),
        }
    }

    fn per_file(s: &Shares) -> BTreeMap<&str, i64> {
        let mut out = BTreeMap::new();
        for (f, secs) in s.of.iter().flatten() {
            *out.entry(f.as_str()).or_default() += secs;
        }
        out
    }

    #[test]
    fn a_split_keeps_every_second() {
        assert_eq!(split(10, &[1, 1, 1]), [3, 3, 4]);
        assert_eq!(split(7, &[0, 300, 0]), [0, 7, 0]);
        assert_eq!(split(1, &[1, 1]).iter().sum::<i64>(), 1);
    }

    #[test]
    fn a_prompt_goes_to_what_changed_before_and_after_it() {
        let commits = [commit(5_000, &[("a", 1), ("b", 400), ("c", 400)])];
        let whys = [why(1_000, 60, "prompt"), why(1_200, 60, "prompt")];
        let touches = [touch(1_010, "a"), touch(1_020, "a"), touch(1_210, "b")];
        let got = share(&whys, &commits, &touches);
        // The first is all about `a`. The second was written after reading `a`, for `b`.
        assert_eq!(per_file(&got), [("a", 90), ("b", 30)].into());
        assert_eq!((got.loose, got.seen), (0, 120));
    }

    #[test]
    fn a_question_is_about_the_nearest_change() {
        let commits = [commit(5_000, &[("a", 1), ("b", 400)])];
        let whys = [
            why(1_000, 0, "prompt"),
            why(1_100, 60, "prompt"),
            why(1_200, 0, "prompt"),
            why(1_300, 60, "prompt"),
        ];
        let got = share(&whys[..], &commits, &[touch(1_010, "a")]);
        assert_eq!(per_file(&got), [("a", 120)].into());
    }

    #[test]
    fn work_by_hand_goes_to_the_lines_claude_did_not_write() {
        let commits = [commit(9_000, &[("a", 90), ("b", 10), ("c", 30)])];
        let whys = [why(1_020, 20, "edit"), why(4_000, 100, "edit")];
        let got = share(&whys, &commits, &[touch(1_010, "a")]);
        // One right after Claude's change in `a`, one long after.
        assert_eq!(per_file(&got), [("a", 20), ("b", 25), ("c", 75)].into());
        // Nothing else in the commit: then it is what Claude changed.
        let commits = [commit(9_000, &[("a", 90)])];
        let got = share(&whys, &commits, &[touch(1_010, "a")]);
        assert_eq!(per_file(&got), [("a", 120)].into());
    }

    #[test]
    fn each_file_goes_to_the_commit_that_holds_it() {
        let commits = [commit(2_000, &[("a", 1)]), commit(3_000, &[("b", 1)])];
        let whys = [why(1_000, 60, "prompt")];
        let touches = [touch(1_001, "a"), touch(1_002, "b"), touch(1_003, "gone")];
        let got = share(&whys, &commits, &touches);
        assert_eq!(got.of[0], [("a".to_string(), 20)].into());
        assert_eq!(got.of[1], [("b".to_string(), 20)].into());
        assert_eq!(got.loose, 20);
    }

    #[test]
    fn time_up_to_a_commit_is_in_it_and_time_after_the_last_is_loose() {
        let commits = [commit(1_000, &[("a", 1)])];
        let whys = [
            why(1_002, 50, "commit"),
            why(1_100, 30, "edit"),
            why(1_200, 40, "prompt"),
        ];
        let got = share(&whys, &commits, &[]);
        assert_eq!(per_file(&got), [("a", 50)].into());
        assert_eq!((got.loose, got.seen), (70, 0));
    }

    #[test]
    fn an_amended_commit_takes_the_time_since() {
        let mut c = commit(1_000, &[("a", 1)]);
        c.placed = 2_000;
        let whys = [why(1_500, 30, "edit"), why(1_600, 40, "prompt")];
        let got = share(&whys, &[c], &[touch(1_610, "a")]);
        assert_eq!(per_file(&got), [("a", 70)].into());
    }

    #[test]
    fn reads_renames_pictures_and_odd_names() {
        let log = "\x012\x0220\x0220\x02Me@x\x02Me\x02Move it\0\n3\t1\t\0src/old.rs\0src/new.rs\0-\t-\tcat.png\0\
                   9\t0\tCargo.lock\0\
                   \x011\x0210\x0210\x02me@x\x02Me\x02Start\0\n5\t0\tsrc/old.rs\0\x31\t0\ta\tb \"c\".rs\0";
        let got = read_log(log);
        assert_eq!(got.len(), 2);
        let names = |c: &Commit| -> Vec<(String, u32, bool)> {
            let f = c.files.iter();
            f.map(|f| (f.now.clone(), f.added, f.binary)).collect()
        };
        assert_eq!(
            names(&got[0]),
            [
                ("src/new.rs".to_string(), 5, false),
                ("a\tb \"c\".rs".to_string(), 1, false)
            ]
        );
        assert_eq!(
            names(&got[1]),
            [
                ("src/new.rs".to_string(), 3, false),
                ("cat.png".to_string(), 0, true)
            ]
        );
        assert_eq!(got[1].files[0].old.as_deref(), Some("src/old.rs"));
        assert_eq!(got[1].who.0, "me@x");
    }

    #[test]
    fn leaves_out_other_people() {
        let by = |who: &str, at: i64| Commit {
            who: (format!("{who}@x"), who.into()),
            ..commit(at, &[("a", 1)])
        };
        let all = || vec![by("me", 10), by("sam", 20), by("claude", 30), by("me", 40)];
        let mut c = all();
        // Claude committed on this computer, so Ember's hook saw it.
        let others = only_yours(&mut c, &["me@x".into()], &[32]);
        assert_eq!(others, ["sam".to_string()].into());
        assert_eq!(c.len(), 3);
        // Nothing says who you are: then nobody is left out.
        let mut c = all();
        assert!(only_yours(&mut c, &[], &[]).is_empty());
        assert_eq!(c.len(), 4);
    }

    #[test]
    fn finds_claudes_changes_in_the_repository_only() {
        let root = Path::new("/home/me/game");
        let mut places = Places::new(root);
        let mut out = BTreeSet::new();
        let line = |tool: &str, key: &str, path: &str| {
            format!(
                r#"{{"type":"assistant","timestamp":"1970-01-01T00:01:40.500Z","message":{{"content":[{{"type":"tool_use","name":"{tool}","input":{{"{key}":"{path}","new_string":"x"}}}}]}}}}"#
            )
        };
        for l in [
            line("Edit", "file_path", "/home/me/game/src/a.rs"),
            line("Edit", "file_path", "/home/me/game/src/a.rs"),
            line(
                "Write",
                "file_path",
                "/home/me/game/.claude/worktrees/x/b.rs",
            ),
            line("NotebookEdit", "notebook_path", "/home/me/game/n.ipynb"),
            line("Read", "file_path", "/home/me/game/read.rs"),
            line("Edit", "file_path", "/home/me/gamer/c.rs"),
            line("Edit", "file_path", "/etc/hosts"),
            "{\"tool_use\" _path\" broken".into(),
        ] {
            read_touches(&l, &mut places, &mut out);
        }
        let got: Vec<(i64, &str)> = out.iter().map(|t| (t.ts, t.file.as_str())).collect();
        assert_eq!(got, [(100, "b.rs"), (100, "n.ipynb"), (100, "src/a.rs")]);
    }

    #[test]
    fn what_is_left_of_a_commit() {
        let lines = commit(0, &[("a", 10)]).files[0].clone();
        assert_eq!(kept_of(100, &lines, 4, false, true), 40);
        assert_eq!(kept_of(100, &lines, 12, false, true), 100);
        assert_eq!(kept_of(100, &lines, 4, false, false), 0);
        let only_removed = Change {
            added: 0,
            removed: 5,
            ..lines.clone()
        };
        assert_eq!(kept_of(100, &only_removed, 0, false, true), 100);
        let picture = Change {
            binary: true,
            ..lines
        };
        assert_eq!(kept_of(100, &picture, 0, true, true), 100);
        assert_eq!(kept_of(100, &picture, 0, false, true), 0);
    }

    #[test]
    fn leaves_out_files_programs_write() {
        for f in [
            "Cargo.lock",
            "web/node_modules/x/a.js",
            "app.min.js",
            "go.sum",
        ] {
            assert!(is_generated(f), "{f}");
        }
        for f in ["src/lock.rs", "builder/a.rs", "art/cat.svg", "build.rs"] {
            assert!(!is_generated(f), "{f}");
        }
    }

    /// A small generator, so that the model is the same on every computer.
    struct Dice(u64);

    impl Dice {
        fn to(&mut self, n: i64) -> i64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) % n as u64) as i64
        }

        fn chance(&mut self, percent: i64) -> bool {
            self.to(100) < percent
        }
    }

    /// Made-up projects where the time on each file is known: tasks on one or two
    /// of 12 files, with some work by hand, changes to files the task wasn't about,
    /// and questions that change nothing. Returns the share of the time that ends
    /// up on the wrong file, with what Claude changed and by lines alone.
    fn wrong(seed: u64, tasks_a_commit: i64, by_hand: i64) -> (f64, f64) {
        let mut d = Dice(seed);
        let (mut now, mut whys, mut touches) = (0, Vec::new(), Vec::new());
        let (mut commits, mut changed) = (Vec::new(), BTreeMap::<i64, u32>::new());
        let mut truth = BTreeMap::<String, f64>::new();
        for task in 0..36 {
            if task % 6 == 0 {
                now += 50_000; // the next day
            }
            let main = d.to(12).min(d.to(12));
            let other = (!d.chance(60)).then(|| d.to(12));
            let hand = d.chance(by_hand);
            let mut act = |now: i64, secs: i64, action: &'static str| {
                whys.push(why(now, secs, action));
                let part = if other.is_some() { 0.7 } else { 1.0 };
                *truth.entry(main.to_string()).or_default() += secs as f64 * part;
                *truth.entry(other.unwrap_or(main).to_string()).or_default() +=
                    secs as f64 * (1.0 - part);
            };
            for _ in 0..1 + d.to(3) * d.to(4) {
                if hand {
                    for _ in 0..4 {
                        let secs = 20 + d.to(90);
                        now += secs;
                        act(now, secs, "edit");
                    }
                    continue;
                }
                let secs = 15 + d.to(100);
                now += secs;
                act(now, secs, "prompt");
                let busy = 20 + d.to(50) * d.to(5);
                if d.chance(75) {
                    for _ in 0..1 + d.to(4) {
                        let file = match d.to(100) {
                            0..15 => {
                                let stray = d.to(12);
                                *changed.entry(stray).or_default() += 1 + d.to(15) as u32;
                                stray
                            }
                            15..40 => other.unwrap_or(main),
                            _ => main,
                        };
                        touches.push(touch(now + 1 + d.to(busy), &file.to_string()));
                    }
                }
                now += busy;
                if d.chance(40) {
                    let secs = 20 + d.to(90);
                    now += secs;
                    act(now, secs, "edit");
                }
            }
            // How many lines says little about how long it took.
            for f in std::iter::once(main).chain(other) {
                *changed.entry(f).or_default() += 1 + (d.to(8) * d.to(8) * d.to(4)) as u32;
            }
            now += 20;
            if (task + 1) % tasks_a_commit == 0 || task == 35 {
                let files: Vec<(String, u32)> = std::mem::take(&mut changed)
                    .into_iter()
                    .map(|(f, n)| (f.to_string(), n))
                    .collect();
                let files: Vec<(&str, u32)> = files.iter().map(|(f, n)| (f.as_str(), *n)).collect();
                commits.push(commit(now, &files));
            }
        }
        touches.sort();
        let total: i64 = whys.iter().map(|w| w.earned).sum();
        let off = |touches: &[Touch]| {
            let got = share(&whys, &commits, touches);
            let files = per_file(&got);
            assert_eq!(
                files.values().sum::<i64>() + got.loose,
                total,
                "time was made or lost"
            );
            let names: BTreeSet<&str> = files
                .keys()
                .copied()
                .chain(truth.keys().map(String::as_str))
                .collect();
            let apart = names.iter().map(|n| {
                (files.get(n).copied().unwrap_or(0) as f64 - truth.get(*n).copied().unwrap_or(0.0))
                    .abs()
            });
            apart.sum::<f64>() / 2.0 / total as f64
        };
        (off(&touches), off(&[]))
    }

    #[test]
    fn model() {
        let mean = |a_commit: i64, by_hand: i64| {
            let all: Vec<_> = (0..40)
                .map(|s| wrong(s * 7_919 + 1, a_commit, by_hand))
                .collect();
            let of = |f: fn(&(f64, f64)) -> f64| all.iter().map(f).sum::<f64>() / all.len() as f64;
            let got = (of(|w| w.0), of(|w| w.1));
            println!(
                "{a_commit} tasks a commit, {by_hand}% by hand: {:.0}% wrong, by lines {:.0}%",
                got.0 * 100.0,
                got.1 * 100.0
            );
            got
        };
        // With Claude, one commit a day is about as good as one for each task.
        for a_commit in [1, 3, 6] {
            let (with, lines) = mean(a_commit, 0);
            assert!(with < 0.13 && with < lines, "{with} {lines}");
        }
        // By hand there is only the commit to go by. It must not get worse.
        for a_commit in [1, 3, 6] {
            for by_hand in [30, 100] {
                let (with, lines) = mean(a_commit, by_hand);
                assert!(with <= lines + 0.001, "{with} {lines}");
            }
        }
    }
}
