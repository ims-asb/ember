// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! A picture of the window in front, and of nothing else.
//!
//! Where the system can't give one window this is an error. It never falls back
//! to a picture of the whole screen.

use std::path::Path;

/// Returned when the window in front is not one that may be pictured, or when it
/// changed while the picture was taken, so there is no picture to keep.
pub const SKIPPED: &str = "the chosen app is not in front";

/// Whether the window in front may be pictured, from the names its program goes by:
/// what [`crate::desk::front_app`] says, and on Linux the program's name too.
pub type Allowed<'a> = &'a dyn Fn(&[String]) -> bool;

/// Say why not, if this computer can't picture one window.
pub fn supported() -> Result<(), String> {
    system::supported()
}

/// Save the window in front to `path`, as a PNG, if it is `allowed`.
pub fn save(allowed: Allowed, path: &Path) -> Result<(), String> {
    let done = system::save(allowed, path);
    if done.is_err() {
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Picture window `id` with `take`, and say yes only when the same window is in
/// front before and after. Not being able to tell is a no.
#[cfg(any(not(target_os = "linux"), test))]
fn still_in_front<W: PartialEq>(
    front: &dyn Fn() -> Option<(W, Vec<String>)>,
    allowed: Allowed,
    take: &mut dyn FnMut(&W) -> Result<(), String>,
) -> Result<(), String> {
    let ours = || {
        front()
            .filter(|(_, names)| allowed(names))
            .map(|(id, _)| id)
    };
    let id = ours().ok_or(SKIPPED)?;
    let took = take(&id);
    // Switching away is why a picture can fail, so look at that first.
    if ours().as_ref() != Some(&id) {
        return Err(SKIPPED.into());
    }
    took
}

/// `bgrx` is four bytes a pixel, blue first, the fourth unused.
#[cfg(any(windows, target_os = "linux"))]
fn write_png(path: &Path, bgrx: &[u8], width: u32, height: u32) -> Result<(), String> {
    let mut rgb = Vec::with_capacity(bgrx.len() / 4 * 3);
    for p in bgrx.as_chunks::<4>().0 {
        rgb.extend([p[2], p[1], p[0]]);
    }
    let fail = |e: &dyn std::fmt::Display| format!("can't save {}: {e}", path.display());
    let file = std::fs::File::create(path).map_err(|e| fail(&e))?;
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    let mut png = png.write_header().map_err(|e| fail(&e))?;
    png.write_image_data(&rgb).map_err(|e| fail(&e))?;
    png.finish().map_err(|e| fail(&e))
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::process::{Command, Stdio};

    pub fn supported() -> Result<(), String> {
        Ok(())
    }

    pub fn save(allowed: Allowed, path: &Path) -> Result<(), String> {
        let front = || crate::desk::front_window().map(|(id, app)| (id, vec![app]));
        still_in_front(&front, allowed, &mut |id| {
            // -l is the window, -o leaves out its shadow, -x the sound.
            let took = Command::new("/usr/sbin/screencapture")
                .args(["-x", "-o", "-t", "png", &format!("-l{id}")])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            match took {
                Ok(s) if s.success() && path.exists() => Ok(()),
                _ => Err("could not take a picture of the window. Allow Ember under System Settings, Privacy & Security, Screen Recording".into()),
            }
        })
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    /// BITMAPINFOHEADER; no colour table follows at 32 bits a pixel.
    #[repr(C)]
    #[derive(Default)]
    struct BitmapInfo {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bits: u16,
        compression: u32,
        image_size: u32,
        x_per_metre: i32,
        y_per_metre: i32,
        colours_used: u32,
        colours_important: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
        fn IsIconic(window: Handle) -> i32;
        fn PrintWindow(window: Handle, dc: Handle, flags: u32) -> i32;
        fn SetThreadDpiAwarenessContext(context: Handle) -> Handle;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(dc: Handle) -> Handle;
        fn CreateDIBSection(
            dc: Handle,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        fn SelectObject(dc: Handle, object: Handle) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
        fn DeleteDC(dc: Handle) -> i32;
        fn GdiFlush() -> i32;
    }
    /// PW_CLIENTONLY (no title bar, which names the file) and PW_RENDERFULLCONTENT
    /// (also what the graphics card draws, such as Blender's view).
    const WHAT: u32 = 1 | 2;
    /// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: sizes in real pixels.
    const REAL_PIXELS: isize = -4;
    const MOST: i32 = 16_384;

    pub fn supported() -> Result<(), String> {
        Ok(())
    }

    pub fn save(allowed: Allowed, path: &Path) -> Result<(), String> {
        let front = || crate::desk::front_window().map(|(id, app)| (id, vec![app]));
        still_in_front(&front, allowed, &mut |id| {
            // SAFETY: changes how this thread sees sizes, and is put back below.
            let before = unsafe { SetThreadDpiAwarenessContext(REAL_PIXELS as Handle) };
            let shot = picture(*id as Handle);
            if !before.is_null() {
                // SAFETY: the value the same call gave.
                unsafe { SetThreadDpiAwarenessContext(before) };
            }
            let (pixels, width, height) = shot?;
            write_png(path, &pixels, width, height)
        })
    }

    fn picture(window: Handle) -> Result<(Vec<u8>, u32, u32), String> {
        let failed = || "Windows gave no picture of the window".to_string();
        let mut area = Rect::default();
        // SAFETY: `area` outlives the call; a window that is gone gives an error.
        if unsafe { IsIconic(window) != 0 || GetClientRect(window, &mut area) == 0 } {
            return Err(SKIPPED.into());
        }
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        if !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
            return Err(SKIPPED.into());
        }
        let info = BitmapInfo {
            size: std::mem::size_of::<BitmapInfo>() as u32,
            width,
            // Negative: the top row first.
            height: -height,
            planes: 1,
            bits: 32,
            ..Default::default()
        };
        // SAFETY: every handle made here is checked and released once. `bits` points at
        // width * height * 4 bytes that live until the bitmap is deleted, after the copy.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return Err(failed());
            }
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, 0, &mut bits, null_mut(), 0);
            let mut pixels = None;
            if !bitmap.is_null() {
                let old = SelectObject(dc, bitmap);
                if !bits.is_null() && PrintWindow(window, dc, WHAT) != 0 {
                    GdiFlush();
                    let len = width as usize * height as usize * 4;
                    pixels = Some(std::slice::from_raw_parts(bits as *const u8, len).to_vec());
                }
                SelectObject(dc, old);
                DeleteObject(bitmap);
            }
            DeleteDC(dc);
            let pixels = pixels.ok_or_else(failed)?;
            Ok((pixels, width as u32, height as u32))
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, MapState};

    fn wayland() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
    }

    pub fn supported() -> Result<(), String> {
        if wayland() {
            return crate::desk::wayland_shot::supported();
        }
        x11rb::connect(None)
            .map(drop)
            .map_err(|_| "there is no desktop here to picture".into())
    }

    pub fn save(allowed: Allowed, path: &Path) -> Result<(), String> {
        if wayland() {
            return crate::desk::wayland_shot::save(allowed, path);
        }
        let ours = || crate::desk::front_window().filter(|(_, names)| allowed(names));
        let (window, _) = ours().ok_or(SKIPPED)?;
        let shot = picture(window);
        if ours().map(|(id, _)| id) != Some(window) {
            return Err(SKIPPED.into());
        }
        let (pixels, width, height) = shot?;
        write_png(path, &pixels, width, height)
    }

    fn picture(window: u32) -> Result<(Vec<u8>, u32, u32), String> {
        let asked = || {
            let (x, screen) = x11rb::connect(None).ok()?;
            let setup = x.setup();
            let root = setup.roots.get(screen)?;
            let (right, bottom) = (
                i32::from(root.width_in_pixels),
                i32::from(root.height_in_pixels),
            );
            let size = x.get_geometry(window).ok()?.reply().ok()?;
            let state = x.get_window_attributes(window).ok()?.reply().ok()?;
            if state.map_state != MapState::VIEWABLE {
                return None;
            }
            let at = x.translate_coordinates(window, root.root, 0, 0);
            let at = at.ok()?.reply().ok()?;
            // X refuses a part that is off the screen.
            let (left, top) = (i32::from(at.dst_x), i32::from(at.dst_y));
            let (from_x, from_y) = ((-left).max(0), (-top).max(0));
            let width = i32::from(size.width).min(right - left) - from_x;
            let height = i32::from(size.height).min(bottom - top) - from_y;
            if width < 1 || height < 1 {
                return None;
            }
            let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
            let (sx, sy) = (i16::try_from(from_x).ok()?, i16::try_from(from_y).ok()?);
            let image = x.get_image(ImageFormat::Z_PIXMAP, window, sx, sy, w, h, u32::MAX);
            let image = image.ok()?.reply().ok()?;
            // What every desktop in use has: blue, green, red and a spare byte.
            let plain = matches!(image.depth, 24 | 32)
                && setup.image_byte_order == ImageOrder::LSB_FIRST
                && image.data.len() == usize::from(w) * usize::from(h) * 4;
            plain.then_some((image.data, u32::from(w), u32::from(h)))
        };
        asked().ok_or_else(|| "could not take a picture of the window".into())
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod system {
    use super::*;

    pub fn supported() -> Result<(), String> {
        Err("Ember can't picture one window on this system".into())
    }

    pub fn save(_: Allowed, _: &Path) -> Result<(), String> {
        supported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_picture_counts_only_when_the_same_window_stays_in_front() {
        let blender = |names: &[String]| names.iter().any(|n| n == "blender");
        let run =
            |before: Option<(u32, &str)>, after: Option<(u32, &str)>, took: Result<(), String>| {
                let looks = Cell::new(0);
                let taken = Cell::new(false);
                let front = || {
                    let now = if looks.replace(looks.get() + 1) == 0 {
                        before
                    } else {
                        after
                    };
                    now.map(|(id, app)| (id, vec![app.to_string()]))
                };
                let result = still_in_front(&front, &blender, &mut |_| {
                    taken.set(true);
                    took.clone()
                });
                (result, taken.get())
            };
        let skipped = || Err(SKIPPED.to_string());
        let ours = Some((1, "blender"));
        assert_eq!(run(ours, ours, Ok(())), (Ok(()), true));
        // Another app, another window of the same one, or no telling.
        assert_eq!(run(Some((2, "firefox")), ours, Ok(())), (skipped(), false));
        assert_eq!(run(None, ours, Ok(())), (skipped(), false));
        assert_eq!(run(ours, Some((2, "firefox")), Ok(())), (skipped(), true));
        assert_eq!(run(ours, Some((3, "blender")), Ok(())), (skipped(), true));
        assert_eq!(run(ours, None, Ok(())), (skipped(), true));
        let failed = || Err("no".to_string());
        assert_eq!(run(ours, ours, failed()), (failed(), true));
    }

    /// A real window, for `.github` runs and by hand: EMBER_SHOT is a file to save the
    /// window in front to. It prints what the window's program is called.
    #[test]
    #[ignore = "pictures the window in front"]
    fn the_window_in_front_is_saved() {
        let path = std::env::var_os("EMBER_SHOT").expect("EMBER_SHOT");
        supported().unwrap();
        save(
            &|names| {
                println!("in front: {names:?}");
                true
            },
            Path::new(&path),
        )
        .unwrap();
        assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
    }
}
