// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember kindle share`: put one timelapse on your Ember server behind a link.
//!
//! This is the only part of Kindle that sends pictures anywhere. It makes the
//! exact video first, opens it for you, says who could see it, and uploads
//! only after you type `share` in a terminal. There is no flag to skip that, so
//! a script or an AI tool can't share your screen for you by accident.

use std::fs;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use ember_core::lapse::{sha256_hex, Frame};
use ember_core::utc_minute;
use serde::{Deserialize, Serialize};

use crate::kindle::{checked_report, flag, low_priority, read_frames, saved_apps, session_dir};
use crate::{appctl, store, sync};

const FPS: usize = 24;

/// Sizes and qualities to try, best first, until the video fits the limit.
const TRIES: [(&str, &str); 3] = [("1600:900", "28"), ("1280:720", "30"), ("1280:720", "36")];

/// What the server says about its limits, and the links you have there.
#[derive(Deserialize)]
struct Offer {
    enabled: bool,
    username: String,
    max_bytes: u64,
    max_links: usize,
    default_days: i64,
    max_days: i64,
    links: Vec<Link>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
struct Link {
    id: String,
    bytes: u64,
    secs: i64,
    sha256: String,
    expires_at: i64,
}

/// A link as this computer remembers it. The server keeps only a hash of the
/// address, so this file is the only list of the addresses themselves.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Known {
    server: String,
    id: String,
    url: String,
    name: String,
    expires_at: i64,
}

#[derive(Deserialize)]
struct Shared {
    id: String,
    url: String,
    expires_at: i64,
}

/// These commands decide what other people can see, so a flag that means
/// nothing here is an error instead of being ignored.
fn only(args: &[&str], valued: &[&str], switches: &[&str]) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        if valued.contains(&args[i]) {
            i += 2;
        } else if switches.contains(&args[i]) {
            i += 1;
        } else {
            let all = [valued, switches].concat().join(", ");
            return Err(format!(
                "`{}` doesn't work here. This command takes {all}",
                args[i]
            ));
        }
    }
    Ok(())
}

/// Your login, if its server can be trusted with a recording of your screen:
/// https, or a server on this computer.
fn login() -> Result<sync::Config, String> {
    let mut cfg = sync::load_config()?;
    cfg.server = appctl::clean_server(&cfg.server)
        .map_err(|_| "your server's address isn't https, so a timelapse can't go there safely")?;
    Ok(cfg)
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // Never carry a video or a token on to some other address.
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

type Answer = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

/// The status and body, or what went wrong on the way.
fn read(cfg: &sync::Config, answer: Answer) -> Result<(u16, String), String> {
    let mut res = answer.map_err(|e| format!("could not reach {}: {e}", cfg.server))?;
    let status = res.status().as_u16();
    let body = res
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("{} stopped answering: {e}", cfg.server))?;
    Ok((status, body))
}

fn refused(status: u16, body: &str) -> String {
    match status {
        401 => sync::REVOKED_HINT.to_string(),
        _ => format!("the server said no ({status}): {}", body.trim()),
    }
}

fn offer(cfg: &sync::Config) -> Result<Offer, String> {
    let answer = agent(Duration::from_secs(20))
        .get(format!("{}/api/timelapses", cfg.server))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call();
    match read(cfg, answer)? {
        (200, body) => serde_json::from_str(&body)
            .map_err(|_| "the server's reply was not understood".to_string()),
        (404, _) => {
            Err("this Ember server is too old for timelapse links; it needs an update first".into())
        }
        (status, body) => Err(refused(status, &body)),
    }
}

/// Delete one link by its id. A link that is already gone counts as done.
fn delete(cfg: &sync::Config, id: &str) -> Result<(), String> {
    if !is_hex(id) {
        return Err("the server's reply was not understood".into());
    }
    let answer = agent(Duration::from_secs(20))
        .delete(format!("{}/api/timelapses/{id}", cfg.server))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .call();
    match read(cfg, answer)? {
        (200 | 404, _) => Ok(()),
        (status, body) => Err(refused(status, &body)),
    }
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// ---- what this computer remembers -----------------------------------------

fn known_path() -> Result<PathBuf, String> {
    Ok(store::data_dir()?.join("kindle").join("links.json"))
}

fn load_known() -> Result<Vec<Known>, String> {
    let path = known_path()?;
    match fs::read_to_string(&path) {
        Ok(t) => {
            serde_json::from_str(&t).map_err(|e| format!("{} is damaged: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Written whole to the side first, so a full disk can't lose the old list.
fn save_known(list: &[Known]) -> Result<(), String> {
    let path = known_path()?;
    let next = path.with_extension("json.new");
    let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    store::write_private(&next, &text)?;
    fs::rename(&next, &path).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Drop what this server no longer has.
fn forget_gone(known: Vec<Known>, server: &str, live: &[Link]) -> Vec<Known> {
    known
        .into_iter()
        .filter(|k| k.server != server || live.iter().any(|l| l.id == k.id))
        .collect()
}

// ---- making the video -----------------------------------------------------

/// The ffmpeg command line for the video to share: only the pictures in the
/// log, no sound, and none of the notes ffmpeg would add about this computer.
fn video_args(frames: &Path, count: usize, size: &str, crf: &str, out: &Path) -> Vec<String> {
    let filter = format!(
        "scale={size}:force_original_aspect_ratio=decrease,pad={size}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    );
    let (fps, count) = (FPS.to_string(), count.to_string());
    let from = frames.join("%06d.png").to_string_lossy().into_owned();
    let mut v: Vec<String> = [
        "-nostdin",
        "-y",
        "-loglevel",
        "error",
        "-framerate",
        &fps,
        "-i",
        &from,
        "-frames:v",
        &count,
        "-map",
        "0:v:0",
        "-map_metadata",
        "-1",
        "-an",
        "-vf",
        &filter,
        "-c:v",
        "libx264",
        "-crf",
        crf,
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        "-fflags",
        "+bitexact",
        "-flags:v",
        "+bitexact",
        "-f",
        "mp4",
    ]
    .map(String::from)
    .into();
    v.push(out.to_string_lossy().into_owned());
    v
}

/// The video that will be shown and, after a yes, sent. Removed when this is
/// dropped: your pictures stay, this copy doesn't.
struct Video {
    path: PathBuf,
    bytes: u64,
    sha256: String,
}

impl Drop for Video {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn make_video(dir: &Path, count: usize, max_bytes: u64, low_cpu: bool) -> Result<Video, String> {
    let mut video = Video {
        path: dir.join("share.mp4"),
        bytes: 0,
        sha256: String::new(),
    };
    for (size, crf) in TRIES {
        // Made here first, so ffmpeg fills a file that only you can open.
        store::write_private(&video.path, "")?;
        let args = video_args(&dir.join("frames"), count, size, crf, &video.path);
        let (prog, args) = if low_cpu && cfg!(unix) {
            low_priority("ffmpeg", &args)
        } else {
            ("ffmpeg".to_string(), args)
        };
        let done = Command::new(prog).args(args).status().map_err(|_| {
            "ffmpeg is needed to build the video; install it from ffmpeg.org".to_string()
        })?;
        if !done.success() {
            return Err("ffmpeg could not build the video".into());
        }
        let made = fs::metadata(&video.path).map_err(|e| e.to_string())?.len();
        if made <= max_bytes {
            let data = fs::read(&video.path).map_err(|e| e.to_string())?;
            video.bytes = data.len() as u64;
            video.sha256 = sha256_hex(&data);
            return Ok(video);
        }
    }
    Err(format!(
        "even a small version of this timelapse is over the server's limit of {}. \
         Record a shorter one, or share the video from `ember kindle stitch` yourself.",
        megabytes(max_bytes)
    ))
}

/// Rounded up, so it never says 0.
fn megabytes(bytes: u64) -> String {
    let tenths = (bytes * 10).div_ceil(1 << 20);
    if tenths.is_multiple_of(10) {
        format!("{} MB", tenths / 10)
    } else {
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

fn length(secs: i64) -> String {
    match (secs / 60, secs % 60) {
        (0, s) => format!("{s} s"),
        (m, s) => format!("{m} min {s} s"),
    }
}

// ---- asking ---------------------------------------------------------------

struct Preview<'a> {
    name: &'a str,
    path: &'a Path,
    bytes: u64,
    frames: &'a [Frame],
    camera: bool,
    apps: Option<&'a [String]>,
    server: &'a str,
    username: &'a str,
    days: i64,
    deleted: String,
}

/// Everything to know before saying yes, in plain words.
fn preview(p: &Preview) -> String {
    let secs = p.frames.len().div_ceil(FPS) as i64;
    let first = p.frames.iter().map(|f| f.t).min().unwrap_or(0);
    let last = p.frames.iter().map(|f| f.t).max().unwrap_or(0);
    let shows = match p.apps {
        Some(apps) => format!(
            "only the windows of {}, and everything in them",
            apps.join(", ")
        ),
        None => "your WHOLE SCREEN, with every window and message that was on it".into(),
    };
    let camera = if p.camera {
        "\n  Camera:    left out. Your camera pictures are not in this video."
    } else {
        ""
    };
    format!(
        "Nothing has been uploaded yet. Watch this video to the end first:

  {path}

  Timelapse: {name}, {n} pictures from {from} to {to}
  Video:     {length}, {size}
  It shows:  {shows}{camera}

Look for anything you wouldn't show a stranger:
  - your full name, face, school, address or phone number
  - chats and emails, and other people's names, faces or messages
  - passwords, keys, and private tabs or files
One picture is enough: anyone can pause the video. Ember can't cut a part out,
so if you see something, say no and record a new one.

If you share it:
  - it goes to {server}
  - anyone with the link can watch it, without signing in, and can pass it on
  - the page says it is by {username}
  - the server deletes it after {days} day{s}, on {deleted}
  - you can delete it sooner with `ember kindle unshare`, but not copies that
    someone already saved
If you're under 18, ask a parent or guardian first. If it shows someone else,
ask them first.
",
        path = p.path.display(),
        name = p.name,
        n = p.frames.len(),
        from = utc_minute(first),
        to = utc_minute(last),
        length = length(secs),
        size = megabytes(p.bytes),
        server = p.server,
        username = p.username,
        days = p.days,
        s = if p.days == 1 { "" } else { "s" },
        deleted = p.deleted,
    )
}

/// Only the whole word counts. A `y` typed out of habit doesn't.
fn is_share(answer: &str) -> bool {
    answer.trim().eq_ignore_ascii_case("share")
}

fn ask() -> Result<bool, String> {
    eprint!("Watched it, and want to share it? Type share to upload it, anything else to stop: ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    Ok(is_share(&answer))
}

// ---- the commands ---------------------------------------------------------

pub fn share(args: &[&str]) -> Result<(), String> {
    only(args, &["--name", "--days"], &["--low-cpu"])?;
    let dir = session_dir(args)?;
    let name = flag(args, "--name")?.unwrap_or("default");
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(
            "nothing was shared. Sharing a recording of your screen needs you to watch it and \
             say yes, so run this yourself in a terminal."
                .into(),
        );
    }
    let cfg = login()?;
    // Ask the server before the slow part, so a no comes early.
    let offer = offer(&cfg)?;
    if !offer.enabled {
        return Err(format!(
            "timelapse links are turned off on {}. Whoever runs it can turn them on. \
             You can still share the video from `ember kindle stitch` yourself.",
            cfg.server
        ));
    }
    if offer.links.len() >= offer.max_links {
        return Err(format!(
            "you already have {} links, the most this server allows. See them with \
             `ember kindle links` and delete one with `ember kindle unshare`.",
            offer.links.len()
        ));
    }
    let days = match flag(args, "--days")? {
        None => offer.default_days,
        Some(v) => v
            .parse()
            .ok()
            .filter(|d| (1..=offer.max_days).contains(d))
            .ok_or(format!("--days must be from 1 to {}", offer.max_days))?,
    };
    // A damaged list would lose the new link's address, so read it now.
    load_known()?;

    let report = checked_report(&dir)?;
    let frames: Vec<Frame> = read_frames(&dir)?.into_iter().take(report.frames).collect();
    println!("Making the video. Nothing is uploaded yet.");
    let low = args.contains(&"--low-cpu");
    let video = make_video(&dir, frames.len(), offer.max_bytes, low)?;
    let apps = saved_apps(&dir)?;
    println!(
        "\n{}",
        preview(&Preview {
            name,
            path: &video.path,
            bytes: video.bytes,
            frames: &frames,
            camera: report.camera_frames > 0,
            apps: apps.as_deref(),
            server: &cfg.server,
            username: &offer.username,
            days,
            deleted: utc_minute(store::now() + days * 86_400),
        })
    );
    sync::open_in_browser(&video.path.to_string_lossy());
    if !ask()? {
        println!("Stopped. Nothing was uploaded, and this copy of the video was deleted.");
        return Ok(());
    }

    // Send the bytes you were shown, or nothing.
    let data = fs::read(&video.path).map_err(|e| format!("cannot read the video: {e}"))?;
    if sha256_hex(&data) != video.sha256 {
        return Err("the video changed after you were shown it, so nothing was uploaded".into());
    }
    println!("Uploading {}...", megabytes(video.bytes));
    let shared = upload(&cfg, &data, &video.sha256, days, &offer.links)?;
    let url = format!("{}{}", cfg.server, shared.url);
    println!("\nShared: {url}");
    println!(
        "It works until {}. Delete it sooner: ember kindle unshare --name {name}",
        utc_minute(shared.expires_at)
    );
    let mut known = forget_gone(load_known()?, &cfg.server, &offer.links);
    known.push(Known {
        server: cfg.server,
        id: shared.id,
        url,
        name: name.to_string(),
        expires_at: shared.expires_at,
    });
    save_known(&known).map_err(|e| format!("copy the link now, it could not be saved here: {e}"))
}

/// Upload, and don't leave a link behind that nobody knows the address of.
fn upload(
    cfg: &sync::Config,
    data: &[u8],
    sha256: &str,
    days: i64,
    before: &[Link],
) -> Result<Shared, String> {
    let answer = agent(Duration::from_secs(16 * 60))
        .post(format!(
            "{}/api/timelapses?days={days}&sha256={sha256}",
            cfg.server
        ))
        .header("Authorization", format!("Bearer {}", cfg.token))
        .header("Content-Type", "video/mp4")
        // Lets the server say no before the whole video has been sent.
        .header("Expect", "100-continue")
        .send(data);
    let lost = match read(cfg, answer) {
        Ok((201, body)) => match serde_json::from_str::<Shared>(&body) {
            Ok(s) if is_hex(&s.id) && s.url.strip_prefix("/t/").is_some_and(is_hex) => {
                return Ok(s)
            }
            _ => "the server's reply was not understood".to_string(),
        },
        // A proxy in front can answer 5xx after the server took the video.
        Ok((status, body)) if status < 500 => return Err(refused(status, &body)),
        Ok((status, body)) => refused(status, &body),
        Err(e) => e,
    };
    match take_back(cfg, sha256, before) {
        Ok(_) => Err(format!("{lost}\nNothing is shared. Try again later.")),
        Err(_) => Err(format!(
            "{lost}\nThe video may have arrived anyway. When the server answers again, check \
             `ember kindle links` and delete it with `ember kindle unshare`."
        )),
    }
}

/// Delete this video's new links after an upload whose answer never came.
fn take_back(cfg: &sync::Config, sha256: &str, before: &[Link]) -> Result<(), String> {
    for l in offer(cfg)?.links {
        if l.sha256 == sha256 && !before.iter().any(|b| b.id == l.id) {
            delete(cfg, &l.id)?;
        }
    }
    Ok(())
}

fn describe(link: &Link, known: &[Known], server: &str) -> String {
    let here = known.iter().find(|k| k.server == server && k.id == link.id);
    let (name, url) = match here {
        Some(k) => (k.name.as_str(), k.url.as_str()),
        None => (
            "shared from another computer",
            "(address known only on that computer)",
        ),
    };
    format!(
        "{}  {name}, {}, {}, deleted on {}\n          {url}",
        link.id,
        length(link.secs),
        megabytes(link.bytes),
        utc_minute(link.expires_at)
    )
}

pub fn links(args: &[&str]) -> Result<(), String> {
    if !args.is_empty() {
        return Err("`ember kindle links` takes no flags".into());
    }
    let cfg = login()?;
    let offer = offer(&cfg)?;
    let known = load_known()?;
    if offer.links.is_empty() {
        println!("You have no timelapse links on {}.", cfg.server);
        return Ok(());
    }
    if !offer.enabled {
        println!("Links are turned off on this server right now, so nobody can open these:");
    }
    for l in &offer.links {
        println!("{}", describe(l, &known, &cfg.server));
    }
    println!("Delete one: ember kindle unshare --link ID");
    Ok(())
}

/// Which links to delete.
#[derive(Debug, PartialEq)]
enum Which<'a> {
    All,
    Link(&'a str),
    Name(&'a str),
    TheOnlyOne,
}

fn pick<'a>(
    which: &Which,
    live: &'a [Link],
    known: &[Known],
    server: &str,
) -> Result<Vec<&'a Link>, String> {
    let here = |l: &Link| known.iter().find(|k| k.server == server && k.id == l.id);
    let found: Vec<&Link> = match which {
        Which::All => return Ok(live.iter().collect()),
        Which::Link(x) => live
            .iter()
            .filter(|l| l.id == *x || here(l).is_some_and(|k| k.url == *x))
            .collect(),
        Which::Name(n) => live
            .iter()
            .filter(|l| here(l).is_some_and(|k| k.name == *n))
            .collect(),
        Which::TheOnlyOne if live.len() > 1 => {
            return Err("you have more than one link. Say which with --link ID, --name NAME or --all; `ember kindle links` lists them".into())
        }
        Which::TheOnlyOne => live.iter().collect(),
    };
    if found.is_empty() {
        return Err("no such link; `ember kindle links` lists the ones you have".into());
    }
    Ok(found)
}

pub fn unshare(args: &[&str]) -> Result<(), String> {
    only(args, &["--name", "--link"], &["--all"])?;
    let which = match (
        args.contains(&"--all"),
        flag(args, "--link")?,
        flag(args, "--name")?,
    ) {
        (true, None, None) => Which::All,
        (false, Some(l), None) => Which::Link(l),
        (false, None, Some(n)) => Which::Name(n),
        (false, None, None) => Which::TheOnlyOne,
        _ => return Err("use only one of --all, --link and --name".into()),
    };
    let cfg = login()?;
    let offer = offer(&cfg)?;
    let known = load_known()?;
    if offer.links.is_empty() {
        println!("You have no timelapse links on {}.", cfg.server);
        return Ok(());
    }
    let chosen = pick(&which, &offer.links, &known, &cfg.server)?;
    for l in &chosen {
        delete(&cfg, &l.id)?;
        println!("Deleted {}. The link no longer works.", l.id);
    }
    let left: Vec<Link> = offer
        .links
        .iter()
        .filter(|l| !chosen.contains(l))
        .cloned()
        .collect();
    // Nothing to remember if nothing was ever saved here.
    if known.is_empty() {
        return Ok(());
    }
    save_known(&forget_gone(known, &cfg.server, &left))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(id: &str) -> Link {
        Link {
            id: id.into(),
            bytes: 1_500_000,
            secs: 75,
            sha256: "ab".into(),
            expires_at: 86_400,
        }
    }

    fn known(id: &str, name: &str, server: &str) -> Known {
        Known {
            server: server.into(),
            id: id.into(),
            url: format!("{server}/t/{id}{id}"),
            name: name.into(),
            expires_at: 86_400,
        }
    }

    fn frames() -> Vec<Frame> {
        let dir = std::env::temp_dir().join(format!("ember-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("frames")).unwrap();
        for k in 0..30 {
            let mut grab =
                |p: &Path| fs::write(p, format!("picture {k}")).map_err(|e| e.to_string());
            crate::kindle::capture_one(&dir, 1_796_360_508 + k * 60, &mut grab).unwrap();
        }
        let f = read_frames(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        f
    }

    #[test]
    fn the_preview_says_what_and_who_and_how_long() {
        let frames = frames();
        let mut p = Preview {
            name: "demo",
            path: Path::new("/x/share.mp4"),
            bytes: 3 << 20,
            frames: &frames,
            camera: true,
            apps: None,
            server: "https://ember.example",
            username: "luke",
            days: 14,
            deleted: utc_minute(1_796_360_508),
        };
        let t = preview(&p);
        for want in [
            "Nothing has been uploaded yet",
            "/x/share.mp4",
            "30 pictures from 2026-12-04 05:01 UTC to 2026-12-04 05:30 UTC",
            "2 s, 3 MB",
            "WHOLE SCREEN",
            "camera pictures are not in this video",
            "it goes to https://ember.example",
            "anyone with the link can watch it, without signing in",
            "it is by luke",
            "after 14 days, on 2026-12-04",
            "ember kindle unshare",
        ] {
            assert!(t.contains(want), "{want}\n{t}");
        }
        let apps = ["blender".to_string(), "kicad".to_string()];
        p.apps = Some(&apps);
        p.camera = false;
        p.days = 1;
        let t = preview(&p);
        assert!(t.contains("only the windows of blender, kicad"), "{t}");
        assert!(!t.contains("WHOLE SCREEN") && !t.contains("Camera"), "{t}");
        assert!(t.contains("after 1 day, on"), "{t}");
    }

    #[test]
    fn only_the_whole_word_is_a_yes() {
        assert!(is_share("share\n") && is_share(" Share \r\n"));
        for no in [
            "",
            "\n",
            "y",
            "yes",
            "s",
            "share?",
            "don't share",
            "unshare",
        ] {
            assert!(!is_share(no), "{no}");
        }
    }

    #[test]
    fn a_flag_that_means_nothing_here_stops_it() {
        only(&["--name", "x", "--days", "3"], &["--name", "--days"], &[]).unwrap();
        let e = only(&["--app", "blender"], &["--name"], &["--low-cpu"]).unwrap_err();
        assert!(e.contains("--app") && e.contains("--low-cpu"), "{e}");
        assert!(share(&["--yes"]).unwrap_err().contains("--yes"));
        assert!(unshare(&["--all", "--name", "x"])
            .unwrap_err()
            .contains("only one"));
    }

    #[test]
    fn unshare_never_guesses() {
        let (a, b) = ("https://a", "https://b");
        let live = [link("01"), link("02"), link("03")];
        // 02 is on another server, 03 was shared from another computer.
        let k = [
            known("01", "demo", a),
            known("02", "demo", b),
            known("04", "old", a),
        ];
        let ids = |w: Which| {
            pick(&w, &live, &k, a).map(|v| v.iter().map(|l| l.id.clone()).collect::<Vec<_>>())
        };
        assert_eq!(ids(Which::Name("demo")).unwrap(), ["01"]);
        assert_eq!(ids(Which::Link("03")).unwrap(), ["03"]);
        assert_eq!(ids(Which::Link("https://a/t/0101")).unwrap(), ["01"]);
        assert_eq!(ids(Which::All).unwrap().len(), 3);
        assert!(ids(Which::Name("old")).is_err());
        assert!(ids(Which::TheOnlyOne)
            .unwrap_err()
            .contains("more than one"));
        let one = pick(&Which::TheOnlyOne, &live[..1], &k, a).unwrap();
        assert_eq!(one, [&live[0]]);

        let kept = forget_gone(k.to_vec(), a, &live[..1]);
        assert_eq!(kept, k[..2]);
    }

    #[test]
    fn the_list_says_when_the_address_is_elsewhere() {
        let k = [known("01", "demo", "https://a")];
        let t = describe(&link("01"), &k, "https://a");
        assert!(
            t.contains("https://a/t/0101") && t.contains("1 min 15 s"),
            "{t}"
        );
        assert!(describe(&link("02"), &k, "https://a").contains("another computer"));
    }

    #[test]
    fn the_video_has_only_the_pictures_in_the_log() {
        let v = video_args(Path::new("/f"), 7, "1280:720", "30", Path::new("/o.mp4"));
        let has = |a: &str, b: &str| v.windows(2).any(|w| w[0] == a && w[1] == b);
        assert!(has("-frames:v", "7") && has("-map_metadata", "-1"), "{v:?}");
        assert!(v.contains(&"-an".to_string()) && !v.join(" ").contains("camera"));
        assert_eq!(v.last().unwrap(), "/o.mp4");
    }

    #[test]
    fn sizes_round_up() {
        assert_eq!(megabytes(1), "0.1 MB");
        assert_eq!(megabytes(50 << 20), "50 MB");
        assert_eq!(megabytes((50 << 20) + 1), "50.1 MB");
    }
}
