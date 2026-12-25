// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! This computer's UTC offset, so days are cut at the person's own midnight.
//! No time zone database: the offset is asked for fresh each time, so summer
//! time follows on its own.

/// Minutes east of UTC (+330 for India, -300 for New York in winter).
/// `EMBER_UTC_OFFSET_MINUTES` overrides it. Falls back to 0 (UTC) when the
/// system can't say.
pub fn utc_offset_minutes() -> i32 {
    if let Some(v) = std::env::var("EMBER_UTC_OFFSET_MINUTES")
        .ok()
        .and_then(|v| v.trim().parse::<i32>().ok())
    {
        return clamp(v);
    }
    system_offset().unwrap_or(0)
}

/// The server accepts -12:00 to +14:00, the real range.
fn clamp(minutes: i32) -> i32 {
    minutes.clamp(-720, 840)
}

/// `+0530` or `-0800` (what `date +%z` prints) as minutes.
pub fn parse_offset(text: &str) -> Option<i32> {
    let t = text.trim();
    let (sign, digits) = match t.as_bytes().first()? {
        b'+' => (1, &t[1..]),
        b'-' => (-1, &t[1..]),
        _ => return None,
    };
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m): (i32, i32) = (digits[..2].parse().ok()?, digits[2..].parse().ok()?);
    (m < 60).then(|| clamp(sign * (h * 60 + m)))
}

#[cfg(unix)]
fn system_offset() -> Option<i32> {
    let out = std::process::Command::new("date")
        .arg("+%z")
        .output()
        .ok()?;
    parse_offset(&String::from_utf8_lossy(&out.stdout))
}

/// Asked of Windows directly. Starting PowerShell for this took seconds, and
/// the app asks every 3 seconds, so its window froze and consoles flashed.
#[cfg(windows)]
fn system_offset() -> Option<i32> {
    /// `TIME_ZONE_INFORMATION`. Only the biases are read.
    #[repr(C)]
    struct Zone {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: [u16; 8],
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: [u16; 8],
        daylight_bias: i32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTimeZoneInformation(zone: *mut Zone) -> u32;
    }
    // SAFETY: Zone is plain integers, so zeroed is valid, and it has the layout
    // Windows writes into.
    let mut zone: Zone = unsafe { std::mem::zeroed() };
    let id = unsafe { GetTimeZoneInformation(&mut zone) };
    let extra = match id {
        0 => 0,
        1 => zone.standard_bias,
        2 => zone.daylight_bias,
        _ => return None,
    };
    // Windows gives minutes to add to local time to get UTC.
    Some(clamp(-(zone.bias + extra)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_parse() {
        assert_eq!(parse_offset("+0530\n"), Some(330));
        assert_eq!(parse_offset("-0800"), Some(-480));
        assert_eq!(parse_offset("+1400"), Some(840));
        assert_eq!(parse_offset("-1200"), Some(-720));
        assert_eq!(parse_offset("+0000"), Some(0));
        for bad in ["", "0530", "+530", "+0560", "UTC", "+05:30"] {
            assert_eq!(parse_offset(bad), None, "{bad}");
        }
        assert_eq!(clamp(900), 840);
    }

    #[cfg(windows)]
    #[test]
    fn windows_agrees_with_powershell() {
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "[int][TimeZoneInfo]::Local.GetUtcOffset([DateTime]::UtcNow).TotalMinutes",
            ])
            .output()
            .unwrap();
        let want: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        assert_eq!(system_offset(), Some(want));
    }
}
