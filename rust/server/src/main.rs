// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The InkypaintMP server, `server` (`server.exe` on Windows): NobodyPlaysLonelyNow's server program
//! (`npln/rust/server`, which says what its commands are) as InkypaintMP, with the game's rules, and `server plaza`, for
//! the players' posts.

use npln_server::Game;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(("plaza", rest)) = args.split_first().map(|(a, r)| (a.as_str(), r)) {
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as u64);
        match inkypaintmp_rules::plaza::run(&rest.iter().map(String::as_str).collect::<Vec<_>>(), now) {
            Ok(text) => println!("{text}"),
            Err(why) => {
                eprintln!("{why}");
                std::process::exit(1);
            }
        }
        return;
    }
    let rules = std::sync::Arc::new(inkypaintmp_rules::Rules::default());
    npln_server::run_game(inkypaintmp_rules::PRODUCT, Game::Npln(rules), seat::Options::default()).await
}