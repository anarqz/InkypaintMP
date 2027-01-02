// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
// How a festival's matches are counted follows OpenPak's (github.com/openpak/npln, titles/splatoon-3/npln/fest_tally.go,
// AGPL-3.0-or-later): a slot of a match is the team most of its players picked, and a match is counted once.
//! Splatfests: the festivals the server runs, the teams players pick, and what comes of their matches.
//!
//! A festival is kept in the database (`fests`), made with the server's `fest` command. It goes through its times:
//! it opens (players pick a team), starts, is halfway (the report of the first half, and Tricolor battles), ends
//! (results are counted) and closes. The game shows one only with its pack, the festival's words and pictures in the
//! delivery cache, whose keys it is given part by part ([`Fests::keys`]). A festival without a pack is one of the web
//! alone: it is shown there with its results, as LinkSol Network's festivals of Discord alone are. Nobody picks a team
//! in one (the game picks, and the web pages take no picks), so its votes are 0.
//!
//! Its results are told in LinkSol's categories ([`Category`]): the votes, the open battles, the pro battles and
//! Tricolor, each a share of 1 for each team, and the conch shells, which no server sees and so are 0.
//!
//! Times here are seconds since 1970.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use lobby::value::{Fields, Value};
use lobby::{code, toyohr, users};
use rusqlite::{params, OptionalExtension, Row, Transaction};

use crate::db::{self, Db, Refused};

/// The tables of festivals. Not of the database's first version: made when missing, as `taken` is.
pub const TABLES: &str = "
    -- times: seconds. teams: one a line, `name<TAB>emoji`, alpha's first. regions: JP,US,EU,AP
    CREATE TABLE IF NOT EXISTS fests (
        id TEXT PRIMARY KEY, title TEXT NOT NULL, description TEXT NOT NULL, regions TEXT NOT NULL, teams TEXT NOT NULL,
        game_data TEXT NOT NULL, revision TEXT NOT NULL,
        open INTEGER NOT NULL, start INTEGER NOT NULL, mid INTEGER NOT NULL, end INTEGER NOT NULL, close INTEGER NOT NULL,
        notice_key TEXT NOT NULL, start_key TEXT NOT NULL, alpha_key TEXT NOT NULL, bravo_key TEXT NOT NULL,
        charlie_key TEXT NOT NULL, winners_key TEXT NOT NULL,
        win_paint INTEGER NOT NULL, loss_paint INTEGER NOT NULL, enabled INTEGER NOT NULL, created INTEGER NOT NULL
    ) STRICT;
    -- The first pick stays.
    CREATE TABLE IF NOT EXISTS fest_entries (
        fest TEXT NOT NULL REFERENCES fests (id) ON DELETE CASCADE, user TEXT NOT NULL, team TEXT NOT NULL,
        region TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (fest, user)
    ) STRICT;
    -- A match, once. kind: regular, challenge or tricolor. winner: a team, or '' for none. news: its kind of big win
    CREATE TABLE IF NOT EXISTS fest_matches (
        fest TEXT NOT NULL REFERENCES fests (id) ON DELETE CASCADE, request TEXT NOT NULL, kind TEXT NOT NULL,
        winner TEXT NOT NULL, news TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (fest, request)
    ) STRICT;
    -- Who played a match, for which team.
    CREATE TABLE IF NOT EXISTS fest_plays (
        fest TEXT NOT NULL, request TEXT NOT NULL, user TEXT NOT NULL, team TEXT NOT NULL, won INTEGER NOT NULL,
        PRIMARY KEY (fest, request, user), FOREIGN KEY (fest, request) REFERENCES fest_matches ON DELETE CASCADE
    ) STRICT;
    CREATE INDEX IF NOT EXISTS fest_plays_user ON fest_plays (user);
";

/// The teams, as the game says them.
pub const TEAMS: [&str; 3] = ["alpha", "bravo", "charlie"];

/// The big wins that are told, at most.
const NEWS: usize = 20;

/// Where a festival is in its times, as LinkSol Network and Inkypaint's overlay say it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    #[default]
    None,
    Announced,
    FirstHalf,
    SecondHalf,
    Counting,
    Closed,
}

impl Phase {
    /// The phase as the web pages and the logs say it.
    pub fn name(self) -> &'static str {
        match self {
            Phase::None => "none",
            Phase::Announced => "announced",
            Phase::FirstHalf => "first_half",
            Phase::SecondHalf => "second_half",
            Phase::Counting => "counting",
            Phase::Closed => "closed",
        }
    }
}

/// What results are told in, in the order of the game's screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    /// The conch shells: 0, as nobody's are seen.
    Yobisai,
    /// The votes.
    PlayerCount,
    /// The open battles.
    Regular,
    /// The pro battles.
    Challenge,
    Tricolor,
}

impl Category {
    /// Every category, in the order the game and LinkSol list them.
    pub const ALL: [Category; 5] = [Category::Yobisai, Category::PlayerCount, Category::Regular, Category::Challenge, Category::Tricolor];

    /// The category as the web pages name it.
    pub fn name(self) -> &'static str {
        match self {
            Category::Yobisai => "Yobisai",
            Category::PlayerCount => "PlayerCount",
            Category::Regular => "Regular",
            Category::Challenge => "Challenge",
            Category::Tricolor => "Tricolor",
        }
    }

    /// The points the first, second and third of it get. Ours: LinkSol's are not known.
    fn points(self) -> [i64; 3] {
        match self {
            Category::Yobisai => [0, 0, 0],
            Category::PlayerCount => [100, 40, 20],
            Category::Regular | Category::Challenge => [120, 50, 25],
            Category::Tricolor => [180, 70, 35],
        }
    }
}

/// One of a festival's teams.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Team {
    /// What players read: "Hot Chocolate".
    pub name: String,
    /// An emoji the overlay shows beside it, or nothing.
    pub emoji: String,
}

/// The keys of a festival's pack, each for one part of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub notice: String,
    pub start: String,
    /// Alpha's, Bravo's and Charlie's.
    pub teams: [String; 3],
    pub winners: String,
}

/// A festival.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fest {
    /// `JUEA-xxxxx`: the game reads the regions a festival is for in the letters before the dash.
    pub id: String,
    pub title: String,
    pub description: String,
    /// `JP`, `US`, `EU`, `AP`: those it is shown in.
    pub regions: Vec<String>,
    /// Two or three: Alpha's, Bravo's and Charlie's.
    pub teams: Vec<Team>,
    /// The pack in the delivery cache, and its revision. Empty: a festival of the web alone.
    pub game_data: String,
    pub revision: String,
    /// When it opens, starts, is halfway, ends and closes.
    pub times: [u64; 5],
    pub keys: Keys,
    /// The paint a player's win and loss count for when the game says none.
    pub win_paint: i64,
    pub loss_paint: i64,
    /// Not: it is kept and told of, but not run.
    pub enabled: bool,
}

impl Fest {
    /// Where the festival is at `now` (seconds since 1970), by its times.
    pub fn phase(&self, now: u64) -> Phase {
        let [open, start, mid, end, close] = self.times;
        match now {
            t if t < open => Phase::None,
            t if t < start => Phase::Announced,
            t if t < mid => Phase::FirstHalf,
            t if t < end => Phase::SecondHalf,
            t if t < close => Phase::Counting,
            _ => Phase::Closed,
        }
    }

    /// Whether the game is told of it: it has a pack, and the keys of the part it is in.
    pub fn in_game(&self) -> bool {
        self.enabled && !self.game_data.is_empty()
    }

    fn ready(&self, now: u64) -> bool {
        let k = &self.keys;
        let phase = self.phase(now);
        let teams = self.teams.len().min(3);
        self.in_game()
            && (phase < Phase::Announced || !k.notice.is_empty())
            && (phase < Phase::FirstHalf || (!k.start.is_empty() && k.teams[..teams].iter().all(|t| !t.is_empty())))
            && (phase < Phase::Counting || !k.winners.is_empty())
    }

    /// The team `said` is, of this festival's.
    pub fn team(&self, said: &str) -> Option<&'static str> {
        toyohr::fest_team(said).filter(|t| TEAMS[..self.teams.len().min(3)].contains(t))
    }

    /// What is wrong with it to be made, if anything.
    pub fn check(&self) -> Result<(), String> {
        let [open, start, mid, end, close] = self.times;
        let id = self.id.as_str();
        if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("an id is letters, digits and dashes, as JUEA-00001".into());
        }
        if !(open < start && start < mid && mid < end && end < close) {
            return Err("the times go open < start < mid < end < close".into());
        }
        if !(2..=3).contains(&self.teams.len()) || self.teams.iter().any(|t| t.name.trim().is_empty()) {
            return Err("a festival has two or three teams, each with a name".into());
        }
        if self.regions.is_empty() || self.regions.iter().any(|r| !["JP", "US", "EU", "AP"].contains(&r.as_str())) {
            return Err("the regions are of JP, US, EU and AP".into());
        }
        if self.game_data.is_empty() != self.revision.is_empty() {
            return Err("a pack has a name and a revision".into());
        }
        Ok(())
    }

    fn from_row(r: &Row) -> rusqlite::Result<Self> {
        let teams: String = r.get("teams")?;
        let regions: String = r.get("regions")?;
        Ok(Fest {
            id: r.get("id")?,
            title: r.get("title")?,
            description: r.get("description")?,
            regions: regions.split(',').filter(|r| !r.is_empty()).map(str::to_owned).collect(),
            teams: teams
                .lines()
                .map(|l| {
                    let (name, emoji) = l.split_once('\t').unwrap_or((l, ""));
                    Team { name: name.to_owned(), emoji: emoji.to_owned() }
                })
                .collect(),
            game_data: r.get("game_data")?,
            revision: r.get("revision")?,
            times: [r.get::<_, i64>("open")?, r.get("start")?, r.get("mid")?, r.get("end")?, r.get("close")?].map(|t| t.max(0) as u64),
            keys: Keys {
                notice: r.get("notice_key")?,
                start: r.get("start_key")?,
                teams: [r.get("alpha_key")?, r.get("bravo_key")?, r.get("charlie_key")?],
                winners: r.get("winners_key")?,
            },
            win_paint: r.get("win_paint")?,
            loss_paint: r.get("loss_paint")?,
            enabled: r.get::<_, i64>("enabled")? != 0,
        })
    }
}

/// Each team's share of one category, highest first.
pub type Shares = Vec<(String, f64)>;

/// What a festival's count says so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Standings {
    pub phase: Phase,
    /// From halfway: the report of the first half.
    pub midterm: Option<Shares>,
    /// After it ends: every category, each team's points, and the winner (`None` for a tie).
    pub categories: Option<BTreeMap<Category, Shares>>,
    pub points: Option<Vec<(String, i64)>>,
    pub winner: Option<String>,
}

/// `counts` as shares of 1, in the festival's teams' order, with four decimals as LinkSol's. All 0 when there is nothing.
fn shares(teams: &[&str], counts: &HashMap<String, f64>) -> Shares {
    let total: f64 = teams.iter().map(|t| counts.get(*t).copied().unwrap_or(0.0)).sum();
    teams
        .iter()
        .map(|t| {
            let share = if total > 0.0 { counts.get(*t).copied().unwrap_or(0.0) / total } else { 0.0 };
            ((*t).to_owned(), (share * 10_000.0).round() / 10_000.0)
        })
        .collect()
}

/// The teams in order of their share, best first; a tie keeps their order.
fn ranked(list: &Shares) -> Vec<&str> {
    let mut order: Vec<&(String, f64)> = list.iter().collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    order.into_iter().map(|(t, _)| t.as_str()).collect()
}

/// What kind of festival battle a session's matches are, by its config: `regular`, `challenge` (pro) or `tricolor`.
/// `None`: the session is no festival battle's (a private battle, a party, any other mode), whose matches never count.
pub fn kind_of(config: &str) -> Option<&'static str> {
    let config = config.to_ascii_lowercase();
    if !config.starts_with("fest_match") {
        None
    } else if config.contains("tricolor") {
        Some("tricolor")
    } else if config.contains("challenge") {
        Some("challenge")
    } else {
        Some("regular")
    }
}

/// The kind of big win a match's `event_type` says, as it is told in the news: `10x`, `100x`, `333x` (any number of
/// up to four digits and an x). Anything else is no big win: the names every game reads never take a console's text.
pub fn big_win(event: &str) -> Option<String> {
    let e = event.trim().to_ascii_lowercase();
    let digits = e.strip_suffix('x')?;
    ((1..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())).then_some(e)
}

/// Whether a match's name may be kept and told: it goes into names every game reads (`.../breakingNews/<name>`).
pub fn match_name(name: &str) -> bool {
    (1..=96).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

/// A festival match that ended, as the server saw it. The referee makes it from its session's config and members and
/// from what most reports agree on, not from what one console wrote.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Played {
    /// The festival the match said it was of.
    pub fest: String,
    /// Its name in the session's documents.
    pub request: String,
    /// `regular`, `challenge` or `tricolor`: [`kind_of`] its session's config.
    pub kind: &'static str,
    /// The members in each slot (`team1`, `team2`, `team3`), as the lobby knows them. Nobody else.
    pub slots: [Vec<String>; 3],
    /// The slot that won, as most reports say it.
    pub won: Option<usize>,
    /// Its kind of big win ([`big_win`]), if one.
    pub event: Option<String>,
}

/// Whether a match's slots are the whole teams of its kind, each player in one slot only: four and four, or in a
/// tricolor battle two, four and two (in any order).
pub fn whole_teams(m: &Played) -> bool {
    let mut sizes: Vec<usize> = m.slots.iter().map(Vec::len).filter(|n| *n > 0).collect();
    sizes.sort_unstable();
    let all: Vec<&str> = m.slots.iter().flatten().map(|p| users::tail(p)).collect();
    let distinct = all.iter().enumerate().all(|(i, a)| !all[..i].contains(a));
    distinct && sizes == if m.kind == "tricolor" { vec![2, 2, 4] } else { vec![4, 4] }
}

/// The players of a match's slot (`team1`, `team2`, `team3`).
pub fn slot(fields: &Fields, name: &str) -> Vec<String> {
    let Some(Value::Map(teams)) = fields.get("teams") else { return Vec::new() };
    match teams.get(name) {
        Some(Value::List(players)) => players.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

/// A number the game may have written a side's result as: a win first, then a score.
fn score(v: &Value) -> Option<f64> {
    match v {
        Value::Int(i) => Some(*i as f64),
        Value::Double(d) => Some(*d),
        Value::Map(m) => {
            for k in ["win", "is_win"] {
                match m.get(k) {
                    Some(Value::Int(i)) if *i > 0 => return Some(1e9 + *i as f64),
                    Some(Value::Bool(true)) => return Some(1e9),
                    _ => {}
                }
            }
            ["score", "paint", "point", "result"].iter().find_map(|k| match m.get(k) {
                Some(Value::Int(i)) => Some(*i as f64),
                Some(Value::Double(d)) => Some(*d),
                _ => None,
            })
        }
        _ => None,
    }
}

/// The slot that won, by the match's `team_result`: a name, a list of the slots' scores, or a map of them. `None` when
/// it says no one, or two are level.
pub fn winning_slot(result: Option<&Value>) -> Option<usize> {
    let slot_of = |s: &str| {
        let s = s.trim().to_ascii_lowercase();
        ["team1", "team2", "team3"].iter().position(|t| *t == s).or_else(|| TEAMS.iter().position(|t| *t == s))
    };
    let best = |scores: Vec<(usize, f64)>| {
        let top = scores.iter().map(|s| s.1).fold(f64::MIN, f64::max);
        let mut at_top = scores.iter().filter(|s| s.1 == top);
        match (at_top.next(), at_top.next()) {
            (Some(&(slot, _)), None) if scores.len() >= 2 && top > 0.0 => Some(slot),
            _ => None,
        }
    };
    match result? {
        Value::Str(s) => slot_of(s),
        Value::List(list) => best(list.iter().take(3).enumerate().filter_map(|(i, v)| score(v).map(|s| (i, s))).collect()),
        Value::Map(m) => {
            if let Some(s) = ["winner", "winning_team"].iter().find_map(|k| m.get(k).and_then(Value::as_str)) {
                return slot_of(s);
            }
            best(m.0.iter().filter_map(|(k, v)| Some((slot_of(k)?, score(v)?))).collect())
        }
        _ => None,
    }
}

/// How long a count is kept for the game's next questions: they come under the lobby's lock.
const COUNT_SECS: u64 = 30;

/// The festivals, in the server's database.
#[derive(Clone, Debug)]
pub struct Fests {
    /// The database: the server's own connection, or the web pages' reader.
    pub db: Db,
    /// The last count of each festival, when it was made and where the festival was in its times then.
    kept: Arc<Mutex<HashMap<String, (u64, Standings)>>>,
}

impl Fests {
    /// The festivals kept in `db`.
    pub fn new(db: Db) -> Self {
        Fests { db, kept: Arc::default() }
    }

    /// [`Self::standings`], kept a while: what the game is told.
    pub fn counted(&self, fest: &Fest, now: u64) -> Result<Standings, Refused> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, s)) = kept.get(&fest.id).filter(|(at, s)| now.saturating_sub(*at) < COUNT_SECS && s.phase == fest.phase(now)) {
            return Ok(s.clone());
        }
        let s = self.standings(fest, now)?;
        kept.insert(fest.id.clone(), (now, s.clone()));
        Ok(s)
    }

    fn of(t: &Transaction, id: &str) -> Result<Option<Fest>, Refused> {
        t.query_row("SELECT * FROM fests WHERE id = ?1", [id], Fest::from_row).optional().map_err(db::failed)
    }

    /// The festival `id`, if the database has it.
    pub fn get(&self, id: &str) -> Result<Option<Fest>, Refused> {
        self.db.with(|t| Self::of(t, id))
    }

    /// Every festival, the latest first.
    pub fn all(&self) -> Result<Vec<Fest>, Refused> {
        self.db.with(|t| {
            let mut q = t.prepare("SELECT * FROM fests ORDER BY start DESC").map_err(db::failed)?;
            let all = q.query_map([], Fest::from_row).map_err(db::failed)?.collect::<rusqlite::Result<_>>().map_err(db::failed);
            all
        })
    }

    /// Makes a festival, or changes one: its picks and matches stay.
    pub fn put(&self, f: &Fest, now: u64) -> Result<(), Refused> {
        f.check().map_err(db::invalid)?;
        let teams: Vec<String> = f.teams.iter().map(|t| format!("{}\t{}", t.name.replace(['\t', '\n'], " "), t.emoji.replace(['\t', '\n'], ""))).collect();
        let [open, start, mid, end, close] = f.times.map(|t| t as i64);
        let k = &f.keys;
        self.db.with(|t| {
            t.execute(
                "INSERT INTO fests VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22)
                 ON CONFLICT (id) DO UPDATE SET title=?2, description=?3, regions=?4, teams=?5, game_data=?6, revision=?7,
                 open=?8, start=?9, mid=?10, end=?11, close=?12, notice_key=?13, start_key=?14, alpha_key=?15, bravo_key=?16,
                 charlie_key=?17, winners_key=?18, win_paint=?19, loss_paint=?20, enabled=?21",
                params![
                    f.id, f.title, f.description, f.regions.join(","), teams.join("\n"), f.game_data, f.revision,
                    open, start, mid, end, close, k.notice, k.start, k.teams[0], k.teams[1], k.teams[2], k.winners,
                    f.win_paint, f.loss_paint, i64::from(f.enabled), now as i64
                ],
            )
            .map(drop)
            .map_err(db::failed)
        })
    }

    /// Takes a festival away, with its picks and matches.
    pub fn remove(&self, id: &str) -> Result<bool, Refused> {
        self.db.with(|t| t.execute("DELETE FROM fests WHERE id = ?1", [id]).map(|n| n > 0).map_err(db::failed))
    }

    /// The festival the game in `region` is told of now: of those that are open, have their pack and keys, and are for
    /// the region, the one that ends first.
    pub fn shown(&self, region: &str, now: u64) -> Result<Option<Fest>, Refused> {
        let all = self.db.with(|t| {
            let mut q = t.prepare("SELECT * FROM fests WHERE enabled = 1 AND open <= ?1 AND ?1 < close ORDER BY end, id").map_err(db::failed)?;
            let all = q.query_map([now as i64], Fest::from_row).map_err(db::failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db::failed);
            all
        })?;
        let region = region.to_ascii_uppercase();
        Ok(all.into_iter().find(|f| f.ready(now) && f.regions.contains(&region)))
    }

    /// The festival that is on now, in the game or on the web alone: of those open, the one that ends first.
    pub fn running(&self, now: u64) -> Result<Option<Fest>, Refused> {
        self.db.with(|t| {
            t.query_row("SELECT * FROM fests WHERE enabled = 1 AND open <= ?1 AND ?1 < close ORDER BY end, id LIMIT 1", [now as i64], Fest::from_row)
                .optional()
                .map_err(db::failed)
        })
    }

    /// The festival a name is of, if the game may ask of it now.
    fn asked(&self, name: &str, now: u64) -> Result<Option<Fest>, Refused> {
        let Some(id) = toyohr::fest_of(name) else { return Ok(None) };
        Ok(self.get(id)?.filter(|f| f.in_game() && f.phase(now) >= Phase::Announced))
    }

    /// A player's pick, the first one: a later one answers it. Returns the team and region kept, and whether they are
    /// new. A region is kept as a short word of letters and digits, whatever the game sends.
    pub fn pick(&self, fest: &Fest, user: &str, team: &str, region: &str, now: u64) -> Result<(String, String, bool), Refused> {
        let Some(team) = fest.team(team) else { return Err(db::invalid("no such team")) };
        let phase = fest.phase(now);
        if !fest.enabled || !(Phase::Announced..Phase::Counting).contains(&phase) {
            return Err((code::FAILED_PRECONDITION, "the festival takes no picks now".into()));
        }
        let region: String = region.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
        self.db.with(|t| {
            let made = t
                .execute("INSERT INTO fest_entries VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING", params![fest.id, user, team, region, now as i64])
                .map_err(db::failed)?;
            let (team, region) = t
                .query_row("SELECT team, region FROM fest_entries WHERE fest = ?1 AND user = ?2", [&fest.id, user], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(db::failed)?;
            Ok((team, region, made > 0))
        })
    }

    /// The picks of `users` (lobby user ids, whole or as the game keeps them), by the id as given.
    pub fn entries(&self, fest: &str, users: &[String]) -> Result<HashMap<String, String>, Refused> {
        self.db.with(|t| {
            let mut q = t.prepare_cached("SELECT team FROM fest_entries WHERE fest = ?1 AND user = ?2").map_err(db::failed)?;
            let mut out = HashMap::new();
            for u in users {
                if let Some(team) = q.query_row(params![fest, users::tail(u)], |r| r.get::<_, String>(0)).optional().map_err(db::failed)? {
                    out.insert(u.clone(), team);
                }
            }
            Ok(out)
        })
    }

    /// A player's pick and region, if they made one.
    pub fn entry(&self, fest: &str, user: &str) -> Result<Option<(String, String)>, Refused> {
        self.db.with(|t| {
            t.query_row("SELECT team, region FROM fest_entries WHERE fest = ?1 AND user = ?2", [fest, user], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(db::failed)
        })
    }

    /// Counts a festival match that ended: once, when it was of the festival the server runs, in its battles' part of
    /// it, and played by its slots' teams. True: it was counted now.
    ///
    /// Only whole teams of different players count: four against four, or two, four and two in a tricolor battle.
    /// Each slot is the team most of its players picked; a slot whose players are level has none. The winning slot's
    /// team wins, unless another slot is of the same team too (a match of one team against itself shows nothing of
    /// the teams) or the slot has none.
    pub fn count(&self, m: &Played, now: u64) -> Result<bool, Refused> {
        let needed = if m.kind == "tricolor" { 3 } else { 2 };
        if !match_name(&m.request) || !whole_teams(m) {
            return Ok(false);
        }
        self.db.with(|t| {
            let Some(fest) = Self::of(t, m.fest.trim())? else { return Ok(false) };
            let phase = fest.phase(now);
            if !fest.enabled || !(Phase::FirstHalf..Phase::Counting).contains(&phase) || (m.kind == "tricolor" && phase < Phase::SecondHalf) {
                // Tricolor battles are of the second half.
                return Ok(false);
            }
            let mut q = t.prepare_cached("SELECT team FROM fest_entries WHERE fest = ?1 AND user = ?2").map_err(db::failed)?;
            let mut slot_team: [Option<String>; 3] = Default::default();
            let mut played: Vec<(String, Option<String>, usize)> = Vec::new();
            for (i, players) in m.slots.iter().enumerate().take(needed) {
                let mut votes: BTreeMap<String, usize> = BTreeMap::new();
                for p in players {
                    let user = users::tail(p).to_owned();
                    if played.iter().any(|(u, _, _)| *u == user) {
                        continue;
                    }
                    let pick: Option<String> = q.query_row(params![fest.id, user], |r| r.get(0)).optional().map_err(db::failed)?;
                    if let Some(team) = &pick {
                        *votes.entry(team.clone()).or_default() += 1;
                    }
                    played.push((user, pick, i));
                }
                let top = votes.values().copied().max().unwrap_or(0);
                let mut at_top = votes.iter().filter(|(_, n)| **n == top);
                slot_team[i] = match (at_top.next(), at_top.next()) {
                    (Some((team, _)), None) => Some(team.clone()),
                    _ => None,
                };
            }
            drop(q);
            let winner = m
                .won
                .filter(|s| *s < needed)
                .and_then(|s| slot_team[s].clone().filter(|team| (0..needed).filter(|o| slot_team[*o].as_ref() == Some(team)).count() == 1))
                .unwrap_or_default();
            let news = m.event.clone().filter(|_| !winner.is_empty()).unwrap_or_default();
            let made = t
                .execute(
                    "INSERT INTO fest_matches VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO NOTHING",
                    params![fest.id, m.request, m.kind, winner, news, now as i64],
                )
                .map_err(db::failed)?;
            if made == 0 {
                return Ok(false);
            }
            for (user, pick, s) in &played {
                let team = pick.clone().or_else(|| slot_team[*s].clone()).unwrap_or_default();
                let won = !winner.is_empty() && m.won == Some(*s);
                t.execute("INSERT INTO fest_plays VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING", params![fest.id, m.request, user, team, i64::from(won)])
                    .map_err(db::failed)?;
            }
            Ok(true)
        })
    }

    /// The count of a festival at `now`: its halfway report from halfway, its results once it has ended. Nothing is
    /// counted after the end, so the results do not change then. (LinkSol's web shows them only from the close:
    /// the web pages hold them back till then.)
    pub fn standings(&self, fest: &Fest, now: u64) -> Result<Standings, Refused> {
        let phase = fest.phase(now);
        let mut out = Standings { phase, ..Standings::default() };
        if phase < Phase::SecondHalf {
            return Ok(out);
        }
        let teams: Vec<&str> = TEAMS[..fest.teams.len().min(3)].to_vec();
        let [_, _, mid, end, _] = fest.times;
        // Votes, and each kind's wins, until `until`.
        let counts = |until: u64| {
            self.db.with(|t| {
                let mut by: HashMap<Category, HashMap<String, f64>> = HashMap::new();
                let mut q = t.prepare("SELECT team, COUNT(*) FROM fest_entries WHERE fest = ?1 AND at < ?2 GROUP BY team").map_err(db::failed)?;
                for row in q.query_map(params![fest.id, until as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(db::failed)? {
                    let (team, n) = row.map_err(db::failed)?;
                    by.entry(Category::PlayerCount).or_default().insert(team, n as f64);
                }
                let mut q = t
                    .prepare("SELECT kind, winner, COUNT(*) FROM fest_matches WHERE fest = ?1 AND at < ?2 AND winner != '' GROUP BY kind, winner")
                    .map_err(db::failed)?;
                let rows = q.query_map(params![fest.id, until as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)));
                for row in rows.map_err(db::failed)? {
                    let (kind, team, n) = row.map_err(db::failed)?;
                    let category = match kind.as_str() {
                        "tricolor" => Category::Tricolor,
                        "challenge" => Category::Challenge,
                        _ => Category::Regular,
                    };
                    by.entry(category).or_default().insert(team, n as f64);
                }
                Ok(by)
            })
        };
        // The first half: the votes and both kinds of battle, each counting alike.
        let half = counts(mid)?;
        let mut first = HashMap::new();
        for c in [Category::PlayerCount, Category::Regular, Category::Challenge] {
            for (team, share) in shares(&teams, half.get(&c).unwrap_or(&HashMap::new())) {
                *first.entry(team).or_insert(0.0) += share;
            }
        }
        out.midterm = Some(shares(&teams, &first));
        if phase < Phase::Counting {
            return Ok(out);
        }
        let all = counts(end)?;
        let categories: BTreeMap<Category, Shares> = Category::ALL.iter().map(|c| (*c, shares(&teams, all.get(c).unwrap_or(&HashMap::new())))).collect();
        let mut points: HashMap<&str, i64> = teams.iter().map(|t| (*t, 0)).collect();
        for (c, list) in &categories {
            if list.iter().all(|(_, s)| *s == 0.0) {
                continue;
            }
            let mut last: Option<(f64, i64)> = None;
            for (place, team) in ranked(list).into_iter().enumerate() {
                let share = list.iter().find(|(t, _)| t == team).map_or(0.0, |(_, s)| *s);
                // Level teams share a place.
                let got = match last {
                    _ if share == 0.0 => 0,
                    Some((s, p)) if s == share => p,
                    _ => c.points().get(place).copied().unwrap_or(0),
                };
                last = Some((share, got));
                *points.entry(team).or_default() += got;
            }
        }
        let mut points: Vec<(String, i64)> = teams.iter().map(|t| ((*t).to_owned(), points[t])).collect();
        points.sort_by_key(|p| std::cmp::Reverse(p.1));
        out.winner = match points.as_slice() {
            [(first, a), (_, b), ..] if a > b => Some(first.clone()),
            _ => None,
        };
        out.categories = Some(categories);
        out.points = Some(points);
        Ok(out)
    }

    /// The keys of the pack that may be given now, with the winner once it is known.
    pub fn keys(&self, fest: &Fest, now: u64) -> Result<toyohr::FestKeys, Refused> {
        let (k, phase) = (&fest.keys, fest.phase(now));
        let mut out = toyohr::FestKeys::default();
        if phase >= Phase::Announced {
            out.notice = k.notice.clone();
        }
        if phase >= Phase::FirstHalf {
            out.start = k.start.clone();
            [out.alpha, out.bravo, out.charlie] = k.teams.clone();
        }
        if phase >= Phase::Counting {
            out.winners = k.winners.clone();
            // A tie has none.
            out.winning_team = self.counted(fest, now)?.winner.unwrap_or_default();
        }
        Ok(out)
    }

    /// The latest big wins of `tenant`'s festival, the latest first.
    pub fn news(&self, tenant: &str, fest: &str) -> Result<Vec<toyohr::FestNews>, Refused> {
        self.db.with(|t| {
            let mut q = t
                .prepare("SELECT request, winner, news FROM fest_matches WHERE fest = ?1 AND news != '' ORDER BY at DESC, request LIMIT ?2")
                .map_err(db::failed)?;
            let rows: Vec<(String, String, String)> =
                q.query_map(params![fest, NEWS as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(db::failed)?.collect::<rusqlite::Result<_>>().map_err(db::failed)?;
            let mut out = Vec::new();
            for (request, team, kind) in rows {
                let mut q = t.prepare("SELECT user FROM fest_plays WHERE fest = ?1 AND request = ?2 AND won = 1 ORDER BY user").map_err(db::failed)?;
                let winners = q.query_map([fest, &request], |r| r.get(0)).map_err(db::failed)?.collect::<rusqlite::Result<_>>().map_err(db::failed)?;
                out.push(toyohr::FestNews { name: format!("{tenant}/fests/{fest}/breakingNews/{request}"), winners, team, kind });
            }
            Ok(out)
        })
    }

    /// The answer to one of the festival services' calls, or `None` when it is not one.
    pub fn answer(&self, tenant: &str, path: &str, user: &str, body: &[u8], now: u64) -> Option<db::Answer> {
        let not_found = |kind: &str, name: &str| Err((code::NOT_FOUND, format!("{kind}:\"{name}\" Not Found")));
        let bad = |e: lobby::wire::WireError| db::invalid(e);
        Some(match path {
            toyohr::FEST_SCHEDULE => {
                let region = lobby::wire::str_field(body, 2).ok().flatten().unwrap_or_default();
                match self.shown(&region, now) {
                    Ok(Some(f)) => {
                        let regions: Vec<&str> = f.regions.iter().map(String::as_str).collect();
                        let shown = toyohr::FestShown { id: &f.id, regions: &regions, target: "default", game_data: &f.game_data, revision: &f.revision, times: f.times };
                        Ok(toyohr::fest_schedule_of(tenant, &shown))
                    }
                    // None near, or no database: one still to come.
                    _ => return None,
                }
            }
            toyohr::CREATE_FEST_ENTRY => (|| {
                let pick = toyohr::fest_pick(body).map_err(bad)?;
                let Some(fest) = self.asked(&pick.parent, now)? else { return Err((code::FAILED_PRECONDITION, "no such festival now".into())) };
                let (team, region, _) = self.pick(&fest, users::tail(user), &pick.team, &pick.region, now)?;
                Ok(toyohr::fest_entry(tenant, &fest.id, users::tail(user), &team, &region))
            })(),
            toyohr::GET_FEST_ENTRY => (|| {
                let name = toyohr::asked_fest_name(body).map_err(bad)?;
                let Some(fest) = self.asked(&name, now)? else { return not_found("FestEntry", &name) };
                match self.entry(&fest.id, users::tail(user))? {
                    Some((team, region)) => Ok(toyohr::fest_entry(tenant, &fest.id, users::tail(user), &team, &region)),
                    None => not_found("FestEntry", &name),
                }
            })(),
            toyohr::GET_FEST_RESULT => (|| {
                let name = toyohr::asked_fest_name(body).map_err(bad)?;
                let Some(fest) = self.asked(&name, now)? else { return not_found("FestResult", &name) };
                let s = self.counted(&fest, now)?;
                let Some(midterm) = s.midterm.clone() else { return not_found("FestResult", &name) };
                Ok(toyohr::fest_result(tenant, &fest.id, &game_outcome(&s, midterm)))
            })(),
            toyohr::FEST_DECRYPTION_KEY => (|| {
                let name = toyohr::asked_fest_name(body).map_err(bad)?;
                match self.asked(&name, now)? {
                    Some(fest) if fest.ready(now) => Ok(toyohr::fest_keys(tenant, &fest.id, &self.keys(&fest, now)?)),
                    _ => not_found("FestDecryptionKey", &name),
                }
            })(),
            toyohr::FEST_BREAKING_NEWS => (|| {
                let name = toyohr::asked_fest_name(body).map_err(bad)?;
                match self.asked(&name, now)? {
                    Some(fest) => Ok(toyohr::fest_news(tenant, &self.news(tenant, &fest.id)?)),
                    None => Ok(Vec::new()),
                }
            })(),
            _ => return None,
        })
    }
}

// ---- the server's `fest` command ---------------------------------------------------------------------------------------

/// What `server fest` does, with the database the server uses (`INKYPAINTMP_SAVES`):
///
/// - `fest list`: every festival, its times and where it is in them;
/// - `fest show <id>`: one, with what its count says so far. Its keys are never shown, only whether each is there;
/// - `fest put <file>`: makes a festival, or changes one, from a file of `key = value` lines ([`from_text`]). One with a
///   pack needs `--with-pack` too: every game is told of it and fetches the pack, which InkypaintMP's mod cannot get yet;
/// - `fest remove <id>`: takes one away, with its picks and matches.
pub fn run(args: &[&str], now: u64) -> Result<String, String> {
    let fests = Fests::new(Db::default());
    let why = |e: Refused| e.1;
    match args {
        ["list"] => {
            let all = fests.all().map_err(why)?;
            if all.is_empty() {
                return Ok("no festivals".into());
            }
            Ok(all.iter().map(|f| summary(f, now)).collect::<Vec<_>>().join("\n"))
        }
        ["show", id] => {
            let f = fests.get(id).map_err(why)?.ok_or_else(|| format!("no festival {id}"))?;
            let s = fests.standings(&f, now).map_err(why)?;
            let k = &f.keys;
            let has = |k: &str| if k.is_empty() { "missing" } else { "set" };
            let mut out = vec![
                summary(&f, now),
                format!("teams: {}", f.teams.iter().zip(TEAMS).map(|(t, id)| format!("{id} {} {}", t.name, t.emoji)).collect::<Vec<_>>().join(", ")),
                format!("regions: {}; pack: {}", f.regions.join(","), if f.in_game() { format!("{} ({})", f.game_data, f.revision) } else { "none: the web alone".into() }),
                format!(
                    "keys: notice {}, start {}, alpha {}, bravo {}, charlie {}, winners {}",
                    has(&k.notice), has(&k.start), has(&k.teams[0]), has(&k.teams[1]), has(&k.teams[2]), has(&k.winners)
                ),
            ];
            if let Some(m) = &s.midterm {
                out.push(format!("halfway: {}", m.iter().map(|(t, r)| format!("{t} {r}")).collect::<Vec<_>>().join(", ")));
            }
            if let (Some(p), Some(cats)) = (&s.points, &s.categories) {
                for (c, list) in cats {
                    out.push(format!("{}: {}", c.name(), list.iter().map(|(t, r)| format!("{t} {r}")).collect::<Vec<_>>().join(", ")));
                }
                out.push(format!("points: {}; winner: {}", p.iter().map(|(t, n)| format!("{t} {n}")).collect::<Vec<_>>().join(", "), s.winner.as_deref().unwrap_or("none, a tie")));
            }
            Ok(out.join("\n"))
        }
        ["put", file] | ["put", file, "--with-pack"] => {
            let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let f = from_text(&text)?;
            f.check()?;
            // Every game would fetch the pack: only where it can get it.
            if f.in_game() && args.len() < 3 {
                return Err("a festival with a pack is told to every game, which then needs the pack in its delivery cache: \
                            the mod (0.3.0 and newer) fetches it from the server's delivery folder. Give --with-pack once the \
                            pack is there and the players have such a mod"
                    .into());
            }
            fests.put(&f, now).map_err(why)?;
            Ok(format!("kept: {}", summary(&f, now)))
        }
        ["remove", id] => match fests.remove(id).map_err(why)? {
            true => Ok(format!("{id} is taken away")),
            false => Err(format!("no festival {id}")),
        },
        _ => Err("fest list | fest show <id> | fest put <file> [--with-pack] | fest remove <id>".into()),
    }
}

fn summary(f: &Fest, now: u64) -> String {
    let [open, start, _, end, close] = f.times;
    let on = if f.enabled { "" } else { " (off)" };
    format!("{} \"{}\": {}{on}; opens {open}, starts {start}, ends {end}, closes {close} (seconds)", f.id, f.title, f.phase(now).name())
}

/// A time: seconds since 1970, or `2027-01-10T16:00:00Z`.
pub fn time(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let bad = || format!("{t}: a time is seconds since 1970 or as 2027-01-10T16:00:00Z");
    if let Ok(secs) = t.parse::<u64>() {
        // Milliseconds would be a time thousands of years ahead.
        return if secs < 100_000_000_000 { Ok(secs) } else { Err(bad()) };
    }
    let t = t.strip_suffix('Z').ok_or_else(bad)?;
    let (date, clock) = t.split_once('T').ok_or_else(bad)?;
    let num = |s: &str| if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) { s.parse::<i64>().map_err(|_| bad()) } else { Err(bad()) };
    let d: Vec<&str> = date.split('-').collect();
    let c: Vec<&str> = clock.split(':').collect();
    let ([y, m, day], [h, min, s]) = (d.as_slice(), c.as_slice()) else { return Err(bad()) };
    let (y, m, day, h, min, s) = (num(y)?, num(m)?, num(day)?, num(h)?, num(min)?, num(s)?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days_in = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if !(1..=12).contains(&m) || day < 1 || day > days_in[(m - 1) as usize] || h > 23 || min > 59 || s > 59 || !(1970..=9999).contains(&y) {
        return Err(bad());
    }
    // Days from a date, in years that begin in March.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Ok((days * 86_400 + h * 3_600 + min * 60 + s) as u64)
}

/// A festival from `key = value` lines; `#` begins a remark. The keys: `id`, `title`, `description` (`\n` for a new
/// line), `regions` (`JP,US,EU,AP`), `alpha`, `bravo` and `charlie` (`name | emoji`), `open`, `start`, `mid`, `end`,
/// `close` ([`time`]), `pack` and `revision`, the keys `notice_key`, `start_key`, `alpha_key`, `bravo_key`,
/// `charlie_key` and `winners_key`, `win_paint`, `loss_paint` and `enabled` (`true` or `false`).
pub fn from_text(text: &str) -> Result<Fest, String> {
    let mut f = Fest { regions: ["JP", "US", "EU", "AP"].map(String::from).to_vec(), win_paint: 2000, loss_paint: 900, enabled: true, ..Fest::default() };
    let mut teams: [Option<Team>; 3] = Default::default();
    let mut times: [Option<u64>; 5] = [None; 5];
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| format!("line {}: key = value", n + 1))?;
        let (key, value) = (key.trim(), value.trim().to_owned());
        let number = |v: &str| v.parse::<i64>().map_err(|_| format!("line {}: {key} is a number", n + 1));
        match key {
            "id" => f.id = value,
            "title" => f.title = value,
            "description" => f.description = value.replace("\\n", "\n"),
            "regions" => f.regions = value.split(',').map(|r| r.trim().to_ascii_uppercase()).filter(|r| !r.is_empty()).collect(),
            "alpha" | "bravo" | "charlie" => {
                let (name, emoji) = value.split_once('|').unwrap_or((&value, ""));
                let at = TEAMS.iter().position(|t| *t == key).expect("a team");
                teams[at] = Some(Team { name: name.trim().to_owned(), emoji: emoji.trim().to_owned() });
            }
            "open" | "start" | "mid" | "end" | "close" => {
                let at = ["open", "start", "mid", "end", "close"].iter().position(|t| *t == key).expect("a time");
                times[at] = Some(time(&value)?);
            }
            "pack" => f.game_data = value,
            "revision" => f.revision = value,
            "notice_key" => f.keys.notice = value,
            "start_key" => f.keys.start = value,
            "alpha_key" => f.keys.teams[0] = value,
            "bravo_key" => f.keys.teams[1] = value,
            "charlie_key" => f.keys.teams[2] = value,
            "winners_key" => f.keys.winners = value,
            "win_paint" => f.win_paint = number(&value)?,
            "loss_paint" => f.loss_paint = number(&value)?,
            "enabled" => f.enabled = value.eq_ignore_ascii_case("true") || value == "1",
            _ => return Err(format!("line {}: no such key {key}", n + 1)),
        }
    }
    // Alpha, then Bravo, then Charlie: none after one that is missing.
    f.teams = teams.into_iter().map_while(|t| t).collect();
    let names = ["open", "start", "mid", "end", "close"];
    for (i, t) in times.iter().enumerate() {
        f.times[i] = t.ok_or_else(|| format!("{} is missing", names[i]))?;
    }
    Ok(f)
}
/// The game's `FestResult` of what is counted: the votes as the yobisai, the halfway report, and the open battles, the
/// pro battles and Tricolor as the three lists of the final count. Which list the game shows as which is not yet read
/// from its code; this is the order of its results screen.
fn game_outcome(s: &Standings, midterm: Shares) -> toyohr::FestOutcome {
    let list = |c: Category| s.categories.as_ref().and_then(|all| all.get(&c).cloned()).unwrap_or_default();
    let done = s.categories.is_some();
    toyohr::FestOutcome {
        yobisai: Some(if done { list(Category::PlayerCount) } else { midterm.iter().map(|(t, _)| (t.clone(), 0.0)).collect() }),
        midterm: Some(midterm),
        finals: done.then(|| [list(Category::Regular), list(Category::Challenge), list(Category::Tricolor)]),
        points: s.points.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600;
    const T0: u64 = 1_900_000_000;

    fn fest(id: &str, teams: usize) -> Fest {
        let names = ["Hot Chocolate", "Candy Cane", "Gingerbread"];
        Fest {
            id: id.into(),
            title: "Which is best?".into(),
            description: String::new(),
            regions: ["JP", "US", "EU", "AP"].map(String::from).to_vec(),
            teams: names[..teams].iter().map(|n| Team { name: (*n).into(), emoji: String::new() }).collect(),
            game_data: "juea-test".into(),
            revision: "r1".into(),
            times: [T0, T0 + 24 * H, T0 + 48 * H, T0 + 72 * H, T0 + 73 * H],
            keys: Keys { notice: "n".into(), start: "s".into(), teams: ["a".into(), "b".into(), "c".into()], winners: "w".into() },
            win_paint: 2000,
            loss_paint: 900,
            enabled: true,
        }
    }

    fn fests() -> Fests {
        let db = Db::default();
        db.with(|t| t.execute_batch(TABLES).map_err(db::failed)).unwrap();
        Fests::new(db)
    }

    fn played(fest: &str, request: &str, slots: [&[&str]; 3], won: usize, kind: &'static str) -> Played {
        Played {
            fest: fest.into(),
            request: request.into(),
            kind,
            slots: slots.map(|s| s.iter().map(|p| (*p).to_owned()).collect()),
            won: Some(won),
            event: None,
        }
    }

    #[test]
    fn a_festival_goes_through_its_phases() {
        let f = fest("JUEA-1", 3);
        let phases = [T0 - 1, T0, T0 + 24 * H, T0 + 48 * H, T0 + 72 * H, T0 + 73 * H].map(|t| f.phase(t));
        assert_eq!(phases, [Phase::None, Phase::Announced, Phase::FirstHalf, Phase::SecondHalf, Phase::Counting, Phase::Closed]);
        assert!(f.check().is_ok());
        assert!(Fest { times: [T0, T0, T0 + 1, T0 + 2, T0 + 3], ..f.clone() }.check().is_err());
        assert!(Fest { teams: vec![], ..f.clone() }.check().is_err());
        assert!(Fest { regions: vec!["jp".into()], ..f.clone() }.check().is_err());
        assert!(Fest { revision: String::new(), ..f }.check().is_err());
    }

    #[test]
    fn the_game_is_told_of_a_festival_with_its_pack_and_keys_only() {
        let s = fests();
        assert_eq!(s.shown("US", T0).unwrap(), None);
        s.put(&fest("JUEA-1", 3), T0).unwrap();
        s.put(&Fest { game_data: String::new(), revision: String::new(), ..fest("JUEA-2", 3) }, T0).unwrap();
        assert_eq!(s.shown("US", T0 - 1).unwrap(), None, "not before it opens");
        assert_eq!(s.shown("us", T0).unwrap().map(|f| f.id), Some("JUEA-1".into()));
        assert_eq!(s.shown("US", T0 + 73 * H).unwrap(), None, "nor once it closed");
        let mut no_start = fest("JUEA-1", 3);
        no_start.keys.start.clear();
        s.put(&no_start, T0).unwrap();
        assert!(s.shown("US", T0).unwrap().is_some(), "the notice is enough to open");
        assert_eq!(s.shown("US", T0 + 24 * H).unwrap(), None, "but not to start");
        let answer = s.answer(crate::TENANT, toyohr::FEST_SCHEDULE, "u", &lobby::wire::Msg::new().bytes(2, "US").0, T0);
        assert!(answer.is_some_and(|a| a.is_ok()));
        assert!(s.answer(crate::TENANT, toyohr::FEST_SCHEDULE, "u", &[], T0 - 10).is_none(), "the one to come is the schedule's");
    }

    #[test]
    fn the_first_pick_stays() {
        let s = fests();
        let f = fest("JUEA-1", 2);
        s.put(&f, T0).unwrap();
        assert_eq!(s.pick(&f, "u1", "charlie", "US", T0).unwrap_err().0, code::INVALID_ARGUMENT, "two teams");
        assert_eq!(s.pick(&f, "u1", "alpha", "US", T0 - 1).unwrap_err().0, code::FAILED_PRECONDITION);
        assert_eq!(s.pick(&f, "u1", "Alpha", "US", T0).unwrap(), ("alpha".into(), "US".into(), true));
        // A later pick is answered with the first, region too; a region is a short word whatever is sent.
        assert_eq!(s.pick(&f, "u1", "bravo", "EU", T0 + 1).unwrap(), ("alpha".into(), "US".into(), false));
        assert_eq!(s.pick(&f, "u3", "bravo", "a very long/region", T0 + 1).unwrap().1, "averylon");
        assert_eq!(s.entry("JUEA-1", "u1").unwrap(), Some(("alpha".into(), "US".into())));
        assert_eq!(s.pick(&f, "u2", "bravo", "US", T0 + 72 * H).unwrap_err().0, code::FAILED_PRECONDITION, "not once it ended");
    }

    #[test]
    fn a_match_counts_once_for_the_teams_its_players_picked() {
        let s = fests();
        let f = fest("JUEA-1", 3);
        s.put(&f, T0).unwrap();
        for (u, t) in [("a1", "alpha"), ("a2", "alpha"), ("b1", "bravo"), ("b2", "bravo")] {
            s.pick(&f, u, t, "US", T0).unwrap();
        }
        let play = T0 + 25 * H;
        // Players with no pick fill a team (x1 ...) and have no say in what it is.
        let v = played("JUEA-1", "m1", [&["a1", "a2", "x1", "x2"], &["b1", "b2", "x3", "x4"], &[]], 1, "regular");
        assert!(!s.count(&v, T0 + 1).unwrap(), "not before it starts");
        assert!(s.count(&v, play).unwrap());
        assert!(!s.count(&v, play + 1).unwrap(), "once");
        let tri = played("JUEA-1", "m2", [&["a1", "x1"], &["b1", "x2", "x3", "x4"], &["c1", "x5"]], 0, "tricolor");
        assert!(!s.count(&tri, play).unwrap(), "Tricolor is of the second half");
        assert!(s.count(&tri, T0 + 49 * H).unwrap());
        let other = played("JUEA-9", "m3", [&["a1", "x1", "x2", "x3"], &["b1", "x4", "x5", "x6"], &[]], 0, "regular");
        assert!(!s.count(&other, play).unwrap(), "a festival it does not run");
        assert!(!s.count(&played("JUEA-1", "m4", [&["a1", "x1", "x2", "x3"], &[], &[]], 0, "regular"), play).unwrap(), "a side with nobody");
        assert!(!s.count(&played("JUEA-1", "tenants/x", [&["a1", "x1", "x2", "x3"], &["b1", "x4", "x5", "x6"], &[]], 0, "regular"), play).unwrap(), "a name no game reads");
        // Only whole teams of different players: one player alone in both slots, or a short team, counts nothing.
        assert!(!s.count(&played("JUEA-1", "m7", [&["a1"], &["a1"], &[]], 0, "regular"), play).unwrap(), "one player twice");
        assert!(!s.count(&played("JUEA-1", "m7", [&["a1", "x1", "x2", "x3"], &["a1", "x4", "x5", "x6"], &[]], 0, "regular"), play).unwrap(), "one player on two sides");
        assert!(!s.count(&played("JUEA-1", "m7", [&["a1", "x1", "x2"], &["b1", "x4", "x5", "x6"], &[]], 1, "regular"), play).unwrap(), "three against four");
        assert!(!s.count(&played("JUEA-1", "m7", [&["a1", "x1", "x2", "x3"], &["b1", "x4", "x5", "x6"], &[]], 0, "tricolor"), T0 + 49 * H).unwrap(), "a tricolor battle has three teams");
        let winner = |request: &str| -> String {
            s.db.with(|t| t.query_row("SELECT winner FROM fest_matches WHERE request = ?1", [request], |r| r.get(0)).map_err(db::failed)).unwrap()
        };
        assert_eq!(winner("m1"), "bravo");
        // Alpha against alpha shows nothing of the teams; nor does a side whose players are level.
        assert!(s.count(&played("JUEA-1", "m5", [&["a1", "x1", "x2", "x3"], &["a2", "x4", "x5", "x6"], &[]], 0, "regular"), play).unwrap());
        assert_eq!(winner("m5"), "");
        assert!(s.count(&played("JUEA-1", "m6", [&["a1", "b1", "x1", "x2"], &["b2", "x3", "x4", "x5"], &[]], 0, "regular"), play).unwrap());
        assert_eq!(winner("m6"), "");
    }

    #[test]
    fn only_a_festival_battles_session_counts_and_never_a_consoles_text() {
        assert_eq!(kind_of("fest_match_regular_normal_config"), Some("regular"));
        assert_eq!(kind_of("fest_match_challenge_oneshot_config"), Some("challenge"));
        assert_eq!(kind_of("fest_match_tricolor_config"), Some("tricolor"));
        assert_eq!(kind_of("private_match_config"), None);
        assert_eq!(kind_of("regular_match_config"), None);
        assert_eq!(big_win("100x").as_deref(), Some("100x"));
        assert_eq!(big_win(" 333X ").as_deref(), Some("333x"));
        for no in ["", "0", "Normal", "x", "12345x", "tenants/t/users/x", "10x/../y"] {
            assert_eq!(big_win(no), None, "{no}");
        }
        assert!(match_name("20261227T220000_7a3a0e98-e2a4-4e1e-963f-54a3e7664e3c"));
        assert!(!match_name("a/b") && !match_name("") && !match_name(&"m".repeat(97)));
    }

    #[test]
    fn results_are_told_as_the_festival_goes() {
        let s = fests();
        let f = fest("JUEA-1", 3);
        s.put(&f, T0).unwrap();
        for (u, t) in [("a1", "alpha"), ("a2", "alpha"), ("a3", "alpha"), ("b1", "bravo"), ("c1", "charlie")] {
            s.pick(&f, u, t, "US", T0).unwrap();
        }
        let mut n = 0;
        let mut play = |slots: [&[&str]; 3], won: usize, kind: &'static str, at: u64| {
            n += 1;
            s.count(&played("JUEA-1", &format!("m{n}"), slots, won, kind), at).unwrap();
        };
        play([&["b1", "x1", "x2", "x3"], &["a1", "x4", "x5", "x6"], &[]], 0, "regular", T0 + 25 * H);
        play([&["b1", "x1", "x2", "x3"], &["c1", "x4", "x5", "x6"], &[]], 0, "challenge", T0 + 26 * H);
        play([&["a1", "x1"], &["b1", "x2", "x3", "x4"], &["c1", "x5"]], 2, "tricolor", T0 + 50 * H);
        assert_eq!(s.standings(&f, T0 + 47 * H).unwrap().midterm, None, "nothing before halfway");
        let half = s.standings(&f, T0 + 49 * H).unwrap();
        assert_eq!(half.phase, Phase::SecondHalf);
        let mid = half.midterm.unwrap();
        assert_eq!(ranked(&mid)[0], "bravo", "bravo won both battles of the first half");
        assert!(half.categories.is_none());
        // The results come at the end, while the game is still told of the festival; they do not change after it.
        let end = s.standings(&f, T0 + 72 * H).unwrap();
        assert_eq!(end.categories, s.standings(&f, T0 + 73 * H).unwrap().categories);
        let cats = end.categories.unwrap();
        assert_eq!(cats[&Category::PlayerCount], vec![("alpha".into(), 0.6), ("bravo".into(), 0.2), ("charlie".into(), 0.2)]);
        assert_eq!(cats[&Category::Regular][1], ("bravo".into(), 1.0));
        assert_eq!(cats[&Category::Tricolor][2], ("charlie".into(), 1.0));
        assert!(cats[&Category::Yobisai].iter().all(|(_, s)| *s == 0.0));
        assert_eq!(end.winner.as_deref(), Some("bravo"), "{:?}", end.points);
        let keys = s.keys(&f, T0 + 72 * H).unwrap();
        assert_eq!((keys.winners.as_str(), keys.winning_team.as_str()), ("w", "bravo"));
    }

    #[test]
    fn keys_come_part_by_part() {
        let s = fests();
        let f = fest("JUEA-1", 3);
        s.put(&f, T0).unwrap();
        let k = s.keys(&f, T0).unwrap();
        assert_eq!((k.notice.as_str(), k.start.as_str(), k.winners.as_str()), ("n", "", ""));
        let k = s.keys(&f, T0 + 24 * H).unwrap();
        assert_eq!((k.start.as_str(), k.charlie.as_str(), k.winners.as_str()), ("s", "c", ""));
        let body = lobby::wire::Msg::new().bytes(1, format!("{}/fests/JUEA-1/decryptionKey", crate::TENANT)).0;
        let early = s.answer(crate::TENANT, toyohr::FEST_DECRYPTION_KEY, "u", &body, T0 - 1).unwrap();
        assert_eq!(early.unwrap_err().0, code::NOT_FOUND);
        assert!(s.answer(crate::TENANT, toyohr::FEST_DECRYPTION_KEY, "u", &body, T0).unwrap().is_ok());
    }

    #[test]
    fn the_game_asks_of_its_pick_result_and_news() {
        let s = fests();
        let f = fest("JUEA-1", 3);
        s.put(&f, T0).unwrap();
        let entry = |name: String| lobby::wire::Msg::new().bytes(1, name).0;
        let mine = format!("{}/fests/JUEA-1/entries/u1", crate::TENANT);
        let none = s.answer(crate::TENANT, toyohr::GET_FEST_ENTRY, "u1", &entry(mine.clone()), T0).unwrap();
        assert_eq!(none.unwrap_err(), (code::NOT_FOUND, format!("FestEntry:\"{mine}\" Not Found")));
        let pick = lobby::wire::Msg::new().bytes(1, format!("{}/fests/JUEA-1", crate::TENANT)).msg(2, &lobby::wire::Msg::new().bytes(2, "bravo").bytes(3, "US")).0;
        assert!(s.answer(crate::TENANT, toyohr::CREATE_FEST_ENTRY, "u1", &pick, T0).unwrap().is_ok());
        let got = s.answer(crate::TENANT, toyohr::GET_FEST_ENTRY, "u1", &entry(mine), T0).unwrap().unwrap();
        assert_eq!(lobby::wire::str_field(&got, 2).unwrap().as_deref(), Some("bravo"));
        let result = entry(format!("{}/festResults/JUEA-1", crate::TENANT));
        assert_eq!(s.answer(crate::TENANT, toyohr::GET_FEST_RESULT, "u1", &result, T0 + 30 * H).unwrap().unwrap_err().0, code::NOT_FOUND);
        let half = s.answer(crate::TENANT, toyohr::GET_FEST_RESULT, "u1", &result, T0 + 49 * H).unwrap().unwrap();
        assert!(lobby::wire::bytes_field(&half, 3).unwrap().is_some() && lobby::wire::bytes_field(&half, 4).unwrap().is_none());
        // From the end, while the game is told of the festival: the results and the points.
        let end = s.answer(crate::TENANT, toyohr::GET_FEST_RESULT, "u1", &result, T0 + 72 * H).unwrap().unwrap();
        assert!(lobby::wire::bytes_field(&end, 4).unwrap().is_some() && lobby::wire::bytes_field(&end, 5).unwrap().is_some());
        let v = Played { event: big_win("100x"), ..played("JUEA-1", "m1", [&["u1", "x1", "x2", "x3"], &["x", "x4", "x5", "x6"], &[]], 0, "regular") };
        s.count(&v, T0 + 25 * H).unwrap();
        let news = s.news(crate::TENANT, "JUEA-1").unwrap();
        assert_eq!(news.len(), 1);
        assert_eq!((news[0].team.as_str(), news[0].kind.as_str(), news[0].winners.clone()), ("bravo", "100x", ["u1", "x1", "x2", "x3"].map(String::from).to_vec()), "the whole winning side");
    }

    #[test]
    fn a_festival_is_read_from_its_file() {
        assert_eq!(time("2026-12-26T16:00:00Z"), Ok(1_798_300_800));
        assert_eq!(time("2024-02-29T12:34:56Z"), Ok(1_709_210_096));
        assert_eq!(time("1798300800"), Ok(1_798_300_800));
        assert!(time("2026-13-01T00:00:00Z").is_err() && time("yesterday").is_err());
        // Days that do not exist, signs, and milliseconds.
        assert!(time("2027-02-29T00:00:00Z").is_err() && time("2027-02-31T00:00:00Z").is_err());
        assert!(time("2027-01-01T-1:00:00Z").is_err() && time("1798300800000").is_err());
        let text = "# a test\nid = JUEA-00001\ntitle = Which?\ndescription = one\\ntwo\nalpha = Cocoa | 🍫\nbravo = Cane\n\
                    open = 2027-01-01T00:00:00Z\nstart = 2027-01-02T00:00:00Z\nmid = 2027-01-03T00:00:00Z\n\
                    end = 2027-01-04T00:00:00Z\nclose = 2027-01-04T00:10:00Z\nnotice_key = k\nenabled = false\n";
        let f = from_text(text).unwrap();
        assert_eq!((f.id.as_str(), f.description.as_str(), f.teams.len(), f.enabled), ("JUEA-00001", "one\ntwo", 2, false));
        assert_eq!(f.teams[0], Team { name: "Cocoa".into(), emoji: "🍫".into() });
        assert_eq!(f.regions.len(), 4);
        assert!(f.check().is_ok() && !f.in_game(), "no pack: the web alone");
        assert!(from_text("id = x\nsize = 3").unwrap_err().contains("no such key"));
        assert!(from_text("id = x").unwrap_err().contains("open is missing"));
    }

    #[test]
    fn the_winner_is_read_however_the_game_writes_it() {
        assert_eq!(winning_slot(Some(&Value::str("team2"))), Some(1));
        assert_eq!(winning_slot(Some(&Value::str("Charlie"))), Some(2));
        assert_eq!(winning_slot(Some(&Value::List(vec![Value::Int(3), Value::Int(5)]))), Some(1));
        assert_eq!(winning_slot(Some(&Value::List(vec![Value::Int(5), Value::Int(5)]))), None, "level");
        let map = Fields::new().with("team1", Value::Map(Fields::new().with("is_win", Value::Bool(true)))).with("team2", Value::Int(900));
        assert_eq!(winning_slot(Some(&Value::Map(map))), Some(0));
        assert_eq!(winning_slot(Some(&Value::Map(Fields::new().with("winner", Value::str("team1"))))), Some(0));
        assert_eq!(winning_slot(None), None);
    }
}
