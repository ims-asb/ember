//! The live dashboard: streak, goals, this week, and a server-sent-events
//! stream that pushes new numbers the moment a sync lands.
//!
//! Everything here comes from per-day totals the server already has. Nothing
//! new is collected. Stats are public, like the rest of the profile; the only
//! thing that needs a token is setting your own goals.
//!
//! Cost: an open page is one idle connection. A stream sends nothing until a
//! sync arrives (plus a keep-alive comment every 20 seconds and a refresh every
//! 10 minutes so the day rolls over). Streams are capped, per account and in
//! total, and each one ends after an hour so the browser reconnects.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::routing::{get, put};
use axum::{Json, Router};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{broadcast, OwnedSemaphorePermit, Semaphore};

use crate::api::{self, AppState};
use crate::db;

/// A day counts toward the streak with this much of your own time.
pub const STREAK_MIN_SECS: i64 = 600;
/// Open streams the whole server will hold.
const MAX_STREAMS: usize = 3_000;
/// Open streams for one account.
const MAX_STREAMS_PER_USER: usize = 25;
/// A stream ends after this long; the browser reconnects by itself.
const STREAM_LIFETIME: Duration = Duration::from_secs(3_600);
/// Longest wait between updates, so a new UTC day shows up on its own.
const REFRESH_EVERY: Duration = Duration::from_secs(600);
/// Several syncs close together become one update.
const SETTLE: Duration = Duration::from_millis(300);

const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Who is watching whom. A sync calls [`Hub::notify`]; every open stream for
/// that account wakes up and sends fresh numbers.
pub struct Hub {
    channels: Mutex<HashMap<i64, broadcast::Sender<()>>>,
    slots: Arc<Semaphore>,
}

impl Hub {
    pub fn new() -> Self {
        Hub {
            channels: Mutex::default(),
            slots: Arc::new(Semaphore::new(MAX_STREAMS)),
        }
    }

    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<i64, broadcast::Sender<()>>> {
        self.channels.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tell everyone watching this account that its numbers changed.
    pub fn notify(&self, user: i64) {
        if let Some(tx) = self.map().get(&user) {
            let _ = tx.send(());
        }
    }

    /// End every open stream, so a server that is stopping doesn't wait for
    /// them. The pages reconnect by themselves once it is back.
    pub fn close(&self) {
        self.map().clear();
    }

    /// How many streams are open for this account.
    #[cfg(test)]
    fn watchers(&self, user: i64) -> usize {
        self.map().get(&user).map_or(0, |tx| tx.receiver_count())
    }

    fn join(self: &Arc<Self>, user: i64) -> Result<Watch, (StatusCode, String)> {
        let permit = self.slots.clone().try_acquire_owned().map_err(|_| {
            api::err(
                StatusCode::SERVICE_UNAVAILABLE,
                "too many people are watching live right now",
            )
        })?;
        let mut map = self.map();
        let tx = map.entry(user).or_insert_with(|| broadcast::channel(8).0);
        if tx.receiver_count() >= MAX_STREAMS_PER_USER {
            return Err(api::err(
                StatusCode::TOO_MANY_REQUESTS,
                "too many live pages open for this account",
            ));
        }
        let rx = tx.subscribe();
        Ok(Watch {
            hub: self.clone(),
            user,
            rx,
            _permit: permit,
        })
    }
}

/// One open stream. Dropping it frees the slot and forgets the account's
/// channel when nobody else is watching.
struct Watch {
    hub: Arc<Hub>,
    user: i64,
    rx: broadcast::Receiver<()>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut map = self.hub.map();
        // Our own receiver is still counted while we drop.
        if map
            .get(&self.user)
            .is_some_and(|tx| tx.receiver_count() <= 1)
        {
            map.remove(&self.user);
        }
    }
}

/// Create the goals table. Called once when the server starts.
pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS goals (
             user_id    INTEGER PRIMARY KEY REFERENCES users(id),
             daily_secs  INTEGER NOT NULL DEFAULT 0,
             weekly_secs INTEGER NOT NULL DEFAULT 0
         );",
    )
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/users/{username}/stats", get(stats_json))
        .route("/api/users/{username}/live", get(live))
        .route("/api/goals", put(set_goals))
}

// ---------------------------------------------------------------- numbers

/// Days since 1970-01-01 for a `YYYY-MM-DD` date.
pub(crate) fn day_number(date: &str) -> Option<i64> {
    ember_core::parse_rfc3339(&format!("{date}T00:00:00Z")).map(|t| t.div_euclid(86_400))
}

/// `(current, longest)` streak, in days, from the dates that reached the
/// minimum. Today doesn't break a streak before it is over: if you haven't
/// logged yet today, the streak counts back from yesterday. Dates after today
/// (time zone slack on a sync) are ignored.
pub fn streaks(dates: &[String], today: i64) -> (i64, i64) {
    let mut days: Vec<i64> = dates
        .iter()
        .filter_map(|d| day_number(d))
        .filter(|d| *d <= today)
        .collect();
    days.sort_unstable();
    days.dedup();
    let (mut longest, mut run, mut prev) = (0, 0, i64::MIN);
    for d in &days {
        run = if *d == prev + 1 { run + 1 } else { 1 };
        longest = longest.max(run);
        prev = *d;
    }
    let mut cursor = if days.last() == Some(&today) {
        today
    } else {
        today - 1
    };
    let mut current = 0;
    while days.binary_search(&cursor).is_ok() {
        current += 1;
        cursor -= 1;
    }
    (current, longest)
}

fn goals_for(conn: &Connection, user: i64) -> rusqlite::Result<(i64, i64)> {
    Ok(conn
        .query_row(
            "SELECT daily_secs, weekly_secs FROM goals WHERE user_id = ?1",
            params![user],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, 0)))
}

/// Dates with at least [`STREAK_MIN_SECS`] of own time, any order.
pub(crate) fn qualifying_dates(conn: &Connection, user: i64) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT date FROM days WHERE user_id = ?1 GROUP BY date
         HAVING SUM(credited_secs) >= ?2",
    )?;
    let rows = stmt.query_map(params![user, STREAK_MIN_SECS], |r| r.get(0))?;
    rows.collect()
}

/// Everything the dashboard shows, as JSON. `now` is unix seconds.
/// Days are the user's own (their UTC offset), like the rest of the profile.
pub fn stats(conn: &Connection, user: i64, username: &str, now: i64) -> rusqlite::Result<Value> {
    let offset = db::user_offset(conn, user)?;
    let now = now + i64::from(offset) * 60;
    let today_n = now.div_euclid(86_400);
    // Monday is day 0 of the week; 1970-01-01 was a Thursday.
    let monday = today_n - (today_n + 3).rem_euclid(7);
    let monday_date = ember_core::utc_date(monday * 86_400);
    let by_date: HashMap<String, i64> = db::daily(conn, user, &monday_date)?
        .into_iter()
        .map(|d| (d.date, d.credited_secs))
        .collect();
    let week: Vec<Value> = (0..7)
        .map(|i| {
            let date = ember_core::utc_date((monday + i) * 86_400);
            let secs = by_date.get(&date).copied().unwrap_or(0);
            json!({
                "date": date,
                "label": DAY_NAMES[i as usize],
                "secs": secs,
                "today": monday + i == today_n,
                "future": monday + i > today_n,
            })
        })
        .collect();
    let today = ember_core::utc_date(now);
    let today_secs = by_date.get(&today).copied().unwrap_or(0);
    let week_secs: i64 = week.iter().filter_map(|d| d["secs"].as_i64()).sum();
    let (current, longest) = streaks(&qualifying_dates(conn, user)?, today_n);
    let (daily, weekly) = goals_for(conn, user)?;
    Ok(json!({
        "username": username,
        "today": today,
        "today_secs": today_secs,
        "week_secs": week_secs,
        "week": week,
        "streak": {
            "current": current,
            "longest": longest.max(current),
            "today_done": today_secs >= STREAK_MIN_SECS,
            "min_secs": STREAK_MIN_SECS,
        },
        "goals": { "daily_secs": daily, "weekly_secs": weekly },
        "zone": api::zone_label(i64::from(offset)),
        "last_sync_at": db::last_sync_at(conn, user)?,
    }))
}

/// Stats for a username. A suspended account gets the same stand-in as its
/// profile (`"suspended": true` and a message), with no numbers.
pub fn stats_for(s: &AppState, username: &str) -> Result<Value, (StatusCode, String)> {
    let conn = db::lock(&s.conn);
    let user = db::user_id(&conn, username)
        .map_err(api::internal)?
        .ok_or(api::err(StatusCode::NOT_FOUND, "no such user"))?;
    if db::is_suspended(&conn, user).map_err(api::internal)? {
        return Ok(api::suspended_json(username));
    }
    stats(&conn, user, username, api::now()).map_err(api::internal)
}

// ---------------------------------------------------------------- routes

async fn stats_json(State(s): State<AppState>, Path(username): Path<String>) -> api::ApiResult {
    let username = username.to_lowercase();
    Ok(Json(stats_for(&s, &username)?).into_response())
}

/// Server-sent events: one `stats` event right away, then another each time
/// this account syncs or sets a goal. For a suspended account the event is the
/// suspended stand-in and the stream ends after it, so an open page stops
/// getting numbers and holds no slot.
async fn live(State(s): State<AppState>, Path(username): Path<String>) -> api::ApiResult {
    let username = username.to_lowercase();
    let user = {
        let conn = db::lock(&s.conn);
        db::user_id(&conn, &username)
            .map_err(api::internal)?
            .ok_or(api::err(StatusCode::NOT_FOUND, "no such user"))?
    };
    let watch = s.hub.join(user)?;
    let started = Instant::now();
    let stream =
        futures_util::stream::unfold(Some((s, watch, username, true)), move |state| async move {
            let (s, mut watch, username, first) = state?;
            if !first {
                let left = STREAM_LIFETIME.checked_sub(started.elapsed())?;
                let wait = REFRESH_EVERY.min(left);
                match tokio::time::timeout(wait, watch.rx.recv()).await {
                    Ok(Err(broadcast::error::RecvError::Closed)) => return None,
                    Ok(_) => {
                        // Let a burst of syncs settle, then take them all at once.
                        tokio::time::sleep(SETTLE).await;
                        while watch.rx.try_recv().is_ok() {}
                    }
                    Err(_) if started.elapsed() >= STREAM_LIFETIME => return None,
                    Err(_) => {} // quiet for a while: send a refresh
                }
            }
            let data = stats_for(&s, &username).ok()?;
            let suspended = data["suspended"] == true;
            let mut event = Event::default().event("stats").json_data(data).ok()?;
            // After a suspended notice the next turn ends the stream. The page
            // reloads into the suspended stand-in; a browser that reconnects
            // anyway waits an hour, not the default few seconds.
            if suspended {
                event = event.retry(Duration::from_secs(3_600));
            }
            let next = (!suspended).then_some((s, watch, username, false));
            Some((Ok::<_, Infallible>(event), next))
        });
    let mut res = Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)))
        .into_response();
    // Proxies must not hold the stream back.
    res.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(res)
}

#[derive(Deserialize)]
struct GoalsBody {
    /// Seconds per day. 0 turns the goal off. Left out: unchanged.
    daily_secs: Option<i64>,
    weekly_secs: Option<i64>,
}

/// Set your own daily and weekly goals. Needs the token.
async fn set_goals(
    State(s): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<GoalsBody>,
) -> api::ApiResult {
    let token = api::bearer(&headers).ok_or(api::err(StatusCode::UNAUTHORIZED, "missing token"))?;
    for (name, v, max) in [
        ("daily_secs", body.daily_secs, 86_400),
        ("weekly_secs", body.weekly_secs, 7 * 86_400),
    ] {
        if v.is_some_and(|v| !(0..=max).contains(&v)) {
            return Err(api::err(
                StatusCode::BAD_REQUEST,
                format!("{name} must be between 0 and {max}"),
            ));
        }
    }
    let conn = db::lock(&s.conn);
    // A suspended account can't change its goals, like every other write.
    let (user, _) = api::writer(&conn, token)?;
    let (daily, weekly) = goals_for(&conn, user).map_err(api::internal)?;
    let (daily, weekly) = (
        body.daily_secs.unwrap_or(daily),
        body.weekly_secs.unwrap_or(weekly),
    );
    conn.execute(
        "INSERT INTO goals (user_id, daily_secs, weekly_secs) VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id) DO UPDATE SET daily_secs = ?2, weekly_secs = ?3",
        params![user, daily, weekly],
    )
    .map_err(api::internal)?;
    drop(conn);
    s.hub.notify(user);
    Ok(Json(json!({ "daily_secs": daily, "weekly_secs": weekly })).into_response())
}

// ---------------------------------------------------------------- page

fn pct(part: i64, whole: i64) -> f64 {
    if whole <= 0 {
        0.0
    } else {
        (part as f64 / whole as f64 * 100.0).clamp(0.0, 100.0)
    }
}

/// "1h 30m", or "0m". Same shape as the rest of the page.
fn hm(secs: i64) -> String {
    api::hours(secs)
}

/// The line about the streak. Visitors read it too, so it states facts and
/// doesn't tell the reader to log time.
fn streak_note(streak: &Value) -> String {
    format!(
        "Best streak: {}. A day counts from {}.",
        streak["longest"].as_i64().unwrap_or(0),
        hm(streak["min_secs"].as_i64().unwrap_or(0))
    )
}

/// The small numbers at the top of a profile. `days` is how many days count
/// toward a streak, all time; `synced` says when the last sync was.
pub fn facts(stats: &Value, days: i64, synced: &str) -> String {
    let streak = &stats["streak"];
    let zone = stats["zone"].as_str().unwrap_or("UTC");
    format!(
        "<div class=facts><p><b id=streak-n>{}</b> day streak</p>\
         <p><b>{days}</b> {} building</p>\
         <p><b id=today>{}</b> today ({})</p></div>\
         <p class=muted><span id=streak-note>{}</span> <span id=synced>{synced}</span></p>",
        streak["current"].as_i64().unwrap_or(0),
        if days == 1 { "day" } else { "days" },
        hm(stats["today_secs"].as_i64().unwrap_or(0)),
        api::escape(zone),
        streak_note(streak),
    )
}

fn goal_row(id: &str, label: &str, secs: i64, goal: i64) -> String {
    let hidden = if goal > 0 { "" } else { " hidden" };
    let done = if goal > 0 && secs >= goal {
        " done"
    } else {
        ""
    };
    format!(
        "<div class='goal{done}' id=g-{id}{hidden}><div class=gl><span>{label}</span>\
         <span id=g-{id}-t>{}</span></div>\
         <div class=meter aria-hidden=true><i id=g-{id}-b style='width:{:.1}%'></i></div></div>",
        goal_text(secs, goal),
        pct(secs, goal)
    )
}

fn goal_text(secs: i64, goal: i64) -> String {
    format!("{} of {}", hm(secs), hm(goal))
}

/// The goals and the week, rendered on the server so the page works
/// without scripts. The script in [`SCRIPT`] updates these same elements.
pub fn panel(stats: &Value) -> String {
    let today_secs = stats["today_secs"].as_i64().unwrap_or(0);
    let week_secs = stats["week_secs"].as_i64().unwrap_or(0);
    let daily = stats["goals"]["daily_secs"].as_i64().unwrap_or(0);
    let weekly = stats["goals"]["weekly_secs"].as_i64().unwrap_or(0);
    let has_goals = daily > 0 || weekly > 0;
    // Bars are drawn against the longest day (or the daily goal), not 24 hours:
    // against a whole day, an hour is a sliver.
    let longest = stats["week"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["secs"].as_i64())
        .fold(daily.max(3_600), i64::max);
    let mut strips = String::new();
    for d in stats["week"].as_array().into_iter().flatten() {
        let secs = d["secs"].as_i64().unwrap_or(0);
        let label = d["label"].as_str().unwrap_or("");
        let class = match (d["today"].as_bool(), d["future"].as_bool()) {
            (Some(true), _) => "strip now",
            (_, Some(true)) => "strip later",
            _ => "strip",
        };
        // At least a sliver, so a short day still shows up.
        let width = if secs > 0 {
            pct(secs, longest).max(0.8)
        } else {
            0.0
        };
        let tick = if daily > 0 {
            format!(
                "<b class=tick style='left:{:.2}%'></b>",
                pct(daily, longest)
            )
        } else {
            String::new()
        };
        strips.push_str(&format!(
            "<div class='{class}'><span>{label}</span>\
             <div class=track aria-hidden=true><i style='width:{width:.2}%'></i>{tick}</div>\
             <em>{}</em></div>",
            if d["future"] == true {
                String::new()
            } else {
                hm(secs)
            }
        ));
    }
    format!(
        "<style>{CSS}</style><section id=live-panel>\
         <h2>This week <span class=muted id=week-total>{week_total}</span></h2>\
         <div class=strips id=strips role=group aria-label='Time per day this week'>{strips}</div>\
         <p class=muted id=goal-key{key_hidden}>Line: daily goal.</p>\
         <div class=goals id=goals{goals_hidden}>{g_day}{g_week}</div>\
         </section>",
        goals_hidden = if has_goals { "" } else { " hidden" },
        g_day = goal_row("day", "Today", today_secs, daily),
        g_week = goal_row("week", "Week", week_secs, weekly),
        week_total = hm(week_secs),
        key_hidden = if daily > 0 { "" } else { " hidden" },
    )
}

const CSS: &str = "#live-panel{margin:1.5rem 0}\
    #live-panel h2{display:flex;justify-content:space-between;align-items:baseline;margin:1.8rem 0 .6rem}#week-total{color:var(--fg);font-size:1rem}\
    #live-panel [hidden]{display:none}\
    .goals{display:grid;gap:.8rem;margin-top:1rem}\
    .gl{display:flex;justify-content:space-between;gap:1rem;font-weight:600;margin-bottom:.3rem}\
    .meter{height:10px;border-radius:3px;background:var(--track);overflow:hidden}\
    .meter i{display:block;height:100%;background:#ff8c37;transition:width .4s}\
    .strips{display:grid;gap:6px}\
    .strip{display:grid;grid-template-columns:2.6em minmax(0,1fr) 4.2em;gap:10px;align-items:center;font-size:.9rem}\
    .strip.later{color:var(--muted)}.strip.later .track{opacity:.5}.strip.now span{font-weight:700}\
    .strip em{font-style:normal;text-align:right;font-variant-numeric:tabular-nums}\
    .track{position:relative;height:18px;border-radius:4px;background:var(--track)}\
    .track i{position:absolute;left:0;top:0;bottom:0;border-radius:4px;background:#ff8c37;transition:width .4s}\
    .tick{position:absolute;top:-3px;bottom:-3px;width:2px;background:#17171d}\
    @media(prefers-color-scheme:dark){.tick{background:#fff6eb}}\
    @media(prefers-reduced-motion:reduce){.meter i,.track i{transition:none}}";

/// Listens to the live stream and updates the panel in place. While the stream
/// is working it sets `data-live` on the body so the page's slower polling
/// stands down; if the stream fails or isn't supported, the flag is off and it
/// polls the stats route every 30 seconds instead.
pub const SCRIPT: &str = "(function(){var b=document.body;if(!b.dataset.json)return;\
function hm(s){var m=Math.floor(s/60);return m>=60?Math.floor(m/60)+'h '+('0'+m%60).slice(-2)+'m':m+'m'}\
function ago(s){s=Math.max(0,s);return s<90?'just now':s<5400?Math.floor(s/60)+' min ago':s<172800?Math.floor(s/3600)+' h ago':Math.floor(s/86400)+' days ago'}\
function $(i){return document.getElementById(i)}\
function pct(a,w){return w>0?Math.min(100,a/w*100):0}\
function goal(id,secs,goal){var g=$('g-'+id);g.hidden=!(goal>0);g.classList.toggle('done',goal>0&&secs>=goal);\
$('g-'+id+'-t').textContent=hm(secs)+' of '+hm(goal);$('g-'+id+'-b').style.width=pct(secs,goal)+'%'}\
function show(d){if(d.suspended){if(es)es.close();location.reload();return}var t=$('today');if(t)t.textContent=hm(d.today_secs);\
var sy=$('synced');if(sy)sy.textContent=d.last_sync_at?'Last synced '+ago(Date.now()/1000-d.last_sync_at)+'.':'Not synced yet.';\
var st=d.streak;$('streak-n').textContent=st.current;\
$('streak-note').textContent='Best streak: '+st.longest+'. A day counts from '+hm(st.min_secs)+'.';\
var g=d.goals;$('goals').hidden=!(g.daily_secs>0||g.weekly_secs>0);\
goal('day',d.today_secs,g.daily_secs);goal('week',d.week_secs,g.weekly_secs);\
$('week-total').textContent=hm(d.week_secs);$('goal-key').hidden=!(g.daily_secs>0);\
var rows=$('strips').children,top=d.week.reduce(function(a,x){return Math.max(a,x.secs)},Math.max(3600,g.daily_secs));d.week.forEach(function(x,i){var r=rows[i];if(!r)return;\
r.className='strip'+(x.today?' now':x.future?' later':'');\
r.querySelector('i').style.width=(x.secs>0?Math.max(.8,pct(x.secs,top)):0)+'%';\
var tk=r.querySelector('.tick');if(g.daily_secs>0){if(!tk){tk=document.createElement('b');tk.className='tick';r.querySelector('.track').appendChild(tk)}tk.style.left=pct(g.daily_secs,top)+'%'}else if(tk)tk.remove();\
r.querySelector('em').textContent=x.future?'':hm(x.secs)})}\
var base=b.dataset.json.split('?')[0];\
function poll(){if(b.dataset.live)return;fetch(base+'/stats',{cache:'no-store'}).then(function(r){return r.json()}).then(show).catch(function(){})}\
setInterval(poll,30000);\
if(!window.EventSource)return;\
var es=new EventSource(base+'/live');\
es.addEventListener('stats',function(e){try{show(JSON.parse(e.data));b.dataset.live='1'}catch(_){}});\
es.onerror=function(){delete b.dataset.live;if(es.readyState===2)es.close()}})()";

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> String {
        s.to_string()
    }

    fn n(date: &str) -> i64 {
        day_number(date).unwrap()
    }

    #[test]
    fn streak_counts_back_from_today() {
        let dates = [d("2026-12-02"), d("2026-12-03"), d("2026-12-04")];
        assert_eq!(streaks(&dates, n("2026-12-04")), (3, 3));
    }

    #[test]
    fn a_day_still_in_progress_does_not_break_the_streak() {
        let dates = [d("2026-12-02"), d("2026-12-03")];
        assert_eq!(streaks(&dates, n("2026-12-04")), (2, 2));
    }

    #[test]
    fn a_missed_day_ends_it_but_keeps_the_best() {
        let dates = [
            d("2026-11-20"),
            d("2026-11-21"),
            d("2026-11-22"),
            d("2026-12-03"),
        ];
        assert_eq!(streaks(&dates, n("2026-12-04")), (1, 3));
        // Nothing yesterday or today.
        assert_eq!(streaks(&dates, n("2026-12-06")), (0, 3));
    }

    #[test]
    fn no_days_no_streak() {
        assert_eq!(streaks(&[], n("2026-12-04")), (0, 0));
    }

    #[test]
    fn future_days_and_duplicates_are_ignored() {
        let dates = [d("2026-12-04"), d("2026-12-04"), d("2026-12-05"), d("junk")];
        assert_eq!(streaks(&dates, n("2026-12-04")), (1, 1));
    }

    #[test]
    fn streaks_cross_month_and_year_ends() {
        let dates = [d("2026-12-30"), d("2026-12-31"), d("2027-01-01")];
        assert_eq!(streaks(&dates, n("2027-01-01")), (3, 3));
    }

    fn conn() -> Connection {
        db::open(":memory:").unwrap()
    }

    fn user_with_days(conn: &Connection, days: &[(&str, i64)]) -> i64 {
        init(conn).unwrap();
        db::create_user(conn, "luke", "tok", 0).unwrap();
        let user = db::user_id(conn, "luke").unwrap().unwrap();
        for (date, secs) in days {
            conn.execute(
                "INSERT INTO days VALUES (?1, 'p', ?2, ?3, 0, 0, 0, 0)",
                params![user, date, secs],
            )
            .unwrap();
        }
        user
    }

    // 2026-12-04 is a Friday.
    fn friday_noon() -> i64 {
        ember_core::parse_rfc3339("2026-12-04T12:00:00Z").unwrap()
    }

    #[test]
    fn the_week_runs_monday_to_sunday() {
        let conn = conn();
        let user = user_with_days(
            &conn,
            &[
                ("2026-11-30", 3_600),
                ("2026-12-02", 1_800),
                ("2026-12-04", 5_400),
                ("2026-11-29", 9_999),
            ],
        );
        let v = stats(&conn, user, "luke", friday_noon()).unwrap();
        let week = v["week"].as_array().unwrap();
        assert_eq!(week.len(), 7);
        assert_eq!(week[0]["date"], "2026-11-30");
        assert_eq!(week[0]["label"], "Mon");
        assert_eq!(week[0]["secs"], 3_600);
        assert_eq!(week[4]["today"], true);
        assert_eq!(week[5]["future"], true);
        assert_eq!(week[6]["date"], "2026-12-06");
        // Sunday the 29th is last week and isn't in the total.
        assert_eq!(v["week_secs"], 3_600 + 1_800 + 5_400);
        assert_eq!(v["today_secs"], 5_400);
    }

    #[test]
    fn days_follow_the_users_time_zone() {
        let conn = conn();
        let user = user_with_days(&conn, &[("2026-12-04", 1_800), ("2026-12-05", 900)]);
        // 23:00 UTC Friday is already Saturday at UTC+2.
        conn.execute(
            "UPDATE users SET utc_offset_minutes = 120 WHERE id = ?1",
            params![user],
        )
        .unwrap();
        let late = ember_core::parse_rfc3339("2026-12-04T23:00:00Z").unwrap();
        let v = stats(&conn, user, "luke", late).unwrap();
        assert_eq!(v["today"], "2026-12-05");
        assert_eq!(v["today_secs"], 900);
        assert_eq!(v["zone"], "UTC+2");
        assert_eq!(v["week"][5]["today"], true);
    }

    #[test]
    fn short_days_do_not_make_a_streak() {
        let conn = conn();
        let user = user_with_days(
            &conn,
            &[
                ("2026-12-02", 599),
                ("2026-12-03", 600),
                ("2026-12-04", 900),
            ],
        );
        let v = stats(&conn, user, "luke", friday_noon()).unwrap();
        assert_eq!(v["streak"]["current"], 2);
        assert_eq!(v["streak"]["today_done"], true);
    }

    #[test]
    fn a_day_adds_up_across_projects() {
        let conn = conn();
        let user = user_with_days(&conn, &[("2026-12-04", 400)]);
        conn.execute(
            "INSERT INTO days VALUES (?1, 'other', '2026-12-04', 400, 0, 0, 0, 0)",
            params![user],
        )
        .unwrap();
        let v = stats(&conn, user, "luke", friday_noon()).unwrap();
        assert_eq!(v["streak"]["current"], 1);
    }

    #[test]
    fn the_panel_shows_streak_goals_and_a_strip_per_day() {
        let conn = conn();
        let user = user_with_days(&conn, &[("2026-12-03", 3_600), ("2026-12-04", 5_400)]);
        conn.execute("INSERT INTO goals VALUES (?1, 7200, 36000)", params![user])
            .unwrap();
        let v = stats(&conn, user, "luke", friday_noon()).unwrap();
        let html = panel(&v);
        let top = facts(&v, 2, "");
        assert!(top.contains("<b id=streak-n>2</b> day streak"), "{top}");
        assert!(top.contains("Best streak: 2. A day counts from 10m."));
        assert!(html.contains("1h 30m of 2h"));
        assert!(html.contains("2h 30m of 10h"));
        assert_eq!(html.matches("class='strip").count(), 7);
        assert!(html.contains("class=tick"));
        assert!(!html.contains("id=goals hidden"));
    }

    #[test]
    fn with_no_goals_the_goal_block_is_hidden() {
        let conn = conn();
        let user = user_with_days(&conn, &[]);
        let html = panel(&stats(&conn, user, "luke", friday_noon()).unwrap());
        assert!(html.contains("id=goals hidden"));
        assert!(!html.contains("class=tick"));
        // A visitor reads the page too: it never tells the reader to log time.
        let top = facts(&stats(&conn, user, "luke", friday_noon()).unwrap(), 0, "");
        assert!(top.contains("Best streak: 0.") && !top.contains("Log "));
    }

    #[test]
    fn a_goal_that_is_met_is_marked_done() {
        assert!(goal_row("day", "Today", 7_200, 7_200).contains("goal done"));
        assert!(!goal_row("day", "Today", 7_199, 7_200).contains("done"));
        assert!(goal_row("day", "Today", 10, 0).contains(" hidden"));
    }

    #[tokio::test]
    async fn the_hub_wakes_watchers_and_cleans_up() {
        let hub = Arc::new(Hub::new());
        let mut a = hub.join(7).ok().unwrap();
        let b = hub.join(7).ok().unwrap();
        assert_eq!(hub.watchers(7), 2);
        hub.notify(7);
        hub.notify(8); // nobody there: fine
        assert!(a.rx.recv().await.is_ok());
        drop(a);
        assert_eq!(hub.watchers(7), 1);
        drop(b);
        assert_eq!(hub.watchers(7), 0);
        assert!(hub.map().is_empty());
    }

    #[test]
    fn one_account_cannot_hold_every_slot() {
        let hub = Arc::new(Hub::new());
        let held: Vec<_> = (0..MAX_STREAMS_PER_USER)
            .map(|_| hub.join(1).ok().unwrap())
            .collect();
        assert_eq!(hub.join(1).err().unwrap().0, StatusCode::TOO_MANY_REQUESTS);
        assert!(hub.join(2).is_ok());
        drop(held);
    }

    #[test]
    fn the_server_wide_cap_holds() {
        let hub = Arc::new(Hub {
            channels: Mutex::default(),
            slots: Arc::new(Semaphore::new(2)),
        });
        let _a = hub.join(1).ok().unwrap();
        let _b = hub.join(2).ok().unwrap();
        assert_eq!(
            hub.join(3).err().unwrap().0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    // ---- through the real router

    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const HEAD: &str = "9e6cc4d7dfb19749be3808b07b230d2e67781686b1ac0dec606dc7f33739461c";

    fn app() -> Router {
        api::router(AppState::new(db::open(":memory:").unwrap(), true))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, String) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        let body = if method == "GET" {
            Body::empty()
        } else {
            Body::from(body.to_string())
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn signup(app: &Router) -> String {
        let (code, body) = call(
            app,
            "POST",
            "/api/signup",
            None,
            json!({"username": "luke"}),
        )
        .await;
        assert_eq!(code, StatusCode::CREATED, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn sync(app: &Router, token: &str, entries: i64, secs: i64) {
        let today = ember_core::utc_date(api::now());
        let (code, body) = call(
            app,
            "POST",
            "/api/sync",
            Some(token),
            json!({"ledger_entries": entries, "ledger_head": HEAD, "days": [{
                "date": today, "project": "game", "credited_secs": secs, "inferred_secs": 0,
                "agent_alone_secs": 0, "prompts": 1, "generic_prompts": 0}]}),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    /// Read the next `stats` event off an open stream.
    async fn next_stats(body: &mut Body) -> Value {
        let mut text = String::new();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
                .await
                .expect("an event within 5 seconds")
                .expect("stream still open")
                .unwrap();
            if let Some(data) = frame.data_ref() {
                text.push_str(&String::from_utf8_lossy(data));
            }
            if text.contains("\n\n") && text.contains("event: stats") {
                let line = text
                    .lines()
                    .find(|l| l.starts_with("data:"))
                    .expect("a data line");
                return serde_json::from_str(line.trim_start_matches("data:").trim()).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_sync_shows_up_on_an_open_stream_without_asking() {
        let app = app();
        let token = signup(&app).await;
        sync(&app, &token, 1, 1_200).await;

        let res = app
            .clone()
            .oneshot(
                Request::get("/api/users/luke/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "text/event-stream");
        let mut body = res.into_body();

        let first = next_stats(&mut body).await;
        assert_eq!(first["today_secs"], 1_200);
        assert_eq!(first["streak"]["current"], 1);

        sync(&app, &token, 2, 4_500).await;
        let second = next_stats(&mut body).await;
        assert_eq!(second["today_secs"], 4_500);
        assert_eq!(second["week_secs"], 4_500);
    }

    #[tokio::test]
    async fn setting_a_goal_reaches_the_stream_and_the_page() {
        let app = app();
        let token = signup(&app).await;
        sync(&app, &token, 1, 1_800).await;
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/users/luke/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = res.into_body();
        assert_eq!(next_stats(&mut body).await["goals"]["daily_secs"], 0);

        let (code, _) = call(
            &app,
            "PUT",
            "/api/goals",
            Some(&token),
            json!({"daily_secs": 7_200}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        let pushed = next_stats(&mut body).await;
        assert_eq!(pushed["goals"]["daily_secs"], 7_200);

        // Setting only one leaves the other alone.
        call(
            &app,
            "PUT",
            "/api/goals",
            Some(&token),
            json!({"weekly_secs": 36_000}),
        )
        .await;
        let (_, text) = call(&app, "GET", "/api/users/luke/stats", None, json!(null)).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v["goals"],
            json!({"daily_secs": 7_200, "weekly_secs": 36_000})
        );

        let (_, html) = call(&app, "GET", "/u/luke", None, json!(null)).await;
        assert!(html.contains("30m of 2h"), "{html}");
        assert!(html.contains("EventSource"));
        assert!(html.contains("day streak"));

        // 0 turns a goal off.
        call(
            &app,
            "PUT",
            "/api/goals",
            Some(&token),
            json!({"daily_secs": 0}),
        )
        .await;
        let (_, text) = call(&app, "GET", "/api/users/luke/stats", None, json!(null)).await;
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["goals"]["daily_secs"],
            0
        );
    }

    #[tokio::test]
    async fn goals_need_a_token_and_sane_numbers() {
        let app = app();
        let token = signup(&app).await;
        let (code, _) = call(&app, "PUT", "/api/goals", None, json!({"daily_secs": 60})).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        let (code, _) = call(
            &app,
            "PUT",
            "/api/goals",
            Some("nope"),
            json!({"daily_secs": 60}),
        )
        .await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
        for bad in [
            json!({"daily_secs": -1}),
            json!({"daily_secs": 86_401}),
            json!({"weekly_secs": 604_801}),
        ] {
            let (code, _) = call(&app, "PUT", "/api/goals", Some(&token), bad).await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }
        let (code, _) = call(
            &app,
            "PUT",
            "/api/goals",
            Some(&token),
            json!({"daily_secs": 86_400, "weekly_secs": 604_800}),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_users_get_a_404_not_a_stream() {
        let app = app();
        for uri in ["/api/users/ghost/live", "/api/users/ghost/stats"] {
            let (code, _) = call(&app, "GET", uri, None, json!(null)).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{uri}");
        }
    }

    #[tokio::test]
    async fn closing_a_stream_frees_its_slot() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let hub = state.hub.clone();
        let app = api::router(state);
        let token = signup(&app).await;
        sync(&app, &token, 1, 600).await;
        let user = 1;
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/users/luke/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = res.into_body();
        next_stats(&mut body).await;
        assert_eq!(hub.watchers(user), 1);
        drop(body);
        assert_eq!(hub.watchers(user), 0);
    }

    /// The stream's body ends (no more frames) within a few seconds.
    async fn assert_stream_ends(body: &mut Body) {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
                .await
                .expect("the stream ends within 5 seconds");
            match frame {
                None => return,
                Some(f) => {
                    let f = f.unwrap();
                    let text = f
                        .data_ref()
                        .map(|d| String::from_utf8_lossy(d).into_owned())
                        .unwrap_or_default();
                    // Keep-alive comments are fine; numbers are not.
                    assert!(!text.contains("event: stats"), "another event: {text}");
                }
            }
        }
    }

    fn suspend(state: &AppState) {
        let c = db::lock(&state.conn);
        crate::users::run(&c, &["suspend".into(), "luke".into()], api::now()).unwrap();
    }

    /// What a suspended account's stats look like: a flag and a message, no numbers.
    fn assert_suspended(v: &Value) {
        assert_eq!(v["suspended"], true, "{v}");
        assert_eq!(v["message"], "This account is suspended", "{v}");
        let text = v.to_string();
        for leak in ["today_secs", "week_secs", "week", "streak", "goals", "1200"] {
            assert!(!text.contains(leak), "leaks `{leak}`: {text}");
        }
    }

    #[tokio::test]
    async fn a_suspended_account_has_no_public_stats() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let app = api::router(state.clone());
        let token = signup(&app).await;
        sync(&app, &token, 1, 1_200).await;
        suspend(&state);
        for who in [None, Some(token.as_str())] {
            let (code, text) = call(&app, "GET", "/api/users/luke/stats", who, json!(null)).await;
            assert_eq!(code, StatusCode::OK, "{text}");
            assert_suspended(&serde_json::from_str(&text).unwrap());
        }
    }

    #[tokio::test]
    async fn a_suspended_account_streams_one_notice_and_no_numbers() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let hub = state.hub.clone();
        let app = api::router(state.clone());
        let token = signup(&app).await;
        sync(&app, &token, 1, 1_200).await;
        suspend(&state);
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/users/luke/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let mut body = res.into_body();
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("an event within 5 seconds")
            .expect("stream still open")
            .unwrap();
        let text = String::from_utf8_lossy(frame.data_ref().unwrap()).to_string();
        // A browser that reconnects anyway waits an hour, not a few seconds.
        assert!(text.contains("retry: 3600000"), "{text}");
        let data = text.lines().find(|l| l.starts_with("data:")).unwrap();
        assert_suspended(&serde_json::from_str(data.trim_start_matches("data:").trim()).unwrap());
        assert_stream_ends(&mut body).await;
        drop(body);
        assert_eq!(hub.watchers(1), 0, "a suspended account holds no slot");
        // The open page stops listening and reloads into the stand-in page,
        // which has no live script, instead of drawing "NaNm".
        assert!(SCRIPT.contains("if(d.suspended){if(es)es.close();location.reload();return}"));
    }

    #[tokio::test]
    async fn an_open_stream_stops_showing_numbers_once_the_account_is_suspended() {
        let state = AppState::new(db::open(":memory:").unwrap(), true);
        let hub = state.hub.clone();
        let app = api::router(state.clone());
        let token = signup(&app).await;
        sync(&app, &token, 1, 1_200).await;
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/users/luke/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = res.into_body();
        let first = next_stats(&mut body).await;
        assert_eq!(first["today_secs"], 1_200);
        suspend(&state);
        // Anything that wakes the stream (a refresh, a goal change) now
        // sends the notice and closes it.
        hub.notify(1);
        assert_suspended(&next_stats(&mut body).await);
        assert_stream_ends(&mut body).await;
    }
}
