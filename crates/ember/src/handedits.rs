// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember auto on hand-edits`: notice the code you write yourself between
//! prompts, and with no AI around. On once you were told (`activity::tell`), off
//! with `ember auto off hand-edits`.
//!
//! The credit rules have always counted hand edits, but an AI tool's hooks say
//! nothing about them. With this on, a hook starts a small background process
//! (`ember hand-watch`) that looks at the repository every 20 to 50 seconds
//! and logs a `human_edit` when code changed while no AI was working there.
//! It ends by itself once no AI tool was used for [`AI_WINDOW`], unless hand coding
//! counts with no AI around. Then it looks at the repositories you used lately, but
//! only while you are using a coding app, and takes only changes saved then.
//!
//! When it can't tell who made a change, nobody gets credit for it:
//!
//! - Anything that changed while an agent was running in the repository, or
//!   right around one of its events, is the agent's.
//! - Anything that changed along with HEAD or the stash (commit, pull, checkout)
//!   is git's.
//! - More than [`MAX_LINES`] lines or [`MAX_FILES`] files at once is not typing.
//!
//! Whitespace, blank lines, moved lines, deletions of whole files, and a file
//! going back to contents it had before don't count either.
//!
//! Files are read only to hash their lines, in memory. An event carries the
//! same counts as any other edit: lines added, lines removed, bytes.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, UNIX_EPOCH};

use ember_core::{DiffStat, Event, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{control, hooks, store, sync, wsl, wsl_link};

/// The tool name on the events logged here.
pub const TOOL: &str = "hand-edits";
/// The background process's lock, in the data folder.
const LOCK: &str = "hand-watch";
pub(crate) const NOT_IN_WSL: &str = "code you change by hand can't be watched in WSL: a program that keeps running there keeps WSL awake. With `ember wsl add` in Windows, your time at the keyboard still counts while you use AI tools here.";

/// Hand edits count this long after an AI tool was last used in the repository,
/// whatever you are looking at. A session that never reported its stop also stops
/// counting as running after this.
const AI_WINDOW: i64 = 30 * 60;
/// With no AI around, a repository is looked at this long after its last use.
const REMEMBER: i64 = 30 * 86_400;
/// With no AI around, a change is yours only if you used a coding app this shortly
/// before it was saved, or since.
const AT_WORK: i64 = 60;
/// Nobody in a coding app for this long: stop looking, and start afresh after.
const LEFT_WORK: i64 = 2 * 60;
/// And for this long: end. Using one starts it again.
const GONE: i64 = 10 * 60;
/// A change this close to an agent's event may still be the agent's.
const SETTLE: i64 = 10;
/// Most changed lines and files one look accepts as typing.
const MAX_LINES: u64 = 200;
const MAX_FILES: u32 = 10;

const MAX_REPOS: usize = 5;
/// What is read of one repository. Files past these limits are never credited.
const MAX_REPO_FILES: usize = 5_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_REPO_BYTES: u64 = 32 * 1024 * 1024;
/// How much of the log's end is searched for agents that have no hooks.
const LOG_TAIL_BYTES: u64 = 512 * 1024;

/// Files programs write on their own while you build or run something.
const NOISY: &[&str] = &[
    ".lock",
    ".log",
    ".tmp",
    ".swp",
    "package-lock.json",
    "pnpm-lock.yaml",
    "go.sum",
];

// ---- what hooks write down ----

/// One repository an AI tool was used in, saved by hooks for the watcher.
/// Stays on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Repo {
    root: PathBuf,
    project: String,
    /// The last hook event from any AI tool here.
    #[serde(default)]
    last_ai: i64,
    /// Your last commit or saved change here, or when you turned hand coding on here.
    #[serde(default)]
    last_you: i64,
    /// Agent sessions that are working (hashed ids), with their last event.
    running: BTreeMap<String, i64>,
}

impl Repo {
    fn note(&mut self, session: String, kind: &EventKind, now: i64) {
        self.last_ai = now;
        self.running.retain(|_, t| now - *t < AI_WINDOW);
        if matches!(kind, EventKind::AgentStop) {
            self.running.remove(&session);
        } else {
            self.running.insert(session, now);
        }
    }

    fn last_used(&self) -> i64 {
        self.last_ai.max(self.last_you)
    }

    /// Whether an agent may have changed files here since `since`.
    fn busy(&self, since: i64, now: i64) -> bool {
        self.last_ai >= since - SETTLE || self.running.values().any(|t| now - *t < AI_WINDOW)
    }
}

fn repos_dir(dir: &Path) -> PathBuf {
    dir.join("hand-edits")
}

pub(crate) fn short_hash(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0]);
    }
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The folder a hook payload is about. Every tool names it differently.
fn payload_folder(v: &Value) -> Option<PathBuf> {
    let first = |k: &str| v.get(k).and_then(|a| a.get(0)).and_then(Value::as_str);
    v.get("project_path")
        .and_then(Value::as_str)
        .or_else(|| v.get("cwd").and_then(Value::as_str))
        .or_else(|| v.pointer("/tool_info/cwd").and_then(Value::as_str))
        .or_else(|| first("workspace_roots"))
        .or_else(|| first("workspacePaths"))
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
}

/// Which session a payload belongs to, so one agent stopping doesn't hide
/// another that is still working. Tools that don't say share one per tool.
fn payload_session(v: &Value, tool: &str) -> String {
    // Junie's stop doesn't say which session it ends.
    let keys: &[&str] = match tool {
        "junie" => &[],
        _ => &[
            "session_id",
            "sessionId",
            "conversation_id",
            "conversationId",
            "trajectory_id",
        ],
    };
    let id = keys
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .unwrap_or("");
    short_hash(&[tool, id])
}

fn repo_root(folder: &Path) -> Option<PathBuf> {
    let folder = folder.canonicalize().ok()?;
    folder
        .ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Start looking, unless it already does.
pub(crate) fn start(dir: &Path) -> Option<std::process::Child> {
    crate::activity::start_in_background(dir, LOCK)
}

fn repo_file(dir: &Path, root: &Path) -> PathBuf {
    repos_dir(dir).join(format!("{}.json", short_hash(&[&root.to_string_lossy()])))
}

/// You did something in the repository `folder` is in, so its changes are looked for
/// with no AI around as well. Returns its project. Does nothing unless that is on.
pub(crate) fn remember(dir: &Path, folder: &Path) -> Option<String> {
    if !wsl::may_read(folder) {
        return None;
    }
    let c = control::load(dir).ok()?;
    let root = repo_root(folder)?;
    let project = hooks::project_name(&root);
    let nothing = probe(&project, store::now(), DiffStat::default());
    if !crate::activity::counts_alone(&c) || c.blocks(&nothing, Some(&root)) {
        return None;
    }
    write_note(dir, root, |r| r.last_you = store::now())?;
    Some(project)
}

/// Change what is noted about a repository. Not one the watcher must leave alone:
/// looking inside WSL would start the distro or keep it awake.
fn write_note(dir: &Path, root: PathBuf, change: impl FnOnce(&mut Repo)) -> Option<()> {
    if wsl_link::inside() || !wsl::may_read(&root) {
        return None;
    }
    let file = repo_file(dir, &root);
    store::locked("hand-edits", || {
        store::create_private_dir(&repos_dir(dir)).map_err(|e| e.to_string())?;
        let mut repo = read_repo(&file).unwrap_or_default();
        repo.project = hooks::project_name(&root);
        repo.root = root;
        change(&mut repo);
        store::write_private(&file, &serde_json::to_string(&repo).expect("json"))
    })
    .ok()
}

fn probe(project: &str, ts: i64, diff: DiffStat) -> Event {
    Event {
        ts,
        project: project.into(),
        tool: TOOL.into(),
        kind: EventKind::HumanEdit,
        diff: Some(diff),
        session: None,
    }
}

/// Called by every AI tool hook. Does nothing unless hand edits are on.
/// Problems are ignored: a hook must never fail over this.
pub fn after_hook(input: &str, event: &Event) {
    if wsl_link::inside() {
        return; // see NOT_IN_WSL
    }
    let Ok(dir) = store::data_dir() else { return };
    if !control::load(&dir).is_ok_and(|c| c.hand_edits_on() && !c.paused) {
        return;
    }
    if note(&dir, input, event).is_some() {
        start(&dir);
    }
}

fn note(dir: &Path, input: &str, event: &Event) -> Option<()> {
    let v = crate::logread::parse_json(input).ok()?;
    // The event's project was worked out by the tool's own reader. When the
    // payload's folder is another one (Junie's stop and tool events name none),
    // the repository is the one noted under that project name.
    let root = payload_folder(&v)
        .and_then(|f| repo_root(&f))
        .filter(|r| hooks::project_name(r) == event.project)
        .or_else(|| {
            active_repos(dir, event.ts)
                .into_iter()
                .find(|r| r.project == event.project)
                .map(|r| r.root)
        })?;
    // Where it is stays noted for weeks, so not for a folder you excluded.
    if control::load(dir).ok()?.blocks(event, Some(&root)) {
        return None;
    }
    write_note(dir, root, |r| {
        r.note(payload_session(&v, &event.tool), &event.kind, event.ts)
    })
}

fn read_repo(file: &Path) -> Option<Repo> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

/// Repositories an AI tool was used in lately, most recent first.
fn active_repos(dir: &Path, now: i64) -> Vec<Repo> {
    let mut repos = known_repos(dir, now);
    repos.retain(|r| now - r.last_ai < AI_WINDOW);
    repos.sort_by_key(|r| -r.last_ai);
    repos.truncate(MAX_REPOS);
    repos
}

/// Folders that programs are installed in, anywhere in the path or where it starts.
/// Nobody's own project runs from there, also not when someone made the folder a git
/// repository. A name that a project could have needs the folder it is in as well.
const INSTALLED_IN: &[&str] = &[
    "steamapps",
    "epic games",
    "gog games",
    "games/heroic",
    "xboxgames",
    "riot games",
    "ubisoft game launcher",
    ".minecraft",
    "program files",
    "program files (x86)",
    "windowsapps",
    "drive_c",
    ".local/share/flatpak",
    ".var/app",
];
const INSTALLED_UNDER: &[&str] = &[
    "/usr",
    "/opt",
    "/snap",
    "/var/lib/flatpak",
    "/Applications",
    "/System",
];

fn is_installed(program: &Path) -> bool {
    let folders: Vec<String> = program
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    // A Mac also has one for each person.
    let personal =
        program.starts_with("/Users") && folders.get(3).is_some_and(|f| f == "applications");
    let path = format!("/{}/", folders.join("/"));
    personal
        || INSTALLED_UNDER.iter().any(|d| program.starts_with(d))
        || INSTALLED_IN
            .iter()
            .any(|d| path.contains(&format!("/{d}/")))
}

/// The project whose folder one of these files is in, among those an AI tool was
/// used in lately.
pub(crate) fn project_of_program(dir: &Path, program: &[PathBuf], now: i64) -> Option<String> {
    // Not a repository that is your whole home folder (dotfiles kept in git): every
    // game installed there would count.
    let home = crate::setup::home()
        .ok()
        .and_then(|h| h.canonicalize().ok());
    let whole = |r: &Repo| home.as_ref().is_some_and(|h| h.starts_with(&r.root));
    let c = control::load(dir).ok()?;
    // Excluding a folder above the repository has to stop it too.
    let blocked = |r: &Repo| {
        let nothing = probe(&r.project, now, DiffStat::default());
        c.blocks(&nothing, Some(&r.root))
    };
    let inside = |r: &Repo, p: &PathBuf| p.starts_with(&r.root) && !is_installed(p);
    let holds = |r: &Repo| !whole(r) && program.iter().any(|p| inside(r, p)) && !blocked(r);
    let repos = active_repos(dir, now);
    repos.into_iter().find(holds).map(|r| r.project)
}

/// Every repository noted, most recently used first. Notes that are no longer
/// needed are deleted.
fn known_repos(dir: &Path, now: i64) -> Vec<Repo> {
    let alone = control::load(dir).is_ok_and(|c| crate::activity::counts_alone(&c));
    let keep = if alone { REMEMBER } else { AI_WINDOW };
    let mut repos = Vec::new();
    let Ok(files) = std::fs::read_dir(repos_dir(dir)) else {
        return repos;
    };
    for file in files.flatten().map(|f| f.path()) {
        match read_repo(&file) {
            Some(r) if now - r.last_used() < keep => repos.push(r),
            Some(_) => {
                let _ = std::fs::remove_file(&file);
            }
            // Half-written by a hook right now: the next look reads it.
            None => {}
        }
    }
    repos.sort_by_key(|r| -r.last_used());
    repos
}

// ---- the background process ----

/// `ember hand-watch`: started by hooks and the activity watcher, not by people.
/// Runs until no AI tool or coding app was used for a while or hand edits are
/// turned off. A second one gives up.
pub fn watch() -> Result<(), String> {
    if wsl_link::inside() {
        return Err(NOT_IN_WSL.into());
    }
    let dir = store::ensure_dir()?;
    let program = crate::update::Program::running();
    store::locked(LOCK, || {
        let mut trees: HashMap<PathBuf, Tree> = HashMap::new();
        // A damaged control file stops it too: when in doubt, don't record.
        while let Some(c) = control::load(&dir)
            .ok()
            .filter(|c| c.hand_edits_on() && !c.paused && !program.replaced())
        {
            // Agents without hooks are only known from their logs. Only this
            // computer's: looking must never open an SSH connection.
            crate::cli::import_local();
            let now = store::now();
            let at_work = crate::activity::at_work(&dir)
                .filter(|t| crate::activity::counts_alone(&c) && now - t < GONE);
            let around_ai = active_repos(&dir, now);
            if around_ai.is_empty() && at_work.is_none() {
                break;
            }
            // Leaving out the others drops what is known of them, so nothing that
            // changes while you are gone is taken for yours when you are back.
            let mut alone = match at_work {
                Some(t) if now - t < LEFT_WORK => known_repos(&dir, now),
                _ => Vec::new(),
            };
            alone.retain(|r| !around_ai.iter().any(|a| a.root == r.root));
            alone.truncate(MAX_REPOS);
            let seen = around_ai.iter().map(|r| (r, None));
            let seen: Vec<_> = seen.chain(alone.iter().map(|r| (r, at_work))).collect();
            trees.retain(|root, _| seen.iter().any(|(r, _)| r.root == *root));
            for (repo, at_work) in seen {
                if let Err(e) = look(&dir, repo, at_work, &mut trees) {
                    eprintln!("ember: {e}");
                }
            }
            std::thread::sleep(pause_between_looks());
        }
        Ok(())
    })
}

/// 20 to 50 seconds, different each time. With autosave on, an edit's time is
/// close to the time of the look that found it, and evenly spaced looks would
/// make a person typing look like a script.
fn pause_between_looks() -> Duration {
    let mut h = DefaultHasher::new();
    std::time::SystemTime::now().hash(&mut h);
    std::process::id().hash(&mut h);
    Duration::from_millis(20_000 + h.finish() % 30_000)
}

/// Look at one repository and log an edit if its owner made one. With no AI around,
/// `at_work` is when a coding app was last used.
fn look(
    dir: &Path,
    repo: &Repo,
    at_work: Option<i64>,
    trees: &mut HashMap<PathBuf, Tree>,
) -> Result<(), String> {
    let probe = |ts, diff| probe(&repo.project, ts, diff);
    let blocked = |e: &Event| -> Result<bool, String> {
        let c = control::load(dir)?;
        Ok(!c.hand_edits_on() || c.blocks(e, Some(&repo.root)))
    };
    if blocked(&probe(0, DiffStat::default()))? {
        trees.remove(&repo.root);
        return Ok(());
    }
    let Some(old) = trees.get_mut(&repo.root) else {
        // The first look only learns how things are.
        if let Some(tree) = Tree::read(&repo.root, store::now()) {
            trees.insert(repo.root.clone(), tree);
        }
        return Ok(());
    };
    let since = old.at;
    let Some(edit) = old.update(&repo.root, store::now()) else {
        return Ok(());
    };
    if at_work.is_some_and(|at| edit.ts - at > AT_WORK) {
        return Ok(());
    }
    // Asked after reading the files, so an agent that started meanwhile is seen.
    let file = repo_file(dir, &repo.root);
    let now = store::now();
    let log = store::recent(LOG_TAIL_BYTES)?;
    if read_repo(&file).is_none_or(|r| r.busy(since, now))
        || agent_in_log(&log, &repo.project, since, now)
    {
        return Ok(());
    }
    // The log runs forward in time. Another project may have logged something
    // since this file was saved.
    let last = log.last().map_or(edit.ts, |e| e.ts);
    let event = probe(edit.ts.max(last), edit.diff);
    if event.ts > now || blocked(&event)? {
        return Ok(());
    }
    // "Imported": where this process runs says nothing about the project.
    store::append_imported(vec![event])?;
    write_note(dir, repo.root.clone(), |r| r.last_you = now);
    sync::maybe_auto_sync_and_reap();
    Ok(())
}

/// Whether the log shows an agent that may have changed `project` since
/// `since`: it did something then, or its last event isn't a stop.
pub(crate) fn agent_in_log(log: &[Event], project: &str, since: i64, now: i64) -> bool {
    let mut last: HashMap<&str, &Event> = HashMap::new();
    for e in log.iter().filter(|e| e.project == project) {
        if matches!(
            e.kind,
            EventKind::Prompt(_) | EventKind::AgentTool | EventKind::AgentStop
        ) {
            if e.ts >= since - SETTLE {
                return true;
            }
            last.insert(&e.tool, e);
        }
    }
    // Hooks keep better track of their own tools' sessions (`Repo::running`).
    last.values().any(|e| {
        ember_core::event::is_imported_tool(&e.tool)
            && !matches!(e.kind, EventKind::AgentStop)
            && now - e.ts < AI_WINDOW
    })
}

// ---- what changed ----

/// One file: enough to skip it when untouched and to compare it when not.
struct File {
    len: u64,
    /// Nanoseconds since 1970.
    modified: u128,
    /// Hash and length of each line that isn't blank, trimmed, sorted.
    lines: Vec<(u64, u32)>,
}

type Files = HashMap<String, Rc<File>>;

/// How a repository's files looked at one moment.
struct Tree {
    at: i64,
    /// HEAD and the stash.
    refs: Vec<u8>,
    files: Files,
    /// Every version of every file seen so far.
    seen: HashSet<u64>,
}

#[derive(Debug, PartialEq, Eq)]
struct Edit {
    /// When the newest changed file was saved.
    ts: i64,
    diff: DiffStat,
}

/// Run git without letting the repository's own settings start a program
/// (the commands used here would only run its fsmonitor).
fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-C"])
        .arg(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn refs(root: &Path) -> Vec<u8> {
    // Neither exists in a new repository, which is fine.
    let mut all = git(root, &["rev-parse", "-q", "--verify", "HEAD"]).unwrap_or_default();
    all.extend(git(root, &["rev-parse", "-q", "--verify", "refs/stash"]).unwrap_or_default());
    all
}

fn version(path: &str, lines: &[(u64, u32)]) -> u64 {
    let mut h = DefaultHasher::new();
    (path, lines).hash(&mut h);
    h.finish()
}

fn hashed_lines(text: &str) -> Vec<(u64, u32)> {
    let mut lines: Vec<(u64, u32)> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let mut h = DefaultHasher::new();
            l.hash(&mut h);
            (h.finish(), l.len() as u32)
        })
        .collect();
    lines.sort_unstable();
    lines
}

/// Lines in `new` that `old` lacks: how many, and their bytes. Both sorted.
fn only_in(new: &[(u64, u32)], old: &[(u64, u32)]) -> (u32, u64) {
    let (mut count, mut bytes, mut i) = (0u32, 0u64, 0);
    for line in new {
        while i < old.len() && old[i] < *line {
            i += 1;
        }
        if i < old.len() && old[i] == *line {
            i += 1;
        } else {
            count = count.saturating_add(1);
            bytes += u64::from(line.1);
        }
    }
    (count, bytes)
}

/// The text files git tracks or would add. Unchanged ones are taken from
/// `old` instead of being read again. None if git can't list them.
fn read_files(root: &Path, old: &Files) -> Option<Files> {
    let listed = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut files = HashMap::new();
    let mut budget = MAX_REPO_BYTES;
    for path in listed.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        if files.len() >= MAX_REPO_FILES {
            break;
        }
        let path = String::from_utf8_lossy(path).into_owned();
        if NOISY.iter().any(|n| path.ends_with(n)) {
            continue;
        }
        let full = root.join(&path);
        // Not following links: what they point to isn't this repository's.
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES || meta.len() > budget {
            continue;
        }
        budget -= meta.len();
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let file = match old.get(&path) {
            Some(f) if f.len == meta.len() && f.modified == modified => Rc::clone(f),
            _ => {
                // Pictures and other binary files aren't code.
                let Ok(text) = std::fs::read_to_string(&full) else {
                    continue;
                };
                Rc::new(File {
                    len: meta.len(),
                    modified,
                    lines: hashed_lines(&text),
                })
            }
        };
        files.insert(path, file);
    }
    Some(files)
}

impl Tree {
    fn read(root: &Path, now: i64) -> Option<Tree> {
        let refs = refs(root);
        let files = read_files(root, &Files::new())?;
        let seen = files.iter().map(|(p, f)| version(p, &f.lines)).collect();
        Some(Tree {
            at: now,
            refs,
            files,
            seen,
        })
    }

    /// Read the repository again and say what was typed since last time, if
    /// anything looks typed. Whatever the answer, this becomes the new
    /// starting point, so a change is only ever judged once.
    fn update(&mut self, root: &Path, now: i64) -> Option<Edit> {
        let refs = refs(root);
        let files = read_files(root, &self.files)?;
        let since = std::mem::replace(&mut self.at, now);
        let moved = std::mem::replace(&mut self.refs, refs) != self.refs;
        let old = std::mem::replace(&mut self.files, files);

        let mut diff = DiffStat::default();
        let mut saved = 0;
        for (path, file) in &self.files {
            let before = old.get(path);
            if before.is_some_and(|b| Rc::ptr_eq(b, file)) {
                continue;
            }
            let new_version = self.seen.insert(version(path, &file.lines));
            // Some file systems only keep times to 2 seconds. A file saved
            // outside this stretch was moved or unpacked here, not written.
            let ts = (file.modified / 1_000_000_000) as i64;
            if !new_version || !(since - 2..=now).contains(&ts) {
                continue;
            }
            let before = before.map_or(&[][..], |b| &b.lines);
            let (added, added_bytes) = only_in(&file.lines, before);
            let (removed, removed_bytes) = only_in(before, &file.lines);
            if added + removed == 0 {
                continue;
            }
            diff.added = diff.added.saturating_add(added);
            diff.removed = diff.removed.saturating_add(removed);
            diff.bytes += added_bytes + removed_bytes;
            diff.files += 1;
            saved = saved.max(ts);
        }
        let typed =
            !moved && diff.files > 0 && diff.files <= MAX_FILES && diff.lines() <= MAX_LINES;
        // The number of files is only for the check above: other edits don't
        // carry it.
        diff.files = 0;
        typed.then_some(Edit { ts: saved, diff })
    }
}

// ---- `ember auto` and `ember status` ----

/// `ember auto on|off hand-edits`.
pub fn set(on: bool) -> Result<(), String> {
    if on && wsl_link::inside() {
        return Err(NOT_IN_WSL.into());
    }
    let dir = store::ensure_dir()?;
    control::set_hand_edits(&dir, on)?;
    crate::activity::switched(&dir);
    if on {
        println!(
            "Hand edits: on.\n\
             After you use an AI tool in a git repository, Ember looks there every 20 to 50\n\
             seconds for code you changed yourself, until {} minutes after the AI was last used\n\
             (longer with hand-coding on, see `ember auto`).\n\
             It logs only the time and how many lines and bytes changed, never file names or code.\n\
             Changes made while an AI is working are not counted as yours.\n\
             It starts with your next prompt. Turn off: ember auto off hand-edits",
            AI_WINDOW / 60
        );
    } else {
        // A running watcher sees the switch at its next look and ends.
        let _ = std::fs::remove_dir_all(repos_dir(&dir));
        println!("Hand edits: off. Coding with no AI around no longer counts either.");
    }
    Ok(())
}

/// The line `ember auto` shows.
pub fn auto_line(dir: &Path) -> String {
    let c = control::load(dir).unwrap_or_default();
    if wsl_link::inside() {
        "hand-edits  can't work in WSL\n".into()
    } else if c.hand_edits.is_none() && !c.hand_told {
        "hand-edits  not started yet: `ember report` tells you about it first\n".into()
    } else if c.hand_edits_on() {
        "hand-edits  on    logging code you change yourself between prompts\n".into()
    } else {
        "hand-edits  off   code you change yourself between prompts isn't seen. Turn on: ember auto on hand-edits\n".into()
    }
}

/// The line `ember status` shows.
pub fn status_line(dir: &Path, on: bool) -> String {
    if wsl_link::inside() {
        return "Hand edits: can't work in WSL".into();
    }
    if !on {
        return "Hand edits: off (turn on: ember auto on hand-edits)".into();
    }
    let watching: Vec<String> = active_repos(dir, store::now())
        .into_iter()
        .map(|r| r.project)
        .collect();
    if watching.is_empty() {
        "Hand edits: on (waiting for you to use an AI tool or change code)".into()
    } else {
        format!("Hand edits: on (watching {})", watching.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000;

    /// The background process would go on looking there and keep the distro awake.
    #[cfg(windows)]
    #[test]
    fn a_repository_inside_wsl_is_never_noted_on_windows() {
        let t = Temp::repo("in-wsl");
        for root in [
            r"\\wsl$\Ubuntu\home\ann\game",
            r"\\wsl.localhost\Ubuntu\home\ann\game",
            r"\\?\UNC\wsl$\Ubuntu\home\ann\game",
        ] {
            assert_eq!(remember(&t.0, Path::new(root)), None);
            assert_eq!(write_note(&t.0, root.into(), |r| r.last_you = NOW), None);
        }
        assert!(!repos_dir(&t.0).exists());
        assert!(write_note(&t.0, t.0.clone(), |r| r.last_you = NOW).is_some());
    }

    struct Temp(PathBuf);

    impl Temp {
        /// A repository with one committed file.
        fn repo(name: &str) -> Temp {
            let dir =
                std::env::temp_dir().join(format!("ember-hand-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let t = Temp(dir.canonicalize().unwrap());
            t.git(&["init", "-q"]);
            t.write("main.rs", "fn main() {\n    one();\n}\n", NOW - 900);
            t.git(&["add", "."]);
            t.git(&["commit", "-q", "-m", "first"]);
            t
        }

        fn git(&self, args: &[&str]) {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.0)
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
                .args(["-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }

        /// Write a file as if it was saved at `ts`.
        fn write(&self, name: &str, text: &str, ts: i64) {
            let path = self.0.join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(ts as u64))
                .unwrap();
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_paused_or_excluded_repository_is_not_looked_at() {
        let t = Temp::repo("blocked");
        let data = t.0.with_extension("data");
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        control::set_hand_coding(&data, true).unwrap();
        control::set_hand_edits(&data, true).unwrap();
        let repo = Repo {
            project: hooks::project_name(&t.0),
            root: t.0.clone(),
            ..Repo::default()
        };
        let mut trees = HashMap::new();
        let mut looked = |what: &str| {
            // Read before: what was held of it has to go as well.
            trees.insert(t.0.clone(), Tree::read(&t.0, NOW).unwrap());
            let now = store::now();
            t.write("main.rs", "fn main() {\n    typed();\n}\n", now);
            // Not noted yet, so the change isn't logged: this is about the reading.
            look(&data, &repo, None, &mut trees).unwrap();
            let noted = remember(&data, &t.0).is_some();
            assert_eq!(trees.contains_key(&t.0), noted, "{what}");
            let _ = std::fs::remove_dir_all(repos_dir(&data));
            noted
        };
        assert!(looked("on"));
        control::set_paused(&data, true).unwrap();
        assert!(!looked("paused"));
        control::set_paused(&data, false).unwrap();
        assert!(looked("resumed"));
        control::exclude(&data, &t.0).unwrap();
        assert!(!looked("excluded"));
        control::include(&data, &t.0).unwrap();
        assert!(looked("included"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn installed_programs_are_told_from_your_own() {
        for path in [
            "/usr/games/supertux2",
            "/opt/game/game",
            "/Applications/Chess.app/Contents/MacOS/Chess",
            "/home/a/.local/share/Steam/steamapps/common/Game/game",
            "/home/a/.wine/drive_c/Game/game.exe",
            "/home/a/code/lib/SteamApps/common/Game/game",
            "/home/a/Games/Heroic/Game/game",
            "/var/lib/flatpak/app/org.game.Game/files/bin/game",
            "/home/a/.local/share/flatpak/app/org.game.Game/files/bin/game",
            "/home/a/.var/app/org.game.Game/data/game",
            "/Users/a/Applications/Chess.app/Contents/MacOS/Chess",
        ] {
            assert!(is_installed(Path::new(path)), "{path}");
        }
        for path in [
            "/home/a/code/game/target/debug/game",
            "/home/a/code/steamapps-viewer/main.py",
            "/Users/a/game/dist/Game.app/Contents/MacOS/Game",
            "/home/a/optical/usr/game",
            // Projects that are called what a launcher is.
            "/home/a/code/heroic/target/debug/heroic",
            "/home/a/code/flatpak/main.py",
            "/Users/a/code/applications/main.py",
        ] {
            assert!(!is_installed(Path::new(path)), "{path}");
        }
        #[cfg(windows)]
        assert!(is_installed(Path::new(
            r"C:\Program Files (x86)\Game\game.exe"
        )));
    }

    #[test]
    fn a_program_in_an_excluded_folder_names_no_project() {
        let t = Temp::repo("program-excluded");
        let data = t.0.with_extension("data");
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(&data).unwrap();
        control::set_hand_coding(&data, true).unwrap();
        control::set_hand_edits(&data, true).unwrap();
        // An AI tool was just used there.
        write_note(&data, t.0.clone(), |r| r.last_ai = store::now()).unwrap();
        let project = Some(hooks::project_name(&t.0));
        let program = [t.0.join("mygame")];
        let asked = || project_of_program(&data, &program, store::now());
        assert_eq!(asked(), project);
        // A game library doesn't become a project by being made a repository.
        let library = [t.0.join("steamapps/common/Big Game/game")];
        assert_eq!(project_of_program(&data, &library, store::now()), None);
        // Noted before, then a folder above it was excluded.
        control::exclude(&data, t.0.parent().unwrap()).unwrap();
        assert_eq!(asked(), None);
        control::include(&data, t.0.parent().unwrap()).unwrap();
        assert_eq!(asked(), project);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_saved_change_is_an_edit_at_the_time_it_was_saved() {
        let t = Temp::repo("typed");
        let mut tree = Tree::read(&t.0, NOW).unwrap();
        assert_eq!(tree.update(&t.0, NOW + 30), None, "nothing changed");
        t.write("main.rs", "fn main() {\n    two();\n}\n", NOW + 41);
        t.write("new.rs", "struct Boss;\n", NOW + 45);
        let edit = tree.update(&t.0, NOW + 60).unwrap();
        assert_eq!(edit.ts, NOW + 45);
        assert_eq!((edit.diff.added, edit.diff.removed), (2, 1));
        assert_eq!(edit.diff.bytes, 6 + 6 + 12);
        assert_eq!(tree.update(&t.0, NOW + 90), None, "counted once");
    }

    #[test]
    fn changes_that_are_not_typing_do_not_count() {
        let t = Temp::repo("nottyped");
        let mut tree = Tree::read(&t.0, NOW).unwrap();
        let mut at = NOW;
        let mut look = |what: &str, change: &dyn Fn(i64)| {
            change(at + 10);
            at += 30;
            assert_eq!(tree.update(&t.0, at), None, "{what}");
        };
        let start = "fn main() {\n    one();\n}\n";
        look("saved again unchanged", &|ts| t.write("main.rs", start, ts));
        look("reindented", &|ts| {
            t.write("main.rs", "fn main() {\n\n\tone();   \n}\n", ts)
        });
        look("lines moved", &|ts| {
            t.write("main.rs", "one();\nfn main() {\n}\n", ts)
        });
        look("a lock file", &|ts| t.write("Cargo.lock", "a = 1\n", ts));
        look("an ignored file", &|ts| {
            t.write(".git/info/exclude", "out/\n", ts);
            std::fs::create_dir_all(t.0.join("out")).unwrap();
            t.write("out/a.js", "x\n", ts);
        });
        look("an old file moved in", &|_| {
            t.write("old.rs", "struct Old;\n", NOW - 5_000)
        });
        look("a file deleted", &|_| {
            std::fs::remove_file(t.0.join("old.rs")).unwrap()
        });
        look("a big paste", &|ts| {
            let text: String = (0..=MAX_LINES).map(|i| format!("line {i}\n")).collect();
            t.write("big.rs", &text, ts)
        });
        look("many files at once", &|ts| {
            for i in 0..=MAX_FILES {
                t.write(&format!("gen{i}.rs"), "x\n", ts);
            }
        });
        look("a commit", &|ts| {
            t.write("main.rs", "fn main() { committed(); }\n", ts);
            t.git(&["add", "."]);
            t.git(&["commit", "-q", "-m", "second"]);
        });
    }

    #[test]
    fn flipping_a_file_back_and_forth_counts_once() {
        let t = Temp::repo("flip");
        let mut tree = Tree::read(&t.0, NOW).unwrap();
        let mut counted = 0;
        for i in 0..10 {
            let ts = NOW + 30 * i;
            let text = if i % 2 == 0 { "a\n" } else { "b\n" };
            // A second file that also flips doesn't make the first one new.
            t.write("main.rs", text, ts + 10);
            t.write("other.rs", if i % 3 == 0 { "c\n" } else { "d\n" }, ts + 10);
            counted += usize::from(tree.update(&t.0, ts + 30).is_some());
        }
        assert_eq!(counted, 2, "each version is new only once");
    }

    #[test]
    fn stashing_and_popping_is_not_typing() {
        let t = Temp::repo("stash");
        let mut tree = Tree::read(&t.0, store::now()).unwrap();
        std::fs::write(t.0.join("main.rs"), "changed\n").unwrap();
        assert!(tree.update(&t.0, store::now()).is_some());
        t.git(&["stash", "-q"]);
        assert_eq!(tree.update(&t.0, store::now()), None);
        t.git(&["stash", "pop", "-q"]);
        assert_eq!(tree.update(&t.0, store::now()), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_repository_cannot_make_ember_run_its_programs() {
        use std::os::unix::fs::PermissionsExt;
        let t = Temp::repo("evil");
        let script = t.0.join("evil.sh");
        let ran = t.0.join(".git/ran");
        std::fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\ncat\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = script.to_string_lossy().into_owned();
        std::fs::write(t.0.join(".gitattributes"), "*.rs filter=x diff=x\n").unwrap();
        for key in ["core.fsmonitor", "filter.x.clean", "diff.x.textconv"] {
            t.git(&["-c", "core.fsmonitor=false", "config", key, &script]);
        }
        let mut tree = Tree::read(&t.0, store::now()).unwrap();
        std::fs::write(t.0.join("main.rs"), "changed\n").unwrap();
        assert!(tree.update(&t.0, store::now()).is_some());
        assert!(!ran.exists());
    }

    #[test]
    fn a_change_is_the_agents_while_any_session_works() {
        let mut r = Repo::default();
        let prompt = EventKind::Prompt(Default::default());
        r.note("a".into(), &prompt, NOW);
        r.note("b".into(), &prompt, NOW + 5);
        r.note("b".into(), &EventKind::AgentStop, NOW + 60);
        assert!(r.busy(NOW + 200, NOW + 230), "session a still works");
        r.note("a".into(), &EventKind::AgentStop, NOW + 300);
        assert!(
            r.busy(NOW + 290, NOW + 320),
            "it stopped since the last look"
        );
        assert!(r.busy(NOW + 305, NOW + 335), "it stopped just before it");
        assert!(!r.busy(NOW + 320, NOW + 350));
        // A session that died without a stop is forgotten after a while.
        r.note("c".into(), &prompt, NOW + 400);
        assert!(r.busy(NOW + 500, NOW + 530));
        assert!(!r.busy(NOW + 400 + AI_WINDOW, NOW + 430 + AI_WINDOW));
    }

    #[test]
    fn agents_known_only_from_their_logs_count_too() {
        let ev = |ts, tool: &str, kind| Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff: None,
            session: None,
        };
        let prompt = EventKind::Prompt(Default::default());
        let working = [ev(NOW, "codex", prompt.clone())];
        assert!(agent_in_log(&working, "game", NOW + 200, NOW + 230));
        assert!(!agent_in_log(&working, "site", NOW + 200, NOW + 230));
        let done = [
            ev(NOW, "codex", prompt),
            ev(NOW + 90, "codex", EventKind::AgentStop),
        ];
        assert!(agent_in_log(&done, "game", NOW + 95, NOW + 125));
        assert!(!agent_in_log(&done, "game", NOW + 200, NOW + 230));
        // Your own events are no agent's.
        let mine = [ev(NOW + 210, TOOL, EventKind::HumanEdit)];
        assert!(!agent_in_log(&mine, "game", NOW + 200, NOW + 230));
    }

    #[test]
    fn hooks_say_which_repository_and_session() {
        let t = Temp::repo("note");
        let sub = t.0.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(repo_root(&sub), Some(t.0.clone()));
        let folder = |v: Value| payload_folder(&v).unwrap();
        assert_eq!(folder(serde_json::json!({"cwd": "/a"})), Path::new("/a"));
        let cursor = serde_json::json!({"workspace_roots": ["/b", "/c"]});
        assert_eq!(folder(cursor), Path::new("/b"));
        let windsurf = serde_json::json!({"tool_info": {"cwd": "/d"}});
        assert_eq!(folder(windsurf), Path::new("/d"));
        let id = |v: Value| payload_session(&v, "claude-code");
        let one = id(serde_json::json!({"session_id": "secret-1"}));
        assert_ne!(one, id(serde_json::json!({"session_id": "secret-2"})));
        assert!(!one.contains("secret"));
    }

    #[test]
    fn a_junie_stop_that_names_no_folder_ends_its_run() {
        let t = Temp::repo("junie");
        let data = std::env::temp_dir().join(format!("ember-hand-junied-{}", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        let hook = |input: Value, ts| {
            let input = input.to_string();
            let event = hooks::from_junie(&input, ts, &data).unwrap().unwrap();
            note(&data, &input, &event)
        };
        let prompt = serde_json::json!({"hook_event_name": "UserPromptSubmit",
            "session_id": "s", "cwd": "/", "project_path": t.0, "prompt": "add a boss"});
        hook(prompt, NOW).unwrap();
        let repos = active_repos(&data, NOW + 100);
        assert_eq!(repos[0].root, t.0);
        assert!(repos[0].busy(NOW + 70, NOW + 100));
        hook(serde_json::json!({"hook_event_name": "Stop"}), NOW + 110).unwrap();
        let repos = active_repos(&data, NOW + 200);
        assert_eq!(repos.len(), 1);
        assert!(!repos[0].busy(NOW + 170, NOW + 200));
        let _ = std::fs::remove_dir_all(&data);
    }

    /// The reason for all this, through the real credit rules: 20 minutes of
    /// coding after the agent stopped used to earn nothing.
    #[test]
    fn coding_between_prompts_earns_time_under_the_existing_rules() {
        let ev = |ts, tool: &str, kind, diff| Event {
            ts,
            project: "game".into(),
            tool: tool.into(),
            kind,
            diff,
            session: None,
        };
        let prompt = || {
            EventKind::Prompt(ember_core::PromptStats::from_text(
                "add a double jump to the player and tune gravity",
            ))
        };
        let mut events = vec![
            ev(NOW, "claude-code", prompt(), None),
            ev(NOW + 300, "claude-code", EventKind::AgentStop, None),
            ev(NOW + 1_560, "claude-code", prompt(), None),
        ];
        let credited = |events: &[Event]| {
            ember_core::credit(events, ember_core::Rules::default())["game"].credited
        };
        assert_eq!(credited(&events), 0);
        for i in 1..=20i64 {
            let diff = DiffStat {
                added: 1 + (i % 4) as u32,
                removed: (i % 3) as u32,
                bytes: (30 + i * 7) as u64,
                ..Default::default()
            };
            let ts = NOW + 300 + i * 60 + (i * 17) % 23;
            events.push(ev(ts, TOOL, EventKind::HumanEdit, Some(diff)));
        }
        // From the stop to the second prompt, and none of the agent's 5 minutes.
        assert_eq!(credited(&events), 1_260);
    }

    #[test]
    fn a_repository_is_remembered_for_weeks_only_while_hand_coding_counts() {
        let dir = std::env::temp_dir().join(format!("ember-known-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        store::create_private_dir(&repos_dir(&dir)).unwrap();
        let save = |name: &str, last_ai, last_you| {
            let repo = Repo {
                root: dir.join(name),
                project: name.into(),
                last_ai,
                last_you,
                ..Default::default()
            };
            let text = serde_json::to_string(&repo).unwrap();
            std::fs::write(repo_file(&dir, &repo.root), text).unwrap();
        };
        let known = |now| -> Vec<String> {
            let repos = known_repos(&dir, now);
            repos.into_iter().map(|r| r.project).collect()
        };
        control::set_hand_coding(&dir, true).unwrap();
        save("asked", NOW - AI_WINDOW, 0);
        save("mine", 0, NOW - 60);
        save("old", NOW - REMEMBER, NOW - REMEMBER);
        assert_eq!(known(NOW), ["mine", "asked"]);
        // Only AI use makes one that is looked at whatever you do.
        assert!(active_repos(&dir, NOW).is_empty());
        control::set_hand_coding(&dir, false).unwrap();
        assert_eq!(known(NOW), ["mine"]);
        assert!(known(NOW + AI_WINDOW).is_empty());
        // The notes themselves are gone, not only skipped.
        assert_eq!(std::fs::read_dir(repos_dir(&dir)).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn notes_from_before_hand_coding_still_read() {
        let old = r#"{"root":"/x/game","project":"game","last_ai":5,"running":{}}"#;
        let repo: Repo = serde_json::from_str(old).unwrap();
        assert_eq!((repo.last_ai, repo.last_used()), (5, 5));
    }
}
