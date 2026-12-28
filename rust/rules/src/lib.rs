// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The game on the shared NPLN engine: InkypaintMP's identity ([`PRODUCT`]) and the game's rules ([`Rules`]).
//!
//! Every `GameRules` method has the answer of a game with no rules of its own. Add a method only when the game's
//! traffic shows it needs one, with a test.

use lobby::GameRules;

/// InkypaintMP's names: seat tickets start with `ink1.`, the server reads `INKYPAINTMP_*` and keeps its files in
/// `inkypaintmp-data`. Beholder and the Identity Provider know it as `inkypaintmp`.
pub const PRODUCT: product::Product = product::Product {
    name: "InkypaintMP",
    id: "inkypaintmp",
    game: "inkypaintmp",
    ticket_prefix: "ink1",
    env_prefix: "INKYPAINTMP",
    version: env!("CARGO_PKG_VERSION"),
};

/// The hosts this game asks for, besides the usual ones of these services: its tenant's own host.
const OWN_HOSTS: [&str; 1] = ["*.p.npln.n.srv.nintendo.net"];

/// The game's rules. So far only what a first sign-in needs: nothing of its modes is known yet.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rules;

impl GameRules for Rules {
    fn host_names(&self) -> Vec<String> {
        lobby::rules::HOST_NAMES.iter().chain(&OWN_HOSTS).map(|h| (*h).to_owned()).collect()
    }

    // The game's flow is still being learned.
    fn traces_documents(&self, _mode: &str) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_consistent() {
        assert_eq!(PRODUCT.version, include_str!("../../../VERSION").trim());
        assert!(PRODUCT.game.len() <= 24 && PRODUCT.game.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    }

    /// A `*` in a certificate stands for one part of a name, so each form of a host needs its own.
    #[test]
    fn the_certificate_covers_the_hosts_the_game_asks_for() {
        let names = Rules.host_names();
        let covered = |host: &str| {
            names.iter().any(|n| match n.strip_prefix("*.") {
                Some(rest) => host.split_once('.').is_some_and(|(_, r)| r == rest),
                None => n == host,
            })
        };
        assert!(covered("a69b3a7f-001.p.npln.n.srv.nintendo.net"));
        assert!(covered("gamesync.npln.nintendo.net"));
        assert!(covered("tenant.lp1.t.npln.srv.nintendo.net"));
        assert!(!covered("example.com"));
    }
}