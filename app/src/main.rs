// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Ember's desktop app. The screens are in `ui/`; every number and every
//! action comes from the `ember` library, the same code the command line runs.
//!
//! The AI tools' hooks point at whatever binary ran `setup`, so this binary
//! also *is* the command line: started with arguments (`ember-app hook
//! claude-code`) it runs `ember`'s commands and exits, without opening a window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod panel;

use std::path::PathBuf;
use std::time::Duration;

use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;

fn json<T: serde::Serialize>(v: T) -> Result<serde_json::Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Run slow work (network, waiting for the browser) off the window's thread.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

// Off the window's thread: it reads the whole log and is asked every 3 seconds.
#[tauri::command]
async fn snapshot() -> Result<serde_json::Value, String> {
    blocking(|| json(ember::live::snapshot()?)).await
}

#[tauri::command]
fn set_paused(paused: bool) -> Result<bool, String> {
    ember::appctl::set_paused(paused)
}

/// Pause for `1h`, `30m` or until `tomorrow`.
#[tauri::command]
fn pause_for(how_long: String) -> Result<i64, String> {
    ember::appctl::pause_for(&how_long)
}

#[tauri::command]
async fn settings() -> Result<serde_json::Value, String> {
    json(blocking(ember::appctl::settings).await?)
}

#[tauri::command]
async fn account() -> Result<serde_json::Value, String> {
    blocking(|| json(ember::appctl::account())).await
}

#[tauri::command]
async fn setup_all() -> Result<Vec<String>, String> {
    blocking(ember::appctl::setup_all).await
}

#[tauri::command]
async fn sign_in(server: String) -> Result<String, String> {
    blocking(move || ember::appctl::sign_in(&server)).await
}

#[tauri::command]
async fn sign_out() -> Result<bool, String> {
    blocking(ember::appctl::sign_out).await
}

#[tauri::command]
async fn open_profile() -> Result<(), String> {
    let url = blocking(ember::appctl::profile_url).await?;
    ember::appctl::open_url(&url);
    Ok(())
}

/// Write the "why did this count?" page and open it in the browser.
#[tauri::command]
async fn open_explain() -> Result<(), String> {
    blocking(ember::explain_page::open_week).await.map(|_| ())
}

/// What Ember has for a stretch of a day, and why the rest isn't there.
#[tauri::command]
async fn missing_check(
    date: String,
    start: String,
    end: String,
) -> Result<serde_json::Value, String> {
    json(blocking(move || ember::missing::check_times(&date, &start, &end)).await?)
}

/// Tell the people who run the server. Only the send button calls this.
#[tauri::command]
async fn missing_send(
    date: String,
    start: String,
    end: String,
    kind: String,
    note: String,
) -> Result<(), String> {
    blocking(move || {
        let found = ember::missing::check_times(&date, &start, &end)?;
        ember::missing::send(&found, &kind, &note)
    })
    .await
}

/// Your reports that have an answer.
#[tauri::command]
async fn missing_sent() -> Result<serde_json::Value, String> {
    json(blocking(ember::missing::sent).await?)
}

/// The newer version's number, if there is one and notices are on.
#[tauri::command]
async fn update_notice() -> Result<Option<String>, String> {
    blocking(|| Ok(ember::update::app_notice())).await
}

#[tauri::command]
fn set_update_notices(on: bool) -> Result<(), String> {
    ember::update::set_notices(on)
}

/// Whether Ember may look at how long ago the keyboard or mouse was used.
#[tauri::command]
fn set_activity(on: bool) -> Result<(), String> {
    ember::activity::set_all(on)
}

/// The answer to "Hackatime joins your total".
#[tauri::command]
async fn set_hackatime(on: bool) -> Result<(), String> {
    blocking(move || ember::hackatime::told(on)).await
}

/// A server to offer, if you were seen using one. This connects to nothing.
#[tauri::command]
async fn server_offer() -> Result<serde_json::Value, String> {
    json(blocking(ember::appctl::server_offer).await?)
}

/// Put Ember on the server that is offered. Only the "set it up" button calls this.
#[tauri::command]
async fn set_up_server(host: String) -> Result<String, String> {
    blocking(move || ember::appctl::set_up_server(&host)).await
}

#[tauri::command]
fn skip_server(host: String) -> Result<(), String> {
    ember::appctl::skip_server(&host)
}

#[tauri::command]
fn open_releases() {
    ember::appctl::open_url(&ember::update::releases_url());
}

/// Pick a folder in the system dialog and stop recording work in it.
#[tauri::command]
async fn exclude_folder(app: tauri::AppHandle) -> Result<Option<serde_json::Value>, String> {
    let Some(picked) = app.dialog().file().blocking_pick_folder() else {
        return Ok(None);
    };
    let path: PathBuf = picked.into_path().map_err(|e| e.to_string())?;
    let x = blocking(move || ember::appctl::exclude_folder(&path)).await?;
    Ok(Some(json(x)?))
}

#[tauri::command]
fn include_folder(path: String) -> Result<bool, String> {
    Ok(ember::appctl::include_folder(&PathBuf::from(path))?.is_some())
}

#[tauri::command]
fn art_apps() -> Result<serde_json::Value, String> {
    json(ember::appctl::art_apps()?)
}

#[tauri::command]
async fn set_art_app(id: String, on: bool, project: Option<String>) -> Result<(), String> {
    blocking(move || ember::appctl::set_art_app(&id, on, project.as_deref())).await
}

#[tauri::command]
fn reminders_on() -> Result<bool, String> {
    ember::reminder::is_on()
}

#[tauri::command]
fn set_reminders(on: bool) -> Result<(), String> {
    ember::reminder::set_on(on)
}

/// Every few minutes, show the streak reminder if one is due. All the rules
/// (once a day, evenings only, off switch) are in `ember::reminder`.
fn watch_streak(app: tauri::AppHandle) {
    std::thread::spawn(move || loop {
        if let Ok(Some(note)) = ember::reminder::take() {
            let _ = app
                .notification()
                .builder()
                .title(note.title)
                .body(note.body)
                .show();
        }
        std::thread::sleep(Duration::from_secs(600));
    });
}

/// Codex, Cline and a few others have no hook: Ember reads their session
/// files. Do that every minute (and sync), or the app shows nothing for them
/// until someone runs a command.
fn watch_sessions() {
    std::thread::spawn(|| loop {
        ember::appctl::catch_up();
        std::thread::sleep(Duration::from_secs(60));
    });
}

// ---- timelapses (`ember::kindle`). Pictures never leave this computer. ----

#[tauri::command]
async fn kindle_live() -> Result<serde_json::Value, String> {
    json(blocking(ember::kindle::live).await?)
}

/// macOS hands an app without this permission a picture of the bare desktop
/// instead of an error, so ask before recording an hour of wallpaper.
#[cfg(target_os = "macos")]
fn screen_allowed() -> Result<(), String> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    // SAFETY: both take nothing and return a C bool.
    if unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() } {
        return Ok(());
    }
    Err("allow Ember under System Settings, Privacy & Security, Screen Recording. Then quit Ember and open it again.".into())
}

#[cfg(not(target_os = "macos"))]
fn screen_allowed() -> Result<(), String> {
    Ok(())
}

/// The same without asking, for the watcher nobody pressed a button for.
#[cfg(target_os = "macos")]
fn screen_already_allowed() -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    // SAFETY: takes nothing and returns a C bool.
    unsafe { CGPreflightScreenCaptureAccess() }
}

#[cfg(not(target_os = "macos"))]
fn screen_already_allowed() -> bool {
    true
}

#[tauri::command]
async fn kindle_auto() -> Result<serde_json::Value, String> {
    json(blocking(ember::kindle::auto_choice).await?)
}

#[tauri::command]
async fn set_kindle_auto(on: bool) -> Result<(), String> {
    if on {
        screen_allowed()?;
    }
    blocking(move || ember::kindle::set_auto(on)).await
}

/// Start a timelapse when a creative app is in front, if you said yes to that.
fn watch_creative(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        let mut watch = ember::kindle::AutoWatch::default();
        loop {
            if let Some(note) = watch.tick(screen_already_allowed()) {
                let _ = app
                    .notification()
                    .builder()
                    .title(note.title)
                    .body(note.body)
                    .show();
            }
            std::thread::sleep(Duration::from_secs(ember::kindle::LOOK_EVERY));
        }
    });
}

#[tauri::command]
async fn kindle_start(every: i64) -> Result<String, String> {
    screen_allowed()?;
    blocking(move || ember::kindle::start(every)).await
}

#[tauri::command]
async fn kindle_stop() -> Result<(), String> {
    blocking(|| {
        ember::kindle::stop();
        Ok(())
    })
    .await
}

#[tauri::command]
fn kindle_pause(name: String, on: bool) -> Result<(), String> {
    ember::kindle::set_session_paused(&name, on)
}

#[tauri::command]
async fn kindle_sessions() -> Result<serde_json::Value, String> {
    json(blocking(ember::kindle::sessions).await?)
}

#[tauri::command]
async fn kindle_watch(name: String) -> Result<(), String> {
    blocking(move || ember::kindle::watch(&name)).await
}

#[tauri::command]
async fn kindle_video(name: String) -> Result<(), String> {
    blocking(move || ember::kindle::video(&name)).await
}

#[tauri::command]
fn kindle_folder(name: String) -> Result<(), String> {
    ember::kindle::open_folder(&name)
}

#[tauri::command]
async fn kindle_delete(name: String) -> Result<(), String> {
    blocking(move || ember::kindle::delete(&name)).await
}

/// The app's icon with a red dot in the corner.
fn recording_icon(icon: &tauri::image::Image) -> tauri::image::Image<'static> {
    let (w, h) = (icon.width(), icon.height());
    let mut rgba = icon.rgba().to_vec();
    let r = i64::from(w.min(h)) * 3 / 10;
    let (cx, cy) = (i64::from(w) - r, i64::from(h) - r);
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i as i64 % i64::from(w), i as i64 / i64::from(w));
        if (x - cx).pow(2) + (y - cy).pow(2) <= r * r {
            *px = [0xec, 0x37, 0x50, 0xff];
        }
    }
    tauri::image::Image::new_owned(rgba, w, h)
}

/// Keep the tray and the window's title saying whether the screen is being
/// recorded, also while the window is closed.
fn watch_recording(
    app: tauri::AppHandle,
    tray: tauri::tray::TrayIcon,
    stop: MenuItem<tauri::Wry>,
    icon: tauri::image::Image<'static>,
) {
    let dot = recording_icon(&icon);
    std::thread::spawn(move || {
        let mut shown = None;
        let mut told = None;
        loop {
            if let Ok(live) = ember::kindle::live() {
                let state = live
                    .recording
                    .as_ref()
                    .map(|r| (r.paused || r.ember_paused, r.ours));
                if state != shown {
                    shown = state;
                    let title = match state {
                        Some((false, _)) => "● recording your screen",
                        Some((true, _)) => "timelapse paused",
                        None => "ember",
                    };
                    let _ = tray.set_icon(Some(if matches!(state, Some((false, _))) {
                        dot.clone()
                    } else {
                        icon.clone()
                    }));
                    let _ = tray.set_tooltip(Some(title));
                    let _ = stop.set_enabled(matches!(state, Some((_, true))));
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = w.set_title(title);
                    }
                }
                if live.error != told {
                    if let Some(e) = &live.error {
                        let _ = app
                            .notification()
                            .builder()
                            .title("Timelapse stopped")
                            .body(e)
                            .show();
                    }
                    told = live.error;
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() -> std::process::ExitCode {
    // Hooks and scripts call this binary like `ember`: no window, no startup cost.
    // Old macOS passes `-psn_...` when Finder opens the app: that is not a command.
    let first = std::env::args_os().nth(1);
    if let Some(command) = first.filter(|a| !a.to_string_lossy().starts_with("-psn_")) {
        // `update` swaps in the command-line binary, which would replace the app.
        if command == "update"
            && !std::env::args().any(|a| a == "--check" || a == "--notices" || a == "--auto")
        {
            eprintln!(
                "Update the app by downloading it: {}",
                ember::update::releases_url()
            );
            return std::process::ExitCode::FAILURE;
        }
        ember::store::leave_appimage();
        return ember::cli::run();
    }
    tauri::Builder::default()
        // Opening Ember again brings back the one that is already running, often in
        // the tray. This has to be the first plugin.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            panel::open_main(app.clone());
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            snapshot,
            set_paused,
            pause_for,
            panel::panel_fit,
            panel::panel_close,
            panel::open_main,
            settings,
            account,
            setup_all,
            sign_in,
            sign_out,
            open_profile,
            open_explain,
            missing_check,
            missing_send,
            missing_sent,
            exclude_folder,
            include_folder,
            art_apps,
            set_art_app,
            reminders_on,
            set_reminders,
            update_notice,
            set_update_notices,
            set_activity,
            set_hackatime,
            server_offer,
            set_up_server,
            skip_server,
            open_releases,
            kindle_live,
            kindle_start,
            kindle_stop,
            kindle_pause,
            kindle_sessions,
            kindle_watch,
            kindle_video,
            kindle_folder,
            kindle_delete,
            kindle_auto,
            set_kindle_auto
        ])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open ember", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let stop = MenuItem::with_id(app, "stop", "Stop timelapse", false, None::<&str>)?;
            let today = MenuItem::with_id(app, "today", "Today", true, None::<&str>)?;
            let on = ember::appctl::tray_time();
            let beside = CheckMenuItem::with_id(
                app,
                "beside",
                "Show today's time beside the icon",
                true,
                on,
                None::<&str>,
            )?;
            // Windows has no room for text beside a tray icon.
            let menu = if cfg!(windows) {
                Menu::with_items(app, &[&today, &open, &stop, &quit])?
            } else {
                Menu::with_items(app, &[&today, &open, &beside, &stop, &quit])?
            };
            let chosen = beside.clone();
            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/icon.png"))?;
            let tray = TrayIconBuilder::new()
                .icon(icon.clone())
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| panel::clicked(tray, &event))
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => show(app),
                    "today" => panel::from_menu(app),
                    "beside" => {
                        let on = chosen.is_checked().unwrap_or(false);
                        if let Err(e) = ember::appctl::set_tray_time(on) {
                            eprintln!("ember: {e}");
                        }
                    }
                    // Stopping can wait on a slow screenshot: not on this thread.
                    "stop" => {
                        std::thread::spawn(ember::kindle::stop);
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            panel::watch_today(tray.clone(), today, beside);
            watch_recording(app.handle().clone(), tray, stop, icon.to_owned());
            watch_streak(app.handle().clone());
            watch_sessions();
            watch_creative(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == panel::LABEL {
                match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        panel::close(window.app_handle());
                    }
                    tauri::WindowEvent::Focused(false) => panel::close(window.app_handle()),
                    _ => {}
                }
                return;
            }
            // Closing the window keeps Ember in the tray; Quit really quits.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                // Asking waits while a first picture is taken: not on this thread.
                let app = window.app_handle().clone();
                std::thread::spawn(move || {
                    let live = ember::kindle::live().ok().and_then(|l| l.recording);
                    if live.is_some_and(|r| r.ours) {
                        let _ = app
                            .notification()
                            .builder()
                            .title("Still recording your screen")
                            .body("Ember is in the tray. Stop the timelapse from its menu.")
                            .show();
                    }
                });
            }
        })
        .build(tauri::generate_context!())
        .expect("the Ember app failed to start")
        .run(|_app, event| match event {
            // Quitting ends the recording cleanly, so it can be played at once.
            tauri::RunEvent::Exit => ember::kindle::stop(),
            // A Mac doesn't start a second copy: it tells the running one.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => panel::open_main(_app.clone()),
            _ => {}
        });
    std::process::ExitCode::SUCCESS
}
