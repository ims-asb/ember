// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `desk`'s two questions on Wayland, where each desktop answers its own way.
//!
//! - Idle time: `ext-idle-notify-v1` (KDE Plasma, Sway, Hyprland and others), or
//!   GNOME's `org.gnome.Mutter.IdleMonitor`.
//! - App in front: `wlr-foreign-toplevel-management` (Sway, Hyprland and
//!   others), a small script loaded into KDE's KWin, or a small GNOME Shell
//!   extension, since GNOME tells no one otherwise.
//!
//! The wlr protocol also sends window titles. They are thrown away unread.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use wayland_client::backend::ObjectId;
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self as notification, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self as handle, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self as manager, ZwlrForeignToplevelManagerV1,
};
use zbus::wire::DynamicDeserialize;
use zbus::{block_on, Connection as Dbus, DynamicType, Proxy as Bus};

#[path = "desk_wayland_shot.rs"]
pub mod shot;

const NOTIFIER: &str = "ext_idle_notifier_v1";
/// The first version that reports input even while something (a video, a
/// "stay awake" tool) asks the screen not to sleep. With the older one, you would
/// seem to be there all that time.
const NOTIFIER_VERSION: u32 = 2;
const TOPLEVELS: &str = "zwlr_foreign_toplevel_manager_v1";
/// The compositor says "idle" after this long without input.
const GAP: i64 = 1;

const MUTTER: &str = "org.gnome.Mutter.IdleMonitor";
const MUTTER_PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";
const SHELL: &str = "org.gnome.Shell";
const EXTENSION: &str = "ember-front@ember";
const EXTENSION_PATH: &str = "/dev/ember/Front";
const EXTENSION_NAME: &str = "dev.ember.Front";
const KWIN: &str = "org.kde.KWin";
const KWIN_SCRIPT: &str = "ember-front";
const DESK: &str = "dev.ember.Desk";
/// How long a question over D-Bus may take.
const ANSWER: Duration = Duration::from_secs(2);

/// What this desktop offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Desktop {
    /// Both answers come over Wayland.
    Wlroots,
    Kde,
    Gnome {
        extension: bool,
    },
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn bus() -> Option<Dbus> {
    block_on(
        zbus::connection::Builder::session()
            .method_timeout(ANSWER)
            .build(),
    )
    .ok()
}

fn has_owner(bus: &Dbus, name: &str) -> bool {
    let Ok(name) = name.try_into() else {
        return false;
    };
    block_on(async {
        let dbus = zbus::fdo::DBusProxy::new(bus).await?;
        dbus.name_has_owner(name).await
    })
    .unwrap_or(false)
}

/// One question over D-Bus; `None` when nothing answers it.
fn call<R>(
    bus: &Dbus,
    to: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl serde::Serialize + DynamicType),
) -> Option<R>
where
    R: for<'d> DynamicDeserialize<'d>,
{
    block_on(async {
        let proxy = Bus::new(bus, to, path, interface).await?;
        proxy.call(method, body).await
    })
    .ok()
}

fn extension_answer(bus: &Dbus) -> Option<String> {
    call(bus, SHELL, EXTENSION_PATH, EXTENSION_NAME, "Get", &())
}

fn globals() -> Option<(bool, bool)> {
    struct Nothing;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Nothing {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    let conn = Connection::connect_to_env().ok()?;
    let (globals, _) = registry_queue_init::<Nothing>(&conn).ok()?;
    let has = |list: &GlobalList, name: &str, version: u32| {
        list.contents().with_list(|all| {
            all.iter()
                .any(|g| g.interface == name && g.version >= version)
        })
    };
    Some((
        has(&globals, NOTIFIER, NOTIFIER_VERSION),
        has(&globals, TOPLEVELS, 1),
    ))
}

fn desktop() -> Option<Desktop> {
    let (idle, toplevels) = globals()?;
    if idle && toplevels {
        return Some(Desktop::Wlroots);
    }
    let bus = bus()?;
    if idle && has_owner(&bus, KWIN) {
        Some(Desktop::Kde)
    } else if has_owner(&bus, MUTTER) {
        let extension = extension_answer(&bus).is_some();
        Some(Desktop::Gnome { extension })
    } else {
        None
    }
}

pub fn support() -> super::Support {
    match desktop() {
        Some(Desktop::Gnome { extension: false }) => super::Support::NeedsGnomeExtension,
        Some(_) => super::Support::Yes,
        None => super::Support::No,
    }
}

// ---- what the Wayland events say ----

/// When the input stopped, from the compositor's "idle" and "resumed".
#[derive(Debug, Default)]
struct Idle {
    /// Seconds since 1970, like the rest.
    asked_at: i64,
    idled_at: Option<i64>,
    resumed: bool,
}

impl Idle {
    /// Seconds without input, or `None` if no input was seen since asking: then
    /// there is no telling when the last one was.
    fn secs(&self, now: i64) -> Option<i64> {
        match self.idled_at {
            // Idle from the start.
            Some(at) if !self.resumed && at - self.asked_at <= GAP + 1 => None,
            Some(at) => Some(now - at + GAP),
            // Not yet long enough to hear "idle".
            None if !self.resumed && now - self.asked_at <= GAP + 1 => None,
            None => Some(0),
        }
    }
}

#[derive(Debug, Default)]
struct Window {
    app: String,
    /// What the next `done` makes of `active`.
    next: bool,
    active: bool,
    /// When it became active, to pick the newest.
    since: u64,
}

#[derive(Default)]
struct Windows {
    open: HashMap<ObjectId, Window>,
    changes: u64,
}

impl Windows {
    fn done(&mut self, id: &ObjectId) {
        let Some(w) = self.open.get_mut(id) else {
            return;
        };
        if w.next && !w.active {
            self.changes += 1;
            w.since = self.changes;
        }
        w.active = w.next;
    }

    fn front(&self) -> Option<String> {
        let active = self.open.values().filter(|w| w.active);
        active.max_by_key(|w| w.since).map(|w| w.app.clone())
    }
}

#[derive(Default)]
struct Seen {
    idle: Idle,
    windows: Windows,
}

struct State(Arc<Mutex<Seen>>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: notification::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = &mut locked(&state.0).idle;
        match event {
            notification::Event::Idled => idle.idled_at = Some(crate::store::now()),
            notification::Event::Resumed => {
                idle.idled_at = None;
                idle.resumed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let manager::Event::Toplevel { toplevel } = event {
            let windows = &mut locked(&state.0).windows;
            windows.open.insert(toplevel.id(), Window::default());
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        manager::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &ZwlrForeignToplevelHandleV1,
        event: handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let windows = &mut locked(&state.0).windows;
        let id = toplevel.id();
        match event {
            handle::Event::AppId { app_id } => {
                if let Some(w) = windows.open.get_mut(&id) {
                    w.app = app_id;
                }
            }
            handle::Event::State { state } => {
                if let Some(w) = windows.open.get_mut(&id) {
                    let activated = handle::State::Activated as u32;
                    let (states, _) = state.as_chunks::<4>();
                    w.next = states.iter().any(|s| u32::from_ne_bytes(*s) == activated);
                }
            }
            handle::Event::Done => windows.done(&id),
            handle::Event::Closed => {
                windows.open.remove(&id);
                toplevel.destroy();
            }
            _ => {}
        }
    }
}

// ---- asking ----

struct Session {
    desktop: Desktop,
    seen: Arc<Mutex<Seen>>,
    /// The thread reading Wayland events ended: the compositor is gone.
    gone: Arc<AtomicBool>,
    bus: Option<Dbus>,
    /// What KWin's script last said.
    kwin: Arc<Mutex<String>>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn open() -> Option<Session> {
    let desktop = desktop()?;
    let mut session = Session {
        desktop,
        seen: Arc::default(),
        gone: Arc::default(),
        bus: None,
        kwin: Arc::default(),
    };
    if matches!(desktop, Desktop::Wlroots | Desktop::Kde) {
        watch_wayland(&session)?;
    }
    match desktop {
        Desktop::Wlroots => {}
        Desktop::Kde => session.bus = Some(serve_kwin(session.kwin.clone())?),
        Desktop::Gnome { .. } => session.bus = Some(bus()?),
    }
    Some(session)
}

fn watch_wayland(session: &Session) -> Option<()> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue): (_, EventQueue<State>) = registry_queue_init(&conn).ok()?;
    let qh = queue.handle();
    let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).ok()?;
    let notifier: ExtIdleNotifierV1 = globals
        .bind(&qh, NOTIFIER_VERSION..=NOTIFIER_VERSION, ())
        .ok()?;
    locked(&session.seen).idle.asked_at = crate::store::now();
    let gap = u32::try_from(GAP * 1_000).ok()?;
    let notification = notifier.get_input_idle_notification(gap, &seat, &qh, ());
    let toplevels = (session.desktop == Desktop::Wlroots)
        .then(|| globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ()))
        .transpose()
        .ok()?;
    let mut state = State(session.seen.clone());
    // One for the list of windows, one for what each is.
    queue.roundtrip(&mut state).ok()?;
    queue.roundtrip(&mut state).ok()?;
    let gone = session.gone.clone();
    thread::spawn(move || {
        let _keep = (seat, notifier, notification, toplevels);
        while queue.blocking_dispatch(&mut state).is_ok() {}
        gone.store(true, Ordering::Relaxed);
    });
    Some(())
}

/// What KWin's script calls.
struct Desk(Arc<Mutex<String>>);

#[zbus::interface(name = "dev.ember.Desk")]
impl Desk {
    fn front(&self, class: String) {
        *locked(&self.0) = class;
    }
}

fn serve_kwin(front: Arc<Mutex<String>>) -> Option<Dbus> {
    let bus = block_on(
        zbus::connection::Builder::session()
            .method_timeout(ANSWER)
            .name(DESK)
            .serve_at("/dev/ember/Desk", Desk(front))
            .build(),
    )
    .ok()?;
    load_kwin_script(&bus)?;
    Some(bus)
}

fn kwin_scripting<R>(
    bus: &Dbus,
    method: &str,
    body: &(impl serde::Serialize + DynamicType),
) -> Option<R>
where
    R: for<'d> DynamicDeserialize<'d>,
{
    let interface = "org.kde.kwin.Scripting";
    call(bus, KWIN, "/Scripting", interface, method, body)
}

fn load_kwin_script(bus: &Dbus) -> Option<()> {
    let file = crate::store::ensure_dir().ok()?.join("kwin_front.js");
    std::fs::write(&file, include_str!("kwin_front.js")).ok()?;
    // One left behind by a watcher that was killed.
    let _: bool = kwin_scripting(bus, "unloadScript", &KWIN_SCRIPT)?;
    let id: i32 = kwin_scripting(bus, "loadScript", &(file.to_str()?, KWIN_SCRIPT))?;
    if id < 0 {
        return None;
    }
    // Plasma 6's path, then Plasma 5's.
    [format!("/Scripting/Script{id}"), format!("/{id}")]
        .into_iter()
        .find_map(|path| call::<()>(bus, KWIN, &path, "org.kde.kwin.Script", "run", &()))
}

fn with_session<T>(ask: impl FnOnce(&Session) -> Option<T>) -> Option<T> {
    let mut session = locked(&SESSION);
    // Also asks again until the GNOME extension answers.
    let stale = session.as_ref().is_none_or(|s| {
        s.gone.load(Ordering::Relaxed) || s.desktop == Desktop::Gnome { extension: false }
    });
    if stale {
        *session = open();
    }
    ask(session.as_ref()?)
}

pub fn idle_secs() -> Option<i64> {
    with_session(|s| match s.desktop {
        Desktop::Wlroots | Desktop::Kde => locked(&s.seen).idle.secs(crate::store::now()),
        Desktop::Gnome { .. } => {
            let bus = s.bus.as_ref()?;
            let ms: u64 = call(bus, MUTTER, MUTTER_PATH, MUTTER, "GetIdletime", &())?;
            i64::try_from(ms / 1_000).ok()
        }
    })
}

pub fn front_app() -> Option<String> {
    with_session(|s| match s.desktop {
        Desktop::Wlroots => locked(&s.seen).windows.front(),
        Desktop::Kde => {
            let bus = s.bus.as_ref()?;
            let loaded: bool = kwin_scripting(bus, "isScriptLoaded", &KWIN_SCRIPT)?;
            // KWin was restarted: what it said last is no longer true.
            if !loaded {
                locked(&s.kwin).clear();
                load_kwin_script(bus)?;
                thread::sleep(Duration::from_millis(200));
            }
            Some(locked(&s.kwin).clone())
        }
        Desktop::Gnome { .. } => extension_answer(s.bus.as_ref()?),
    })
}

/// Take the script out of KWin again when the watcher ends.
pub fn close() {
    if let Some(s) = locked(&SESSION).take() {
        if let (Desktop::Kde, Some(bus)) = (s.desktop, &s.bus) {
            let _ = kwin_scripting::<bool>(bus, "unloadScript", &KWIN_SCRIPT);
        }
    }
}

// ---- the GNOME extension ----

fn extension_dir() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    let data = set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".local/share")))?;
    Some(data.join("gnome-shell/extensions").join(EXTENSION))
}

fn gsettings(args: &[&str]) -> Option<String> {
    let out = crate::store::outside("gsettings")
        .args(args)
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    out.status.success().then(|| text.trim().to_string())
}

/// `list` is what gsettings prints for a list of strings, `['a', 'b']` or
/// `@as []`. Returns it with `EXTENSION` in it or not.
fn with_extension(list: &str, wanted: bool) -> Option<String> {
    let inner = list
        .trim_start_matches("@as")
        .trim()
        .strip_prefix('[')?
        .strip_suffix(']')?;
    let ours = format!("'{EXTENSION}'");
    let mut all: Vec<&str> = inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ours)
        .collect();
    if wanted {
        all.push(&ours);
    }
    Some(format!("[{}]", all.join(", ")))
}

fn enable(wanted: bool) -> Option<()> {
    const KEY: [&str; 2] = ["org.gnome.shell", "enabled-extensions"];
    let list = gsettings(&["get", KEY[0], KEY[1]])?;
    let new = with_extension(&list, wanted)?;
    gsettings(&["set", KEY[0], KEY[1], &new]).map(drop)
}

pub fn install_extension() -> Result<(), String> {
    let dir = extension_dir().ok_or("there is no home folder")?;
    let write = |name: &str, text: &str| {
        std::fs::write(dir.join(name), text)
            .map_err(|e| format!("couldn't write {}: {e}", dir.display()))
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    write("extension.js", &extension_js())?;
    write(
        "metadata.json",
        include_str!("gnome_extension/metadata.json"),
    )?;
    enable(true).ok_or_else(|| {
        format!("it is in place but couldn't be switched on: gnome-extensions enable {EXTENSION}")
    })
}

/// The extension may only picture the apps `ember apps` lists, so that list is
/// written into it: any program can ask it, not just Ember.
fn extension_js() -> String {
    let names = serde_json::json!(crate::apps::every_alias()).to_string();
    include_str!("gnome_extension/extension.js").replace("[/* apps */]", &names)
}

/// Whether the extension on this computer is an older Ember's. If so it is replaced,
/// which GNOME notices at the next login.
fn refresh_extension() -> bool {
    let file = extension_dir().map(|d| d.join("extension.js"));
    let old = file.and_then(|f| std::fs::read_to_string(f).ok());
    old.is_some_and(|t| t != extension_js()) && install_extension().is_ok()
}

pub fn has_extension() -> bool {
    extension_dir().is_some_and(|d| d.exists())
}

/// Returns whether there was one.
pub fn remove_extension() -> bool {
    let Some(dir) = extension_dir().filter(|d| d.exists()) else {
        return false;
    };
    let _ = enable(false);
    std::fs::remove_dir_all(dir).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_time_comes_from_the_last_idle_and_resumed() {
        let mut idle = Idle {
            asked_at: 100,
            ..Default::default()
        };
        // Too soon to say.
        assert_eq!(idle.secs(101), None);
        assert_eq!(idle.secs(105), Some(0));
        // Away since before the watcher asked: no telling since when.
        idle.idled_at = Some(101);
        assert_eq!(idle.secs(400), None);
        // There at first, then gone.
        idle.idled_at = Some(130);
        assert_eq!(idle.secs(190), Some(61));
        // Back.
        idle.resumed = true;
        idle.idled_at = None;
        assert_eq!(idle.secs(200), Some(0));
        idle.idled_at = Some(201);
        assert_eq!(idle.secs(201), Some(1));
    }

    #[test]
    fn gnomes_list_of_extensions_is_edited_with_care() {
        let ours = "'ember-front@ember'";
        for empty in ["@as []", "[]"] {
            assert_eq!(with_extension(empty, true), Some(format!("[{ours}]")));
        }
        let two = "['a@b', 'c@d']";
        let added = with_extension(two, true).unwrap();
        assert_eq!(added, format!("['a@b', 'c@d', {ours}]"));
        assert_eq!(with_extension(&added, true), Some(added.clone()));
        assert_eq!(with_extension(&added, false).as_deref(), Some(two));
        // Anything unexpected is left alone.
        assert_eq!(with_extension("nonsense", true), None);
    }

    #[test]
    fn the_scripts_call_what_this_file_names() {
        let kwin = include_str!("kwin_front.js");
        assert!(kwin.contains(
            r#"callDBus("dev.ember.Desk", "/dev/ember/Desk", "dev.ember.Desk", "Front""#
        ));
        let gnome = include_str!("gnome_extension/extension.js");
        assert!(gnome.contains(EXTENSION_PATH) && gnome.contains(EXTENSION_NAME));
        assert!(include_str!("gnome_extension/metadata.json").contains(EXTENSION));
        // Neither ever reads a window's title.
        assert!(!kwin.contains("caption") && !gnome.contains("get_title"));
    }
}
