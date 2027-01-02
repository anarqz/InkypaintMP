// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The game on the shared NPLN engine: InkypaintMP's identity ([`PRODUCT`]) and the game's rules ([`Rules`]).
//!
//! Every `GameRules` method has the answer of a game with no rules of its own. Add a method only when the game's
//! traffic shows it needs one, with a test.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use lobby::value::{Fields, Value};
use lobby::rules::MatchGroup;
use lobby::{code, toyohr, users, Asked, GameRules, SessionRules};
use rusqlite::params;

mod db;
mod documents;
pub mod fest;
pub mod plaza;
mod records;
mod referee;
mod saves;
mod schedule;

use schedule::FEST;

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

/// The game's tenant. It aborts on a name under `tenants/current` where it reads one.
const TENANT: &str = "tenants/t-dce9377b-lp1";

/// The game keeps 31 characters of a user id: the message it sends itself at sign-in is to the first 31 of the 36 it
/// was given (2026-12-27). Players have no more than that.
const USER_ID_LEN: usize = 31;

/// What a search says of itself that must be equal for two of them to meet: the build and its data, the festival, the
/// job, the mode within a config.
const MEET: [&str; 9] =
    ["match_hash", "x_rank_region", "fest_id", "tournament_id", "game_mode", "game_rule", "fest_region", "shift_id", "league_part_id"];

/// A member's own document in a session, `docs/SessionInfo/<user>`: its `name` is what the others read there.
const SESSION_INFO: &str = "/SessionInfo/";

/// A mode's config, without the collection it is in.
fn config(mode: &str) -> &str {
    mode.rsplit('/').next().unwrap_or(mode)
}

/// Whether friends bring each other to sessions of `mode`: a party (`join_room_*`) or a private battle or job. The
/// others are for whoever searches.
fn for_friends(mode: &str) -> bool {
    let mode = config(mode);
    mode.starts_with("join_room_") || matches!(mode, "private_match_config" | "coop_private_config")
}

/// The modes that anybody can join, by the game's names for them.
const OPEN_BATTLES: [&str; 10] = [
    "regular_match_config",
    "bankara_match_open_oneshot_config",
    "bankara_match_challenge_oneshot_config",
    "x_match_lower_oneshot_config",
    "x_match_upper_oneshot_config",
    "fest_match_regular_normal_config",
    "fest_match_challenge_oneshot_config",
    "fest_match_tricolor_oneshot_config",
    "league_match_normal_oneshot_config",
    "league_match_ignore_weapon_type_oneshot_config",
];
const OPEN_JOBS: [&str; 2] = ["coop_regular_config", "coop_bigrun_config"];

/// What a session of `mode` is called in the list of live lobbies. Infinity's site and launcher show a `battle` or a
/// `job` with its players' names, so only modes that anybody can join are called that. `party` is a group of friends in
/// the lobby, and the `private` ones are theirs too. A mode we can't say that of is `closed`.
fn kind(mode: &str) -> &'static str {
    match config(mode) {
        "private_match_config" => "private-battle",
        "coop_private_config" => "private-job",
        "minigame_config" => "minigame",
        m if m.starts_with("join_room_") => "party",
        m if OPEN_BATTLES.contains(&m) => "battle",
        m if OPEN_JOBS.contains(&m) => "job",
        _ => "closed",
    }
}

/// The game's rules: what it needs to sign in, to open its lobby and to play.
#[derive(Clone, Debug)]
pub struct Rules {
    saves: saves::Saves,
    documents: documents::Documents,
    pub fests: fest::Fests,
    /// The account's name of every player who asked something, by user id.
    names: Arc<Mutex<HashMap<String, String>>>,
    /// The Core the rules are in, once it is built: what the server's web pages show of matchmaking.
    core: Arc<Mutex<Option<lobby::WeakCore>>>,
}

impl Default for Rules {
    /// With the server's database, or in a test with one in memory.
    fn default() -> Self {
        let db = db::Db::default();
        Self { saves: saves::Saves { db: db.clone() }, fests: fest::Fests::new(db.clone()), documents: documents::Documents::new(db), names: Arc::default(), core: Arc::default() }
    }
}

impl Rules {
    /// A player and their account's name: the first time since the server started, when it is another one, and when they
    /// read their save, which a game does as it starts.
    fn seen(&self, path: &str, user: &str, name: &str, now: u64) {
        let new = self.names().get(user).is_none_or(|n| n != name);
        if new {
            self.names().insert(user.to_owned(), name.to_owned());
        }
        if new || path == toyohr::GET_SAVE {
            let sql = "INSERT INTO players VALUES (?1, ?2, ?3, ?3) ON CONFLICT (user) DO UPDATE SET name = excluded.name, last_seen = excluded.last_seen";
            // What fails is in the log, and the call itself does not need it.
            let _ = self.documents.db.with(|t| t.execute(sql, params![user, name, now as i64]).map_err(db::failed));
        }
    }

    fn names(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.names.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What matchmaking holds now, while the Core lives. Never from within a call of the Core: it holds its lock then.
    pub fn view(&self) -> Option<lobby::MatchView> {
        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner).clone()?;
        Some(core.upgrade()?.view())
    }
}

impl GameRules for Rules {
    fn attached(&self, core: lobby::WeakCore) {
        *self.core.lock().unwrap_or_else(PoisonError::into_inner) = Some(core);
    }

    fn default_tenant(&self) -> &str {
        TENANT
    }

    fn user_id(&self, tenant: &str, id: &str) -> String {
        if tenant == TENANT { id.get(..USER_ID_LEN).unwrap_or(id).to_owned() } else { id.to_owned() }
    }

    fn detailed_not_found(&self) -> bool {
        true
    }

    fn answers(&self, asked: &Asked, now: f64) -> Option<Result<Vec<Vec<u8>>, (u32, String)>> {
        let ms = (now * 1000.0) as u64;
        if let Some(name) = asked.name {
            self.seen(asked.path, asked.user, name, ms);
        }
        if let Some(answer) = self.documents.answer(asked, ms) {
            return Some(answer);
        }
        let answer = plaza::answer(&self.documents.db, asked, ms).or_else(|| self.call(asked.path, asked.user, asked.name, asked.body, now));
        answer.map(|a| a.map(|m| vec![m]))
    }

    /// The rest of [`Self::answers`]: one message, and nothing about friends.
    fn call(&self, path: &str, user: &str, name: Option<&str>, body: &[u8], now: f64) -> Option<Result<Vec<u8>, (u32, String)>> {
        match path {
            // None. An empty OK makes the game abort.
            toyohr::GET_VIOLATION => Some(Err((code::NOT_FOUND, "no violation".into()))),
            // Nobody has put anything there.
            toyohr::LOCKER_DOCUMENTS => Some(Ok(Vec::new())),
            toyohr::INITIALIZE_ATTRIBUTES => Some(records::first(&self.documents.db, user, body, (now * 1000.0) as u64)),
            toyohr::CREATE_FEST_POWER => Some(fest_power(user, body, now as u64)),
            _ => self
                .fests
                .answer(TENANT, path, user, body, now as u64)
                .or_else(|| schedule::answer(TENANT, path, body, now).map(Ok))
                .or_else(|| self.saves.answer(TENANT, path, user, name, body, now)),
        }
    }

    fn file_limit(&self, name: &str, now: f64) -> Option<usize> {
        self.documents.file_limit(name, (now * 1000.0) as u64)
    }

    fn file(&self, name: &str, sent: Option<&[u8]>, now: f64) -> Result<Vec<u8>, u16> {
        self.documents.file(name, sent, (now * 1000.0) as u64)
    }

    fn host_names(&self) -> Vec<String> {
        lobby::rules::HOST_NAMES.iter().chain(&OWN_HOSTS).map(|h| (*h).to_owned()).collect()
    }

    /// A private battle holds ten, two of them watching; a party as many as its name says; a job four; a battle eight.
    fn capacity(&self, mode: &str) -> Option<usize> {
        let mode = config(mode);
        let party = mode.strip_prefix("join_room_").and_then(|m| m.split('_').next()).and_then(|n| n.parse().ok());
        let battle = ["regular_match", "bankara_match", "x_match", "fest_match", "league_match"].iter().any(|b| mode.starts_with(b));
        match mode {
            "private_match_config" => Some(10),
            "minigame_config" => Some(2),
            _ if mode.starts_with("coop_") => Some(4),
            _ if battle => Some(8),
            _ => party.filter(|n| (2..=10).contains(n)),
        }
    }

    /// A match begins with all its players: the game starts no battle with fewer.
    fn match_group(&self, mode: &str, attributes: &Fields) -> Option<MatchGroup> {
        let players = self.capacity(mode).filter(|_| !for_friends(mode))?;
        let key: Vec<String> = MEET.iter().filter_map(|k| attributes.get(k).map(|v| format!("{k}={v:?}"))).collect();
        Some(MatchGroup { key: key.join(" "), players })
    }

    /// A party stays together while it plays the matches it finds.
    fn dual_sessions(&self, _mode: &str) -> bool {
        true
    }

    fn side_session(&self, mode: &str) -> bool {
        !for_friends(mode)
    }

    fn session_settings(&self, _mode: &str) -> bool {
        true
    }

    fn members_by_user(&self, _mode: &str) -> bool {
        true
    }

    fn numbers_by_session(&self, _mode: &str) -> bool {
        true
    }

    /// `cp`: whether it can be joined.
    fn room_open(&self, _mode: &str, meta: &Fields) -> bool {
        meta.get("cp") != Some(&Value::Bool(false))
    }

    fn lobby_kind(&self, mode: &str) -> &'static str {
        kind(mode)
    }

    fn room_kind(&self, mode: &str, _attributes: &Fields) -> &'static str {
        kind(mode)
    }

    fn session(&self, lobby: &str, mode: &str, _build: Option<&'static str>) -> Box<dyn SessionRules> {
        Box::new(referee::Referee::new(lobby, config(mode), Some(self.fests.clone())))
    }

    /// A room never counts for a festival: its creator chose its config.
    fn room_session(&self, lobby: &str, mode: &str, _build: Option<&'static str>) -> Box<dyn SessionRules> {
        Box::new(referee::Referee::new(lobby, config(mode), None))
    }

    fn may_write(&self, name: &str, writer: &str, ussid: u32) -> bool {
        referee::may_write(name, writer, ussid)
    }

    /// The account's name, whatever the game wrote. Not [`GameRules::name_field`]: that takes any other name for a claim
    /// to be somebody else and sends the player away, and a game that has not read its save again since the server
    /// started, or whose player typed a name, is honest.
    fn rewrite_fields(&self, _mode: &str, name: &str, writer: &str, _ussid: u32, fields: &mut Fields) {
        let own = name.split_once(SESSION_INFO).is_some_and(|(_, whose)| users::same_user(whose, writer));
        if own && fields.contains("name") {
            if let Some(name) = self.names().get(users::tail(writer)) {
                fields.set("name", Value::str(name));
            }
        }
    }

    // The game's flow is still being learned.
    fn traces_documents(&self, _mode: &str) -> bool {
        true
    }
}

/// The game wants a record of the festival it was told of before it opens its lobby: the one to come
/// ([`schedule::FEST`]) or a running one. These are the numbers of a player who has not played it.
fn fest_power(user: &str, body: &[u8], now: u64) -> Result<Vec<u8>, (u32, String)> {
    let asked = toyohr::fest_power_fields(body).map_err(|e| (code::INVALID_ARGUMENT, e.to_string()))?;
    let mut fields = Fields::new()
        .with("fest_power_rate", Value::Double(1500.0))
        .with("fest_power_rd", Value::Double(350.0))
        .with("fest_power_vol", Value::Double(0.06))
        .with("fest_power_battle_num", Value::Int(0));
    if let Some(id) = asked.get("fest_id") {
        fields = fields.with("fest_id", id.clone());
    }
    let fest = asked.get("fest_id").and_then(Value::as_str).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).unwrap_or(FEST);
    let (name, document) = (format!("{TENANT}/users/{user}"), format!("{TENANT}/documents/services/GameRecord/users/{user}"));
    Ok(toyohr::fest_power(&format!("{name}/festPowerMeasurements/{fest}"), &fields, now, &format!("{document}/FestPowerMeasurements/{fest}")))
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
        let names = Rules::default().host_names();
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

    #[test]
    fn a_room_holds_what_its_mode_says() {
        let rules = Rules::default();
        let of = |mode: &str| rules.capacity(&format!("tenants/current/matchmakingConfigs/{mode}"));
        assert_eq!((of("private_match_config"), of("join_room_4_no_referee_config"), of("coop_private_config")), (Some(10), Some(4), Some(4)));
        assert_eq!((of("regular_match_config"), of("x_match_config"), of("minigame_config")), (Some(8), Some(8), Some(2)));
        assert_eq!((of("join_room_99_config"), of("something_config")), (None, None));
    }

    #[test]
    fn only_searches_of_the_same_match_meet() {
        let rules = Rules::default();
        let wants = |hash: i64| Fields::new().with("match_hash", Value::Int(hash)).with("uid", Value::str(hash.to_string()));
        let group = |mode: &str, hash: i64| rules.match_group(mode, &wants(hash));
        let of = |hash| group("regular_match_config", hash).unwrap();
        assert_eq!((of(1).players, &of(1).key), (8, &of(1).key));
        assert_ne!(of(1).key, of(2).key);
        assert!(!of(1).key.contains("uid"), "who searches is no part of what for");
        for mode in ["private_match_config", "join_room_4_no_referee_config", "coop_private_config"] {
            assert_eq!(group(mode, 1), None, "{mode}");
            assert!(!rules.side_session(mode), "{mode}");
        }
        assert!(rules.side_session("regular_match_config") && rules.dual_sessions("regular_match_config"));
    }

    /// The first who searches is in the list at once, waiting for others: that is what Infinity tells players of.
    #[test]
    fn the_list_tells_open_battles_from_friends_rooms() {
        use lobby::testkit::{create_room, search, seat_ticket, sign_in, World};
        let w = World::with_rules(lobby::CoreConfig::default(), lobby::Policy::default(), std::sync::Arc::new(Rules::default()));
        let [mut ana, bia, cid, dora] = ["Ana", "Bia", "Cid", "Dora"].map(|n| sign_in(&w, &seat_ticket(n, &format!("s-{n}"))));
        search(&w, &mut ana, "regular_match_config");
        w.advance(1.0);
        create_room(&w, &bia, "private_match_config");
        w.advance(1.0);
        create_room(&w, &cid, "join_room_4_no_referee_config");
        w.advance(1.0);
        create_room(&w, &dora, "coop_private_config");
        let list = w.core.listing();
        let seen: Vec<_> = list.lobbies.iter().map(|l| (l.kind, l.state.as_str(), l.capacity, l.members.len())).collect();
        assert_eq!(seen, [("battle", "gathering", 8, 1), ("private-battle", "open", 10, 1), ("party", "open", 4, 1), ("private-job", "open", 4, 1)]);
        assert!(list.searching.is_empty(), "who searches is in the lobby that waits");
        // The counts on the server's public status, by the game's own words.
        assert_eq!(w.core.counts().into_keys().collect::<Vec<_>>(),
                   ["coop_private_config", "join_room_4_no_referee_config", "private_match_config", "regular_match_config"]);
    }

    /// Players' names are shown for a `battle` and a `job`: no mode gets there by default.
    #[test]
    fn only_modes_known_to_be_open_are_listed_as_open() {
        let of = |mode: &str| kind(&format!("tenants/current/matchmakingConfigs/{mode}"));
        assert!(OPEN_BATTLES.iter().all(|m| of(m) == "battle") && OPEN_JOBS.iter().all(|m| of(m) == "job"));
        for mode in [
            "league_match_pair_oneshot_config", "league_match_tournament_oneshot_config", "league_match_x_playoff_oneshot_config",
            "fest_match_regular_direct_pair_config", "fest_match_tricolor_team_config", "coop_team_contest_config", "something_config",
        ] {
            assert_eq!(of(mode), "closed", "{mode}");
        }
        assert_eq!((of("minigame_config"), of("join_room_8_no_referee_config")), ("minigame", "party"));
    }

    #[test]
    fn others_read_the_accounts_name_in_a_session() {
        let rules = Rules::default();
        let (ana, bia) = ("9f3cac10-3fba-5e84-a27a-7dcd23d", "7f891319-729a-51bc-b298-ca8a2af");
        rules.answers(&Asked { path: toyohr::GET_VIOLATION, user: ana, name: Some("Ana_1"), body: &[], friends: None, port: 8905 }, 1.0);
        let after = |document: &str, writer: &str| {
            let mut fields = Fields::new().with("name", Value::str("Player")).with("done_match_step", Value::Int(1));
            rules.rewrite_fields("private_match_config", document, writer, 1, &mut fields);
            fields.get("name").cloned()
        };
        let info = |user: &str| format!("docs/SessionInfo/{user}");
        assert_eq!(after(&info(ana), ana), Some(Value::str("Ana_1")));
        assert_eq!(after(&info(ana), bia), Some(Value::str("Player")), "not the writer's own");
        assert_eq!(after("docs/Other/x", ana), Some(Value::str("Player")));
        let mut none = Fields::new();
        rules.rewrite_fields("private_match_config", &info(ana), ana, 1, &mut none);
        assert_eq!(none, Fields::new());
    }

    #[test]
    fn a_room_is_shut_by_its_settings_only() {
        let rules = Rules::default();
        let open = |f: Fields| rules.room_open("private_match_config", &f);
        assert!(open(Fields::new()) && open(Fields::new().with("cp", Value::Bool(true))));
        assert!(!open(Fields::new().with("cp", Value::Bool(false))));
    }

    /// Every call the game makes on its way into its lobby has an answer, and none is an empty violation.
    #[test]
    fn the_way_into_the_lobby_is_answered() {
        let rules = Rules::default();
        let id = rules.user_id(TENANT, "9f3cac10-3fba-5e84-a27a-7dcd23d9966e");
        assert_eq!(id.len(), 31);
        assert!(lobby::users::is_user_id(&id));
        let query = lobby::wire::Msg::new().bytes(1, "tenants/current/documents/users/current").0;
        let call = |path: &str| {
            let body = if path == toyohr::RUN_QUERY { &query[..] } else { &[] };
            rules.answers(&Asked { path, user: &id, name: Some("Ana_1"), body, friends: None, port: 8905 }, 1_798_400_000.0)
        };
        for path in [
            toyohr::VS_SCHEDULES, toyohr::VS_PARAMS, toyohr::COOP_SCHEDULES, toyohr::SEASON_SCHEDULES, toyohr::LEAGUE_SCHEDULES,
            toyohr::LOCKER_DOCUMENTS, toyohr::CANOLA_DOCUMENTS, toyohr::RUN_QUERY, toyohr::FEST_SCHEDULE, toyohr::INITIALIZE_ATTRIBUTES,
            toyohr::CREATE_FEST_POWER,
        ] {
            assert!(call(path).expect(path).is_ok(), "{path}");
        }
        assert_eq!(call(toyohr::GET_VIOLATION).unwrap().unwrap_err().0, 5);
        assert!(call("/nn.npln.toyohr.v1.Replay/ResolveReplayCode").is_none());
    }
}
