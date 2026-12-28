// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! For tests on this computer: a player's ticket without a seat server, in the form Inkypaint reads its account from
//! standard input: the account's id (hex), when the ticket ends (Unix seconds), the ticket.
//!
//!   dev_login <file with the seat key's seed> <key id> <gamertag>

use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [seed, kid, name] = args.as_slice() else {
        eprintln!("usage: dev_login <key file> <key id> <gamertag>");
        std::process::exit(2);
    };
    product::install(inkypaintmp_rules::PRODUCT);
    let seed = std::fs::read_to_string(seed).expect("the key file");
    let issuer = ticket::Issuer::from_seed_b64(kid.as_str(), &seed).expect("a seat key");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("a clock after 1970").as_secs();
    let exp = now + 12 * 3600;
    let claims = ticket::Claims { v: 1, iss: "dev".into(), kid: kid.clone(), sid: format!("dev-{name}"), name: name.clone(), iat: now, exp };
    // The id the lobby gives this player's account: the game is told the same one, or it would not know itself.
    let account = lobby::account_id(&lobby::users::ticket_user_id(name));
    print!("{account:016x}\n{exp}\n{}\n", issuer.sign(claims));
}
