// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember wakatime on|off|status`: let WakaTime/Hackatime editor plugins send to
//! Ember as well as to where they sent before, and put the old settings back.
//!
//! Only `api_url` and `api_key` in `[settings]` of `~/.wakatime.cfg` are
//! touched. They then name a small process of Ember's on this computer (see
//! [`crate::relay`]), which sends everything on to both places. The file as it
//! was before is saved in the Ember data folder so `off` can restore it exactly.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{autostart, control, relay, setup, store, sync};

pub(crate) const BACKUP: &str = "wakatime-backup.json";

/// Where wakatime-cli reads its settings, in its own order: `$WAKATIME_HOME`,
/// then `~/.wakatime.cfg` if it exists, then the XDG file if it exists. When
/// neither file exists, `~/.wakatime.cfg` (older plugins read only that one).
fn cfg_path_for(wakatime_home: Option<OsString>, home: &Path, xdg: Option<OsString>) -> PathBuf {
    if let Some(wh) = wakatime_home.filter(|v| !v.is_empty()) {
        let wh = PathBuf::from(wh);
        let dir = match wh.strip_prefix("~") {
            Ok(rest) => home.join(rest),
            Err(_) => wh,
        };
        return dir.join(".wakatime.cfg");
    }
    let plain = home.join(".wakatime.cfg");
    if plain.exists() {
        return plain;
    }
    let base = match xdg.map(PathBuf::from) {
        Some(x) if x.is_absolute() => x,
        _ => home.join(".config"),
    };
    let xdg_file = base.join("wakatime").join("wakatime.cfg");
    if xdg_file.exists() {
        xdg_file
    } else {
        plain
    }
}

pub(crate) fn cfg_path() -> Result<PathBuf, String> {
    Ok(cfg_path_for(
        std::env::var_os("WAKATIME_HOME"),
        &setup::home()?,
        std::env::var_os("XDG_CONFIG_HOME"),
    ))
}

/// A missing file is empty. Any other read error is an error: a file we
/// could not read must never be overwritten.
fn read_cfg(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!(
            "Could not read {}: {e}. Nothing was changed.",
            path.display()
        )),
    }
}

/// The host part of a URL, with control characters removed.
pub(crate) fn host_of(url: &str) -> String {
    let t = url.trim();
    let t = t.split_once("://").map_or(t, |(_, r)| r);
    let h = t.split('/').next().unwrap_or("");
    h.chars().filter(|c| !c.is_control()).collect()
}

/// Where editor time went before Ember, or an empty key when only the plugins can
/// read it: it is in a command or an environment variable. `None`: nowhere.
fn target_in(text: &str, env_key: bool) -> Option<relay::Target> {
    let value = |k: &str| get(text, k).filter(|v| !v.is_empty());
    let hidden = value("api_key_vault_cmd").is_some() || env_key;
    let key = value("api_key").or_else(|| value("apikey"));
    if key.is_none() && !hidden {
        return None;
    }
    let url = value("api_url").unwrap_or_else(|| "https://api.wakatime.com/api/v1".into());
    // wakatime-cli takes addresses with these on the end too.
    let mut url = url.trim_end_matches('/');
    for end in [
        ".bulk",
        "/users/current/heartbeats",
        "/heartbeats",
        "/heartbeat",
    ] {
        url = url.strip_suffix(end).unwrap_or(url);
    }
    Some(relay::Target {
        url: url.trim_end_matches('/').to_string(),
        key: key.unwrap_or_default(),
    })
}

/// Whether a line starts the `[settings]` section.
fn is_settings(line: &str) -> bool {
    line.trim_start_matches('\u{feff}').trim() == "[settings]"
}

/// A setting's name, from a line that sets one. As wakatime-cli reads it, the name
/// ends at the first `=` or `:`.
fn split(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if is_comment(line) {
        return None;
    }
    let (name, value) = line.split_once(['=', ':'])?;
    Some((name.trim(), value.trim()))
}

/// A setting's value as wakatime-cli reads it: what is between quotes, or else
/// up to a comment on the same line.
fn plain(value: &str) -> &str {
    let quoted = ['"', '\'']
        .into_iter()
        .find_map(|q| value.strip_prefix(q)?.split_once(q));
    match quoted {
        Some((inside, after)) if after.trim().is_empty() || is_comment(after) => inside,
        _ => value.split(['#', ';']).next().unwrap_or_default().trim(),
    }
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with(['#', ';'])
}

/// The value of `key` in the `[settings]` section, if set. The last one counts when
/// there are more, as for wakatime-cli.
pub(crate) fn get(text: &str, key: &str) -> Option<String> {
    let line = line_of(text, key)?;
    split(&line).map(|(_, v)| plain(v).to_string())
}

/// The keys in `[project_api_key]`, which gives some projects a key of their own.
pub(crate) fn project_keys(text: &str) -> Vec<String> {
    let mut inside = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            inside = t == "[project_api_key]";
        } else if let (true, Some((_, key))) = (inside, t.rsplit_once('=')) {
            let key = key.trim().trim_matches('"');
            if !key.is_empty() {
                out.push(key.to_string());
            }
        }
    }
    out
}

/// The whole line that sets `key` in `[settings]`, without its line break. The last
/// one when there are more.
fn line_of(text: &str, key: &str) -> Option<String> {
    let mut in_settings = false;
    let mut found = None;
    for line in text.lines() {
        if line.trim_start_matches('\u{feff}').trim().starts_with('[') {
            in_settings = is_settings(line);
        } else if in_settings && split(line).is_some_and(|(k, _)| k == key) {
            found = Some(line.to_string());
        }
    }
    found
}

/// `text` with `key` in `[settings]` set to `value`, or removed when `value`
/// is `None`. Everything else is kept as it was.
fn set(text: &str, key: &str, value: Option<&str>) -> String {
    let line = value.map(|v| format!("{key} = {v}"));
    set_line(text, key, line.as_deref())
}

/// The same with the whole new line.
fn set_line(text: &str, key: &str, value: Option<&str>) -> String {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut out: Vec<String> = Vec::new();
    let mut in_settings = false;
    let mut seen_settings = false;
    let mut done = false;
    let mut insert_at: Option<usize> = None;
    for line in text.lines() {
        let t = line.trim_start_matches('\u{feff}').trim();
        if t.starts_with('[') {
            if in_settings && !done {
                insert_at = Some(out.len());
            }
            in_settings = is_settings(t);
            seen_settings |= in_settings;
            out.push(line.to_string());
            continue;
        }
        if in_settings && split(t).is_some_and(|(k, _)| k == key) {
            if let (Some(v), false) = (value, done) {
                out.push(v.to_string());
            }
            done = true;
            continue;
        }
        out.push(line.to_string());
    }
    if !done {
        if let Some(v) = value {
            let line = v.to_string();
            if !seen_settings {
                if out.last().is_some_and(|l| !l.is_empty()) {
                    out.push(String::new());
                }
                out.push("[settings]".into());
                out.push(line);
            } else {
                let at = insert_at.unwrap_or(out.len());
                // keep the new line right after the last settings line
                let mut at = at;
                while at > 0 && out[at - 1].trim().is_empty() {
                    at -= 1;
                }
                out.insert(at, line);
            }
        }
    }
    let mut s = out.join(end);
    s.push_str(end);
    s
}

pub(crate) fn api_url(server: &str) -> String {
    format!("{}/api/hackatime/v1", server.trim_end_matches('/'))
}

pub fn run(rest: &[&str]) -> Result<(), String> {
    let mut words: Vec<&str> = rest.to_vec();
    let yes = words.contains(&"--yes");
    words.retain(|w| *w != "--yes");
    match words.as_slice() {
        ["on"] => {
            let cfg = sync::load_config()?;
            let dir = store::ensure_dir()?;
            let env_key = std::env::var_os("WAKATIME_API_KEY").is_some_and(|v| !v.is_empty());
            let start = &|s: &relay::State| relay::start_and_wait(&dir, s);
            println!("{}", on_at(&cfg_path()?, &dir, &cfg, yes, env_key, start)?);
            let exe = store::self_path();
            if let Err(e) = setup::home().and_then(|home| autostart::install(&home, &exe)) {
                println!(
                    "It couldn't be set to start with your computer: {e}. After a restart, editor time waits until you use an AI tool or run `ember status`."
                );
            }
            Ok(())
        }
        ["off"] if !yes => off(sync::load_config().ok().as_ref()).map(|m| println!("{m}")),
        [] | ["status"] if !yes => {
            let cfg = sync::load_config().ok();
            relay::start_if_wanted();
            println!(
                "{}",
                status_at(&cfg_path()?, &store::data_dir()?, cfg.as_ref())
            );
            if let Some(lines) = crate::hackatime::status_lines(cfg.as_ref()) {
                println!("{lines}");
            }
            Ok(())
        }
        _ => Err("usage: ember wakatime [on [--yes]|off|status]".into()),
    }
}

/// Turn it off, and stop starting with the computer unless something else needs that.
pub(crate) fn off(cfg: Option<&sync::Config>) -> Result<String, String> {
    let dir = store::data_dir()?;
    let said = off_at(&cfg_path()?, &dir, cfg)?;
    drop_startup_entry(&dir);
    Ok(said)
}

/// Take the startup entry away when nothing needs it any more.
pub(crate) fn drop_startup_entry(dir: &Path) {
    if control::load(dir).is_ok_and(|c| !autostart::is_needed(dir, &c)) {
        let _ = setup::home().and_then(|home| autostart::remove(&home));
    }
}

/// `wakatime-backup.json`: the settings from before Ember.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Backup {
    /// These two are all that Ember up to 0.1.3 wrote, and all that it reads.
    api_url: Option<String>,
    api_key: Option<String>,
    /// The whole file. None when there was none.
    before: Option<String>,
    /// SHA-256 of the file as `on` left it. Still the same: `off` puts `before`
    /// back as it was.
    after: Option<String>,
    /// The address `on` gave the plugins.
    relay: Option<String>,
}

fn backup(dir: &Path) -> Result<Option<Backup>, String> {
    let path = dir.join(BACKUP);
    match std::fs::read_to_string(&path) {
        Ok(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(|e| format!("{} is damaged: {e}. Nothing was changed.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Could not read {}: {e}. Nothing was changed.",
            path.display()
        )),
    }
}

fn save_backup(dir: &Path, backup: &Backup) -> Result<(), String> {
    let text = serde_json::to_string(backup).map_err(|e| e.to_string())?;
    store::write_private(&dir.join(BACKUP), &text)
}

/// The two settings back as they were, and everything else as it is now.
fn put_back(text: &str, backup: &Backup) -> String {
    let mut text = text.to_string();
    for (key, value) in [("api_url", &backup.api_url), ("api_key", &backup.api_key)] {
        let was = backup.before.as_deref().and_then(|b| line_of(b, key));
        text = match was {
            Some(line) => set_line(&text, key, Some(&line)),
            None => set(&text, key, value.as_deref()),
        };
    }
    text
}

/// Whether the plugins' config is as Ember up to 0.1.3 left it: with the server's
/// address and Ember's own key, which no WakaTime tool since 2020 accepts.
fn is_old_style(text: &str, backup: Option<&Backup>, cfg: Option<&sync::Config>) -> bool {
    let url = get(text, "api_url").unwrap_or_default();
    let key = get(text, "api_key").unwrap_or_default();
    let token = key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit());
    cfg.is_some_and(|c| url.trim_end_matches('/') == api_url(&c.server))
        || (token && backup.is_some() && url.ends_with(relay::BASE))
}

fn on_at(
    path: &Path,
    dir: &Path,
    cfg: &sync::Config,
    yes: bool,
    env_key: bool,
    start: &dyn Fn(&relay::State) -> Result<(), String>,
) -> Result<String, String> {
    let text = read_cfg(path)?;
    let here = host_of(&cfg.server);
    let set = |k: &str| get(&text, k).is_some_and(|v| !v.is_empty());
    let stop = |k: &str, why: &str| {
        Err(format!(
            "Nothing was changed.\n{} has a line `{k}`. {why}",
            path.display()
        ))
    };
    if set("import_cfg") {
        return stop(
            "import_cfg",
            "The settings in the file it names win over what Ember writes. Move them into this one, take the line out and try again.",
        );
    }
    if set("proxy") {
        return stop(
            "proxy",
            "Editor plugins would look for Ember through that proxy and not find it. Take the line out and try again. A proxy in HTTPS_PROXY is fine.",
        );
    }
    let saved = relay::load(dir);
    let old = backup(dir)?;
    let on = |target: Option<&relay::Target>| match target {
        Some(t) => format!("{here} and {}", t.host()),
        None => here.clone(),
    };
    let relay_url = old.as_ref().and_then(|b| b.relay.as_deref());
    if relay_url.is_some() && get(&text, "api_url").as_deref() == relay_url {
        if let (Some(mut state), Some(mut old)) = (saved.clone(), old.clone()) {
            if state.is_in(&text) {
                start(&state)?;
                return Ok(format!(
                    "Already on. Editor time goes to: {}.",
                    on(state.target.as_ref())
                ));
            }
            // A new key for the old place, typed into the file or a plugin.
            let key = get(&text, "api_key").unwrap_or_default();
            if let (Some(target), false) = (&mut state.target, key.is_empty()) {
                target.key.clone_from(&key);
                old.before = old.before.map(|b| self::set(&b, "api_key", Some(&key)));
                old.api_key = Some(key);
            }
            let text = self::set(&text, "api_key", Some(&state.key));
            old.after = None;
            relay::save(dir, &state)?;
            start(&state)?;
            save_backup(dir, &old)?;
            store::write_private(path, &text)?;
            return Ok(format!(
                "Key updated. Editor time goes to: {}.",
                on(state.target.as_ref())
            ));
        }
    }
    // The file as it was before Ember: as it is now, unless an older Ember wrote it.
    let exists = path.exists();
    let before = if is_old_style(&text, old.as_ref(), Some(cfg)) {
        Some(put_back(&text, &old.unwrap_or_default()))
    } else {
        exists.then(|| text.clone())
    };
    let mut target = target_in(before.as_deref().unwrap_or_default(), env_key);
    if let Some(t) = target.take_if(|t| t.key.is_empty()) {
        let host = t.host();
        if !yes {
            return Err(format!(
                "Nothing was changed.\nEditor time goes to: {host}\nAfter this: {here}. {host} gets no new editor time, because its key comes from api_key_vault_cmd or WAKATIME_API_KEY, where Ember doesn't look.\nTo keep both, put the key in {} as api_key first.\nGo ahead without: ember wakatime on --yes",
                path.display()
            ));
        }
    }
    let state = match &saved {
        Some(s) => relay::State {
            cfg: path.to_path_buf(),
            target,
            off_at: None,
            port: relay::usable_port(s)?,
            ..s.clone()
        },
        None => relay::new_state(path, target)?,
    };
    let now = self::set(&text, "api_url", Some(&state.url()));
    let now = self::set(&now, "api_key", Some(&state.key));
    // Running first: from the moment the file changes, plugins count on it.
    relay::save(dir, &state)?;
    if let Err(e) = start(&state) {
        match &saved {
            Some(s) => relay::save(dir, s)?,
            None => relay::forget(dir),
        }
        return Err(e);
    }
    let value = |k: &str| before.as_deref().and_then(|b| get(b, k));
    save_backup(
        dir,
        &Backup {
            api_url: value("api_url"),
            api_key: value("api_key"),
            after: Some(relay::sha(&now)),
            relay: Some(state.url()),
            before: before.clone(),
        },
    )?;
    store::write_private(path, &now)?;
    Ok(format!(
        "On. Editor time goes to: {}. Undo: ember wakatime off",
        on(state.target.as_ref())
    ))
}

fn off_at(path: &Path, dir: &Path, cfg: Option<&sync::Config>) -> Result<String, String> {
    let Some(old) = backup(dir)? else {
        return Ok("Nothing to undo: `ember wakatime on` was not run.".into());
    };
    let text = read_cfg(path)?;
    let url = get(&text, "api_url");
    let ours = is_old_style(&text, Some(&old), cfg) || (url.is_some() && url == old.relay);
    let mut said = "Off. Your earlier WakaTime settings are back.".to_string();
    if !ours {
        said = "Off. Your WakaTime settings have changed since `ember wakatime on`, so they were left as they are.".into();
    } else if old.after == Some(relay::sha(&text)) {
        match &old.before {
            Some(before) => store::write_private(path, before)?,
            None => std::fs::remove_file(path)
                .map_err(|e| format!("cannot remove {}: {e}", path.display()))?,
        }
    } else {
        store::write_private(path, &put_back(&text, &old))?;
    }
    if let Some(mut state) = relay::load(dir) {
        state.off_at = Some(store::now());
        relay::save(dir, &state)?;
        if relay::is_wanted(dir) {
            said.push_str("\nWhat your editors sent before this and is still waiting is sent on in the background.");
        }
    }
    let _ = std::fs::remove_file(dir.join(BACKUP));
    Ok(said)
}

/// The relay had to take another port. True to the file: only a config that still
/// names the old one is changed.
pub(crate) fn moved(dir: &Path, was: &relay::State, now: &relay::State) -> Result<(), String> {
    let text = read_cfg(&now.cfg)?;
    if !was.is_in(&text) {
        return Ok(());
    }
    let new = set(&text, "api_url", Some(&now.url()));
    if let Some(mut old) = backup(dir)? {
        old.after = old
            .after
            .filter(|a| *a == relay::sha(&text))
            .map(|_| relay::sha(&new));
        old.relay = Some(now.url());
        save_backup(dir, &old)?;
    }
    store::write_private(&now.cfg, &new)
}

/// Said wherever the state of things shows, to people with an Ember up to 0.1.3.
const BROKEN: &str = "Editor plugins: their time reaches nobody, because WakaTime tools refuse the key an older Ember gave them. Fix: ember wakatime on";

/// One line for `ember status` and `ember auto`. None when it is off.
pub(crate) fn line(cfg: Option<&sync::Config>) -> Option<String> {
    let dir = store::data_dir().ok()?;
    line_at(&cfg_path().ok()?, &dir, cfg)
}

fn line_at(path: &Path, dir: &Path, cfg: Option<&sync::Config>) -> Option<String> {
    let text = read_cfg(path).ok()?;
    let old = backup(dir).ok()?;
    if is_old_style(&text, old.as_ref(), cfg) {
        return Some(BROKEN.into());
    }
    let state = relay::load(dir).filter(|s| s.is_in(&text))?;
    let ember = cfg.map(|c| relay::shown_host(&c.server));
    let places: Vec<String> = ember
        .into_iter()
        .chain(state.target.as_ref().map(relay::Target::host))
        .collect();
    Some(if places.is_empty() {
        "Editor plugins: they keep their time until you sign in to Ember again (ember login)".into()
    } else {
        format!(
            "Editor plugins: their time goes to {}",
            places.join(" and ")
        )
    })
}

fn status_at(path: &Path, dir: &Path, cfg: Option<&sync::Config>) -> String {
    let text = match read_cfg(path) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut out = match (line_at(path, dir, cfg), get(&text, "api_url")) {
        (Some(line), _) if line == BROKEN => {
            format!("{line}\nWhat your editors kept meanwhile is sent then too.")
        }
        (Some(line), _) => format!("on\n{line}\nUndo: ember wakatime off"),
        (None, Some(u)) => format!("off: plugins send to {}", relay::shown_host(&u)),
        (None, None) => "off: no api_url set in the WakaTime config".into(),
    };
    if let Some(state) = relay::load(dir) {
        let server = cfg.map(|c| c.server.as_str());
        for l in relay::waiting_lines(dir, &state, server) {
            out.push('\n');
            out.push_str(&l);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_settings_section_when_missing() {
        let s = set("", "api_url", Some("http://x"));
        assert_eq!(get(&s, "api_url").as_deref(), Some("http://x"));
        assert!(s.contains("[settings]"));
    }

    #[test]
    fn replaces_and_keeps_other_lines() {
        let t = "[settings]\ndebug = true\napi_url = old\n\n[other]\napi_url = keep\n";
        let s = set(t, "api_url", Some("new"));
        assert_eq!(get(&s, "api_url").as_deref(), Some("new"));
        assert!(s.contains("debug = true"));
        assert!(s.contains("[other]\napi_url = keep"));
    }

    #[test]
    fn inserts_inside_settings_not_after_other_section() {
        let t = "[settings]\ndebug = true\n\n[other]\nx = 1\n";
        let s = set(t, "api_key", Some("k"));
        assert_eq!(get(&s, "api_key").as_deref(), Some("k"));
        assert!(s.find("api_key").unwrap() < s.find("[other]").unwrap());
    }

    #[test]
    fn removes_a_key() {
        let t = "[settings]\napi_url = a\napi_key = b\n";
        let s = set(t, "api_url", None);
        assert_eq!(get(&s, "api_url"), None);
        assert_eq!(get(&s, "api_key").as_deref(), Some("b"));
    }

    #[test]
    fn on_then_off_restores_original() {
        let orig = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = old\n";
        let on = set(
            &set(orig, "api_url", Some("https://e/api/hackatime/v1")),
            "api_key",
            Some("tok"),
        );
        let off = set(
            &set(
                &on,
                "api_url",
                Some("https://hackatime.hackclub.com/api/hackatime/v1"),
            ),
            "api_key",
            Some("old"),
        );
        assert_eq!(off, orig);
    }

    // --- on / off / status against temp folders ---

    const HT: &str = "[settings]\napi_url = https://hackatime.hackclub.com/api/hackatime/v1\napi_key = ht-secret\n";

    struct Env {
        _root: PathBuf,
        cfg: PathBuf,
        dir: PathBuf,
    }

    fn env(name: &str, text: Option<&str>) -> Env {
        let root = std::env::temp_dir().join(format!("ember-wk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("data")).unwrap();
        let cfg = root.join(".wakatime.cfg");
        if let Some(t) = text {
            std::fs::write(&cfg, t).unwrap();
        }
        Env {
            dir: root.join("data"),
            cfg,
            _root: root,
        }
    }

    fn conf(server: &str, token: &str) -> sync::Config {
        sync::Config {
            server: server.into(),
            token: token.into(),
        }
    }

    const OK: &dyn Fn(&relay::State) -> Result<(), String> = &|_| Ok(());

    fn on(e: &Env) -> String {
        on_at(&e.cfg, &e.dir, &ember(), false, false, OK).unwrap()
    }

    fn ember() -> sync::Config {
        conf("https://ember.example", &"ab".repeat(32))
    }

    fn cfg_text(e: &Env) -> String {
        std::fs::read_to_string(&e.cfg).unwrap()
    }

    fn target(e: &Env) -> Option<(String, String)> {
        let t = relay::load(&e.dir).unwrap().target?;
        Some((t.url, t.key))
    }

    #[test]
    fn on_keeps_the_old_place_and_off_puts_every_byte_back() {
        const WT: &str = "https://api.wakatime.com/api/v1";
        let ht = "https://hackatime.hackclub.com/api/hackatime/v1";
        for (name, text, place) in [
            ("ht", Some(HT), Some((ht, "ht-secret"))),
            // WakaTime itself needs no address, and one older key name still works.
            ("wt", Some("[settings]\napi_key = k\n"), Some((WT, "k"))),
            ("wt-old", Some("[settings]\napikey=k"), Some((WT, "k"))),
            (
                "own",
                Some("[settings]\r\ndebug=true\r\napi_key=k\r\napi_url=http://me@10.0.0.2:3000/api/\r\n\r\n[git]\r\n x = 1"),
                Some(("http://me@10.0.0.2:3000/api", "k")),
            ),
            (
                "bulk",
                Some("\u{feff}[settings]\napi_url   = https://w.example/api/users/current/heartbeats.bulk\napi_key = k"),
                Some(("https://w.example/api", "k")),
            ),
            // Other ways to write the same, which wakatime-cli understands.
            (
                "quotes",
                Some("[settings]\napi_url = \"https://h.example/v1\"\napi_key = 'k'\n"),
                Some(("https://h.example/v1", "k")),
            ),
            (
                "comments",
                Some("[settings]\n# api_key = old\napi_url = https://h.example/v1 ; mine\napi_key = k # new\n"),
                Some(("https://h.example/v1", "k")),
            ),
            (
                "a # in quotes",
                Some("[settings]\napi_url = 'https://h.example/v1' # mine\napi_key = \"k\"\n"),
                Some(("https://h.example/v1", "k")),
            ),
            (
                "colons",
                Some("[settings]\napi_url: https://h.example/v1\napi_key: k\n"),
                Some(("https://h.example/v1", "k")),
            ),
            (
                "twice",
                Some("[settings]\napi_url = https://h.example/v1\napi_key = old\ndebug = true\napi_key = k\n"),
                Some(("https://h.example/v1", "k")),
            ),
            ("nothing-in-it", Some("[settings]\ndebug = true\n\n\n"), None),
            ("empty", Some(""), None),
            ("none", None, None),
        ] {
            let e = env(&format!("exact-{name}"), text);
            let said = on(&e);
            assert!(said.starts_with("On. Editor time goes to: ember.example"), "{said}");
            let place = place.map(|(u, k)| (u.to_string(), k.to_string()));
            assert_eq!(target(&e), place, "{name}");
            let state = relay::load(&e.dir).unwrap();
            assert!(state.is_in(&cfg_text(&e)), "{name}: {}", cfg_text(&e));
            assert_eq!(cfg_text(&e).contains("\r\n"), text.is_some_and(|t| t.contains("\r\n")));
            let said = off_at(&e.cfg, &e.dir, Some(&ember())).unwrap();
            assert!(said.contains("are back"), "{said}");
            assert_eq!(std::fs::read_to_string(&e.cfg).ok().as_deref(), text, "{name}");
            assert!(!e.dir.join(BACKUP).exists());
        }
    }

    #[test]
    fn off_keeps_what_was_edited_meanwhile() {
        let e = env(
            "edited",
            Some("[settings]\napi_url=https://h.example/v1\napi_key  =  k\n"),
        );
        on(&e);
        // As wakatime-cli rewrites it when a plugin saves a setting.
        let text = cfg_text(&e).replace("api_key =", "api_key  =") + "status_bar_enabled = true\n";
        std::fs::write(&e.cfg, text).unwrap();
        off_at(&e.cfg, &e.dir, None).unwrap();
        assert_eq!(
            cfg_text(&e),
            "[settings]\napi_url=https://h.example/v1\napi_key  =  k\nstatus_bar_enabled = true\n"
        );
    }

    #[test]
    fn off_leaves_a_newer_address_alone() {
        let e = env("newer", Some(HT));
        on(&e);
        let newer = "[settings]\napi_url = https://new.example/v1\napi_key = n\n";
        std::fs::write(&e.cfg, newer).unwrap();
        let said = off_at(&e.cfg, &e.dir, Some(&ember())).unwrap();
        assert!(said.contains("left as they are"), "{said}");
        assert_eq!(cfg_text(&e), newer);
        // On again takes the newer one as the place to keep.
        on(&e);
        assert_eq!(target(&e).unwrap().0, "https://new.example/v1");
    }

    #[test]
    fn on_again_changes_nothing_and_keeps_the_first_backup() {
        let e = env("again", Some(HT));
        on(&e);
        let (text, saved) = (cfg_text(&e), backup(&e.dir).unwrap());
        assert!(on(&e).starts_with("Already on. Editor time goes to: ember.example and hackatime"));
        // Signed in elsewhere since: the plugins' settings stay the same.
        let other = conf("https://b.example", "t2");
        on_at(&e.cfg, &e.dir, &other, false, false, OK).unwrap();
        assert_eq!((cfg_text(&e), backup(&e.dir).unwrap()), (text, saved));
        off_at(&e.cfg, &e.dir, None).unwrap();
        assert_eq!(cfg_text(&e), HT);
    }

    #[test]
    fn an_older_embers_settings_are_upgraded_and_restored() {
        for (name, before, want) in [
            (
                "ht",
                serde_json::json!({"api_url": "https://hackatime.hackclub.com/api/hackatime/v1", "api_key": "ht-secret"}),
                HT,
            ),
            (
                "none",
                serde_json::json!({"api_url": null, "api_key": null}),
                "[settings]\n",
            ),
        ] {
            let c = ember();
            let old = format!(
                "[settings]\napi_url = {}\napi_key = {}\n",
                api_url(&c.server),
                c.token
            );
            let e = env(&format!("upgrade-{name}"), Some(&old));
            std::fs::write(e.dir.join(BACKUP), before.to_string()).unwrap();
            let s = status_at(&e.cfg, &e.dir, Some(&c));
            assert!(
                s.contains("reaches nobody") && s.contains("Fix: ember wakatime on"),
                "{s}"
            );
            on(&e);
            assert_eq!(target(&e).is_some(), name == "ht");
            assert!(!cfg_text(&e).contains(&c.token));
            off_at(&e.cfg, &e.dir, Some(&c)).unwrap();
            assert_eq!(cfg_text(&e), want);
            // Off without the upgrade works as it always did, signed in or not.
            std::fs::write(&e.cfg, &old).unwrap();
            std::fs::write(e.dir.join(BACKUP), before.to_string()).unwrap();
            off_at(&e.cfg, &e.dir, None).unwrap();
            assert_eq!(cfg_text(&e), want);
        }
    }

    #[test]
    fn an_older_ember_can_still_turn_it_off() {
        let e = env("downgrade", Some(HT));
        on(&e);
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(e.dir.join(BACKUP)).unwrap()).unwrap();
        assert_eq!(
            v["api_url"],
            "https://hackatime.hackclub.com/api/hackatime/v1"
        );
        assert_eq!(v["api_key"], "ht-secret");
    }

    #[test]
    fn a_new_key_typed_into_the_file_goes_to_the_old_place() {
        let e = env("newkey", Some(HT));
        on(&e);
        let state = relay::load(&e.dir).unwrap();
        std::fs::write(&e.cfg, cfg_text(&e).replace(&state.key, "ht-new")).unwrap();
        assert!(on(&e).starts_with("Key updated."));
        assert_eq!(target(&e).unwrap().1, "ht-new");
        assert!(relay::load(&e.dir).unwrap().is_in(&cfg_text(&e)));
        off_at(&e.cfg, &e.dir, None).unwrap();
        assert_eq!(cfg_text(&e), HT.replace("ht-secret", "ht-new"));
    }

    #[test]
    fn a_key_ember_cannot_read_needs_a_yes() {
        let vault = "[settings]\napi_url = https://h.example/v1\napi_key_vault_cmd = pass x\n";
        for (name, text, env_key) in [("vault", vault, false), ("env", "[settings]\n", true)] {
            let e = env(name, Some(text));
            let err = on_at(&e.cfg, &e.dir, &ember(), false, env_key, OK).unwrap_err();
            assert!(err.contains("gets no new editor time"), "{err}");
            assert!(!err.contains("pass x"));
            assert_eq!(cfg_text(&e), text);
            assert!(!e.dir.join(BACKUP).exists() && relay::load(&e.dir).is_none());
            on_at(&e.cfg, &e.dir, &ember(), true, env_key, OK).unwrap();
            assert_eq!(target(&e), None);
        }
        // With the key in the file too, that one counts for the plugins as well.
        let e = env("env-and-file", Some(HT));
        on_at(&e.cfg, &e.dir, &ember(), false, true, OK).unwrap();
        assert!(target(&e).is_some());
    }

    #[test]
    fn nothing_changes_when_it_cannot_work() {
        for line in ["import_cfg = ~/x.cfg", "proxy = http://u:p@10.0.0.1:80"] {
            let text = format!("{HT}{line}\n");
            let e = env("cannot", Some(&text));
            let err = on_at(&e.cfg, &e.dir, &ember(), true, false, OK).unwrap_err();
            assert!(
                err.starts_with("Nothing was changed") && !err.contains("u:p"),
                "{err}"
            );
            assert_eq!(cfg_text(&e), text);
            assert!(relay::load(&e.dir).is_none());
        }
        let e = env("nostart", Some(HT));
        let fails = &|_: &relay::State| Err("did not start".to_string());
        assert!(on_at(&e.cfg, &e.dir, &ember(), false, false, fails).is_err());
        assert_eq!(cfg_text(&e), HT);
        assert!(!e.dir.join(BACKUP).exists() && relay::load(&e.dir).is_none());
    }

    #[test]
    fn another_port_is_told_to_the_plugins() {
        let e = env("moved", Some(HT));
        on(&e);
        let was = relay::load(&e.dir).unwrap();
        let now = relay::State {
            port: was.port + 1,
            ..was.clone()
        };
        relay::save(&e.dir, &now).unwrap();
        moved(&e.dir, &was, &now).unwrap();
        assert!(now.is_in(&cfg_text(&e)));
        assert!(on(&e).starts_with("Already on"));
        off_at(&e.cfg, &e.dir, None).unwrap();
        assert_eq!(cfg_text(&e), HT);
        // Turned off meanwhile: not touched.
        moved(&e.dir, &was, &now).unwrap();
        assert_eq!(cfg_text(&e), HT);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_cfg_is_never_overwritten() {
        let e = env("nonutf", None);
        std::fs::write(&e.cfg, [0xff, 0xfe, 0x00]).unwrap();
        let err = on_at(&e.cfg, &e.dir, &ember(), true, false, OK).unwrap_err();
        assert!(err.contains("Nothing was changed"));
        std::fs::write(e.dir.join(BACKUP), "{}").unwrap();
        assert!(off_at(&e.cfg, &e.dir, None).is_err());
        assert_eq!(std::fs::read(&e.cfg).unwrap(), vec![0xff, 0xfe, 0x00]);
        assert!(status_at(&e.cfg, &e.dir, None).contains("Could not read"));
    }

    #[test]
    fn status_shows_both_places_and_never_a_key() {
        let e = env("status", Some(HT));
        on(&e);
        let s = status_at(&e.cfg, &e.dir, Some(&ember()));
        assert!(
            s.contains("ember.example and hackatime.hackclub.com"),
            "{s}"
        );
        let state = relay::load(&e.dir).unwrap();
        assert!(!s.contains("ht-secret") && !s.contains(&state.key));
        let shown = format!("{:?}", state.target);
        assert!(!shown.contains("ht-secret"), "{shown}");
        off_at(&e.cfg, &e.dir, None).unwrap();
        assert!(status_at(&e.cfg, &e.dir, None).starts_with("off: plugins send to hackatime"));
    }

    #[test]
    fn keys_of_single_projects_are_found() {
        let text = "[settings]\nx = 1\n[project_api_key]\n^/work/a=b = k1\nC:\\\\w = \"k2\"\n[git]\ny = 2\n";
        assert_eq!(project_keys(text), ["k1", "k2"]);
    }

    #[test]
    fn config_path_order() {
        let root = std::env::temp_dir().join(format!("ember-wk-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".config/wakatime")).unwrap();
        // WAKATIME_HOME wins; empty is ignored; "~" expands.
        assert_eq!(
            cfg_path_for(Some("/w".into()), &root, None),
            PathBuf::from("/w/.wakatime.cfg")
        );
        assert_eq!(
            cfg_path_for(Some("~/w".into()), &root, None),
            root.join("w/.wakatime.cfg")
        );
        assert_eq!(
            cfg_path_for(Some("".into()), &root, None),
            root.join(".wakatime.cfg")
        );
        // only the XDG file exists: use it
        std::fs::write(root.join(".config/wakatime/wakatime.cfg"), "").unwrap();
        assert_eq!(
            cfg_path_for(None, &root, None),
            root.join(".config/wakatime/wakatime.cfg")
        );
        // the home file wins once it exists
        std::fs::write(root.join(".wakatime.cfg"), "").unwrap();
        assert_eq!(cfg_path_for(None, &root, None), root.join(".wakatime.cfg"));
        // nothing exists: home file
        let empty = root.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            cfg_path_for(None, &empty, None),
            empty.join(".wakatime.cfg")
        );
    }
}
