// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Ember's desktop app. The screens are in `ui/`; every number and every
//! action comes from the `ember` library, the same code the command line runs.
//!
//! The AI tools' hooks point at whatever binary ran `setup`, so this binary
//! also *is* the command line: started with arguments (`ember-app hook
//! claude-code`) it runs `ember`'s commands and exits, without opening a window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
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

#[tauri::command]
async fn settings() -> Result<serde_json::Value, String> {
    json(blocking(ember::appctl::settings).await?)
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

fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn main() -> std::process::ExitCode {
    // Hooks and scripts call this binary like `ember`: no window, no startup cost.
    // Old macOS passes `-psn_...` when Finder opens the app: that is not a command.
    let first = std::env::args_os().nth(1);
    if let Some(command) = first.filter(|a| !a.to_string_lossy().starts_with("-psn_")) {
        // `update` swaps in the command-line binary, which would replace the app.
        if command == "update" && !std::env::args().any(|a| a == "--check" || a == "--notices") {
            eprintln!(
                "Update the app by downloading it: {}",
                ember::update::releases_url()
            );
            return std::process::ExitCode::FAILURE;
        }
        return ember::cli::run();
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            snapshot,
            set_paused,
            settings,
            setup_all,
            sign_in,
            sign_out,
            open_profile,
            open_explain,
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
            open_releases
        ])
        .setup(|app| {
            let open = MenuItem::with_id(app, "open", "Open ember", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            TrayIconBuilder::new()
                .icon(tauri::image::Image::from_bytes(include_bytes!(
                    "../icons/icon.png"
                ))?)
                .menu(&menu)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            watch_streak(app.handle().clone());
            watch_sessions();
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window keeps Ember in the tray; Quit really quits.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("the Ember app failed to start");
    std::process::ExitCode::SUCCESS
}
