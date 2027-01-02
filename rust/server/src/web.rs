// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The server's web pages for Inkypaint's launcher, in the shapes LinkSol Network's server gives them, so that the
//! launcher's overlay shows this server's matchmaking, friends and festivals where it shows LinkSol's:
//!
//! - `GET /matchmaking/data`: who searches and the lobbies anybody can join (a player sees their own party and private
//!   battle too);
//! - `GET /emulator/v1/me`, `/friends`, `/friend-requests`, `POST /emulator/v1/presence`: the player and their Infinity
//!   friends, to read. Friends are made in the Infinity Launcher. A friend who plays here is shown as playing to the
//!   player's friends only, who see where they play at the Identity Provider already;
//! - `GET /emulator/v1/bcat/<title>` and its files: the delivery cache, from the folder `INKYPAINTMP_BCAT`;
//! - `GET /api/v1/inklink/public/fests` and `/fests/<id>`: the festivals and their results, for anybody.
//!
//! Its callers show the server pass the mod holds for this server (`Authorization: Bearer`), checked against the
//! Identity Provider's keys. It runs in the lobby's program, beside the game's rules, and is served on the seat
//! server's own address by the reverse proxy in front of both. What it asks of the database goes through a connection
//! of its own that only reads, off the lobby's threads, and is kept a while: callers never hold up the game's calls.
//! Settings, all from the environment:
//!
//! | | |
//! | --- | --- |
//! | `INKYPAINTMP_WEB_LISTEN` | where to listen, `127.0.0.1:7020`. Without it there are no web pages |
//! | `INKYPAINTMP_IDENTITY_URL` | the Identity Provider's public URL, the issuer of passes |
//! | `INKYPAINTMP_IDENTITY_INTERNAL_URL` | where to reach it, when not there |
//! | `INKYPAINTMP_IDENTITY_ALSO_ISSUER` | its other public URLs, by commas (the seat's `[identity] also_issuer`) |
//! | `INKYPAINTMP_WEB_AUDIENCE` | the seat server's public address (`[announce] endpoint`): what passes are for |
//! | `INKYPAINTMP_WEB_ALSO_ACCEPT` | its other addresses, by commas (the seat's `[identity] also_accept`) |
//! | `INKYPAINTMP_MODERATORS` | the names of the moderators, by commas |
//! | `INKYPAINTMP_BCAT` | the delivery cache's folder: `<title>/<folder>/<file>` |

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use inkypaintmp_rules::fest::{Category, Fest, Fests, Phase, Standings, TEAMS};
use inkypaintmp_rules::Rules;
use lobby::lobbies::State as LobbyState;
use lobby::MatchView;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

/// Splatoon 3, as the launcher names it.
pub const TITLE: &str = "0100c2500fc20000";
/// How long an answer is kept for the next callers: the overlay asks every 3 s, and every one of them at once.
const VIEW_SECS: f64 = 1.0;
/// How long the festivals, a festival's standings and the delivery cache's list are kept.
const FESTS_SECS: f64 = 10.0;
const STANDINGS_SECS: f64 = 30.0;
const BCAT_SECS: f64 = 60.0;
/// The delivery cache's limits, as the launcher's, and the files sent at once.
const MAX_FOLDERS: usize = 64;
const MAX_FILES: usize = 256;
const MAX_FILE: u64 = 16 << 20;
const FILES_AT_ONCE: usize = 4;
/// How long a caller waits for its turn to be sent a file, and how long one sending keeps its turn at most.
const SEND_WAIT: Duration = Duration::from_secs(20);
const SEND_LONGEST: Duration = Duration::from_secs(120);

/// The settings of the web pages.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// Where the pages are served: `INKYPAINTMP_WEB_LISTEN`, as `0.0.0.0:7080`.
    pub listen: String,
    /// The Identity Provider that makes the players' passes, as passes name it, and where this server reaches it, if
    /// elsewhere (`INKYPAINTMP_IDENTITY_URL`, `INKYPAINTMP_IDENTITY_INTERNAL_URL`).
    pub identity_url: String,
    pub identity_internal_url: String,
    /// Other names of that provider a pass may give (`INKYPAINTMP_IDENTITY_ALSO_ISSUER`).
    pub also_issuer: Vec<String>,
    /// The server's address, which a pass must be for, and its other addresses (`INKYPAINTMP_WEB_AUDIENCE`,
    /// `INKYPAINTMP_WEB_ALSO_ACCEPT`).
    pub audience: String,
    pub also_accept: Vec<String>,
    /// The players who may do what moderators do, by name, in lower case (`INKYPAINTMP_MODERATORS`).
    pub moderators: Vec<String>,
    /// The delivery cache's folder (`INKYPAINTMP_BCAT`).
    pub bcat: Option<PathBuf>,
}

impl Settings {
    /// From the environment; `None` without `INKYPAINTMP_WEB_LISTEN`.
    pub fn from_env() -> Result<Option<Self>, String> {
        let var = |k: &str| std::env::var(format!("INKYPAINTMP_{k}")).unwrap_or_default().trim().to_owned();
        let list = |k: &str| var(k).split(',').map(|a| a.trim().trim_end_matches('/').to_owned()).filter(|a| !a.is_empty()).collect();
        let listen = var("WEB_LISTEN");
        if listen.is_empty() {
            return Ok(None);
        }
        let s = Settings {
            listen,
            identity_url: var("IDENTITY_URL").trim_end_matches('/').to_owned(),
            identity_internal_url: var("IDENTITY_INTERNAL_URL").trim_end_matches('/').to_owned(),
            also_issuer: list("IDENTITY_ALSO_ISSUER"),
            audience: var("WEB_AUDIENCE").trim_end_matches('/').to_owned(),
            also_accept: list("WEB_ALSO_ACCEPT"),
            moderators: var("MODERATORS").split(',').map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect(),
            bcat: Some(var("BCAT")).filter(|b| !b.is_empty()).map(PathBuf::from),
        };
        if s.identity_url.is_empty() || s.audience.is_empty() {
            return Err("the web pages need INKYPAINTMP_IDENTITY_URL and INKYPAINTMP_WEB_AUDIENCE (the seat's [announce] endpoint)".into());
        }
        Ok(Some(s))
    }
}

/// Who asks: a player of the Identity Provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Their name, as the pass says it.
    pub name: String,
    /// The pass they came with.
    pub token: String,
}

/// What matchmaking holds, with the festival that runs and the team each of its players picked.
pub struct Seen {
    /// Matchmaking's searches and lobbies.
    pub view: MatchView,
    /// The festival that runs, if one.
    pub fest: Option<Fest>,
    /// The team each player in the view picked for it, by their lobby user id.
    pub teams: HashMap<String, String>,
}

/// A file of the delivery cache that was hashed: its length and time, and its SHA-256.
type Hashed = HashMap<PathBuf, (u64, SystemTime, String)>;

/// What the web pages need.
pub struct Web {
    rules: Arc<Rules>,
    /// The festivals, through the connection that only reads.
    fests: Fests,
    remote: Option<seat::remote::Remote>,
    settings: Settings,
    seen: Mutex<Option<(Instant, Arc<Seen>)>>,
    all_fests: Mutex<Option<(Instant, Arc<Vec<Fest>>)>>,
    standings: Mutex<HashMap<String, (Instant, Standings)>>,
    bcat: Mutex<Option<(Instant, String, Value)>>,
    hashed: Mutex<Hashed>,
    sending: Arc<Semaphore>,
}

fn secs() -> u64 {
    UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs())
}

/// A lobby user's id as the launcher knows players: 16 hexadecimal digits, the account id the game is given too.
pub fn hex_id(uid: &str) -> String {
    format!("{:016x}", lobby::account_id(uid))
}

/// The id of the player called `name`.
pub fn hex_of_name(name: &str) -> String {
    format!("{:016x}", lobby::ticket_account_id(name))
}

/// `2026-12-26T16:00:00Z`.
pub fn iso(secs: u64) -> String {
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3_600, rest % 3_600 / 60, rest % 60)
}

/// A team as the launcher says it: `Alpha`.
fn team_word(team: &str) -> String {
    let mut c = team.chars();
    c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

// ---- the shapes --------------------------------------------------------------------------------------------------------

/// A search as the overlay shows one: its id, who searches, with whom, and since when.
type Search = (String, String, Vec<String>, f64);

/// `/matchmaking/data` of `view` for `caller`, at `now`. `teams`: the fest team of a lobby user, where they picked one.
///
/// A search waits in a lobby that gathers its players, so a battle or job lobby that is gathering is shown as the
/// searches of its mode, one for each member, as LinkSol shows its queues; the others are its sessions.
pub fn matchmaking(view: &MatchView, caller: &str, moderator: bool, now: f64, fest: Option<&Fest>, teams: &HashMap<String, String>) -> Value {
    let me = hex_of_name(caller);
    let mine = |uid: &str| hex_id(uid) == me;
    let mut named: BTreeMap<String, Value> = BTreeMap::new();
    let mut name = |uid: &str| {
        let id = hex_id(uid);
        if let Some(n) = view.names.get(uid) {
            named.entry(id.clone()).or_insert_with(|| json!({ "nickname": n, "username": n }));
        }
        id
    };
    let fest_teams = |users: &mut dyn Iterator<Item = &String>| -> Map<String, Value> {
        users.filter_map(|u| Some((hex_id(u), Value::from(team_word(teams.get(u)?))))).collect()
    };
    let searching = |l: &&lobby::LobbyView| matches!(l.kind, "battle" | "job") && !l.room && l.state == LobbyState::Gathering;
    // One entry a mode: its queue and its gathering lobbies together.
    let mut queues: BTreeMap<String, (usize, Vec<Search>)> = BTreeMap::new();
    for q in &view.queues {
        let (size, list) = queues.entry(q.mode.clone()).or_default();
        *size = (*size).max(q.size);
        list.extend(q.tickets.iter().map(|t| (t.id.clone(), t.user.clone(), t.members.clone(), t.since)));
    }
    for l in view.lobbies.iter().filter(searching) {
        let (size, list) = queues.entry(l.mode.clone()).or_default();
        *size = (*size).max(l.capacity);
        list.extend(l.members.iter().map(|m| (format!("{}/{m}", l.id), m.clone(), Vec::new(), l.created)));
    }
    let mut waiting = 0;
    let modes: Vec<Value> = queues
        .iter()
        .map(|(mode, (size, tickets))| {
            let tickets: Vec<Value> = tickets
                .iter()
                .map(|(id, user, members, since)| {
                    waiting += 1 + members.len();
                    let mut ticket = json!({
                        "userId": name(user),
                        "members": members.iter().map(|m| name(m)).collect::<Vec<_>>(),
                        "waitingForSeconds": (now - since).max(0.0) as u64,
                    });
                    if moderator {
                        ticket["id"] = id.clone().into();
                    }
                    let picked = fest_teams(&mut std::iter::once(user).chain(members));
                    if !picked.is_empty() {
                        ticket["festTeams"] = Value::Object(picked);
                    }
                    ticket
                })
                .collect();
            json!({
                "mode": mode, "size": size, "overridden": false, "countdown": false, "countdownSeconds": 0,
                "paused": false, "waiting": tickets,
            })
        })
        .collect();
    // Those anybody can join; a player's own party and private battle too.
    let sessions: Vec<Value> = view
        .lobbies
        .iter()
        .filter(|l| !searching(l))
        .filter(|l| matches!(l.kind, "battle" | "job") || l.members.iter().any(|m| mine(m)))
        .map(|l| {
            let phase = match l.state {
                LobbyState::Open => "connected",
                LobbyState::InEvent => "ready",
                LobbyState::Intermission => "results",
                LobbyState::Gathering => "forming",
            };
            let mut s = json!({
                "id": l.id, "mode": l.mode, "room": false,
                "players": l.members.iter().map(|m| name(m)).collect::<Vec<_>>(),
                "loading": l.connecting.iter().map(|m| name(m)).collect::<Vec<_>>(),
                "createdAt": iso(l.created as u64), "phase": phase, "forced": false, "maxPlayers": l.capacity,
            });
            if let Some(host) = &l.host {
                s["host"] = name(host).into();
            }
            let picked = fest_teams(&mut l.members.iter());
            if !picked.is_empty() {
                s["teams"] = Value::Object(picked);
            }
            s
        })
        .collect();
    let team_names: Map<String, Value> =
        fest.map(|f| f.teams.iter().zip(TEAMS).map(|(t, id)| (team_word(id), Value::from(t.name.clone()))).collect()).unwrap_or_default();
    json!({
        "waiting": waiting, "versusGraceSeconds": 0, "coopGraceSeconds": 0, "moderator": moderator, "grizzcoBanned": false,
        "botsWaiting": 0, "botsActive": 0, "mine": [me], "modes": modes, "sessions": sessions, "names": named,
        "teamNames": team_names,
    })
}

/// A player as the launcher reads one. `here`: they play on this server now; else they are shown as offline, all this
/// server knows of them.
pub fn player(name: &str, here: bool) -> Value {
    json!({
        "id": hex_of_name(name), "nickname": name, "login": name, "friendCode": "",
        "state": if here { "PLAYING" } else { "OFFLINE" }, "appId": if here { TITLE } else { "" }, "appField": "", "imageUrl": "",
        "isFavorite": false,
    })
}

/// A festival as LinkSol's public list tells one.
pub fn fest_json(f: &Fest, now: u64) -> Value {
    let [open, start, mid, end, close] = f.times.map(iso);
    json!({
        "festId": f.id, "title": f.title, "description": f.description, "discordOnly": !f.in_game(), "enabled": f.enabled,
        "channelId": "", "messageId": "", "createdBy": "", "defaultWinPaint": f.win_paint, "defaultLossPaint": f.loss_paint,
        "phase": f.phase(now).name(), "posted": {},
        "teams": f.teams.iter().zip(TEAMS).map(|(t, id)| json!({ "team": team_word(id), "name": t.name, "emoji": t.emoji, "roleId": "" })).collect::<Vec<_>>(),
        "timetable": { "open": open, "start": start, "mid": mid, "end": end, "close": close },
    })
}

/// `/api/v1/inklink/public/fests`.
pub fn fests_json(all: &[Fest], now: u64) -> Value {
    let in_game: Vec<Value> = all
        .iter()
        .filter(|f| f.in_game())
        .map(|f| json!({ "id": f.id, "regions": f.regions, "start": iso(f.times[1]), "end": iso(f.times[3]) }))
        .collect();
    json!({ "fests": all.iter().map(|f| fest_json(f, now)).collect::<Vec<_>>(), "inGame": in_game })
}

/// The standings as LinkSol's public API tells them: the results from the close only, as LinkSol's (the game has
/// them from the end).
pub fn standings_json(s: &Standings) -> Value {
    let list = |l: &[(String, f64)]| l.iter().map(|(t, r)| json!({ "team": team_word(t), "ratio": r })).collect::<Vec<_>>();
    let mut out = json!({ "phase": s.phase.name() });
    if let Some(m) = &s.midterm {
        out["midterm"] = list(m).into();
    }
    if let (Some(cats), Some(points), Phase::Closed) = (&s.categories, &s.points, s.phase) {
        let categories: Map<String, Value> = Category::ALL.iter().filter_map(|c| Some((c.name().to_owned(), Value::from(list(cats.get(c)?))))).collect();
        out["final"] = json!({
            "categories": categories,
            "points": points.iter().map(|(t, p)| json!({ "team": team_word(t), "points": p })).collect::<Vec<_>>(),
            "winner": s.winner.as_deref().map(team_word).unwrap_or_default(),
        });
    }
    out
}

/// Whether a name may be one of the delivery cache's, as the launcher takes them.
fn cache_name(n: &str) -> bool {
    (1..=31).contains(&n.len()) && n != "." && n != ".." && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// The delivery cache's list of a title's folder, or `None` when it has none. A file is hashed again only when its
/// length or time changed (`hashed`). A folder or file that cannot be read is left out, and said in the log.
pub fn bcat_list(root: &std::path::Path, hashed: &mut Hashed) -> Option<Value> {
    let mut folders: Vec<_> = std::fs::read_dir(root).ok()?.flatten().filter(|e| e.path().is_dir()).collect();
    folders.sort_by_key(|e| e.file_name());
    let mut out = Vec::new();
    for dir in folders.into_iter().take(MAX_FOLDERS) {
        let Some(name) = dir.file_name().to_str().filter(|n| cache_name(n)).map(str::to_owned) else { continue };
        let mut files: Vec<_> = match std::fs::read_dir(dir.path()) {
            Ok(list) => list.flatten().filter(|e| e.path().is_file()).collect(),
            Err(e) => {
                eprintln!("web: delivery cache {}: {e}", dir.path().display());
                continue;
            }
        };
        files.sort_by_key(|e| e.file_name());
        if files.len() > MAX_FILES {
            eprintln!("web: delivery cache {}: only its first {MAX_FILES} files are listed", dir.path().display());
        }
        let files: Vec<Value> = files
            .iter()
            .take(MAX_FILES)
            .filter_map(|f| {
                let n = f.file_name().to_str().filter(|n| cache_name(n))?.to_owned();
                let meta = f.metadata().ok()?;
                let (len, time) = (meta.len(), meta.modified().unwrap_or(UNIX_EPOCH));
                if len > MAX_FILE {
                    eprintln!("web: delivery cache {}: larger than {MAX_FILE} bytes, left out", f.path().display());
                    return None;
                }
                let sha = match hashed.get(&f.path()).filter(|(l, t, _)| *l == len && *t == time) {
                    Some((_, _, sha)) => sha.clone(),
                    None => {
                        let sha = hex(&Sha256::digest(std::fs::read(f.path()).ok()?));
                        hashed.insert(f.path(), (len, time, sha.clone()));
                        sha
                    }
                };
                Some(json!({ "name": n, "sha256": sha }))
            })
            .collect();
        out.push(json!({ "name": name, "files": files }));
    }
    Some(json!({ "directories": out }))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- the server --------------------------------------------------------------------------------------------------------

/// Runs `work` off the lobby's threads: it may wait for the database or the disk.
async fn off<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

impl Web {
    /// The web pages of `rules`' lobby, with `fests` read through a connection of their own.
    pub fn new(rules: Arc<Rules>, fests: Fests, settings: Settings) -> Self {
        let remote = (!settings.identity_url.is_empty()).then(|| {
            seat::remote::Remote::new(&settings.identity_url, &settings.identity_internal_url, &settings.audience)
                .also_accept(&settings.also_accept)
                .also_issuer(&settings.also_issuer)
        });
        Web {
            rules,
            fests,
            remote,
            settings,
            seen: Mutex::default(),
            all_fests: Mutex::default(),
            standings: Mutex::default(),
            bcat: Mutex::default(),
            hashed: Mutex::default(),
            sending: Arc::new(Semaphore::new(FILES_AT_ONCE)),
        }
    }

    /// The caller, by the pass they show.
    async fn caller(&self, headers: &HeaderMap) -> Result<Caller, Response> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let (Some(token), Some(remote)) = (token, &self.remote) else { return Err(error(StatusCode::UNAUTHORIZED, "Start InkypaintMP to sign in.")) };
        match remote.check(token, UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64)).await {
            Ok(p) => Ok(Caller { name: p.name, token: token.to_owned() }),
            Err(e) => Err(error(StatusCode::UNAUTHORIZED, seat::remote::why(e))),
        }
    }

    fn moderator(&self, name: &str) -> bool {
        self.settings.moderators.contains(&name.to_lowercase())
    }

    /// What matchmaking holds and its players' picks, kept a moment for the next callers. It waits for the lobby and
    /// the database: call it off the lobby's threads.
    fn seen(&self) -> Option<Arc<Seen>> {
        if let Some((_, s)) = self.seen.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(at, _)| at.elapsed().as_secs_f64() < VIEW_SECS) {
            return Some(s.clone());
        }
        let view = self.rules.view()?;
        let now = secs();
        let fest = self.fests.running(now).ok().flatten();
        let teams = match &fest {
            Some(f) => {
                let tickets = view.queues.iter().flat_map(|q| q.tickets.iter().flat_map(|t| std::iter::once(&t.user).chain(&t.members)));
                let users: Vec<String> = tickets.chain(view.lobbies.iter().flat_map(|l| &l.members)).cloned().collect();
                self.fests.entries(&f.id, &users).unwrap_or_default()
            }
            None => HashMap::new(),
        };
        let s = Arc::new(Seen { view, fest, teams });
        *self.seen.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), s.clone()));
        Some(s)
    }

    /// The festivals that are on, kept a while. Off the lobby's threads.
    fn all_fests(&self) -> Option<Arc<Vec<Fest>>> {
        if let Some((_, all)) = self.all_fests.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(at, _)| at.elapsed().as_secs_f64() < FESTS_SECS) {
            return Some(all.clone());
        }
        let all = Arc::new(self.fests.all().ok()?.into_iter().filter(|f| f.enabled).collect::<Vec<_>>());
        *self.all_fests.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), all.clone()));
        Some(all)
    }

    /// A festival's standings, kept a while. Off the lobby's threads.
    fn standings(&self, f: &Fest, now: u64) -> Option<Standings> {
        let kept = self.standings.lock().unwrap_or_else(|p| p.into_inner()).get(&f.id).cloned();
        if let Some((_, s)) = kept.filter(|(at, s)| at.elapsed().as_secs_f64() < STANDINGS_SECS && s.phase == f.phase(now)) {
            return Some(s);
        }
        let s = self.fests.standings(f, now).ok()?;
        self.standings.lock().unwrap_or_else(|p| p.into_inner()).insert(f.id.clone(), (Instant::now(), s.clone()));
        Some(s)
    }

    /// The delivery cache's list of `title`, kept a while. Off the lobby's threads: one caller makes it, the others wait.
    fn bcat_list(&self, title: &str) -> Option<Value> {
        let root = self.settings.bcat.as_ref()?.join(title);
        let mut kept = self.bcat.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, _, v)) = kept.as_ref().filter(|(at, t, _)| t == title && at.elapsed().as_secs_f64() < BCAT_SECS) {
            return Some(v.clone());
        }
        let v = bcat_list(&root, &mut self.hashed.lock().unwrap_or_else(|p| p.into_inner()))?;
        *kept = Some((Instant::now(), title.to_owned(), v.clone()));
        Some(v)
    }
}

async fn mm_data(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    let caller = match w.caller(&headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(Some(seen)) = off({
        let w = w.clone();
        move || w.seen()
    })
    .await
    else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "The lobby is starting.");
    };
    let moderator = w.moderator(&caller.name);
    Json(matchmaking(&seen.view, &caller.name, moderator, secs() as f64, seen.fest.as_ref(), &seen.teams)).into_response()
}

async fn mm_action(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    if let Err(r) = w.caller(&headers).await {
        return r;
    }
    error(StatusCode::FORBIDDEN, "This server doesn't take that from the overlay yet.")
}

async fn me(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    match w.caller(&headers).await {
        Ok(c) => Json(player(&c.name, true)).into_response(),
        Err(r) => r,
    }
}

async fn friends(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    let caller = match w.caller(&headers).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    let Some(remote) = &w.remote else { return error(StatusCode::SERVICE_UNAVAILABLE, "No Identity Provider.") };
    let names = match remote.friend_names(&caller.token).await {
        Ok(n) => n,
        Err(e) => return error(StatusCode::BAD_GATEWAY, &format!("Infinity's friends could not be read: {e}")),
    };
    let seen = off({
        let w = w.clone();
        move || w.seen()
    })
    .await
    .flatten();
    let here: Vec<String> = seen.map(|s| s.view.names.values().map(|n| n.to_lowercase()).collect()).unwrap_or_default();
    let list: Vec<Value> = names.iter().map(|n| player(n, here.contains(&n.to_lowercase()))).collect();
    Json(json!({ "friends": list })).into_response()
}

async fn requests(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    match w.caller(&headers).await {
        Ok(_) => Json(json!({ "incoming": [], "outgoing": [] })).into_response(),
        Err(r) => r,
    }
}

async fn request_action(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    match w.caller(&headers).await {
        Ok(_) => error(StatusCode::FORBIDDEN, "Friends are made in the Infinity Launcher."),
        Err(r) => r,
    }
}

async fn presence(State(w): State<Arc<Web>>, headers: HeaderMap) -> Response {
    match w.caller(&headers).await {
        // Infinity knows where the player is: the mod tells it.
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

async fn bcat(State(w): State<Arc<Web>>, headers: HeaderMap, Path(title): Path<String>) -> Response {
    if let Err(r) = w.caller(&headers).await {
        return r;
    }
    let title = title.to_ascii_lowercase();
    if title.len() != 16 || !title.bytes().all(|b| b.is_ascii_hexdigit()) {
        return error(StatusCode::BAD_REQUEST, "A title is 16 hexadecimal digits.");
    }
    let list = off({
        let w = w.clone();
        move || w.bcat_list(&title)
    })
    .await
    .flatten();
    match list {
        Some(v) => Json(v).into_response(),
        None => error(StatusCode::NOT_FOUND, "Nothing is delivered for that title."),
    }
}

async fn bcat_file(State(w): State<Arc<Web>>, headers: HeaderMap, Path((title, dir, file)): Path<(String, String, String)>) -> Response {
    if let Err(r) = w.caller(&headers).await {
        return r;
    }
    let title = title.to_ascii_lowercase();
    let ok = title.len() == 16 && title.bytes().all(|b| b.is_ascii_hexdigit()) && cache_name(&dir) && cache_name(&file);
    let Some(root) = w.settings.bcat.as_ref().filter(|_| ok) else { return error(StatusCode::NOT_FOUND, "No such file.") };
    let path = root.join(title).join(dir).join(file);
    // A few at once, each read whole (up to 16 MiB) and held until it is sent, or two minutes at most. The others wait
    // their turn a while, then are asked to come again.
    let Ok(Ok(sending)) = tokio::time::timeout(SEND_WAIT, w.sending.clone().acquire_owned()).await else {
        return ([(header::RETRY_AFTER, "5")], error(StatusCode::SERVICE_UNAVAILABLE, "Busy: ask again in a moment.")).into_response();
    };
    let sending = Arc::new(Mutex::new(Some(sending)));
    tokio::spawn({
        let sending = sending.clone();
        async move {
            tokio::time::sleep(SEND_LONGEST).await;
            drop(sending.lock().unwrap_or_else(|e| e.into_inner()).take());
        }
    });
    let read = off(move || match std::fs::metadata(&path) {
        Ok(m) if m.is_file() && m.len() <= MAX_FILE => std::fs::read(&path).ok(),
        _ => None,
    });
    match read.await.flatten() {
        Some(bytes) => {
            use futures_util::stream::{self, StreamExt};
            let data = stream::once(async move { Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(bytes)) });
            // Asked for once the data is gone to the connection: the permit goes with it.
            let done = stream::once(async move { drop(sending.lock().unwrap_or_else(|e| e.into_inner()).take()) }).filter_map(|()| async { None });
            ([(header::CONTENT_TYPE, "application/octet-stream")], axum::body::Body::from_stream(data.chain(done))).into_response()
        }
        None => error(StatusCode::NOT_FOUND, "No such file."),
    }
}

async fn public_fests(State(w): State<Arc<Web>>) -> Response {
    let all = off({
        let w = w.clone();
        move || w.all_fests()
    })
    .await
    .flatten();
    match all {
        Some(all) => Json(fests_json(&all, secs())).into_response(),
        None => error(StatusCode::SERVICE_UNAVAILABLE, "Not available now."),
    }
}

async fn public_fest(State(w): State<Arc<Web>>, Path(id): Path<String>) -> Response {
    let now = secs();
    let found = off({
        let w = w.clone();
        move || {
            let f = w.all_fests()?.iter().find(|f| f.id == id)?.clone();
            let standings = w.standings(&f, now).unwrap_or(Standings { phase: f.phase(now), ..Standings::default() });
            Some((f, standings))
        }
    })
    .await
    .flatten();
    match found {
        Some((f, standings)) => Json(json!({ "fest": fest_json(&f, now), "standings": standings_json(&standings) })).into_response(),
        None => error(StatusCode::NOT_FOUND, "No such festival."),
    }
}

/// The web pages' routes.
pub fn router(web: Arc<Web>) -> Router {
    Router::new()
        .route("/matchmaking/data", get(mm_data))
        .route("/matchmaking/*action", post(mm_action))
        .route("/emulator/v1/me", get(me))
        .route("/emulator/v1/friends", get(friends))
        .route("/emulator/v1/friends/:id", axum::routing::delete(request_action))
        .route("/emulator/v1/friend-requests", get(requests).post(request_action))
        .route("/emulator/v1/friend-requests/:id/:what", post(request_action))
        .route("/emulator/v1/presence", post(presence))
        .route("/emulator/v1/bcat/:title", get(bcat))
        .route("/emulator/v1/bcat/:title/:dir/:file", get(bcat_file))
        .route("/api/v1/inklink/public/fests", get(public_fests))
        .route("/api/v1/inklink/public/fests/:id", get(public_fest))
        .with_state(web)
}

/// Serves the web pages until the program ends.
pub async fn serve(rules: Arc<Rules>, settings: Settings) -> Result<(), String> {
    let addr: SocketAddr = settings.listen.parse().map_err(|e| format!("INKYPAINTMP_WEB_LISTEN {}: {e}", settings.listen))?;
    // The database may be busy a moment (`server fest` writing): asked again until it answers.
    let fests = loop {
        let rules = rules.clone();
        match off(move || rules.fests.db.reader()).await {
            Some(Ok(db)) => break db,
            Some(Err((_, why))) => eprintln!("web: the database: {why} (asked again in 5 s)"),
            None => eprintln!("web: the database (asked again in 5 s)"),
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    };
    let web = Arc::new(Web::new(rules, Fests::new(fests), settings));
    if let Some(remote) = &web.remote {
        if let Err(e) = remote.refresh(UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis() as u64)).await {
            eprintln!("web: identity keys: {e} (asked again with the first pass)");
        }
    }
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| format!("web: {addr}: {e}"))?;
    println!("web: the launcher's pages on http://{addr}");
    axum::serve(listener, router(web)).await.map_err(|e| format!("web: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkypaintmp_rules::fest::{Keys, Team};
    use lobby::{LobbyView, QueueView, TicketView};

    /// A player's lobby user id, as the seat gives it and the game keeps it (31 characters).
    fn uid(name: &str) -> String {
        lobby::users::ticket_user_id(name)[..31].to_owned()
    }

    fn lobby_of(id: &str, kind: &'static str, state: LobbyState, members: &[&str]) -> LobbyView {
        LobbyView {
            id: id.into(),
            mode: "regular_match_config".into(),
            kind,
            room: false,
            state,
            capacity: 8,
            members: members.iter().map(|m| (*m).to_owned()).collect(),
            connecting: vec![],
            teams: BTreeMap::new(),
            host: Some(members[0].to_owned()),
            created: 1_800_000_000.0,
            started_at: None,
            ended_at: None,
        }
    }

    fn view() -> MatchView {
        let (ana, bia, cid) = (uid("Ana"), uid("Bia"), uid("Cid"));
        MatchView {
            queues: vec![QueueView {
                mode: "fest_match_regular_normal_config".into(),
                size: 8,
                tickets: vec![TicketView { id: "t1".into(), user: ana.clone(), members: vec![bia.clone()], since: 1_800_000_000.0 }],
            }],
            lobbies: vec![
                lobby_of("l1", "battle", LobbyState::InEvent, &[&cid]),
                lobby_of("l2", "private-battle", LobbyState::InEvent, &[&bia]),
                lobby_of("l3", "party", LobbyState::InEvent, &[&ana]),
            ],
            names: [(&ana, "Ana"), (&bia, "Bia"), (&cid, "Cid")].map(|(u, n)| (u.clone(), n.to_owned())).into_iter().collect(),
        }
    }

    #[test]
    fn times_are_written_as_the_launcher_reads_them() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(iso(1_709_210_096), "2024-02-29T12:34:56Z");
    }

    #[test]
    fn a_player_is_one_id_everywhere() {
        // A lobby user's id, whole or as the game keeps it, is that of the name the seat ticket named.
        assert_eq!(hex_id(&lobby::users::ticket_user_id("Ana")), hex_of_name("Ana"));
        assert_eq!(hex_id(&uid("Ana")), hex_of_name("Ana"));
        assert_eq!(hex_of_name("Ana").len(), 16);
        assert_eq!(player("Ana", true)["id"], hex_of_name("Ana"));
        assert_eq!(player("Ana", false)["state"], "OFFLINE");
    }

    #[test]
    fn the_view_shows_what_anybody_can_join_and_the_callers_own() {
        let (ana, cid) = (uid("Ana"), uid("Cid"));
        let teams: HashMap<String, String> = [(ana.clone(), "alpha".to_owned())].into_iter().collect();
        let fest = Fest { teams: vec![Team { name: "Cocoa".into(), emoji: String::new() }, Team { name: "Cane".into(), emoji: String::new() }], ..Fest::default() };
        let v = view();
        let out = matchmaking(&v, "Ana", false, 1_800_000_010.0, Some(&fest), &teams);
        assert_eq!(out["waiting"], 2);
        let ticket = &out["modes"][0]["waiting"][0];
        assert_eq!(ticket["userId"], hex_id(&ana));
        assert_eq!(ticket["waitingForSeconds"], 10);
        assert!(ticket.get("id").is_none(), "only moderators get ticket ids");
        assert_eq!(ticket["festTeams"][hex_id(&ana)], "Alpha");
        let ids: Vec<&str> = out["sessions"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        // A battle anybody can join, and Ana's own party; not Bia's private battle.
        assert_eq!(ids, ["l1", "l3"]);
        assert_eq!(out["mine"][0], hex_id(&ana));
        assert_eq!(out["teamNames"]["Bravo"], "Cane");
        assert_eq!(out["names"][hex_id(&cid)]["nickname"], "Cid");
        let moderated = matchmaking(&v, "Cid", true, 1_800_000_010.0, None, &HashMap::new());
        assert_eq!(moderated["modes"][0]["waiting"][0]["id"], "t1");
    }

    /// What a real lobby holds while players search: a lobby that gathers them, with no search left in the queue.
    #[test]
    fn players_in_a_gathering_lobby_are_shown_searching() {
        let (ana, bia) = (uid("Ana"), uid("Bia"));
        let v = MatchView {
            queues: vec![],
            lobbies: vec![lobby_of("g1", "battle", LobbyState::Gathering, &[&ana, &bia])],
            names: BTreeMap::new(),
        };
        let out = matchmaking(&v, "Ana", false, 1_800_000_030.0, None, &HashMap::new());
        assert_eq!(out["waiting"], 2);
        assert_eq!(out["modes"][0]["mode"], "regular_match_config");
        assert_eq!(out["modes"][0]["waiting"].as_array().unwrap().len(), 2);
        assert_eq!(out["modes"][0]["waiting"][1]["waitingForSeconds"], 30);
        assert!(out["sessions"].as_array().unwrap().is_empty(), "a search is no session");
    }

    #[test]
    fn festivals_and_results_are_told_in_linksols_shapes() {
        let f = Fest {
            id: "JUEA-1".into(),
            title: "T".into(),
            regions: vec!["JP".into()],
            teams: vec![Team { name: "A".into(), emoji: "🍫".into() }, Team { name: "B".into(), emoji: String::new() }],
            game_data: "p".into(),
            revision: "r".into(),
            times: [100, 200, 300, 400, 500],
            keys: Keys::default(),
            enabled: true,
            ..Fest::default()
        };
        let list = fests_json(&[f.clone(), Fest { id: "JUEA-2".into(), game_data: String::new(), ..f.clone() }], 250);
        assert_eq!(list["fests"][0]["phase"], "first_half");
        assert_eq!(list["fests"][0]["teams"][0]["team"], "Alpha");
        assert_eq!(list["fests"][1]["discordOnly"], true);
        assert_eq!(list["inGame"].as_array().unwrap().len(), 1);
        assert_eq!(list["inGame"][0]["start"], iso(200));
        let mut cats = BTreeMap::new();
        for c in Category::ALL {
            cats.insert(c, vec![("bravo".to_owned(), 0.6), ("alpha".to_owned(), 0.4)]);
        }
        let s = Standings {
            phase: Phase::Closed,
            midterm: Some(vec![("alpha".into(), 0.5), ("bravo".into(), 0.5)]),
            categories: Some(cats),
            points: Some(vec![("bravo".into(), 300), ("alpha".into(), 100)]),
            winner: Some("bravo".into()),
        };
        let out = standings_json(&s);
        assert_eq!(out["final"]["winner"], "Bravo");
        assert_eq!(out["final"]["categories"]["PlayerCount"][0]["team"], "Bravo");
        assert_eq!(out["midterm"][1]["ratio"], 0.5);
        assert!(standings_json(&Standings::default()).get("final").is_none());
        // While it is counted, the game has the results; the web, as LinkSol's, from the close.
        assert!(standings_json(&Standings { phase: Phase::Counting, ..s }).get("final").is_none());
    }

    #[test]
    fn the_delivery_cache_lists_what_the_launcher_takes() {
        let root = std::env::temp_dir().join(format!("inkypaintmp-bcat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("us-default")).unwrap();
        std::fs::create_dir_all(root.join("bad name")).unwrap();
        std::fs::write(root.join("us-default").join("none.txt"), b"x").unwrap();
        let mut hashed = Hashed::new();
        let list = bcat_list(&root, &mut hashed).unwrap();
        assert_eq!(hashed.len(), 1, "hashed once, and kept");
        assert_eq!(bcat_list(&root, &mut hashed).unwrap(), list);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(list["directories"].as_array().unwrap().len(), 1);
        assert_eq!(list["directories"][0]["files"][0]["sha256"], hex(&Sha256::digest(b"x")));
        assert!(bcat_list(std::path::Path::new("no such folder here"), &mut hashed).is_none());
    }
}
