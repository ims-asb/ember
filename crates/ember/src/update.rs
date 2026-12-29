// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember update`: replace this binary with the latest GitHub release.
//!
//! Safety rules:
//! - only https URLs on a short list of GitHub hosts are ever fetched, and
//!   every redirect hop is checked against the same list;
//! - the binary is only installed if its SHA-256 matches the release's
//!   `SHA256SUMS`;
//! - the swap never leaves a half-written binary in place;
//! - drafts and pre-releases are never installed.
//!
//! Two things happen without asking. At most once a day `ember report` (in a
//! terminal) and the desktop app look up the latest release's version number
//! ([`report_notice`]). And at most once a day the command-line `ember` updates
//! itself in the background ([`auto_tick`]), unless that is turned off.

use std::collections::HashMap;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::store;

/// The GitHub repository releases come from. Change it here if the project moves.
pub const REPO: &str = "ims-asb/ember";

/// Hosts we will download from. `api.github.com` is for the release lookup,
/// the other two are where GitHub serves release files from.
const ALLOWED_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    // GitHub's release downloads now redirect here.
    "release-assets.githubusercontent.com",
];

/// A release binary is a few MB; anything near this size is not ours.
const MAX_BINARY: usize = 100 * 1024 * 1024;
const MAX_TEXT: usize = 2 * 1024 * 1024;

/// The version this binary was built as.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn latest_url() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

/// Fetching bytes from a URL. Tests plug in a fake; the real one is [`UreqHttp`].
pub trait Http {
    fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String>;
}

/// Whether `url` is an https URL on one of the allowed hosts (no port, no
/// user name, no look-alike hosts such as `github.com.evil.example`).
pub fn url_allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') || authority.contains(':') || authority.contains('\\') {
        return false;
    }
    ALLOWED_HOSTS.contains(&authority.to_ascii_lowercase().as_str())
}

pub struct UreqHttp;

impl Http for UreqHttp {
    fn get(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        // Redirects are followed by hand so each hop can be checked.
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent("ember-update")
            .build()
            .into();
        let mut url = url.to_string();
        for _ in 0..5 {
            if !url_allowed(&url) {
                return Err(format!("refusing to download from {url}"));
            }
            let mut res = agent
                .get(&url)
                .header("Accept", "application/octet-stream, application/json")
                .call()
                .map_err(|e| format!("could not reach {url}: {e} (check your internet connection; nothing was changed)"))?;
            let status = res.status().as_u16();
            if (300..400).contains(&status) {
                url = res
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or("a redirect had no destination")?
                    .to_string();
                continue;
            }
            if status != 200 {
                return Err(format!("{url} answered {status}"));
            }
            let total = res
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            let body = res
                .body_mut()
                .with_config()
                .limit(max_bytes as u64)
                .reader();
            // A bar for the program itself, not for the small text files, and
            // only where a person is watching.
            let bar = max_bytes == MAX_BINARY && std::io::stderr().is_terminal();
            return read_all(body, total, bar.then(std::io::stderr))
                .map_err(|e| format!("download failed: {e}"));
        }
        Err("too many redirects".into())
    }
}

/// One line of a progress bar, such as `[#####-----]  50%  2.0 of 4.0 MB`.
fn bar_line(have: u64, total: Option<u64>) -> String {
    const WIDTH: u64 = 30;
    let mb = |b: u64| b as f64 / 1_000_000.0;
    match total.filter(|t| *t > 0) {
        Some(total) => {
            let have = have.min(total);
            let full = (have * WIDTH / total) as usize;
            format!(
                "[{}{}] {:>3}%  {:.1} of {:.1} MB",
                "#".repeat(full),
                "-".repeat(WIDTH as usize - full),
                have * 100 / total,
                mb(have),
                mb(total)
            )
        }
        // The server didn't say how big it is.
        None => format!("{:.1} MB", mb(have)),
    }
}

/// Read the whole body, redrawing a progress bar on `bar` as it arrives.
fn read_all(
    mut body: impl Read,
    total: Option<u64>,
    mut bar: Option<impl Write>,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 32 * 1024];
    let mut shown = String::new();
    let read = loop {
        match body.read(&mut chunk) {
            Ok(0) => break Ok(()),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
        }
        if let Some(out) = &mut bar {
            let line = bar_line(bytes.len() as u64, total);
            if line != shown {
                // A bar that can't be drawn is no reason to stop.
                let _ = write!(out, "\r{line}").and_then(|()| out.flush());
                shown = line;
            }
        }
    };
    // End the line, so what comes next doesn't run into the bar.
    if let Some(out) = bar.as_mut().filter(|_| !shown.is_empty()) {
        let _ = writeln!(out);
    }
    read.map(|()| bytes)
}

// ---- which release, which file ----

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
}

/// The release file for an operating system and CPU, named as `release.yml` names them.
pub fn asset_name(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("ember-linux-x86_64"),
        ("linux", "aarch64") => Some("ember-linux-arm64"),
        ("macos", "aarch64") => Some("ember-macos-arm64"),
        ("macos", "x86_64") => Some("ember-macos-x86_64"),
        ("windows", "x86_64") => Some("ember-windows-x86_64.exe"),
        _ => None,
    }
}

/// `1.2.3` or `v1.2.3` as numbers. Anything else (such as `1.2.3-beta`) is not a version we update to.
pub fn parse_version(s: &str) -> Option<[u64; 3]> {
    let mut parts = s.trim().trim_start_matches('v').split('.');
    let v = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(v)
}

/// Whether `latest` is a higher version than `current`.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => false,
    }
}

/// What a check found.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    UpToDate { latest: String },
    Newer(Release),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub asset_url: String,
    pub sums_url: String,
    /// When GitHub says it was published, if it says.
    pub published: Option<i64>,
}

/// The release GitHub calls latest. It leaves out drafts and pre-releases;
/// they are refused here too, in case that ever changes.
fn latest_release(http: &dyn Http) -> Result<ReleaseJson, String> {
    let body = http.get(&latest_url(), MAX_TEXT)?;
    let release: ReleaseJson =
        serde_json::from_slice(&body).map_err(|e| format!("odd reply from GitHub: {e}"))?;
    if release.draft || release.prerelease {
        return Err(format!(
            "release {} is not a full release",
            release.tag_name
        ));
    }
    Ok(release)
}

/// Ask GitHub for the latest release and pick this system's file.
pub fn check(http: &dyn Http, current: &str, asset: &str) -> Result<Found, String> {
    let release = latest_release(http)?;
    if parse_version(&release.tag_name).is_none() {
        return Err(format!(
            "the latest release is named `{}`",
            release.tag_name
        ));
    }
    if !is_newer(current, &release.tag_name) {
        return Ok(Found::UpToDate {
            latest: release.tag_name,
        });
    }
    files(release, asset).map(Found::Newer)
}

/// The two downloads of a release: `asset` and its checksums.
fn files(release: ReleaseJson, asset: &str) -> Result<Release, String> {
    let find = |name: &str| {
        release
            .assets
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.browser_download_url.clone())
    };
    let asset_url = find(asset).ok_or(format!(
        "release {} has no file named {asset} for this computer",
        release.tag_name
    ))?;
    let sums_url = find("SHA256SUMS").ok_or(format!(
        "release {} has no SHA256SUMS; not updating without a checksum",
        release.tag_name
    ))?;
    for url in [&asset_url, &sums_url] {
        if !url_allowed(url) {
            return Err(format!("release points at a download I won't use: {url}"));
        }
    }
    Ok(Release {
        published: release
            .published_at
            .as_deref()
            .and_then(ember_core::day::parse_rfc3339),
        tag: release.tag_name,
        asset_url,
        sums_url,
    })
}

/// One version's program for some system, checked against its checksums. Used to
/// put this same version on a server (`ember remote add --install`).
pub fn release_binary(http: &dyn Http, version: &str, asset: &str) -> Result<Vec<u8>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/tags/v{version}");
    let body = http.get(&url, MAX_TEXT)?;
    let release: ReleaseJson =
        serde_json::from_slice(&body).map_err(|e| format!("odd reply from GitHub: {e}"))?;
    download_verified(http, &files(release, asset)?, asset)
}

// ---- checksums ----

/// Read `sha256sum` output: `<64 hex>  <name>` (or `<hash> *<name>`) per line.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let Some((hash, name)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let name = name.trim().trim_start_matches('*').trim_start_matches("./");
        if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty() {
            map.insert(name.to_string(), hash.to_ascii_lowercase());
        }
    }
    map
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Refuse unless `bytes` hashes to the line for `name` in `sums`.
pub fn verify(bytes: &[u8], name: &str, sums: &str) -> Result<(), String> {
    let expected = parse_sums(sums)
        .remove(name)
        .ok_or(format!("SHA256SUMS has no line for {name}"))?;
    if bytes.is_empty() {
        return Err("the download is empty".into());
    }
    let actual = sha256_hex(bytes);
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "the download does not match SHA256SUMS (expected {expected}, got {actual}); not installing"
        ))
    }
}

/// Download this release's binary and check it. Nothing is written to disk.
pub fn download_verified(http: &dyn Http, rel: &Release, asset: &str) -> Result<Vec<u8>, String> {
    let sums = http.get(&rel.sums_url, MAX_TEXT)?;
    let sums = String::from_utf8(sums).map_err(|_| "SHA256SUMS is not text".to_string())?;
    let bytes = http.get(&rel.asset_url, MAX_BINARY)?;
    verify(&bytes, asset, &sums)?;
    Ok(bytes)
}

// ---- replacing the binary ----

fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    exe.with_file_name(name)
}

/// Write the new binary next to `exe`, flushed to disk, so a rename can follow.
fn write_beside(exe: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let tmp = beside(exe, ".update-tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let result = options
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()));
    match result {
        Ok(()) => Ok(tmp),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("cannot write {}: {e}", tmp.display()))
        }
    }
}

/// Unix: write beside, fsync, rename over the old binary. The rename is atomic,
/// so anything running `ember` sees the old file or the new one, never half of one.
pub fn swap_unix(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = write_beside(exe, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, exe) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot replace {}: {e}", exe.display()));
    }
    // Make the rename itself durable (best effort).
    if let Some(dir) = exe.parent() {
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
    }
    Ok(())
}

/// The names an old program can have while something still runs from it.
fn old_names(exe: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    std::iter::once(".old".to_string())
        .chain((2..10).map(|n| format!(".old{n}")))
        .map(|suffix| beside(exe, &suffix))
}

/// A name for the old program. `.old` can still be in use: `ember remote watch`
/// left open in a terminal since before the last update runs from it, and Windows
/// won't delete it or put another file there.
fn free_old_name(exe: &Path) -> PathBuf {
    old_names(exe)
        .find(|old| {
            let _ = std::fs::remove_file(old);
            std::fs::symlink_metadata(old).is_err()
        })
        .unwrap_or_else(|| beside(exe, ".old"))
}

/// Windows: a running exe can be renamed but not overwritten. Move it to
/// `<name>.old`, put the new one in its place, and put the old one back if that fails.
/// [`cleanup_old_binary`] deletes `.old` the next time Ember starts.
pub fn swap_windows(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = write_beside(exe, bytes)?;
    let old = free_old_name(exe);
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot move {} aside: {e}", exe.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("cannot install the new {}: {e}", exe.display()));
    }
    Ok(())
}

/// Replace `exe` with `bytes` the right way for this system.
pub fn install(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    if cfg!(windows) {
        swap_windows(exe, bytes)
    } else {
        swap_unix(exe, bytes)
    }
}

/// Delete the `.old` file a Windows update leaves behind. Cheap; called on every start.
pub fn cleanup_old_binary() {
    if !cfg!(windows) {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        for old in old_names(&exe) {
            let _ = std::fs::remove_file(old);
        }
    }
}

// ---- hooks ----

/// The tools whose hook file already has an Ember command in it, under `home`.
/// (Git's hook lives in each repository, so it is left for `ember setup git`.)
pub fn installed_tools(home: &Path) -> Vec<&'static str> {
    let copilot = match std::env::var_os("COPILOT_HOME") {
        Some(h) => PathBuf::from(h),
        None => home.join(".copilot"),
    };
    let files = [
        ("claude-code", home.join(".claude").join("settings.json")),
        ("cursor", home.join(".cursor").join("hooks.json")),
        ("copilot", copilot.join("hooks").join("ember.json")),
        ("gemini", home.join(".gemini").join("settings.json")),
        ("qwen", home.join(".qwen").join("settings.json")),
        (
            "antigravity",
            home.join(".gemini").join("config").join("hooks.json"),
        ),
        ("droid", home.join(".factory").join("settings.json")),
        (
            "windsurf",
            home.join(".codeium").join("windsurf").join("hooks.json"),
        ),
        ("junie", crate::setup::junie_home(home).join("config.json")),
    ];
    let hooked = files.into_iter().filter(|(tool, path)| {
        std::fs::read_to_string(path).is_ok_and(|t| t.contains(&format!(" hook {tool}")))
    });
    // These three are plugin files that Ember writes whole, so there is no
    // hook command in them to look for.
    let plugins = ["opencode", "kilo", "amp"].into_iter().filter(|tool| {
        std::fs::read_to_string(crate::setup::hook_file_under(home, tool))
            .is_ok_and(|t| crate::setup::opencode_state(&t, "") != crate::setup::Install::No)
    });
    hooked.map(|(tool, _)| tool).chain(plugins).collect()
}

/// Re-run `ember setup <tool> --write` with the new binary for each tool that
/// has Ember's hook. Setup only rewrites Ember's own commands and does nothing
/// if they are already right, so this is safe to repeat.
fn refresh_hooks(exe: &Path) {
    let Ok(home) = crate::setup::home() else {
        return;
    };
    for tool in installed_tools(&home) {
        let ok = std::process::Command::new(exe)
            .args(["setup", tool, "--write"])
            .stdout(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("ember: couldn't refresh the {tool} hook; run `ember setup {tool} --write`");
        }
    }
}

// ---- the update notice ----

/// Look for a new release at most this often.
const NOTICE_EVERY: i64 = 86_400;
/// The command `report` starts in the background to refresh the cache.
pub const REFRESH_COMMAND: &str = "update-refresh";
/// Where to get a new version by hand (the desktop app links here).
pub fn releases_url() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

fn off_file(dir: &Path) -> PathBuf {
    dir.join("update_notice_off")
}

/// On unless turned off with `ember update --notices off` or `EMBER_NO_UPDATE_CHECK`.
pub fn notices_enabled() -> bool {
    std::env::var_os("EMBER_NO_UPDATE_CHECK").is_none_or(|v| v.is_empty())
        && store::data_dir().is_ok_and(|d| !off_file(&d).exists())
}

pub fn set_notices(on: bool) -> Result<(), String> {
    let path = off_file(&store::ensure_dir()?);
    if on {
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    } else {
        store::write_private(&path, "off\n")
    }
}

/// The newer version the last lookup saw, if any. Never touches the network.
fn cached_newer(dir: &Path, current: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("update_check.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let latest = v["latest"].as_str()?.trim();
    is_newer(current, latest).then(|| latest.to_string())
}

/// Whether to look again. Says yes at most once a day, and records the try
/// first, so being offline doesn't mean trying on every command.
fn claim_lookup(dir: &Path, now: i64) -> bool {
    claim(dir, "update_tried", now)
}

fn claim(dir: &Path, name: &str, now: i64) -> bool {
    let path = dir.join(name);
    let last: Option<i64> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.trim().parse().ok());
    if last.is_some_and(|t| (0..NOTICE_EVERY).contains(&(now - t))) {
        return false;
    }
    store::create_private_dir(dir)
        .and_then(|_| std::fs::write(path, now.to_string()))
        .is_ok()
}

/// Ask GitHub for the latest version number. The request carries nothing about
/// you or this computer beyond what any download does (your IP address).
fn latest_tag(http: &dyn Http) -> Result<String, String> {
    let release = latest_release(http)?;
    match parse_version(&release.tag_name) {
        Some(_) => Ok(release.tag_name),
        None => Err("the latest release has no version number".into()),
    }
}

/// The background half of the notice: fetch and remember, silently.
pub fn refresh() {
    if notices_enabled() {
        if let Ok(tag) = latest_tag(&UreqHttp) {
            remember(&tag);
        }
    }
}

fn refresh_in_background() {
    run_in_background(REFRESH_COMMAND);
}

fn run_in_background(name: &str) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command
        .arg(name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Not waited for: the command you ran finishes now.
    crate::store::start_detached(&mut command);
}

/// Printed after `ember report`. It shows what an earlier lookup found, and if
/// that is a day old starts a new one without waiting for it, so the report is
/// never slower and works the same offline. Nothing happens when the output is
/// not a terminal (scripts, pipes), so those never cause a request.
pub fn report_notice() {
    if !std::io::stderr().is_terminal() || !notices_enabled() {
        return;
    }
    let Ok(dir) = store::data_dir() else {
        return;
    };
    if let Some(latest) = cached_newer(&dir, current_version()) {
        eprintln!(
            "\nember {latest} is out (you have {}). Run `ember update`. \
             To hide this: `ember update --notices off`.",
            current_version()
        );
    }
    if claim_lookup(&dir, store::now()) {
        refresh_in_background();
    }
}

/// The desktop app's version of the notice. May wait on the network, so call
/// it off the window's thread.
pub fn app_notice() -> Option<String> {
    if !notices_enabled() {
        return None;
    }
    let dir = store::data_dir().ok()?;
    if claim_lookup(&dir, store::now()) {
        refresh();
    }
    cached_newer(&dir, current_version())
}

// ---- updating on its own ----

/// The command [`auto_tick`] starts in the background.
pub const AUTO_COMMAND: &str = "update-auto";
/// Present after `ember update --auto off`.
const AUTO_OFF: &str = "auto_update_off";
/// When the last automatic try started.
const AUTO_TRIED: &str = "auto_update_tried";
/// An automatic update you haven't been told about yet: `<old> <new>`.
const AUTO_DONE: &str = "auto_updated";
/// Present once you were told that Ember updates itself.
const AUTO_TOLD: &str = "auto_update_told";

/// On unless turned off. Turning update notices off turns this off too, since
/// that asks Ember not to look for new versions.
fn auto_enabled() -> bool {
    notices_enabled() && store::data_dir().is_ok_and(|d| !d.join(AUTO_OFF).exists())
}

fn set_auto(on: bool) -> Result<(), String> {
    let dir = store::ensure_dir()?;
    let path = dir.join(AUTO_OFF);
    if on {
        // Asking for it is as good as being told.
        store::write_private(&dir.join(AUTO_TOLD), "")?;
        match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        }
    } else {
        store::write_private(&path, "off\n")
    }
}

/// Whether someone built this copy: `cargo install` put it there, or it sits
/// where cargo builds.
fn built_here(exe: &Path) -> bool {
    let parts: Vec<_> = exe.components().map(|c| c.as_os_str()).collect();
    parts.iter().any(|p| *p == "target") || parts.windows(2).any(|p| p == [".cargo", "bin"])
}

/// Whether this copy of Ember may replace itself: a released command-line
/// program. A build of your own is left alone, and the desktop app is updated
/// with its installer.
fn updates_itself(exe: &Path) -> bool {
    !cfg!(debug_assertions)
        && !built_here(exe)
        && !is_desktop_app(exe)
        && asset_name(std::env::consts::OS, std::env::consts::ARCH).is_some()
}

/// Called by the things that run often (hooks, the watcher, `report`): at most
/// once a day, start an update in the background. Costs a file read otherwise.
pub fn auto_tick() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Ok(dir) = store::data_dir() else {
        return;
    };
    if updates_itself(&exe) && may_update(&dir) && claim(&dir, AUTO_TRIED, store::now()) {
        run_in_background(AUTO_COMMAND);
    }
}

/// The background half. Silent: a failure leaves the version you have, `report`
/// still says a newer one is out, and tomorrow tries again.
pub fn auto_run() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !updates_itself(&exe) || !store::data_dir().is_ok_and(|d| may_update(&d)) {
        return;
    }
    let Some(asset) = asset_name(std::env::consts::OS, std::env::consts::ARCH) else {
        return;
    };
    let _ = store::locked(LOCK, || {
        let done = auto_update(
            &UreqHttp,
            current_version(),
            asset,
            &exe,
            store::now(),
            &starts,
        )?;
        if let Some(tag) = done {
            refresh_hooks(&exe);
            restart_watcher(&exe);
            remember(&tag);
            let dir = store::ensure_dir()?;
            store::write_private(
                &dir.join(AUTO_DONE),
                &format!("{} {tag}", current_version()),
            )?;
        }
        Ok(())
    });
}

/// Not before you were told that Ember does this, and not after you said no.
fn may_update(dir: &Path) -> bool {
    auto_enabled() && dir.join(AUTO_TOLD).exists()
}

/// How long a release has to have been out before it installs itself. The
/// checksums sit beside the files, so they can't catch a bad release; this
/// leaves time to pull one.
const AUTO_WAIT: i64 = 86_400;

/// Install the latest release over `exe` if it is newer and old enough, its
/// checksum matches and `probe` can run it. Any failure leaves `exe` as it was.
fn auto_update(
    http: &dyn Http,
    current: &str,
    asset: &str,
    exe: &Path,
    now: i64,
    probe: &dyn Fn(&Path, &str) -> Result<(), String>,
) -> Result<Option<String>, String> {
    let Found::Newer(rel) = check(http, current, asset)? else {
        return Ok(None);
    };
    // No date, or one that makes no sense, counts as too new.
    if rel.published.is_none_or(|at| now - at < AUTO_WAIT) {
        return Ok(None);
    }
    let bytes = download_verified(http, &rel, asset)?;
    // Windows only starts it by this name if it ends in .exe.
    let trial = beside(
        exe,
        if cfg!(windows) {
            ".trial.exe"
        } else {
            ".trial"
        },
    );
    let tried = swap_unix(&trial, &bytes).and_then(|()| probe(&trial, &rel.tag));
    let _ = std::fs::remove_file(&trial);
    tried?;
    install(exe, &bytes)?;
    Ok(Some(rel.tag))
}

/// Whether the new program runs on this computer and is the version it claims.
/// A checksum can't tell that, and nobody is watching to notice.
fn starts(program: &Path, tag: &str) -> Result<(), String> {
    let mut command = std::process::Command::new(program);
    command.arg("--version");
    let out = output_within(&mut command, Duration::from_secs(10))
        .map_err(|e| format!("the new version doesn't start: {e}"))?;
    let said = String::from_utf8_lossy(&out.stdout);
    let version = said.trim().strip_prefix("ember ").and_then(parse_version);
    if out.status.success() && version == parse_version(tag) {
        Ok(())
    } else {
        Err(format!("the new version didn't answer as {tag}"))
    }
}

fn quietly(command: &mut std::process::Command) -> &mut std::process::Command {
    command
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

/// What `command` prints, unless it takes longer than `limit`: then it is
/// stopped, so a program that hangs can't keep the update lock.
fn output_within(
    command: &mut std::process::Command,
    limit: Duration,
) -> Result<std::process::Output, String> {
    let mut child = quietly(command)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    while child.try_wait().map_err(|e| e.to_string())?.is_none() {
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err("it did not answer in time".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.wait_with_output().map_err(|e| e.to_string())
}

/// The program on disk as it was when a watcher started. Once an update puts
/// another there, the watcher ends so the new one can take over.
pub(crate) struct Program {
    path: PathBuf,
    was: Option<(u64, std::time::SystemTime)>,
}

fn stamp(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl Program {
    pub(crate) fn running() -> Self {
        Self::at(PathBuf::from(store::self_path()))
    }

    fn at(path: PathBuf) -> Self {
        let was = stamp(&path);
        Program { path, was }
    }

    /// A file that can't be read, as in the middle of a swap, isn't a new one.
    pub(crate) fn replaced(&self) -> bool {
        stamp(&self.path).is_some_and(|now| self.was.is_some_and(|was| was != now))
    }
}

/// After an update: wait for the old activity watcher to end, then have the new
/// program start one if it is wanted. The other watcher is started by this one
/// and by hooks.
fn restart_watcher(exe: &Path) {
    let Ok(dir) = store::data_dir() else {
        return;
    };
    let lock = dir.join(format!("{}.lock", crate::activity::LOCK));
    // It looks every few seconds; a watcher from before this never ends.
    for _ in 0..150 {
        if !lock.exists() || store::lock_is_stale(&lock) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = quietly(std::process::Command::new(exe).args(["apps", "start"]))
        .stdout(std::process::Stdio::null())
        .status();
}

/// What to say in a terminal: that an update happened, or (once) that they will.
fn auto_news(dir: &Path, on: bool) -> Option<String> {
    let done = std::fs::read_to_string(dir.join(AUTO_DONE)).ok();
    let told = dir.join(AUTO_TOLD);
    let news = match done.as_deref().and_then(|t| t.split_once(' ')) {
        Some((old, new)) => format!("Ember updated itself from {old} to {new}."),
        None if on && !told.exists() => {
            // The first look is a day away, so there is time to say no.
            let _ = store::create_private_dir(dir)
                .and_then(|_| std::fs::write(dir.join(AUTO_TRIED), store::now().to_string()));
            "Ember will update itself, checking about once a day.".to_string()
        }
        None => return None,
    };
    let _ = std::fs::remove_file(dir.join(AUTO_DONE));
    let _ = store::create_private_dir(dir).and_then(|_| std::fs::write(told, ""));
    Some(if on {
        format!("{news} To stop that: `ember update --auto off`.")
    } else {
        news
    })
}

/// Shown after `report`, `status` and `setup`, only where a person reads it.
pub fn tell() {
    if !std::io::stderr().is_terminal() {
        return;
    }
    let (Ok(exe), Ok(dir)) = (std::env::current_exe(), store::data_dir()) else {
        return;
    };
    if !updates_itself(&exe) {
        return;
    }
    if let Some(news) = auto_news(&dir, auto_enabled()) {
        eprintln!("\n{news}");
    }
}

// ---- the command ----

/// Held while the binary is being replaced, so two updates can't collide.
const LOCK: &str = "update";

/// Whether `exe` is the desktop app's binary (`ember-app`), not `ember`.
fn is_desktop_app(exe: &Path) -> bool {
    exe.file_stem().is_some_and(|n| n == "ember-app")
}

/// Remember the answer so other commands can show "update available" without a network call.
fn remember(latest: &str) {
    if let Ok(dir) = store::data_dir() {
        let text = serde_json::json!({ "checked_at": store::now(), "latest": latest });
        let _ = store::create_private_dir(&dir)
            .and_then(|_| std::fs::write(dir.join("update_check.json"), text.to_string()));
    }
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    if let Some(i) = rest.iter().position(|a| *a == "--notices") {
        let on = match rest.get(i + 1) {
            Some(&"on") => true,
            Some(&"off") => false,
            _ => return Err("--notices needs `on` or `off`".into()),
        };
        set_notices(on)?;
        println!("Update notices are {}.", if on { "on" } else { "off" });
        if !on {
            println!("Ember won't update itself either.");
        }
        return Ok(());
    }
    if let Some(i) = rest.iter().position(|a| *a == "--auto") {
        let on = match rest.get(i + 1) {
            Some(&"on") => true,
            Some(&"off") => false,
            _ => return Err("--auto needs `on` or `off`".into()),
        };
        set_auto(on)?;
        if !on {
            println!("Ember won't update itself. `ember update` still works.");
        } else if notices_enabled() {
            println!("Ember updates itself, checking about once a day.");
        } else {
            println!("Also run `ember update --notices on`: with notices off, Ember doesn't look for new versions.");
        }
        return Ok(());
    }
    let asset = asset_name(std::env::consts::OS, std::env::consts::ARCH).ok_or(format!(
        "there is no release build for {} {} yet",
        std::env::consts::OS,
        std::env::consts::ARCH
    ))?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // The desktop app also runs these commands. Swapping it for the command-line
    // binary would break it.
    if !rest.contains(&"--check") && is_desktop_app(&exe) {
        return Err(format!(
            "this is the desktop app: download the new installer from https://github.com/{REPO}/releases/latest"
        ));
    }
    let check_only = rest.contains(&"--check");
    let go = || run_with(&UreqHttp, check_only, current_version(), asset, &exe, true);
    if check_only {
        go()
    } else {
        store::locked(LOCK, go)
    }
}

/// The whole command with the network and target injected, for tests. `real`
/// is false in tests: no cache file is written and no hooks are refreshed.
pub fn run_with(
    http: &dyn Http,
    check_only: bool,
    current: &str,
    asset: &str,
    exe: &Path,
    real: bool,
) -> Result<(), String> {
    let found = check(http, current, asset)?;
    match found {
        Found::UpToDate { latest } => {
            if real {
                remember(&latest);
            }
            println!("ember {current} is up to date (latest is {latest}).");
        }
        Found::Newer(rel) => {
            if real {
                remember(&rel.tag);
            }
            if check_only {
                println!(
                    "A newer version is available: {} (you have {current}). Run `ember update` to get it.",
                    rel.tag
                );
                return Ok(());
            }
            println!("Downloading {} ...", rel.tag);
            let bytes = download_verified(http, &rel, asset)?;
            println!("Checksum matches. Installing to {} ...", exe.display());
            install(exe, &bytes)?;
            if real {
                refresh_hooks(exe);
                restart_watcher(exe);
            }
            println!("Updated ember {current} -> {}.", rel.tag);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A fake network: answers from a table and remembers what was asked.
    struct Fake {
        answers: HashMap<String, Vec<u8>>,
        asked: RefCell<Vec<String>>,
    }

    impl Http for Fake {
        fn get(&self, url: &str, _max: usize) -> Result<Vec<u8>, String> {
            self.asked.borrow_mut().push(url.to_string());
            self.answers
                .get(url)
                .cloned()
                .ok_or(format!("no answer for {url}"))
        }
    }

    fn installed(name: &str) -> (PathBuf, PathBuf) {
        let dir = temp(name);
        let exe = dir.join("ember");
        std::fs::write(&exe, b"old").unwrap();
        (dir, exe)
    }

    #[test]
    fn updating_on_its_own_installs_a_checked_release() {
        let (dir, exe) = installed("auto-ok");
        let http = fake("v0.2.0", b"new", b"new");
        let probe = |p: &Path, _: &str| {
            assert_eq!(std::fs::read(p).unwrap(), b"new");
            Ok(())
        };
        let got = auto_update(&http, "0.1.0", ASSET, &exe, LATER, &probe);
        assert_eq!(got, Ok(Some("v0.2.0".into())));
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_automatic_update_keeps_the_old_version() {
        let (dir, exe) = installed("auto-bad");
        let runs = |_: &Path, _: &str| Ok(());
        let broken = |_: &Path, _: &str| Err("doesn't start".to_string());
        let wrong_sum = fake("v0.2.0", b"new", b"other");
        assert!(auto_update(&wrong_sum, "0.1.0", ASSET, &exe, LATER, &runs).is_err());
        let good = fake("v0.2.0", b"new", b"new");
        assert!(auto_update(&good, "0.1.0", ASSET, &exe, LATER, &broken).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "left files");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_pre_release_or_draft_is_never_installed() {
        let (dir, exe) = installed("auto-pre");
        for flag in ["prerelease", "draft"] {
            let mut http = fake("v0.2.0", b"new", b"new");
            let mut json: serde_json::Value =
                serde_json::from_slice(&http.answers[&latest_url()]).unwrap();
            json[flag] = true.into();
            http.answers
                .insert(latest_url(), json.to_string().into_bytes());
            let got = auto_update(&http, "0.1.0", ASSET, &exe, LATER, &|_, _| Ok(()));
            assert!(got.is_err(), "{flag}");
            assert_eq!(http.asked.borrow().len(), 1, "downloaded a {flag}");
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Well after the fake release was published.
    const LATER: i64 = 1_800_000_000;

    #[test]
    fn a_release_waits_a_day_before_installing_itself() {
        let (dir, exe) = installed("auto-wait");
        let published = ember_core::day::parse_rfc3339("2026-01-01T00:00:00Z").unwrap();
        let ok = |_: &Path, _: &str| Ok(());
        for (date, now) in [
            (Some("2026-01-01T00:00:00Z"), published + AUTO_WAIT - 1),
            (Some("2026-01-01T00:00:00Z"), published - 5),
            (Some("yesterday"), LATER),
            (None, LATER),
        ] {
            let mut http = fake("v0.2.0", b"new", b"new");
            let mut json: serde_json::Value =
                serde_json::from_slice(&http.answers[&latest_url()]).unwrap();
            json["published_at"] = date.into();
            http.answers
                .insert(latest_url(), json.to_string().into_bytes());
            let got = auto_update(&http, "0.1.0", ASSET, &exe, now, &ok);
            assert_eq!(got, Ok(None), "{date:?} {now}");
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let http = fake("v0.2.0", b"new", b"new");
        let got = auto_update(&http, "0.1.0", ASSET, &exe, published + AUTO_WAIT, &ok);
        assert_eq!(got, Ok(Some("v0.2.0".into())));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_copy_someone_built_is_left_alone() {
        assert!(built_here(Path::new("/home/a/.cargo/bin/ember")));
        assert!(built_here(Path::new("/home/a/ember/target/release/ember")));
        assert!(!built_here(Path::new("/home/a/.local/bin/ember")));
        assert!(!built_here(Path::new("/home/target-practice/bin/ember")));
    }

    #[test]
    fn a_watcher_sees_that_its_program_was_replaced() {
        let (dir, exe) = installed("auto-program");
        let program = Program::at(exe.clone());
        assert!(!program.replaced());
        install(&exe, b"newer").unwrap();
        assert!(program.replaced());
        std::fs::remove_file(&exe).unwrap();
        assert!(!program.replaced(), "mid-swap");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_that_hangs_is_stopped() {
        let mut sleep = std::process::Command::new("sleep");
        sleep.arg("30");
        let got = output_within(&mut sleep, Duration::from_millis(200));
        assert_eq!(got.unwrap_err(), "it did not answer in time");
    }

    #[test]
    fn automatic_updates_are_announced_once() {
        let dir = temp("auto-news");
        let first = auto_news(&dir, true).unwrap();
        assert!(first.contains("--auto off"), "{first}");
        assert_eq!(auto_news(&dir, true), None);
        std::fs::write(dir.join(AUTO_DONE), "0.1.0 v0.2.0").unwrap();
        let done = auto_news(&dir, true).unwrap();
        assert!(done.contains("from 0.1.0 to v0.2.0"), "{done}");
        assert_eq!(auto_news(&dir, true), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_desktop_app_is_never_swapped_for_the_cli() {
        assert!(is_desktop_app(Path::new("/x/Contents/MacOS/ember-app")));
        assert!(is_desktop_app(Path::new("ember-app.exe")));
        assert!(!is_desktop_app(Path::new("/usr/local/bin/ember")));
    }

    const ASSET: &str = "ember-linux-x86_64";
    const ASSET_URL: &str =
        "https://github.com/ims-asb/ember/releases/download/v0.2.0/ember-linux-x86_64";
    const SUMS_URL: &str = "https://github.com/ims-asb/ember/releases/download/v0.2.0/SHA256SUMS";

    fn release_json(tag: &str, asset_url: &str) -> Vec<u8> {
        serde_json::json!({
            "tag_name": tag,
            "published_at": "2026-01-01T00:00:00Z",
            "assets": [
                {"name": ASSET, "browser_download_url": asset_url},
                {"name": "ember-macos-arm64", "browser_download_url": "https://github.com/x/y"},
                {"name": "SHA256SUMS", "browser_download_url": SUMS_URL},
            ]
        })
        .to_string()
        .into_bytes()
    }

    fn fake(tag: &str, binary: &[u8], sums_hash_of: &[u8]) -> Fake {
        let mut answers = HashMap::new();
        answers.insert(latest_url(), release_json(tag, ASSET_URL));
        answers.insert(ASSET_URL.to_string(), binary.to_vec());
        let sums = format!(
            "{}  {ASSET}\n{}  other\n",
            sha256_hex(sums_hash_of),
            "0".repeat(64)
        );
        answers.insert(SUMS_URL.to_string(), sums.into_bytes());
        Fake {
            answers,
            asked: RefCell::new(Vec::new()),
        }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ember-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_download_draws_a_bar_and_keeps_every_byte() {
        let body = vec![7u8; 100_000];
        let mut drawn = Vec::new();
        let got = read_all(body.as_slice(), Some(100_000), Some(&mut drawn)).unwrap();
        assert_eq!(got, body);
        let drawn = String::from_utf8(drawn).unwrap();
        assert!(
            drawn.ends_with("[##############################] 100%  0.1 of 0.1 MB\n"),
            "{drawn:?}"
        );
        assert_eq!(
            bar_line(2_000_000, Some(4_000_000)),
            "[###############---------------]  50%  2.0 of 4.0 MB"
        );
        assert_eq!(bar_line(1_500_000, None), "1.5 MB");
        // More than was promised never overflows the bar.
        assert!(bar_line(9, Some(3)).contains("100%"));
    }

    #[test]
    fn a_release_is_fetched_by_version_and_checked() {
        let by_version =
            "https://api.github.com/repos/ims-asb/ember/releases/tags/v0.2.0".to_string();
        let mut http = fake("v0.2.0", b"program", b"program");
        http.answers
            .insert(by_version.clone(), release_json("v0.2.0", ASSET_URL));
        assert_eq!(
            release_binary(&http, "0.2.0", ASSET).unwrap(),
            b"program".to_vec()
        );
        assert!(release_binary(&http, "0.3.0", ASSET).is_err());

        let mut http = fake("v0.2.0", b"something else", b"program");
        http.answers
            .insert(by_version, release_json("v0.2.0", ASSET_URL));
        assert!(release_binary(&http, "0.2.0", ASSET).is_err());
    }

    #[test]
    fn picks_the_asset_for_each_target() {
        assert_eq!(asset_name("linux", "x86_64"), Some("ember-linux-x86_64"));
        assert_eq!(asset_name("linux", "aarch64"), Some("ember-linux-arm64"));
        assert_eq!(asset_name("macos", "aarch64"), Some("ember-macos-arm64"));
        assert_eq!(asset_name("macos", "x86_64"), Some("ember-macos-x86_64"));
        assert_eq!(
            asset_name("windows", "x86_64"),
            Some("ember-windows-x86_64.exe")
        );
        assert_eq!(asset_name("freebsd", "x86_64"), None);
        assert_eq!(asset_name("windows", "aarch64"), None);
    }

    #[test]
    fn asset_names_match_release_yml() {
        let yml = include_str!("../../../.github/workflows/release.yml");
        for (os, arch) in [
            ("linux", "x86_64"),
            ("linux", "aarch64"),
            ("macos", "aarch64"),
            ("macos", "x86_64"),
            ("windows", "x86_64"),
        ] {
            let name = asset_name(os, arch).unwrap();
            assert!(
                yml.contains(&format!("name: {name} ")),
                "{name} is not in release.yml"
            );
        }
    }

    #[test]
    fn versions_compare() {
        assert_eq!(parse_version("v1.2.3"), Some([1, 2, 3]));
        assert_eq!(parse_version("0.10.0"), Some([0, 10, 0]));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3-beta"), None);
        assert!(is_newer("0.1.0", "v0.2.0"));
        assert!(is_newer("0.9.0", "v0.10.0"));
        assert!(!is_newer("0.2.0", "v0.2.0"));
        assert!(!is_newer("0.3.0", "v0.2.0"));
        assert!(!is_newer("0.1.0", "nightly"));
    }

    #[test]
    fn only_github_https_urls_are_allowed() {
        for ok in [
            "https://github.com/ims-asb/ember/releases/download/v1/x",
            "https://objects.githubusercontent.com/abc?x=1",
            "https://api.github.com/repos/ims-asb/ember/releases/latest",
            "https://GitHub.com/x",
        ] {
            assert!(url_allowed(ok), "{ok}");
        }
        for bad in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://evil.example/github.com/x",
            "https://github.com@evil.example/x",
            "https://evil.example@github.com/x",
            "https://github.com:8443/x",
            "https://evilgithub.com/x",
            "https://sub.github.com/x",
            "ftp://github.com/x",
            "file:///etc/passwd",
            "https://github.com\\@evil.example/",
            "",
        ] {
            assert!(!url_allowed(bad), "{bad}");
        }
    }

    #[test]
    fn checksum_lines_parse() {
        let h1 = "a".repeat(64);
        let h2 = "B".repeat(64);
        let text = format!(
            "{h1}  ember-linux-x86_64\n{h2} *ember-windows-x86_64.exe\n{h1}  ./dot\nshort  bad\n\n"
        );
        let m = parse_sums(&text);
        assert_eq!(m["ember-linux-x86_64"], h1);
        assert_eq!(m["ember-windows-x86_64.exe"], "b".repeat(64));
        assert_eq!(m["dot"], h1);
        assert_eq!(m.len(), 3);
    }

    #[test]
    fn a_mismatch_or_missing_line_is_refused() {
        let good = b"binary".to_vec();
        let sums = format!("{}  {ASSET}\n", sha256_hex(&good));
        assert!(verify(&good, ASSET, &sums).is_ok());
        let err = verify(b"tampered", ASSET, &sums).unwrap_err();
        assert!(err.contains("does not match"));
        assert!(verify(&good, "ember-macos-arm64", &sums)
            .unwrap_err()
            .contains("no line"));
        assert!(verify(&good, ASSET, "").is_err());
        assert!(verify(b"", ASSET, &format!("{}  {ASSET}\n", sha256_hex(b""))).is_err());
    }

    #[test]
    fn check_finds_a_newer_release() {
        let http = fake("v0.2.0", b"new", b"new");
        match check(&http, "0.1.0", ASSET).unwrap() {
            Found::Newer(r) => {
                assert_eq!(r.tag, "v0.2.0");
                assert_eq!(r.asset_url, ASSET_URL);
                assert_eq!(r.sums_url, SUMS_URL);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            check(&http, "0.2.0", ASSET).unwrap(),
            Found::UpToDate {
                latest: "v0.2.0".into()
            }
        );
        assert!(check(&http, "0.1.0", "ember-windows-x86_64.exe")
            .unwrap_err()
            .contains("no file named"));
    }

    #[test]
    fn a_release_pointing_off_github_is_refused() {
        let mut http = fake("v0.2.0", b"new", b"new");
        http.answers.insert(
            latest_url(),
            release_json("v0.2.0", "https://evil.example/ember-linux-x86_64"),
        );
        assert!(check(&http, "0.1.0", ASSET)
            .unwrap_err()
            .contains("won't use"));
    }

    #[test]
    fn download_checks_the_hash() {
        let ok = fake("v0.2.0", b"new", b"new");
        let Found::Newer(rel) = check(&ok, "0.1.0", ASSET).unwrap() else {
            panic!()
        };
        assert_eq!(download_verified(&ok, &rel, ASSET).unwrap(), b"new");

        let bad = fake("v0.2.0", b"evil", b"new");
        let err = download_verified(&bad, &rel, ASSET).unwrap_err();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn unix_swap_replaces_the_file_and_leaves_nothing_behind() {
        let dir = temp("unix");
        let exe = dir.join("ember");
        std::fs::write(&exe, "old").unwrap();
        swap_unix(&exe, b"new binary").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new binary");
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(names.len(), 1, "no temp file left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "still executable");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_swap_keeps_the_old_binary_as_dot_old() {
        let dir = temp("win");
        let exe = dir.join("ember.exe");
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(dir.join("ember.exe.old"), "older").unwrap();
        swap_windows(&exe, b"new binary").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new binary");
        assert_eq!(std::fs::read(dir.join("ember.exe.old")).unwrap(), b"old");
        assert!(!dir.join("ember.exe.update-tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_swap_works_while_the_last_old_binary_still_runs() {
        let dir = temp("win-busy");
        let exe = dir.join("ember.exe");
        std::fs::write(&exe, "old").unwrap();
        // Can't be deleted or replaced, like a program that runs on Windows.
        std::fs::create_dir_all(dir.join("ember.exe.old").join("busy")).unwrap();
        swap_windows(&exe, b"new binary").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new binary");
        assert_eq!(std::fs::read(dir.join("ember.exe.old2")).unwrap(), b"old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_swap_leaves_the_old_binary_alone() {
        let dir = temp("fail");
        let exe = dir.join("missing-dir").join("ember");
        assert!(swap_unix(&exe, b"x").is_err());
        assert!(swap_windows(&exe, b"x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_whole_update_runs_against_a_fake_binary() {
        let dir = temp("full");
        let exe = dir.join("ember");
        std::fs::write(&exe, "old").unwrap();

        // --check changes nothing.
        let http = fake("v0.2.0", b"new", b"new");
        run_with(&http, true, "0.1.0", ASSET, &exe, false).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        assert_eq!(http.asked.borrow().len(), 1, "only the release lookup");

        // A tampered download is refused and the binary stays.
        let bad = fake("v0.2.0", b"evil", b"new");
        assert!(run_with(&bad, false, "0.1.0", ASSET, &exe, false).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");

        // The real thing.
        run_with(&http, false, "0.1.0", ASSET, &exe, false).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");

        // Already current: nothing is downloaded.
        let http = fake("v0.2.0", b"new", b"new");
        run_with(&http, false, "0.2.0", ASSET, &exe, false).unwrap();
        assert_eq!(http.asked.borrow().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_notice_shows_only_a_newer_cached_version() {
        let dir = temp("cached");
        assert_eq!(cached_newer(&dir, "0.1.0"), None);
        let file = dir.join("update_check.json");
        std::fs::write(&file, r#"{"checked_at":1,"latest":"v0.2.0"}"#).unwrap();
        assert_eq!(cached_newer(&dir, "0.1.0").as_deref(), Some("v0.2.0"));
        assert_eq!(cached_newer(&dir, "0.2.0"), None);
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(cached_newer(&dir, "0.1.0"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn looks_up_at_most_once_a_day_even_when_offline() {
        let dir = temp("claim");
        assert!(claim_lookup(&dir, 1_000_000));
        // No answer was ever saved (offline), and it still waits a day.
        assert!(!claim_lookup(&dir, 1_000_000 + NOTICE_EVERY - 1));
        assert!(claim_lookup(&dir, 1_000_000 + NOTICE_EVERY));
        // A clock set back doesn't silence it for good.
        assert!(claim_lookup(&dir, 500));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_made_for_the_lookup_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp("mode");
        let dir = root.join(".ember");
        assert!(claim_lookup(&dir, 1_000_000));
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_lookup_is_one_request_for_the_version() {
        let http = fake("v0.2.0", b"new", b"new");
        assert_eq!(latest_tag(&http).unwrap(), "v0.2.0");
        assert_eq!(*http.asked.borrow(), vec![latest_url()]);
        assert!(latest_tag(&fake("nightly", b"", b"")).is_err());
    }

    #[test]
    fn finds_tools_with_an_ember_hook() {
        let home = temp("home");
        let claude = home.join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join("settings.json"),
            r#"{"hooks":{"Stop":[{"hooks":[{"command":"\"/x/ember\" hook claude-code"}]}]}}"#,
        )
        .unwrap();
        let gemini = home.join(".gemini");
        std::fs::create_dir_all(&gemini).unwrap();
        std::fs::write(gemini.join("settings.json"), r#"{"model":"x"}"#).unwrap();
        std::env::remove_var("COPILOT_HOME");
        assert_eq!(installed_tools(&home), vec!["claude-code"]);
        // A plugin from an older ember is found, somebody else's file is not.
        let opencode = crate::setup::hook_file_under(&home, "opencode");
        std::fs::create_dir_all(opencode.parent().unwrap()).unwrap();
        let older = crate::setup::opencode_plugin(None, "/x/ember").unwrap() + "// old\n";
        std::fs::write(&opencode, older).unwrap();
        let kilo = crate::setup::hook_file_under(&home, "kilo");
        std::fs::create_dir_all(kilo.parent().unwrap()).unwrap();
        std::fs::write(&kilo, "export const Mine = 1\n").unwrap();
        assert_eq!(installed_tools(&home), vec!["claude-code", "opencode"]);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
