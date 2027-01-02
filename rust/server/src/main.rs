// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The InkypaintMP server, `server` (`server.exe` on Windows): NobodyPlaysLonelyNow's server program
//! (`npln/rust/server`, which says what its commands are) as InkypaintMP, with the game's rules, `server plaza`, for
//! the players' posts, and `server fest`, for the festivals (`inkypaintmp_rules::fest::run`). With `lobby` or `host` it
//! also serves the pages of Inkypaint's launcher ([`web`]).

use npln_server::Game;

mod web;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(("plaza" | "fest", rest)) = args.split_first().map(|(a, r)| (a.as_str(), r)) {
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis() as u64);
        let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
        let done = match args[0].as_str() {
            "plaza" => inkypaintmp_rules::plaza::run(&rest, now),
            _ => inkypaintmp_rules::fest::run(&rest, now / 1000),
        };
        match done {
            Ok(text) => println!("{text}"),
            Err(why) => {
                eprintln!("{why}");
                std::process::exit(1);
            }
        }
        return;
    }
    // Before anything of the workspace runs: the web pages' pass checks read it too, maybe before the lobby starts.
    product::install(inkypaintmp_rules::PRODUCT);
    let rules = std::sync::Arc::new(inkypaintmp_rules::Rules::default());
    // The launcher's pages live beside the lobby, whose matchmaking they show.
    if matches!(args.first().map(String::as_str), Some("lobby" | "host")) {
        match web::Settings::from_env() {
            Ok(Some(settings)) => {
                let rules = rules.clone();
                tokio::spawn(async move {
                    if let Err(e) = web::serve(rules, settings).await {
                        eprintln!("{e}");
                    }
                });
            }
            Ok(None) => {}
            Err(why) => {
                eprintln!("{why}");
                std::process::exit(2);
            }
        }
    }
    npln_server::run_game(inkypaintmp_rules::PRODUCT, Game::Npln(rules), seat::Options::default()).await
}