// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

//! `ember`: the local agent and command line. The commands live in `ember::cli`.

fn main() -> std::process::ExitCode {
    ember::cli::run()
}
