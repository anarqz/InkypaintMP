// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! What the game is told: who plays, with which ticket, where the console's hosts lead and who the friends are. The game
//! asks on its own threads and gets an answer at once; [`crate::seat`] fills it in.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use infinity::social::{self, State};
use uuid::Uuid;

use crate::abi::{console_name, Friend, Player};

/// The port the game asks its services on, and the one of the NAT check.
const HTTPS: u16 = 443;
const NAT_CHECK: u16 = 10025;

pub fn unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The account id of the player called `name`: the one the server gives them (`lobby::ticket_account_id`). The game
/// compares the two when it looks for a friend.
pub fn account_id(name: &str) -> u64 {
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, format!("inkypaintmp-user/{}", name.to_lowercase()).as_bytes());
    (id.as_u64_pair().0 & (u64::MAX >> 1)).max(1)
}

/// The last certificate of a PEM text, in DER: of a chain, that is the one the others hang on.
pub fn authority(pem: &str) -> Option<Vec<u8>> {
    let (_, rest) = pem.rsplit_once("-----BEGIN CERTIFICATE-----")?;
    let (body, _) = rest.split_once("-----END CERTIFICATE-----")?;
    STANDARD.decode(body.split_whitespace().collect::<String>()).ok().filter(|der| !der.is_empty())
}

/// `host:port` of a lobby; without a port it is the usual one.
pub fn address(lobby: &str) -> Option<(String, u16)> {
    let (host, port) = match lobby.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok().filter(|p| *p != 0)?),
        None => (lobby, HTTPS),
    };
    let ok = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    ok.then(|| (host.to_owned(), port))
}

/// The console's friends of the player's Infinity ones. `server`: where the player is.
pub fn friends(list: &[social::Friend], server: &str) -> Vec<Friend> {
    let here = |f: &social::Friend| f.place.as_deref().is_some_and(|p| p.trim_end_matches('/').eq_ignore_ascii_case(server));
    list.iter()
        .filter_map(|f| {
            let state = match f.state {
                State::AsksYou | State::Asked => return None,
                State::Offline => 0,
                State::Playing if here(f) => 2,
                State::Online | State::Playing => 1,
            };
            Some(Friend { account: account_id(&f.name), state, favorite: 0, name: console_name(&f.name) })
        })
        .collect()
}

#[derive(Default)]
pub struct Shown {
    /// The player's gamertag. Empty: nobody is known.
    pub name: String,
    /// The seat's ticket, and when it ends (seconds since 1970). Empty: no seat.
    pub token: String,
    pub until: u64,
    pub lobby: Option<(String, u16)>,
    /// The port of the server's NAT check. 0: it did not say.
    pub nat_port: u16,
    /// The lobby's own certificate authority (DER). Empty: it has a public one's certificate.
    pub authority: Vec<u8>,
    /// None: not known yet.
    pub friends: Option<Vec<Friend>>,
}

impl Shown {
    pub fn player(&self, now: u64) -> Option<Player> {
        if self.name.is_empty() {
            return None;
        }
        let online = !self.token.is_empty() && self.until > now && self.lobby.is_some();
        Some(Player { online: online.into(), reserved: 0, account: account_id(&self.name), name: console_name(&self.name) })
    }

    /// Every host of the console's network is the lobby, and no other leads anywhere: the game reaches nobody else.
    pub fn route(&self, host: &str, port: u16) -> Option<(String, u16)> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let console = [".nintendo.net", ".nintendo.com"].iter().any(|d| host.ends_with(d));
        let (to, https) = self.lobby.as_ref().filter(|_| console || self.is_lobby(&host))?;
        let at = match port {
            HTTPS => *https,
            NAT_CHECK => self.nat_port,
            _ => 0,
        };
        Some((to.clone(), at))
    }

    /// The server may name its own host in an answer.
    fn is_lobby(&self, host: &str) -> bool {
        self.lobby.as_ref().is_some_and(|(to, _)| to.eq_ignore_ascii_case(host))
    }

    pub fn forget_seat(&mut self) {
        self.token.clear();
        self.until = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seated() -> Shown {
        let lobby = address("play.example:8905");
        Shown { name: "Ana".into(), token: "ink1.x".into(), until: 100, lobby, ..Shown::default() }
    }

    #[test]
    fn the_account_id_is_the_servers() {
        product::install(inkypaintmp_rules::PRODUCT);
        for name in ["PlayerOne", "playerone", "Zé", "a-b_c"] {
            assert_eq!(account_id(name), lobby::ticket_account_id(name), "{name}");
        }
    }

    #[test]
    fn online_only_with_a_ticket_that_holds() {
        let s = seated();
        assert_eq!(s.player(99).map(|p| p.online), Some(1));
        assert_eq!(s.player(100).map(|p| p.online), Some(0));
        assert!(Shown::default().player(0).is_none());
    }

    #[test]
    fn the_consoles_hosts_are_the_lobby_and_no_other_is() {
        let s = Shown { nat_port: 10026, ..seated() };
        let to = |port| Some(("play.example".to_string(), port));
        assert_eq!(s.route("api.lp1.npln.srv.nintendo.net", 443), to(8905));
        assert_eq!(s.route("nncs1-lp1.n.n.srv.nintendo.net.", 0), to(0));
        assert_eq!(s.route("nncs1-lp1.n.n.srv.nintendo.net", 10025), to(10026));
        assert_eq!(s.route("Play.example", 443), to(8905));
        assert_eq!(s.route("example.com", 443), None);
        assert_eq!(s.route("nintendo.net.example.com", 443), None);
        assert_eq!(Shown::default().route("api.lp1.npln.srv.nintendo.net", 443), None);
    }

    #[test]
    fn a_lobbys_address() {
        assert_eq!(address("127.0.0.1:8905"), Some(("127.0.0.1".into(), 8905)));
        assert_eq!(address("play.example"), Some(("play.example".into(), 443)));
        assert!(["", ":8905", "a b:1", "play.example:0", "play.example:x", "[::1]:80"].iter().all(|a| address(a).is_none()));
    }

    #[test]
    fn the_last_certificate_counts() {
        let pem = "-----BEGIN CERTIFICATE-----\nAAA=\n-----END CERTIFICATE-----\n-----BEGIN CERTIFICATE-----\nAQ\nID\n-----END CERTIFICATE-----\n";
        assert_eq!(authority(pem), Some(vec![1, 2, 3]));
        assert_eq!(authority("no certificate"), None);
    }

    #[test]
    fn friends_as_the_console_has_them() {
        let one = |name: &str, state, place: Option<&str>| social::Friend {
            name: name.into(),
            id: String::new(),
            state,
            avatar: String::new(),
            game: String::new(),
            place: place.map(Into::into),
        };
        let list = [
            one("Bia", State::Playing, Some("https://Play.example:8460/")),
            one("Caio", State::Playing, Some("https://other.example")),
            one("Duda", State::Offline, None),
            one("Eva", State::AsksYou, None),
        ];
        let got = friends(&list, "https://play.example:8460");
        assert_eq!(got.iter().map(|f| f.state).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(got[0].account, account_id("bia"));
    }
}
