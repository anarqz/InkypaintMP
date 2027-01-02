// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The referee of a session: the server's word on a match, which every console waits for.
//!
//! - Once its players are ready, each console asks with `@@RefereeRequest/<match>`. The answer is one document for all,
//!   `@@RefereeResult/<match>`, at status -1 (accepted): what the match is, and who is on which team.
//! - A console that saw it writes `@@Profile/<match>/User/<player>`; the status goes to 0 and the match begins. A console
//!   takes status 0 only after its own profile. One that came before it is lost on it, and it gives up half a minute
//!   later. So each profile is answered, not only the first: players far away write theirs later than the others.
//! - At its end each writes `@@RefereeReport/<match>/User/<player>`, and only then takes a result: one that came before
//!   its own report is lost on it, and it gives up 30 s later. So the match ends (status 1, with the first report's
//!   results) once every player reported, or [`REPORTS_SECS`] after the first. A later report gets the same answer again.
//!
//! A festival battle's session (its config is `fest_match_*`, made by matchmaking) counts each match that ended for the
//! festival ([`Fests::count`]). What counts is what more than half of the players' consoles said: the festival, the
//! teams and the event their requests named (the teams the server made when the requests name none), and the winner
//! their reports named, once more than half of the players named the same one, or all reported. Only the players the
//! session had when the match was asked for are counted. A room's match never counts, though a player may give it any
//! config, nor does a private battle's or a party's. The result every console reads is made as for any match.

use std::collections::BTreeMap;

use lobby::value::{Document, Fields, Value};
use lobby::{users, SessionRules};
use tracing::{info, warn};

use crate::fest::{self, Fests, Played};

const REQUEST: &str = "@@RefereeRequest/";
const RESULT: &str = "@@RefereeResult/";
const REPORT: &str = "@@RefereeReport/";
const PROFILE: &str = "@@Profile/";

const ACCEPTED: i64 = -1;
const PLAYING: i64 = 0;
const OVER: i64 = 1;

/// A match nobody reported by then was given up: its session takes players again. The longest take a few minutes.
const GIVEN_UP_SECS: f64 = 15.0 * 60.0;
/// How long the first report waits for the others': a player who dropped out sends none.
const REPORTS_SECS: f64 = 5.0;
/// Matches a session has open at once, and the length of a match's name, at most.
const MAX_OPEN: usize = 4;
const MAX_NAME: usize = 160;
/// Ended matches a session remembers.
const MAX_ENDED: usize = 16;

/// What a result may take over from a console's request or report. Anything else in them is left out.
const FIELDS: [&str; 52] = [
    "bankara_open_schedule_id", "boss_id", "color_pattern", "competition_type", "coop_mode", "danger_rate", "deemed_result",
    "est_mmr_team1", "est_mmr_team2", "est_mmr_team3", "event_detail", "event_parameter", "event_type", "event_type_id",
    "fest_id", "fest_match_type", "fest_region", "fest_resource_id", "game_mode", "game_rule", "golden_ikura_num", "ikura_num",
    "is_thanks", "job_id", "job_type", "job_type_string", "kuma_weapons", "league_part_id", "main_weapons", "mm_region", "mode",
    "parent_npln_user_id", "personal_result", "player_info", "scenario", "scenario_code", "schedule_stage", "season_id", "seed",
    "shift_id", "shift_time", "smell_num", "stage", "tag_id", "team_result", "teams", "tournament_id", "users", "version",
    // The server's own, named here so that the list is whole: `verdict` sets them last.
    "request_id", "status", "trace_id",
];

#[derive(Debug)]
struct Match {
    name: String,
    fields: Fields,
    status: i64,
    created: u64,
    opened: f64,
    /// Who reported its end, and when the first did.
    reported: Vec<String>,
    first_report: Option<f64>,
    /// The session's members when it was asked for, and the slot each report named the winner.
    players: Vec<String>,
    said_won: Vec<Option<usize>>,
    /// What each console's request said the match is, by its player: a festival battle's only.
    claims: Vec<(String, Claim)>,
    /// The teams the server made when it was asked for, for a request that names none.
    made_teams: Fields,
    /// It was counted for its festival, or will never be.
    counted: bool,
}

/// What one console's request says a festival match is, as the server compares it: the festival, the event, and the
/// players of each slot in the order of their ids (`None`: the request named no teams).
#[derive(Clone, Debug, PartialEq)]
struct Claim {
    fest: String,
    event: String,
    teams: Option<[Vec<String>; 3]>,
}

fn claim_of(said: &Fields) -> Claim {
    let text = |k: &str| said.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let teams = said.contains("teams").then(|| {
        ["team1", "team2", "team3"].map(|t| {
            let mut slot = fest::slot(said, t);
            slot.sort_by(|a, b| users::tail(a).cmp(users::tail(b)));
            slot
        })
    });
    Claim { fest: text("fest_id"), event: text("event_type").to_ascii_lowercase(), teams }
}

impl Match {
    fn document(&self, now: f64) -> Document {
        let fields = self.fields.clone().with("status", Value::Int(self.status));
        Document { name: self.name.clone(), fields, create_time: self.created, update_time: now as u64 }
    }
}

/// One session's referee.
#[derive(Debug)]
pub struct Referee {
    /// The session's id without dashes.
    trace: String,
    /// Its config's name.
    config: String,
    /// By the match's name in the documents.
    matches: BTreeMap<String, Match>,
    /// Where a festival's matches are counted once they end, and which kind they are: a festival battle's session only.
    fests: Option<(Fests, &'static str)>,
}

/// `(what comes before, the match, whose)` of a document of `kind`.
fn parts<'a>(name: &'a str, kind: &str) -> Option<(&'a str, &'a str, Option<&'a str>)> {
    let at = name.find(kind)?;
    let mut rest = name[at + kind.len()..].split('/');
    let of = rest.next().filter(|m| !m.is_empty() && m.len() <= MAX_NAME)?;
    let whose = (rest.next() == Some("User")).then(|| rest.next()).flatten();
    Some((&name[..at], of, whose))
}

/// Whether the member `writer` (`number` in its session) may write this document: a result is the server's, and a
/// player speaks for itself only.
pub fn may_write(name: &str, writer: &str, number: u32) -> bool {
    if name.contains(RESULT) {
        return false;
    }
    match parts(name, REPORT).or_else(|| parts(name, PROFILE)).and_then(|p| p.2) {
        Some(whose) => users::same_user(whose, writer) || whose == number.to_string(),
        None => true,
    }
}

impl Referee {
    /// The referee of `session`, of the mode `config`. `fests`: where festival battles are counted; `None` for a room.
    pub fn new(session: &str, config: &str, fests: Option<Fests>) -> Self {
        let fests = fests.zip(fest::kind_of(config));
        Self { trace: session.replace('-', ""), config: config.to_owned(), matches: BTreeMap::new(), fests }
    }

    /// The players' teams when the request has none, in the order they came: a co-op job is one team, a tricolor
    /// battle two against four against two, any other takes turns.
    fn teams(&self, fields: &Fields, members: &[(u32, String)]) -> Fields {
        let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
        let coop = !text("coop_mode").is_empty();
        let tricolor = ["game_mode", "mode", "game_rule", "event_type"].iter().any(|k| text(k).contains("tricolor"))
            || self.config.to_ascii_lowercase().contains("tricolor");
        let mut teams: [Vec<Value>; 3] = Default::default();
        for (i, (_, user)) in members.iter().enumerate() {
            let team = match i {
                _ if coop => 0,
                0..=1 if tricolor => 0,
                2..=5 if tricolor => 1,
                _ if tricolor => 2,
                _ => i % 2,
            };
            teams[team].push(Value::str(user));
        }
        let [one, two, three] = teams;
        Fields::new().with("team1", Value::List(one)).with("team2", Value::List(two)).with("team3", Value::List(three))
    }

    /// A match's fields: what it had, what a console now says of it, and what a result always has.
    fn verdict(&self, had: Fields, said: &Fields, of: &str, members: &[(u32, String)]) -> Fields {
        let mut out = had;
        for (key, value) in said.0.iter().filter(|(k, _)| FIELDS.contains(&k.as_str())) {
            out.set(key, value.clone());
        }
        for (key, value) in [("season_id", Value::Int(1)), ("fest_id", Value::str("")), ("league_part_id", Value::str("")), ("tournament_id", Value::str(""))] {
            if !out.contains(key) {
                out.set(key, value);
            }
        }
        if !out.contains("teams") {
            let teams = self.teams(&out, members);
            out.set("teams", Value::Map(teams));
        }
        if !out.contains("users") {
            // One for each player: the game compares the number.
            out.set("users", Value::List(members.iter().map(|(_, user)| Value::str(user)).collect()));
        }
        out.with("request_id", Value::str(of)).with("trace_id", Value::str(&self.trace))
    }

    fn open(&mut self, writer: &str, before: &str, of: &str, said: &Fields, members: &[(u32, String)], now: f64) -> Vec<Document> {
        let counts = self.fests.is_some();
        let claim = || (writer.to_owned(), claim_of(said));
        // Every console asks; the first one's match stands. What each says is kept for the count.
        if let Some(m) = self.matches.get_mut(of) {
            if counts && m.status != OVER && !m.claims.iter().any(|(w, _)| users::same_user(w, writer)) {
                m.claims.push(claim());
            }
            return Vec::new();
        }
        if self.matches.values().filter(|m| m.status != OVER).count() >= MAX_OPEN {
            return Vec::new();
        }
        while self.matches.len() >= MAX_ENDED {
            let Some(oldest) = self.matches.iter().filter(|(_, m)| m.status == OVER).min_by(|a, b| a.1.opened.total_cmp(&b.1.opened)).map(|(k, _)| k.clone()) else { break };
            self.matches.remove(&oldest);
        }
        let fields = self.verdict(Fields::new(), said, of, members);
        let players = members.iter().map(|(_, user)| user.clone()).collect();
        let made_teams = Fields(fields.0.iter().filter(|(k, _)| k == "teams").cloned().collect());
        let m = Match {
            name: format!("{before}{RESULT}{of}"),
            fields,
            status: ACCEPTED,
            created: now as u64,
            opened: now,
            reported: Vec::new(),
            first_report: None,
            players,
            said_won: Vec::new(),
            claims: if counts { vec![claim()] } else { Vec::new() },
            made_teams,
            counted: !counts,
        };
        let document = m.document(now);
        self.matches.insert(of.to_owned(), m);
        vec![document]
    }

    fn begin(&mut self, of: &str, now: f64) -> Vec<Document> {
        match self.matches.get_mut(of).filter(|m| m.status != OVER && m.first_report.is_none()) {
            Some(m) => {
                m.status = PLAYING;
                vec![m.document(now)]
            }
            None => Vec::new(),
        }
    }

    fn end(&mut self, writer: &str, of: &str, said: &Fields, members: &[(u32, String)], now: f64) -> Vec<Document> {
        let Some(m) = self.matches.get(of) else { return Vec::new() };
        let again = m.reported.iter().any(|r| users::same_user(r, writer));
        // The first report has the results; the others only say that their console waits for them.
        let results = m.first_report.is_none().then(|| self.verdict(m.fields.clone(), said, of, members));
        let m = self.matches.get_mut(of).expect("just read");
        if let Some(fields) = results {
            (m.fields, m.first_report) = (fields, Some(now));
        }
        if !again {
            m.reported.push(writer.to_owned());
            m.said_won.push(fest::winning_slot(said.get("team_result")));
        }
        if m.status == OVER {
            // A report after the end may be the one that makes most of them agree.
            counted(self.fests.as_ref(), m, now);
            return if again { Vec::new() } else { vec![m.document(now)] };
        }
        if !members.iter().all(|(_, user)| m.reported.iter().any(|r| users::same_user(r, user))) {
            return Vec::new();
        }
        m.status = OVER;
        counted(self.fests.as_ref(), m, now);
        vec![m.document(now)]
    }
}

/// The slot more than half of the `players` named the winner in their reports. `None` when not so many agree.
fn agreed(said: &[Option<usize>], players: usize) -> Option<usize> {
    let most = said.iter().flatten().copied().max_by_key(|s| said.iter().filter(|o| **o == Some(*s)).count())?;
    (said.iter().filter(|o| **o == Some(most)).count() * 2 > players).then_some(most)
}

/// What more than half of the players' consoles asked for: the match as they all see it. `None` when they do not agree so.
fn claimed(m: &Match) -> Option<&Claim> {
    let most = m.claims.iter().map(|(_, c)| c).max_by_key(|c| m.claims.iter().filter(|(_, o)| o == *c).count())?;
    (m.claims.iter().filter(|(_, o)| o == most).count() * 2 > m.players.len()).then_some(most)
}

/// What the server saw of a match that ended: the festival, the event and the slots most consoles asked for (or the
/// server's own teams), of the players the session had. `None` when most consoles did not ask for the same.
fn played(m: &Match, kind: &'static str) -> Option<Played> {
    let said = claimed(m)?;
    let mut slots: [Vec<String>; 3] = Default::default();
    for (i, name) in ["team1", "team2", "team3"].iter().enumerate() {
        let named = match &said.teams {
            Some(teams) => teams[i].clone(),
            None => fest::slot(&m.made_teams, name),
        };
        slots[i] = named.iter().filter_map(|n| m.players.iter().find(|p| users::same_user(p, n)).cloned()).collect();
    }
    let request = m.fields.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let won = agreed(&m.said_won, m.players.len());
    Some(Played { fest: said.fest.clone(), request, kind, slots, won, event: fest::big_win(&said.event) })
}

/// A festival match that ended is counted once more than half of its players agree on the winner, or once all of them
/// reported (with no winner if they do not agree). Why one is not counted is in the log: the match ends all the same.
fn counted(fests: Option<&(Fests, &'static str)>, m: &mut Match, now: f64) {
    let Some((fests, kind)) = fests.filter(|_| !m.counted) else { return };
    let all = m.players.iter().all(|p| m.reported.iter().any(|r| users::same_user(r, p)));
    if !all && agreed(&m.said_won, m.players.len()).is_none() {
        return; // the reports still to come say more
    }
    m.counted = true;
    let request = m.fields.get("request_id").and_then(Value::as_str).unwrap_or_default().to_owned();
    let played = played(m, kind);
    m.claims.clear();
    let Some(p) = played else {
        info!(request, "a festival match is not counted: most consoles did not ask for the same match");
        return;
    };
    if p.fest.is_empty() {
        return;
    }
    match fests.count(&p, now as u64) {
        Ok(true) => {}
        Ok(false) => info!(request, fest = %p.fest, "a festival match is not counted: not the running festival's battles, or not whole teams"),
        Err((code, why)) => warn!(request = %p.request, fest = %p.fest, code, why, "a festival match could not be counted"),
    }
}

impl SessionRules for Referee {
    fn on_member_write(&mut self, writer: &str, name: &str, fields: &Fields, members: &[(u32, String)], now: f64) -> Vec<Document> {
        if !members.iter().any(|(_, user)| users::same_user(user, writer)) {
            return Vec::new();
        }
        if let Some((before, of, _)) = parts(name, REQUEST) {
            self.open(writer, before, of, fields, members, now)
        } else if let Some((_, of, _)) = parts(name, PROFILE) {
            self.begin(of, now)
        } else if let Some((_, of, _)) = parts(name, REPORT) {
            self.end(writer, of, fields, members, now)
        } else {
            Vec::new()
        }
    }

    fn tick(&mut self, now: f64) -> Vec<Document> {
        let mut over = Vec::new();
        for m in self.matches.values_mut().filter(|m| m.status != OVER && m.first_report.is_some_and(|t| now - t >= REPORTS_SECS)) {
            m.status = OVER;
            counted(self.fests.as_ref(), m, now);
            over.push(m.document(now));
        }
        self.matches.retain(|_, m| m.status == OVER || now - m.opened < GIVEN_UP_SECS);
        over
    }

    fn in_event(&self) -> bool {
        self.matches.values().any(|m| m.status != OVER)
    }

    /// The match goes on when the one who wrote these leaves.
    fn keeps(&self, name: &str) -> bool {
        name.contains("@@Referee")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "d6746256-eb8e-57e3-ae3b-90529b9";
    const B: &str = "9f3cac10-3fba-5e84-a27a-7dcd23d";
    const SESSION: &str = "7a3a0e98-e2a4-4e1e-963f-54a3e7664e3c";
    const OF: &str = "20261227T220000_7a3a0e98-e2a4-4e1e-963f-54a3e7664e3c";

    fn members() -> Vec<(u32, String)> {
        vec![(1, A.into()), (2, B.into())]
    }

    fn status(d: &Document) -> i64 {
        d.fields.get("status").and_then(Value::as_int).unwrap()
    }

    fn list(d: &Document, team: &str) -> Vec<String> {
        match d.fields.get("teams").and_then(Value::entries).and_then(|t| t.get(team)) {
            Some(Value::List(l)) => l.iter().map(|v| v.as_str().unwrap().to_owned()).collect(),
            other => panic!("{team}: {other:?}"),
        }
    }

    #[test]
    fn a_match_from_the_request_to_the_result() {
        let mut r = Referee::new(SESSION, "private_match_config", None);
        let request = Fields::new().with("game_mode", Value::str("private")).with("stage", Value::Int(3)).with("mine", Value::Int(9));
        let said = r.on_member_write(A, &format!("docs/@@RefereeRequest/{OF}"), &request, &members(), 100.0);
        assert_eq!(said.len(), 1);
        let d = &said[0];
        assert_eq!((d.name.as_str(), status(d)), (format!("docs/@@RefereeResult/{OF}").as_str(), ACCEPTED));
        assert_eq!(d.fields.get("request_id"), Some(&Value::str(OF)));
        assert_eq!(d.fields.get("trace_id"), Some(&Value::str(SESSION.replace('-', ""))));
        assert_eq!((d.fields.get("stage"), d.fields.get("mine")), (Some(&Value::Int(3)), None));
        assert_eq!((list(d, "team1"), list(d, "team2"), list(d, "team3")), (vec![A.to_owned()], vec![B.to_owned()], vec![]));
        assert!(matches!(d.fields.get("users"), Some(Value::List(l)) if l.len() == 2));
        assert!(r.in_event());

        // The other console asks for the same match; then both say they saw the answer.
        assert!(r.on_member_write(B, &format!("docs/@@RefereeRequest/{OF}"), &request, &members(), 100.1).is_empty());
        let begun = r.on_member_write(A, &format!("docs/@@Profile/{OF}/User/{A}"), &Fields::new(), &members(), 101.0);
        assert_eq!(begun.iter().map(status).collect::<Vec<_>>(), [PLAYING]);
        let again = r.on_member_write(B, &format!("docs/@@Profile/{OF}/User/{B}"), &Fields::new(), &members(), 101.1);
        assert_eq!(again.iter().map(status).collect::<Vec<_>>(), [PLAYING]);

        // The end keeps what the match was, and nothing changes it.
        let report = Fields::new().with("team_result", Value::str("team1")).with("status", Value::Int(7));
        assert!(r.on_member_write(B, &format!("docs/@@RefereeReport/{OF}/User/{B}"), &report, &members(), 280.0).is_empty());
        assert!(r.in_event() && r.tick(280.04).is_empty());
        let other = Fields::new().with("team_result", Value::str("team2"));
        let over = r.on_member_write(A, &format!("docs/@@RefereeReport/{OF}/User/{A}"), &other, &members(), 280.05);
        assert_eq!((over.len(), status(&over[0])), (1, OVER));
        assert_eq!((over[0].fields.get("stage"), over[0].fields.get("team_result")), (Some(&Value::Int(3)), Some(&Value::str("team1"))));
        assert_eq!(over[0].create_time, 100);
        assert!(!r.in_event());
        for late in ["RefereeReport", "Profile"] {
            assert!(r.on_member_write(A, &format!("docs/@@{late}/{OF}/User/{A}"), &report, &members(), 281.0).is_empty());
        }
        assert!(r.on_member_write(A, &format!("docs/@@RefereeRequest/{OF}"), &request, &members(), 282.0).is_empty());
    }

    /// A battle on 2026-12-29 between players at 20 and 300 ms from the server: the slow one's console heard that the match
    /// had begun before it wrote its own profile, and gave up.
    #[test]
    fn a_match_begins_for_slow_players_too() {
        /// What the game does with the status of a match.
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Console {
            Asked,
            Accepted,
            WroteProfile,
            Begun,
        }
        let hear = |c: Console, status: i64| match (c, status) {
            (Console::Asked, ACCEPTED) => Console::Accepted,
            (Console::WroteProfile, PLAYING) => Console::Begun,
            _ => c, // (anything else is lost on it)
        };
        let users: Vec<(u32, String)> = (1..=8).map(|n| (n, format!("user-{n}"))).collect();
        let mut consoles = [Console::Asked; 8];
        let mut r = Referee::new(SESSION, "private_match_config", None);
        let say = |r: &mut Referee, consoles: &mut [Console; 8], who: usize, name: &str, at: f64| {
            for d in r.on_member_write(&users[who].1, name, &Fields::new(), &users, at) {
                consoles.iter_mut().for_each(|c| *c = hear(*c, status(&d)));
            }
        };
        say(&mut r, &mut consoles, 0, "docs/@@RefereeRequest/m", 0.0);
        assert_eq!(consoles, [Console::Accepted; 8]);
        // Each hears of the others' profiles before its own is written.
        for who in 0..8 {
            consoles[who] = Console::WroteProfile;
            say(&mut r, &mut consoles, who, &format!("docs/@@Profile/m/User/user-{}", who + 1), who as f64 / 3.0);
        }
        assert_eq!(consoles, [Console::Begun; 8]);
    }

    #[test]
    fn a_player_who_dropped_out_does_not_hold_the_result() {
        let mut r = Referee::new(SESSION, "private_match_config", None);
        r.on_member_write(A, "docs/@@RefereeRequest/m", &Fields::new(), &members(), 0.0);
        r.on_member_write(A, &format!("docs/@@Profile/m/User/{A}"), &Fields::new(), &members(), 1.0);
        let report = Fields::new().with("team_result", Value::str("team1"));
        assert!(r.on_member_write(A, &format!("docs/@@RefereeReport/m/User/{A}"), &report, &members(), 200.0).is_empty());
        assert!(r.tick(200.0 + REPORTS_SECS - 0.1).is_empty());
        let over = r.tick(200.0 + REPORTS_SECS);
        assert_eq!(over.iter().map(status).collect::<Vec<_>>(), [OVER]);
        assert!(r.tick(210.0).is_empty() && !r.in_event());

        // It was only slow: it gets the same result, once.
        let late = Fields::new().with("team_result", Value::str("team2"));
        let mut say = |at: f64| r.on_member_write(B, &format!("docs/@@RefereeReport/m/User/{B}"), &late, &members(), at);
        let told = say(211.0);
        assert_eq!((told.len(), &told[0].fields), (1, &over[0].fields));
        assert!(say(212.0).is_empty());
    }

    #[test]
    fn teams_are_the_requests_or_the_modes() {
        let eight: Vec<(u32, String)> = (1..=8).map(|n| (n, format!("user-{n}"))).collect();
        let sizes = |config: &str, request: Fields| {
            let mut r = Referee::new(SESSION, config, None);
            let d = r.on_member_write("user-1", "docs/@@RefereeRequest/m", &request, &eight, 1.0).remove(0);
            ["team1", "team2", "team3"].map(|t| list(&d, t).len())
        };
        assert_eq!(sizes("regular_match_config", Fields::new()), [4, 4, 0]);
        assert_eq!(sizes("coop_regular_config", Fields::new().with("coop_mode", Value::str("Regular"))), [8, 0, 0]);
        assert_eq!(sizes("fest_match_tricolor_config", Fields::new()), [2, 4, 2]);
        assert_eq!(sizes("private_match_config", Fields::new().with("game_rule", Value::str("TriColor"))), [2, 4, 2]);
        let own = Fields::new().with("team1", Value::List(vec![Value::str("x")])).with("team2", Value::List(vec![])).with("team3", Value::List(vec![]));
        assert_eq!(sizes("private_match_config", Fields::new().with("teams", Value::Map(own))), [1, 0, 0]);
    }

    #[test]
    fn a_player_speaks_for_itself_only() {
        assert!(may_write(&format!("docs/@@RefereeRequest/{OF}"), A, 1));
        assert!(!may_write(&format!("docs/@@RefereeResult/{OF}"), A, 1));
        for kind in ["RefereeReport", "Profile"] {
            assert!(may_write(&format!("docs/@@{kind}/{OF}/User/{A}"), A, 1), "{kind}");
            assert!(!may_write(&format!("docs/@@{kind}/{OF}/User/{B}"), A, 1), "{kind}");
        }
        assert!(may_write("docs/anything", A, 1));
        let mut r = Referee::new(SESSION, "private_match_config", None);
        assert!(r.on_member_write("a stranger", "docs/@@RefereeRequest/m", &Fields::new(), &members(), 1.0).is_empty());
    }

    #[test]
    fn the_winner_is_the_one_most_reports_name() {
        assert_eq!(agreed(&[Some(1), Some(1), Some(0)], 3), Some(1));
        assert_eq!(agreed(&[Some(0)], 1), Some(0));
        assert_eq!(agreed(&[Some(0)], 8), None, "one report of eight players");
        assert_eq!(agreed(&[Some(1); 5], 8), Some(1));
        assert_eq!(agreed(&[Some(1); 4], 8), None, "half is not most");
        assert_eq!(agreed(&[None, None, Some(1)], 3), None);
        assert_eq!(agreed(&[], 0), None);
    }

    /// A festival match of eight players, in which one console forges what it can: its request's teams (a stranger in
    /// them), its report's teams, event and result. And one player alone, who names themselves on both sides.
    #[test]
    fn a_festival_match_counts_its_members_and_what_most_reports_say() {
        use crate::db::Db;
        use crate::fest::{Fest, Keys, Team};
        const T0: u64 = 1_900_000_000;
        let db = Db::default();
        db.with(|t| t.execute_batch(crate::fest::TABLES).map_err(crate::db::failed)).unwrap();
        let fests = Fests::new(db.clone());
        let f = Fest {
            id: "JUEA-1".into(),
            title: "T".into(),
            regions: vec!["US".into()],
            teams: vec![Team { name: "A".into(), emoji: String::new() }, Team { name: "B".into(), emoji: String::new() }],
            times: [T0, T0 + 10, T0 + 20, T0 + 30, T0 + 40],
            keys: Keys::default(),
            enabled: true,
            ..Fest::default()
        };
        fests.put(&f, T0).unwrap();
        let eight: Vec<(u32, String)> = (1..=8).map(|n| (n, format!("user-{n}"))).collect();
        for n in 1..=8 {
            fests.pick(&f, &format!("user-{n}"), if n <= 4 { "alpha" } else { "bravo" }, "US", T0).unwrap();
        }
        let list = |l: &[&str]| Value::List(l.iter().map(|p| Value::str(*p)).collect());
        let teams = |one: &[&str], two: &[&str]| Value::Map(Fields::new().with("team1", list(one)).with("team2", list(two)).with("team3", list(&[])));
        let (alpha, bravo) = (["user-1", "user-2", "user-3", "user-4", "stranger"], ["user-5", "user-6", "user-7", "user-8"]);
        let honest = Fields::new().with("fest_id", Value::str("JUEA-1")).with("teams", teams(&alpha, &bravo)).with("event_type", Value::str("10x"));
        // user-1 (alpha) asks first, with the sides swapped; the other seven ask as it was.
        let forged = honest.clone().with("teams", teams(&bravo, &alpha));
        let at = (T0 + 12) as f64;
        let run = |r: &mut Referee, name: &str| {
            r.on_member_write("user-1", &format!("docs/@@RefereeRequest/{name}"), &forged, &eight, at);
            for n in 2..=8 {
                r.on_member_write(&format!("user-{n}"), &format!("docs/@@RefereeRequest/{name}"), &honest, &eight, at);
            }
            // user-1 reports first, and tries the teams, the event and the winner; the other seven say bravo won.
            for n in 1..=8 {
                let report = match n {
                    1 => Fields::new().with("team_result", Value::str("team1")).with("teams", teams(&bravo, &alpha)).with("event_type", Value::str("333x")),
                    _ => Fields::new().with("team_result", Value::str("team2")),
                };
                r.on_member_write(&format!("user-{n}"), &format!("docs/@@RefereeReport/{name}/User/user-{n}"), &report, &eight, at + 1.0);
            }
        };
        run(&mut Referee::new(SESSION, "private_match_config", Some(fests.clone())), "p1");
        // A room (Rules::room_session) has no festival to count for, whatever its config.
        run(&mut Referee::new(SESSION, "fest_match_regular_normal_config", None), "r1");
        run(&mut Referee::new(SESSION, "fest_match_regular_normal_config", Some(fests.clone())), "m1");
        // user-1 reports alone and early; the match ends 5 s later. The others report after it: bravo still wins.
        let mut early = Referee::new(SESSION, "fest_match_regular_normal_config", Some(fests.clone()));
        for n in 1..=8 {
            early.on_member_write(&format!("user-{n}"), "docs/@@RefereeRequest/m2", &honest, &eight, at);
        }
        early.on_member_write("user-1", "docs/@@RefereeReport/m2/User/user-1", &Fields::new().with("team_result", Value::str("team1")), &eight, at + 1.0);
        early.tick(at + 1.0 + REPORTS_SECS);
        for n in 2..=8 {
            let report = Fields::new().with("team_result", Value::str("team2"));
            early.on_member_write(&format!("user-{n}"), &format!("docs/@@RefereeReport/m2/User/user-{n}"), &report, &eight, at + 7.0);
        }
        // Consoles that list a team's players in another order, or name no teams at all, ask for the same match.
        let reordered = honest.clone().with("teams", teams(&["user-4", "user-3", "stranger", "user-2", "user-1"], &["user-8", "user-7", "user-6", "user-5"]));
        let bare = Fields::new().with("fest_id", Value::str("JUEA-1")).with("event_type", Value::str("10x"));
        for (name, odd) in [("m3", &reordered), ("m4", &bare)] {
            let mut r = Referee::new(SESSION, "fest_match_regular_normal_config", Some(fests.clone()));
            for n in 1..=8 {
                let request = if name == "m4" || n % 2 == 0 { odd } else { &honest };
                r.on_member_write(&format!("user-{n}"), &format!("docs/@@RefereeRequest/{name}"), request, &eight, at);
            }
            // The server's own teams take turns: user-1, 3, 5, 7 against 2, 4, 6, 8, level by picks. team2 is named.
            for n in 1..=8 {
                let report = Fields::new().with("team_result", Value::str("team2"));
                r.on_member_write(&format!("user-{n}"), &format!("docs/@@RefereeReport/{name}/User/user-{n}"), &report, &eight, at + 1.0);
            }
        }
        // One player alone, on both sides, who reports their own win: not whole teams.
        let mut alone = Referee::new(SESSION, "fest_match_regular_normal_config", Some(fests.clone()));
        let me = [(1, "user-1".to_owned())];
        let both = honest.clone().with("teams", teams(&["user-1"], &["user-1"]));
        alone.on_member_write("user-1", "docs/@@RefereeRequest/s1", &both, &me, at);
        alone.on_member_write("user-1", "docs/@@RefereeReport/s1/User/user-1", &Fields::new().with("team_result", Value::str("team1")), &me, at + 1.0);
        let rows: Vec<(String, String, String)> = db
            .with(|t| {
                let mut q = t.prepare("SELECT request, winner, news FROM fest_matches ORDER BY request").map_err(crate::db::failed)?;
                let all = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(crate::db::failed)?.collect::<rusqlite::Result<_>>().map_err(crate::db::failed);
                all
            })
            .unwrap();
        let want = |request: &str, winner: &str| (request.to_owned(), winner.to_owned(), if winner.is_empty() { String::new() } else { "10x".to_owned() });
        assert_eq!(rows, [want("m1", "bravo"), want("m2", "bravo"), want("m3", "bravo"), want("m4", "")], "festival battles only, as most consoles said them");
        let players: i64 = db.with(|t| t.query_row("SELECT COUNT(*) FROM fest_plays WHERE user = 'stranger'", [], |r| r.get(0)).map_err(crate::db::failed)).unwrap();
        assert_eq!(players, 0, "only the session's members");
    }

    #[test]
    fn a_match_nobody_reports_is_given_up() {
        let mut r = Referee::new(SESSION, "private_match_config", None);
        r.on_member_write(A, "docs/@@RefereeRequest/m", &Fields::new(), &members(), 0.0);
        r.tick(GIVEN_UP_SECS - 1.0);
        assert!(r.in_event());
        r.tick(GIVEN_UP_SECS + 1.0);
        assert!(!r.in_event());
        // A report of a match that is not there makes none.
        assert!(r.on_member_write(A, &format!("docs/@@RefereeReport/m/User/{A}"), &Fields::new(), &members(), 9999.0).is_empty());
    }
}
