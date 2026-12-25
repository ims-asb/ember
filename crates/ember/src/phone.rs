// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Whether a Claude Code prompt was sent from your phone (or any other device)
//! through Remote Control, while Claude works on this computer.
//!
//! Claude Code doesn't say where a prompt was typed. It does tell hooks that
//! Remote Control is connected, in `CLAUDE_CODE_BRIDGE_SESSION_ID`. Its prompt
//! hook runs the moment a prompt is sent, also one that waits its turn, so a
//! prompt typed here comes with a key press a second before. With Remote Control
//! connected and nobody at the keyboard or mouse, it came from somewhere else.
//!
//! The keyboard and mouse are only asked about when that is allowed: see
//! [`crate::activity`]. Where Ember can't ask (Wayland, SSH, `ember auto off
//! activity`), prompts count as before, with no label.

use std::path::Path;

use ember_core::{Event, EventKind};

use crate::{activity, control, desk};

/// Set for hooks while Remote Control is connected (Claude Code 2.1.199 and later).
const CONNECTED: &str = "CLAUDE_CODE_BRIDGE_SESSION_ID";

/// A key or the mouse used this many seconds ago or less can have sent the prompt.
const JUST_NOW: i64 = 10;

/// Whether a prompt that Claude Code reports right now came from another device.
pub fn sent_from_one(dir: &Path) -> bool {
    let connected = std::env::var_os(CONNECTED).is_some_and(|id| !id.is_empty());
    let may_look = || control::load(dir).is_ok_and(|c| !c.paused && activity::is_on(&c));
    connected && desk::supported() && may_look() && untouched(desk::idle_secs())
}

fn untouched(idle: Option<i64>) -> bool {
    idle.is_some_and(|secs| secs > JUST_NOW)
}

/// Mark what you did in `events` as done from a phone.
pub fn mark(events: &mut [Event]) {
    for e in events {
        if let EventKind::Prompt(p) = &mut e.kind {
            p.phone = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_untouched_computer_means_another_device() {
        assert!(untouched(Some(600)));
        assert!(!untouched(Some(0)));
        assert!(!untouched(Some(JUST_NOW)));
        // It can't be asked, so there is no label.
        assert!(!untouched(None));
    }

    #[test]
    fn only_prompts_are_marked_and_the_mark_is_all_that_is_added() {
        let event = |kind| Event {
            ts: 1,
            project: "game".into(),
            tool: "claude-code".into(),
            kind,
            diff: None,
            session: None,
        };
        let stats = ember_core::PromptStats::from_text("make the jump less floaty");
        let mut events = vec![event(EventKind::AgentTool), event(EventKind::Prompt(stats))];
        let before = serde_json::to_string(&events).unwrap();
        assert!(!before.contains("phone"), "old logs keep their bytes");
        mark(&mut events);
        let after = serde_json::to_string(&events).unwrap();
        assert_eq!(after.replace(",\"phone\":true", ""), before);
        assert_eq!(after.matches("phone").count(), 1);
    }
}
