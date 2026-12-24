//! Ember's signature graphics: the day strip and the build fingerprint card.
//!
//! Both are server-rendered SVG made of bars. The bars come from the session
//! blocks the CLI syncs (`blocks` table): times, tool and project of credited
//! stretches that the *client reported*. The server range-checks them (no
//! overlaps, none in the future) but does not verify them against receipts. Only
//! the total on the card is server-verified (`verified_secs`). Nothing here
//! reads an event, a prompt, a file name or a window title.
//!
//! Public pictures follow the public blocks API: times are rounded out to a
//! quarter hour (`blocks::blur`) and the agent's own time is left out. Private
//! projects are drawn as grey bars with no label and no tool colour, so the
//! picture shows that time passed and nothing about it.

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use rusqlite::Connection;

use crate::api::{escape, hours, now, AppState};

// Brand colours.
pub(crate) const ORANGE: &str = "#FF8C37";
const RED: &str = "#EC3750";
pub(crate) const INK: &str = "#17171D";
const CREAM: &str = "#FFF6EB";
const YELLOW: &str = "#F1C40F";
const BLUE: &str = "#338EDA";
const SLATE: &str = "#8492A6";
const PRIVATE_GREY: &str = "#B5ADA3";

pub(crate) const FONT: &str = "'Phantom Sans',Figtree,system-ui,sans-serif";

/// The only tagline (the same as the README and the site).
pub const TAGLINE: &str = "Show you did it.";

const DAY: i64 = 86_400;
/// How many days the card stacks.
pub const CARD_DAYS: i64 = 7;

/// One credited stretch, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    pub from: i64,
    pub to: i64,
    pub tool: String,
    pub project: String,
    pub private: bool,
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/u/{username}/fingerprint.svg", get(fingerprint))
        .route("/u/{username}/fingerprint.png", get(fingerprint_png))
}

/// The fonts the PNG is drawn with: Figtree Bold and ExtraBold (SIL Open Font
/// License, see `assets/Figtree-LICENSE.txt`), cut down to printable ASCII so
/// they are 10 KB each. The server has no system fonts to rely on.
const FONT_DATA: [&[u8]; 2] = [
    include_bytes!("../assets/Figtree-Bold-ascii.ttf"),
    include_bytes!("../assets/Figtree-ExtraBold-ascii.ttf"),
];

/// The largest PNG the server will send.
const MAX_PNG_BYTES: usize = 512 * 1024;

/// Draw an SVG made by [`fingerprint_svg`] as a PNG. `None` if it can't.
pub fn render_png(svg: &str) -> Option<Vec<u8>> {
    use std::sync::{Arc, OnceLock};
    static FONTS: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    let fonts = FONTS.get_or_init(|| {
        let mut db = resvg::usvg::fontdb::Database::new();
        for data in FONT_DATA {
            db.load_font_data(data.to_vec());
        }
        db.set_sans_serif_family("Figtree");
        db.set_serif_family("Figtree");
        Arc::new(db)
    });
    let opt = resvg::usvg::Options {
        fontdb: fonts.clone(),
        font_family: "Figtree".into(),
        // The card makes no outside requests, whatever an SVG says.
        resources_dir: None,
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let size = tree.size().to_int_size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size.width(), size.height())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    let png = pixmap.encode_png().ok()?;
    (png.len() <= MAX_PNG_BYTES).then_some(png)
}

/// Colour bars by tool on public pages. The public blocks API leaves the tool
/// out of what it returns to strangers, so this is the one switch: with
/// `false` every public bar is Ember orange and the legend names no tools.
pub const PUBLIC_TOOL_COLOURS: bool = true;

/// Colour and legend name for a tool. Names a client made up are drawn as
/// "other", so nothing untrusted reaches the picture.
fn tool_style(tool: &str) -> (&'static str, &'static str) {
    if !PUBLIC_TOOL_COLOURS {
        return (ORANGE, "work");
    }
    match ember_core::base_tool(tool) {
        "claude-code" => (ORANGE, "claude-code"),
        "cursor" => (RED, "cursor"),
        "codex" => (YELLOW, "codex"),
        "git" => (BLUE, "git"),
        "copilot" | "gemini" | "opencode" | "vscode" | "cli" => (SLATE, "other"),
        _ => (SLATE, "other"),
    }
}

/// Credited stretches of a user's synced session blocks that touch
/// `[from, to)`, drawn the way the public blocks API shows them: times rounded
/// out to a quarter hour (`blocks::blur`), and the agent's own time left out
/// (it is never credited). Private projects keep their time but lose their
/// name and their tool.
pub fn load_bars(
    conn: &Connection,
    user: i64,
    from: i64,
    to: i64,
    only_project: Option<&str>,
) -> rusqlite::Result<Vec<Bar>> {
    let rows = crate::blocks::between(conn, user, from, to, crate::blocks::MAX_BLOCKS)?;
    let rows = rows
        .into_iter()
        .filter(|r| r.4 != "agent")
        .filter(|r| only_project.is_none_or(|p| r.2 == p))
        .collect();
    let private = crate::db::private_projects(conn, user)?;
    Ok(crate::blocks::blur(rows)
        .into_iter()
        .map(|(start, end, project, tool, _kind)| {
            let hidden = private.contains(&project);
            Bar {
                from: start,
                to: end,
                tool: if hidden { String::new() } else { tool },
                project: if hidden { String::new() } else { project },
                private: hidden,
            }
        })
        .collect())
}

/// Seconds covered by at least one bar inside `[from, to)`.
pub fn covered_secs(bars: &[Bar], from: i64, to: i64) -> i64 {
    let mut spans: Vec<(i64, i64)> = bars
        .iter()
        .map(|b| (b.from.max(from), b.to.min(to)))
        .filter(|(a, b)| b > a)
        .collect();
    spans.sort();
    let (mut total, mut end) = (0, i64::MIN);
    for (a, b) in spans {
        let a = a.max(end);
        if b > a {
            total += b - a;
        }
        end = end.max(b);
    }
    total
}

/// The unix time of a local midnight: the user's day number `day` (days since
/// 1970 on their own clock) shifted back by their offset (minutes east of UTC).
pub fn day_start(day: i64, offset_minutes: i32) -> i64 {
    day * DAY - i64::from(offset_minutes) * 60
}

/// The user's own day number for a time.
pub fn local_day(ts: i64, offset_minutes: i32) -> i64 {
    (ts + i64::from(offset_minutes) * 60).div_euclid(DAY)
}

const DAY_NAMES: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

/// `Fri Dec 4` for a day number.
fn day_label(day: i64) -> String {
    let date = crate::brand::short_date(&ember_core::utc_date(day * DAY));
    // The year of an older day is left out: the pictures only show a week.
    let date = date.split(',').next().unwrap_or_default();
    format!("{} {date}", DAY_NAMES[day.rem_euclid(7) as usize])
}

fn hhmm(ts: i64, offset_minutes: i32) -> String {
    let m = (ts + i64::from(offset_minutes) * 60).rem_euclid(DAY) / 60;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// The bars and hour ticks of one day, drawn inside `x, y, w, h`. `ink` is the
/// colour of the axis and track (`currentColor` on a page, ink on the card).
#[allow(clippy::too_many_arguments)]
fn strip_body(
    bars: &[Bar],
    start: i64,
    offset: i32,
    (x, y, w, h): (f64, f64, f64, f64),
    ink: &str,
) -> String {
    let end = start + DAY;
    let mut out = format!(
        "<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='2' fill='{ink}' fill-opacity='.07'/>"
    );
    // A line every three hours, so the eye can read the time.
    for i in 0..=8 {
        let tx = x + w * f64::from(i) / 8.0;
        out.push_str(&format!(
            "<rect x='{tx:.1}' y='{y}' width='1' height='{h}' fill='{ink}' fill-opacity='.12'/>"
        ));
    }
    for b in bars {
        let (a, z) = (b.from.max(start), b.to.min(end));
        if z <= a {
            continue;
        }
        let bx = x + w * (a - start) as f64 / DAY as f64;
        // Never thinner than 2px, or a short stretch would vanish.
        let bw = (w * (z - a) as f64 / DAY as f64).max(2.0);
        let bx = bx.min(x + w - bw);
        let (fill, title) = if b.private {
            (PRIVATE_GREY, String::new())
        } else {
            let (c, name) = tool_style(&b.tool);
            (
                c,
                format!(
                    "<title>{} {}-{} ({})</title>",
                    escape(name),
                    hhmm(a, offset),
                    hhmm(z, offset),
                    escape(&b.project)
                ),
            )
        };
        out.push_str(&format!(
            "<rect x='{bx:.1}' y='{y}' width='{bw:.1}' height='{h}' fill='{fill}'>{title}</rect>"
        ));
    }
    out
}

/// The distinct legend entries for some bars: (colour, name), grey one last.
fn legend_entries(bars: &[Bar]) -> Vec<(&'static str, &'static str)> {
    let mut seen: Vec<(&'static str, &'static str)> = Vec::new();
    for b in bars.iter().filter(|b| !b.private) {
        let e = tool_style(&b.tool);
        if !seen.contains(&e) {
            seen.push(e);
        }
    }
    if bars.iter().any(|b| b.private) {
        seen.push((PRIVATE_GREY, "private"));
    }
    seen
}

const AXIS: &str = "<div class=axis aria-hidden=true><span>12am</span><span>6am</span>\
    <span>12pm</span><span>6pm</span><span>12am</span></div>";

/// What the colours of some bars mean, as HTML for a page.
fn key_html(bars: &[Bar]) -> String {
    let items: String = legend_entries(bars)
        .into_iter()
        .map(|(c, name)| format!("<span><i style='background:{c}'></i>{name}</span>"))
        .collect();
    format!("<div class=key>{items}</div>")
}

/// One 24-hour day as an inline SVG for a page: bars on a time axis, coloured
/// by tool, on the user's own clock. No script; it follows the page's text
/// colour so it works in light and dark. Empty string when the day has no bars.
pub fn day_strip(bars: &[Bar], day: i64, offset: i32, caption: &str) -> String {
    let start = day_start(day, offset);
    if covered_secs(bars, start, start + DAY) == 0 {
        return String::new();
    }
    let today: Vec<Bar> = bars
        .iter()
        .filter(|b| b.to > start && b.from < start + DAY)
        .cloned()
        .collect();
    let (w, h) = (720.0, 48.0);
    let body = strip_body(&today, start, offset, (0.0, 0.0, w, h), "currentColor");
    // The hours and the key are HTML, so they stay readable on a phone, where
    // the picture shrinks.
    format!(
        "<figure class=daystrip>\
         <svg viewBox='0 0 {w} {h}' preserveAspectRatio='none' style='height:40px' role='img' \
         aria-label='Credited work on {label}, by tool'>{body}</svg>\
         {AXIS}{key}\
         <figcaption class=muted>{cap}</figcaption></figure>",
        label = escape(&day_label(day)),
        key = key_html(&today),
        cap = escape(caption),
    )
}

/// The start of every share card, 1200x630 (the size link previews use): the
/// background, the top band and the wordmark. `label` is plain text.
pub(crate) fn card_frame(label: &str) -> String {
    // The wordmark is the v7 "E" from site/favicon.svg without its square, then
    // the name.
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1200 630' role='img' aria-label='{}'>\
         <rect width='1200' height='630' fill='{CREAM}'/>\
         <rect width='1200' height='14' fill='{ORANGE}'/>\
         <rect y='14' width='400' height='6' fill='{RED}'/>\
         <g transform='translate(55.4 45.5) scale(.46)'>\
         <rect x='10' y='12' width='20' height='76' rx='5' fill='{ORANGE}'/>\
         <rect x='10' y='12' width='56' height='20' rx='5' fill='{ORANGE}'/>\
         <rect x='72' y='12' width='18' height='20' rx='5' fill='{ORANGE}'/>\
         <rect x='10' y='40' width='62' height='20' rx='5' fill='{RED}'/>\
         <rect x='10' y='68' width='80' height='20' rx='5' fill='{ORANGE}'/></g>\
         <text x='112' y='86' font-size='44' font-weight='800' fill='{INK}' font-family=\"{FONT}\">ember</text>",
        escape(label)
    )
}

/// The tagline in the bottom corner, and the end of the card.
pub(crate) fn card_tagline() -> String {
    format!(
        "<text x='1140' y='594' font-size='26' font-weight='800' text-anchor='end' fill='{RED}' \
         font-family=\"{FONT}\">{TAGLINE}</text></svg>"
    )
}

/// The numbers a fingerprint card can lead with.
#[derive(Debug, Clone, Copy, Default)]
pub struct CardFacts {
    /// Verified by receipts that lie inside the card's week.
    pub verified_week: i64,
    /// Verified by any receipt.
    pub verified_all: i64,
    /// Days that count toward a streak, all time.
    pub days: i64,
    /// The current streak, in days.
    pub streak: i64,
}

impl CardFacts {
    /// The big number and the words under it. Hours are only ever verified
    /// hours; without any, the card counts days. `None` when there is nothing.
    fn headline(&self) -> Option<(String, String)> {
        if self.verified_week >= 60 {
            let under = format!("verified, last {CARD_DAYS} days");
            Some((hours(self.verified_week), under))
        } else if self.verified_all >= 60 {
            Some((hours(self.verified_all), "verified, all time".into()))
        } else if self.days > 0 {
            Some((
                crate::project_card::days(self.days),
                "with time logged".into(),
            ))
        } else {
            None
        }
    }
}

/// The share card: `CARD_DAYS` day strips stacked, the wordmark, one big
/// number (see [`CardFacts`]), the streak and the tagline.
pub fn fingerprint_svg(
    username: &str,
    bars: &[Bar],
    facts: &CardFacts,
    last_day: i64,
    offset: i32,
) -> String {
    let first_day = last_day - (CARD_DAYS - 1);
    let headline = facts.headline();
    let label = match &headline {
        Some((big, under)) => format!("{username}: {big} {under}. {TAGLINE}"),
        None => format!("{username}. {TAGLINE}"),
    };
    let mut s = card_frame(&label);
    s.push_str(&format!(
        "<text x='60' y='150' font-size='34' font-weight='700' fill='{INK}' font-family=\"{FONT}\">{}</text>",
        escape(username)
    ));
    if let Some((big, under)) = headline {
        s.push_str(&format!(
            "<text x='1140' y='86' font-size='64' font-weight='800' text-anchor='end' fill='{INK}' font-family=\"{FONT}\">{big}</text>\
             <text x='1140' y='118' font-size='22' text-anchor='end' fill='{INK}' fill-opacity='.7' font-family=\"{FONT}\">{under}</text>"
        ));
    }
    if facts.streak >= 2 {
        s.push_str(&format!(
            "<text x='1140' y='152' font-size='26' font-weight='800' text-anchor='end' fill='{INK}' font-family=\"{FONT}\">{}-day streak</text>",
            facts.streak
        ));
    }
    // The stacked days, oldest first, today at the bottom.
    let (sx, sw, sh, gap, top) = (170.0, 970.0, 36.0, 12.0, 188.0);
    for i in 0..CARD_DAYS {
        let day = first_day + i;
        let y = top + i as f64 * (sh + gap);
        let start = day_start(day, offset);
        let todays: Vec<Bar> = bars
            .iter()
            .filter(|b| b.to > start && b.from < start + DAY)
            .cloned()
            .collect();
        s.push_str(&format!(
            "<text x='60' y='{}' font-size='18' fill='{INK}' font-family=\"{FONT}\">{}</text>",
            y + 25.0,
            escape(&day_label(day))
        ));
        s.push_str(&strip_body(&todays, start, offset, (sx, y, sw, sh), INK));
    }
    // Hour labels under the strips.
    let axis_y = top + CARD_DAYS as f64 * (sh + gap) + 6.0;
    for (i, t) in ["00", "06", "12", "18", "24"].iter().enumerate() {
        let anchor = match i {
            0 => "start",
            4 => "end",
            _ => "middle",
        };
        s.push_str(&format!(
            "<text x='{}' y='{axis_y}' font-size='16' fill='{INK}' fill-opacity='.6' \
             text-anchor='{anchor}' font-family=\"{FONT}\">{t}</text>",
            sx + sw * i as f64 / 4.0
        ));
    }
    // Legend and tagline.
    let mut lx = 60.0;
    let ly = 594.0;
    for (c, name) in legend_entries(bars) {
        s.push_str(&format!(
            "<rect x='{lx}' y='{}' width='22' height='12' fill='{c}'/>\
             <text x='{}' y='{ly}' font-size='18' fill='{INK}' font-family=\"{FONT}\">{name}</text>",
            ly - 11.0,
            lx + 30.0
        ));
        lx += 48.0 + name.len() as f64 * 10.0;
    }
    s.push_str(&card_tagline());
    s
}

/// The account's id, or `None` if there is no such (visible) account. A
/// suspended account looks like no account.
pub(crate) fn visible_user(conn: &Connection, username: &str) -> rusqlite::Result<Option<i64>> {
    let Some(user) = crate::db::user_id(conn, username)? else {
        return Ok(None);
    };
    Ok((!crate::db::is_suspended(conn, user)?).then_some(user))
}

/// The card for a user, or `None` if there is no such (visible) account.
#[cfg(test)]
pub fn card_for(conn: &Connection, username: &str, at: i64) -> rusqlite::Result<Option<String>> {
    match visible_user(conn, username)? {
        Some(user) => card_svg(conn, user, username, at).map(Some),
        None => Ok(None),
    }
}

/// Draw the card for an account that is known to be visible. Reads the
/// last seven days of blocks, and the account's receipts and days for totals.
fn card_svg(conn: &Connection, user: i64, username: &str, at: i64) -> rusqlite::Result<String> {
    let offset = crate::db::user_offset(conn, user)?;
    let today = local_day(at, offset);
    let week = |last: i64| {
        let from = day_start(last - (CARD_DAYS - 1), offset);
        (from, day_start(last + 1, offset))
    };
    let (from, to) = week(today);
    let mut bars = load_bars(conn, user, from, to, None)?;
    let mut last = today;
    if bars.is_empty() {
        // After a quiet week, draw the last one that had something in it. Its
        // rows carry their dates.
        if let Some(ts) = crate::blocks::last_credited(conn, user, from)? {
            last = local_day(ts, offset);
            let (from, to) = week(last);
            bars = load_bars(conn, user, from, to, None)?;
        }
    }
    let dates = crate::live::qualifying_dates(conn, user)?;
    let facts = CardFacts {
        verified_week: crate::db::verified_secs_in(conn, user, &[], from, to)?,
        verified_all: crate::db::verified_secs(conn, user)?,
        days: dates.len() as i64,
        streak: crate::live::streaks(&dates, today).0,
    };
    Ok(fingerprint_svg(username, &bars, &facts, last, offset))
}

/// Finished cards are kept for five minutes, so a busy page (or a crawler)
/// can't make the server redraw them. Keyed by account, UTC day and format.
const CACHE_TTL: i64 = 300;
/// The most cards kept. A card is about 15 KB as SVG and 60 KB as PNG.
const CACHE_CAP: usize = 128;

pub(crate) type CardKey = (i64, i64, bool);
pub(crate) type Cache<K = CardKey> =
    std::sync::Mutex<std::collections::HashMap<K, (i64, std::sync::Arc<Vec<u8>>)>>;

pub(crate) fn cache_get<K: Eq + std::hash::Hash>(
    cache: &Cache<K>,
    key: &K,
    at: i64,
) -> Option<std::sync::Arc<Vec<u8>>> {
    let map = cache.lock().unwrap_or_else(|e| e.into_inner());
    let (when, bytes) = map.get(key)?;
    (at - when < CACHE_TTL).then(|| bytes.clone())
}

pub(crate) fn cache_put<K: Eq + std::hash::Hash + Clone>(
    cache: &Cache<K>,
    key: K,
    at: i64,
    bytes: std::sync::Arc<Vec<u8>>,
) {
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, (when, _)| at - *when < CACHE_TTL);
    if map.len() >= CACHE_CAP && !map.contains_key(&key) {
        // Still full of fresh cards: drop the oldest.
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (when, _))| *when)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, (at, bytes));
}

pub(crate) enum CardError {
    NotFound,
    Failed,
}

/// An SVG card as a PNG, drawn off the async threads.
pub(crate) async fn draw(svg: String) -> Result<Vec<u8>, CardError> {
    let _permit = RENDERS.acquire().await.map_err(|_| CardError::Failed)?;
    tokio::task::spawn_blocking(move || render_png(&svg))
        .await
        .ok()
        .flatten()
        .ok_or(CardError::Failed)
}

/// The card as SVG or PNG bytes, from the cache when fresh. The database lock
/// is held only to look the account up and to read its week, never while
/// drawing.
async fn card_bytes(
    s: &AppState,
    username: &str,
    png: bool,
) -> Result<std::sync::Arc<Vec<u8>>, CardError> {
    let username = username.to_lowercase();
    let at = now();
    let user = {
        let conn = crate::db::lock(&s.conn);
        visible_user(&conn, &username).map_err(|_| CardError::Failed)?
    }
    .ok_or(CardError::NotFound)?;
    let key = (user, at.div_euclid(DAY), png);
    if let Some(hit) = cache_get(&s.cards, &key, at) {
        return Ok(hit);
    }
    let svg = {
        let conn = crate::db::lock(&s.conn);
        card_svg(&conn, user, &username, at).map_err(|_| CardError::Failed)?
    };
    let bytes = if png {
        draw(svg).await?
    } else {
        svg.into_bytes()
    };
    let bytes = std::sync::Arc::new(bytes);
    cache_put(&s.cards, key, at, bytes.clone());
    Ok(bytes)
}

/// Under every strip. No total here: the bars are rounded out, so their sum is
/// more than the exact time the page already shows.
const ROUNDED: &str = "Start and end times are rounded out to a quarter hour.";

/// The picture at the top of a profile: the last seven days, one strip each,
/// today last. The same bars as the share card. Empty when there are none.
pub fn profile_week(conn: &Connection, user: i64, at: i64) -> rusqlite::Result<String> {
    let offset = crate::db::user_offset(conn, user)?;
    let last = local_day(at, offset);
    let first = last - (CARD_DAYS - 1);
    let bars = load_bars(
        conn,
        user,
        day_start(first, offset),
        day_start(last + 1, offset),
        None,
    )?;
    if bars.is_empty() {
        return Ok(String::new());
    }
    let (w, h) = (720.0, 24.0);
    let rows: String = (first..=last)
        .map(|day| {
            let start = day_start(day, offset);
            let todays: Vec<Bar> = bars
                .iter()
                .filter(|b| b.to > start && b.from < start + DAY)
                .cloned()
                .collect();
            let body = strip_body(&todays, start, offset, (0.0, 0.0, w, h), "currentColor");
            let name = DAY_NAMES[day.rem_euclid(7) as usize];
            format!(
                "<div class=wk><span>{name}</span><svg viewBox='0 0 {w} {h}' \
                 preserveAspectRatio='none' role='img' aria-label='Credited work on {}, by tool'>{body}</svg></div>",
                escape(&day_label(day))
            )
        })
        .collect();
    Ok(format!(
        "<style>{WEEK_CSS}</style><h2>Last {CARD_DAYS} days</h2><figure class='daystrip week'>{rows}\
         <div class=wk><span></span>{AXIS}</div>{}\
         <figcaption class=muted>{ROUNDED}</figcaption></figure>",
        key_html(&bars)
    ))
}

const WEEK_CSS: &str = ".daystrip.week{margin:.6rem 0 0}\
    .wk{display:grid;grid-template-columns:2.6em minmax(0,1fr);gap:10px;align-items:center;margin-bottom:5px;font-size:.9rem}\
    .week .wk svg{height:24px}.wk .axis{margin:0}";

/// The strip for a receipt page: this project's credited time on the day the
/// receipt's window ends. Empty when the account never synced blocks for it.
pub fn receipt_strip(
    conn: &Connection,
    user: i64,
    project: &str,
    window_end: i64,
) -> rusqlite::Result<String> {
    let offset = crate::db::user_offset(conn, user)?;
    let day = local_day(window_end, offset);
    let start = day_start(day, offset);
    let bars = load_bars(conn, user, start, start + DAY, Some(project))?;
    let caption = format!("{}, this project only. {ROUNDED}", day_label(day));
    Ok(day_strip(&bars, day, offset, &caption))
}

/// Two renders at a time at most, so a burst of requests can't tie up the server.
static RENDERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn fingerprint_png(State(s): State<AppState>, Path(username): Path<String>) -> Response {
    match card_bytes(&s, &username, true).await {
        Ok(png) => (
            [
                (header::CONTENT_TYPE, "image/png"),
                (header::CACHE_CONTROL, "public, max-age=300"),
            ],
            png.to_vec(),
        )
            .into_response(),
        Err(CardError::NotFound) => (StatusCode::NOT_FOUND, "no such user").into_response(),
        Err(CardError::Failed) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "could not draw the card").into_response()
        }
    }
}

async fn fingerprint(State(s): State<AppState>, Path(username): Path<String>) -> Response {
    match card_bytes(&s, &username, false).await {
        Ok(svg) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
                (header::CACHE_CONTROL, "public, max-age=300"),
                // An SVG opened on its own may not run script or load anything.
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; sandbox",
                ),
            ],
            svg.to_vec(),
        )
            .into_response(),
        Err(CardError::NotFound) => (StatusCode::NOT_FOUND, "no such user").into_response(),
        Err(CardError::Failed) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[cfg(test)]
#[path = "graphics_tests.rs"]
mod tests;
