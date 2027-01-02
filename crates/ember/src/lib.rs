// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! Ember's local engine: everything the `ember` command and the desktop app share.

pub mod activity;
pub mod appctl;
pub mod apps;
pub mod args;
pub mod autostart;
pub mod claude_code;
pub mod cli;
pub mod cline_cli;
pub mod codex;
pub mod commits;
pub mod control;
pub mod desk;
pub mod device;
pub mod diffstat;
pub mod doctor;
pub mod editors;
pub mod explain;
pub mod explain_page;
mod follow;
pub mod freebuff;
pub mod goals;
pub mod gone;
pub mod hackatime;
pub mod hackatime_send;
pub mod handedits;
pub mod headless;
pub mod hermes;
pub mod hooks;
pub mod journal;
pub mod kindle;
pub mod kindle_app;
pub mod kindle_review;
pub mod kindle_share;
pub mod live;
pub mod logread;
pub mod lookback;
pub mod missing;
pub mod moves;
pub mod native_host;
pub mod pi;
pub mod plugins;
pub mod preview;
pub mod prices;
#[cfg(test)]
mod random_inputs;
pub mod readcheck;
#[cfg(test)]
pub mod reader_fixtures;
pub mod recap;
pub mod relay;
mod relay_filter;
pub mod reminder;
pub mod remote;
pub mod server_setup;
mod session_notes;
pub mod setup;
pub mod ssh_seen;
pub mod store;
pub mod sync;
pub mod taskui;
mod terminal;
pub mod timemap;
pub mod timemap_page;
pub mod tokens;
mod tries;
pub mod turns;
pub mod tz;
pub mod update;
pub mod wakatime;
mod window_shot;
pub mod wsl;
pub mod wsl_link;
