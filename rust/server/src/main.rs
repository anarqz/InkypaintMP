// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The InkypaintMP server, `server` (`server.exe` on Windows): NobodyPlaysLonelyNow's server program
//! (`npln/rust/server`, which says what its commands are) as InkypaintMP, with the game's rules.

use npln_server::Game;

#[tokio::main]
async fn main() {
    let rules = std::sync::Arc::new(inkypaintmp_rules::Rules::default());
    npln_server::run_game(inkypaintmp_rules::PRODUCT, Game::Npln(rules), seat::Options::default()).await
}