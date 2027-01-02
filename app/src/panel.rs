// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! The small window by the tray icon: today's time without opening the app.
//!
//! Windows and macOS open it with a click on the icon. Linux trays only know
//! menus, so there the menu's first line is today's time and opens it.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tauri::menu::{CheckMenuItem, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconEvent};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, Rect, WebviewWindow, Wry};

pub const LABEL: &str = "panel";
const WIDTH: f64 = 330.0;
const MARGIN: f64 = 8.0;
/// A click on the icon takes the focus first, which closes an open panel. So a
/// click this soon after it closed means "close", not "open it again".
const SAME_CLICK_MS: i64 = 400;

static CLOSED_AT: AtomicI64 = AtomicI64::new(0);
/// Where the icon was when the panel opened, in pixels: x, y, width, height.
static ICON: Mutex<Option<Area>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Area {
    fn of(rect: Rect) -> Self {
        let (at, size) = (
            rect.position.to_physical::<f64>(1.0),
            rect.size.to_physical::<f64>(1.0),
        );
        Area {
            x: at.x,
            y: at.y,
            w: size.width,
            h: size.height,
        }
    }

    fn middle(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    fn holds(&self, (x, y): (f64, f64)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// The panel's corner: centred on the icon, on the side of it with room, and
/// all of it on the icon's screen.
fn place(icon: Area, screen: Area, (w, h): (f64, f64), margin: f64) -> (f64, f64) {
    let (cx, cy) = icon.middle();
    let keep = |at: f64, from: f64, len: f64, size: f64| {
        at.min(from + len - size - margin).max(from + margin)
    };
    let below = cy < screen.y + screen.h / 2.0;
    let y = if below {
        icon.y + icon.h + margin
    } else {
        icon.y - h - margin
    };
    (
        keep(cx - w / 2.0, screen.x, screen.w, w),
        keep(y, screen.y, screen.h, h),
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn put(window: &WebviewWindow) {
    let (Ok(size), Ok(screens)) = (window.outer_size(), window.available_monitors()) else {
        return;
    };
    let area = |m: &tauri::Monitor| Area {
        x: m.position().x.into(),
        y: m.position().y.into(),
        w: m.size().width.into(),
        h: m.size().height.into(),
    };
    let icon = *ICON.lock().unwrap_or_else(PoisonError::into_inner);
    let on = icon.and_then(|i| screens.iter().find(|m| area(m).holds(i.middle())));
    let Some(screen) = on.or_else(|| screens.first()) else {
        return;
    };
    let scale = screen.scale_factor();
    let s = area(screen);
    // No icon to go by: the top right corner, where most Linux trays are.
    let icon = icon.unwrap_or(Area {
        x: s.x + s.w,
        y: s.y + 24.0 * scale,
        w: 0.0,
        h: 0.0,
    });
    let size = (f64::from(size.width), f64::from(size.height));
    let (x, y) = place(icon, s, size, MARGIN * scale);
    let _ = window.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
}

/// Show the panel, or close it when it is open. `icon` is where the tray icon is.
fn toggle(app: &AppHandle, icon: Option<Area>) {
    if let Some(w) = app.get_webview_window(LABEL) {
        if w.is_visible().unwrap_or(false) {
            return close(app);
        }
    }
    if now_ms() - CLOSED_AT.load(Ordering::Relaxed) < SAME_CLICK_MS {
        return;
    }
    *ICON.lock().unwrap_or_else(PoisonError::into_inner) = icon;
    let window = match app.get_webview_window(LABEL) {
        Some(w) => w,
        // Made on the first click: most days nobody opens it, and it costs memory.
        None => {
            let page = tauri::WebviewUrl::App("panel.html".into());
            let made = tauri::WebviewWindowBuilder::new(app, LABEL, page)
                .title("ember today")
                .inner_size(WIDTH, 300.0)
                .decorations(false)
                // GTK won't let a program resize a window that people can't.
                .resizable(cfg!(target_os = "linux"))
                .skip_taskbar(true)
                .always_on_top(true)
                .visible(false)
                .build();
            match made {
                Ok(w) => w,
                Err(e) => return eprintln!("ember: the tray panel didn't open: {e}"),
            }
        }
    };
    put(&window);
    let _ = window.show();
    // Some window managers place a window only once it is on screen.
    put(&window);
    let _ = window.set_focus();
}

pub fn close(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        CLOSED_AT.store(now_ms(), Ordering::Relaxed);
        let _ = w.hide();
    }
}

/// The panel's page says how tall its contents are.
#[tauri::command]
pub fn panel_fit(window: WebviewWindow, height: f64) {
    if window.label() != LABEL || !height.is_finite() {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let size = PhysicalSize::new(
        (WIDTH * scale).round() as u32,
        (height.clamp(120.0, 620.0) * scale).ceil() as u32,
    );
    if window.inner_size().is_ok_and(|now| now != size) {
        let _ = window.set_size(size);
        put(&window);
    }
}

#[tauri::command]
pub fn panel_close(app: AppHandle) {
    close(&app);
}

#[tauri::command]
pub fn open_main(app: AppHandle) {
    close(&app);
    crate::show(&app);
}

pub fn clicked(tray: &TrayIcon, event: &TrayIconEvent) {
    if let TrayIconEvent::Click {
        rect,
        button: MouseButton::Left,
        button_state: MouseButtonState::Up,
        ..
    } = event
    {
        toggle(tray.app_handle(), Some(Area::of(*rect)));
    }
}

/// The menu's line for it. There the pointer is the best guess at the icon.
pub fn from_menu(app: &AppHandle) {
    let at = app.cursor_position().ok().map(|p| Area {
        x: p.x,
        y: p.y,
        w: 0.0,
        h: 0.0,
    });
    toggle(app, at.filter(|a| (a.x, a.y) != (0.0, 0.0)));
}

/// `2h 14m`, the way the app's pages write it.
pub fn short(secs: i64) -> String {
    let m = secs.max(0) / 60;
    match (m / 60, m % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// Keep today's time in the tray's menu and, if you chose that, beside the icon.
pub fn watch_today(tray: TrayIcon, line: MenuItem<Wry>, beside: CheckMenuItem<Wry>) {
    std::thread::spawn(move || {
        let mut shown = (String::new(), String::new());
        loop {
            if let Ok(s) = ember::live::snapshot() {
                let time = short(s.you);
                let text = if s.paused {
                    format!("{time} today, paused")
                } else {
                    format!("{time} today")
                };
                let title = if beside.is_checked().unwrap_or(false) {
                    time
                } else {
                    String::new()
                };
                if text != shown.0 {
                    let _ = line.set_text(&text);
                }
                if title != shown.1 {
                    let _ = tray.set_title(Some(&title));
                }
                shown = (text, title);
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Area = Area {
        x: 0.0,
        y: 0.0,
        w: 1920.0,
        h: 1080.0,
    };

    fn icon(x: f64, y: f64) -> Area {
        Area {
            x,
            y,
            w: 24.0,
            h: 24.0,
        }
    }

    #[test]
    fn it_opens_under_a_menu_bar_and_over_a_taskbar() {
        let size = (330.0, 300.0);
        assert_eq!(
            place(icon(1000.0, 0.0), SCREEN, size, 8.0),
            (847.0, 32.0),
            "menu bar"
        );
        assert_eq!(
            place(icon(1000.0, 1050.0), SCREEN, size, 8.0),
            (847.0, 742.0),
            "taskbar"
        );
    }

    #[test]
    fn it_stays_on_the_icons_screen() {
        let size = (330.0, 300.0);
        assert_eq!(place(icon(1890.0, 1050.0), SCREEN, size, 8.0).0, 1582.0);
        let left = Area {
            x: -1280.0,
            ..SCREEN
        };
        assert_eq!(place(icon(-1275.0, 0.0), left, size, 8.0).0, -1272.0);
        // Taller than the room there is: the top stays in reach.
        assert_eq!(
            place(icon(0.0, 1050.0), SCREEN, (330.0, 2000.0), 8.0).1,
            8.0
        );
    }

    #[test]
    fn times_are_written_as_in_the_app() {
        for (secs, text) in [(0, "0m"), (59, "0m"), (3_600, "1h"), (8_040, "2h 14m")] {
            assert_eq!(short(secs), text);
        }
    }
}
