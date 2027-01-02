// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
//! The seat: one thread that knows the player's Infinity account, takes a seat on the server they chose, keeps it while
//! the game runs and gives it back at the end. The server is the launcher's choice: `server` in the mod's settings, or
//! where the launcher was told to go. There is none of ours to fall back to.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use infinity::http::{Http, Method, Reply, QUICK};
use infinity::rooms::Event;
use infinity::run::{Infinity, Settings, Sign, Told};
use infinity::social::Heard;
use infinity::token::Got;
use infinity::Log;
use serde_json::{json, Value};

use crate::abi::Host;
use crate::shown::{self, Shown};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The game's App ID on Infinity. It is no secret: it says which game asks.
const APP: &str = "app_inkypaintmp_e2eb8404c46b80478d4e9df2";

/// How often the thread looks around, and how long a game that ends waits for its goodbye.
const TICK: Duration = Duration::from_millis(100);
const GOODBYE: Duration = Duration::from_millis(1500);
/// A seat's identity is renewed this often, sooner when it did not work.
const RENEW: Duration = Duration::from_secs(300);
const RENEW_AGAIN: Duration = Duration::from_secs(60);
/// The first wait after a server that does not answer, and the longest.
const FIRST_WAIT: Duration = Duration::from_secs(5);
const LONGEST_WAIT: Duration = Duration::from_secs(120);
/// An empty friend list may be one that has not come yet: it is believed after this long.
const NO_FRIENDS: Duration = Duration::from_secs(10);
/// How long before its end the launcher stops using a pass it is handed: up to a minute may pass between the pass's
/// making and the mod seeing it (the seat is asked after at least that often), and it may be on its way then.
const PASS_MARGIN: u64 = 90;
/// What Inkypaint's launcher reads to show this server in its overlay, beside the mod's settings.
const HANDOFF: &str = "inkypaintmp-online.json";
/// How often what the server delivers is fetched again, and how soon after a round that failed.
const DELIVERY_EVERY: Duration = Duration::from_secs(600);
const DELIVERY_AGAIN: Duration = Duration::from_secs(60);

/// A server's address as passes name it. None: not one.
pub fn server_address(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/');
    let full = if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
    let host = full.strip_prefix("https://").or_else(|| Some(full.as_str()).filter(|a| infinity::http::is_local(a)))?;
    (!host.is_empty() && !host.ends_with(':') && !text.contains(char::is_whitespace)).then_some(full)
}

/// How long until the seat is asked after again.
fn next_poll(view: &Value) -> Duration {
    Duration::from_millis(view["nextPollMs"].as_u64().unwrap_or(10_000).clamp(1_000, 60_000))
}

/// The seat that is held.
struct Held {
    url: String,
    key: String,
    name: String,
    renew: Instant,
}

/// What only the thread knows.
struct Work<'a> {
    inf: &'a Infinity,
    http: Http,
    /// Chosen in the launcher at the start.
    play: Option<String>,
    server: String,
    held: Option<Held>,
    /// When there is something to do again, and how long the next wait after a failure is.
    next: Instant,
    wait: Duration,
    /// What the player was last told, to say it only once.
    told: String,
    since: Instant,
    /// When what the server delivers was last fetched.
    delivered: Option<Instant>,
    /// The pass last handed to Inkypaint's launcher.
    handed: Option<String>,
}

pub struct Seat {
    host: Host,
    folder: PathBuf,
    shown: Mutex<Shown>,
    ending: Mutex<Ending>,
    moved: Condvar,
    /// What the server delivers is being fetched, the last round failed, and what is known of the files fetched before.
    delivering: Arc<AtomicBool>,
    delivery_failed: Arc<AtomicBool>,
    known: Arc<Mutex<crate::delivery::Known>>,
}

#[derive(Default)]
struct Ending {
    asked: bool,
    done: bool,
}

impl Seat {
    pub fn new(host: Host, folder: PathBuf) -> Seat {
        let (shown, ending, moved) = (Mutex::default(), Mutex::default(), Condvar::new());
        Seat { host, folder, shown, ending, moved, delivering: Arc::default(), delivery_failed: Arc::default(), known: Arc::default() }
    }

    pub fn shown(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ending(&self) -> MutexGuard<'_, Ending> {
        self.ending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The game ends: gives the seat back, but holds the game up no longer than [`GOODBYE`].
    pub fn end(&self) {
        let mut e = self.ending();
        e.asked = true;
        self.moved.notify_all();
        drop(self.moved.wait_timeout_while(e, GOODBYE, |e| !e.done));
    }

    /// Waits a moment. True: the game ends.
    fn rest(&self) -> bool {
        let e = self.ending();
        self.moved.wait_timeout_while(e, TICK, |e| !e.asked).map_or(true, |(e, _)| e.asked)
    }

    pub fn run(&self) {
        let host = self.host;
        let log = Log::new(move |line| host.log(&format!("infinity: {line}")));
        match Infinity::open(Settings::usual(APP, VERSION, &self.folder, log)) {
            Some(inf) => self.play(&inf),
            None => host.notice("InkypaintMP could not start. The log says why."),
        }
        self.ending().done = true;
        self.moved.notify_all();
    }

    fn play(&self, inf: &Infinity) {
        let now = Instant::now();
        let (server, told) = (String::new(), String::new());
        let mut w = Work {
            inf,
            http: Http::default(),
            play: None,
            server,
            held: None,
            next: now,
            wait: FIRST_WAIT,
            told,
            since: now,
            delivered: None,
            handed: None,
        };
        while !self.rest() {
            self.events(&mut w);
            self.look(&mut w);
            if Instant::now() >= w.next {
                let wait = self.step(&mut w);
                w.next = Instant::now() + wait;
            }
        }
        self.leave(&mut w);
    }

    /// Says something to the player, once.
    fn tell(&self, w: &mut Work, text: &str) {
        if w.told != text {
            w.told = text.to_owned();
            self.host.log(text);
            self.host.notice(text);
        }
    }

    fn events(&self, w: &mut Work) {
        while let Some(told) = w.inf.poll() {
            match told {
                Told::Play(to) if to.contains("://") => {
                    w.play = Some(to);
                    w.next = Instant::now();
                }
                Told::Social(Heard::Invite { from, .. }) => {
                    self.host.notice(&format!("{from} invites you to play. Answer in the launcher."));
                }
                Told::Room(Event::Pass { error, text, .. }) if error != infinity::code::OK && !text.is_empty() => {
                    self.host.log(&format!("no pass for this server: {text}"));
                }
                _ => {}
            }
        }
    }

    /// Who plays, and who their friends are.
    fn look(&self, w: &mut Work) {
        let me = w.inf.me();
        let name = if me.sign == Sign::In { me.name } else { String::new() };
        if w.held.as_ref().is_some_and(|h| h.name != name) {
            // Another player on this computer: the seat was the other one's.
            self.leave(w);
        }
        if name.is_empty() || !me.online {
            w.since = Instant::now();
        }
        let list = w.inf.friends();
        let known = !list.is_empty() || w.since.elapsed() >= NO_FRIENDS;
        let mut shown = self.shown();
        shown.friends = known.then(|| shown::friends(&list, &w.server));
        shown.name = name;
    }

    /// The next thing to do for the seat. Returns how long until the one after it.
    fn step(&self, w: &mut Work) -> Duration {
        if w.held.is_some() {
            return self.keep(w);
        }
        let Some(server) = w.play.clone().or_else(|| self.host.setting("server")) else {
            self.tell(w, "InkypaintMP: choose a server in the launcher to play online.");
            return Duration::from_secs(2);
        };
        let Some(server) = server_address(&server) else {
            self.tell(w, &format!("InkypaintMP: {} is not a server's address.", infinity::clean(&server, 60)));
            return Duration::from_secs(2);
        };
        w.server = server;
        match w.inf.me().sign {
            Sign::In => self.take(w),
            Sign::Held => {
                self.tell(w, &format!("InkypaintMP: {}", w.inf.me().message));
                Duration::from_secs(5)
            }
            _ if !w.inf.looked() => TICK,
            _ => {
                self.tell(w, "InkypaintMP: sign in to Infinity in the launcher to play online.");
                Duration::from_secs(1)
            }
        }
    }

    /// A wait after something that did not work, longer each time.
    fn later(&self, w: &mut Work, asked: Option<Duration>) -> Duration {
        let wait = asked.unwrap_or(w.wait).min(LONGEST_WAIT);
        w.wait = (w.wait * 2).min(LONGEST_WAIT);
        wait
    }

    fn silent(&self, w: &mut Work, why: &str) -> Duration {
        self.host.log(&format!("{}: {why}", w.server));
        self.tell(w, "InkypaintMP: the server does not answer.");
        self.later(w, None)
    }

    /// Asks the server for a seat.
    fn take(&self, w: &mut Work) -> Duration {
        let pass = match w.inf.server_pass(&w.server) {
            Got::Pass(pass) => pass,
            Got::Wait => return TICK,
            Got::Failed(code, why) => {
                let why = if why.is_empty() { format!("no pass ({code})") } else { why };
                self.tell(w, &format!("InkypaintMP: {why}"));
                return self.later(w, None);
            }
        };
        let status = match w.http.send(Method::Get, &format!("{}/seat/v1/status", w.server), &[], None, QUICK) {
            Ok(r) if r.ok() => r.body,
            Ok(r) => return self.silent(w, &r.why()),
            Err(e) => return self.silent(w, &e),
        };
        let body = json!({"identityToken": pass, "modVersion": VERSION}).to_string();
        let r = match w.http.send(Method::Post, &format!("{}/seat/v1/sessions", w.server), &[], Some(body.as_bytes()), QUICK) {
            Ok(r) => r,
            Err(e) => return self.silent(w, &e),
        };
        if !r.ok() {
            return self.refused(w, &r);
        }
        let text = |what: &str| r.body[what].as_str().map(str::to_owned);
        let (Some(id), Some(key), Some(name)) = (text("sessionId"), text("sessionKey"), text("name")) else {
            return self.silent(w, "an answer without a seat");
        };
        {
            let mut shown = self.shown();
            shown.lobby = status["lobbyEndpoint"].as_str().and_then(shown::address);
            shown.nat_port = status["natPort"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(0);
            shown.authority = status["lobbyCa"].as_str().and_then(shown::authority).unwrap_or_default();
        }
        w.held = Some(Held { url: format!("{}/seat/v1/sessions/{id}", w.server), key, name, renew: Instant::now() + RENEW });
        w.wait = FIRST_WAIT;
        self.hand_off(w, Some(&pass));
        self.deliver(w, &pass);
        self.seated(w, &r.body)
    }

    /// What the server says of the seat.
    fn seated(&self, w: &mut Work, view: &Value) -> Duration {
        if let (Some(token), Some(until)) = (view["ticket"]["token"].as_str(), view["ticket"]["expiresAt"].as_u64()) {
            let lobby = view["ticket"]["lobby"].as_str().and_then(shown::address);
            let mut shown = self.shown();
            shown.token = token.to_owned();
            shown.until = until;
            if lobby.is_some() {
                shown.lobby = lobby;
            }
            let nowhere = shown.lobby.is_none();
            drop(shown);
            if nowhere {
                self.tell(w, "InkypaintMP: the server did not say where its lobby is.");
            } else {
                w.inf.playing_on(Some(&w.server));
                self.tell(w, "InkypaintMP: online.");
            }
        } else {
            let place = view["position"].as_u64().unwrap_or(0);
            self.tell(w, &format!("InkypaintMP: the server is full. You are number {place} in line."));
        }
        next_poll(view)
    }

    fn refused(&self, w: &mut Work, r: &Reply) -> Duration {
        let said = r.body["error"]["message"].as_str().or_else(|| r.body["message"].as_str());
        let why = said.map_or_else(|| r.why(), |m| infinity::clean(m, 160));
        self.tell(w, &format!("InkypaintMP: {why}"));
        match r.status {
            401 => Duration::from_secs(10),
            403 => Duration::from_secs(60),
            _ => self.later(w, r.retry_after),
        }
    }

    /// Asks after the seat, which keeps it.
    fn keep(&self, w: &mut Work) -> Duration {
        self.renew(w);
        if w.held.is_none() {
            return TICK;
        }
        // The launcher gets each new pass as it comes, before the one it has runs out; a delivery that failed is tried
        // again soon.
        if let Got::Pass(pass) = w.inf.server_pass(&w.server) {
            self.hand_off(w, Some(&pass));
            self.deliver(w, &pass);
        }
        let Some(h) = &w.held else { return TICK };
        let bearer = format!("Bearer {}", h.key);
        let r = match w.http.send(Method::Get, &h.url, &[("Authorization", &bearer)], None, QUICK) {
            Ok(r) => r,
            Err(e) => {
                self.host.log(&format!("the seat: {e}"));
                return self.later(w, Some(FIRST_WAIT));
            }
        };
        if r.ok() {
            w.wait = FIRST_WAIT;
            return self.seated(w, &r.body);
        }
        self.host.log(&format!("the seat: {}", r.why()));
        if matches!(r.status, 401 | 403 | 404 | 410) {
            // It is over, as after the server started again: a new one at once. The old ticket stays until then.
            w.held = None;
            return FIRST_WAIT;
        }
        self.later(w, r.retry_after)
    }

    /// Shows the server that the player is still who they were: it reads their friends with it.
    fn renew(&self, w: &mut Work) {
        let Some(h) = w.held.as_mut().filter(|h| Instant::now() >= h.renew) else { return };
        let (done, pass) = match w.inf.server_pass(&w.server) {
            Got::Wait => return,
            Got::Failed(..) => (false, None),
            Got::Pass(pass) => {
                let (body, bearer) = (json!({"identityToken": pass}).to_string(), format!("Bearer {}", h.key));
                let to = format!("{}/identity", h.url);
                let done = w.http.send(Method::Put, &to, &[("Authorization", &bearer)], Some(body.as_bytes()), QUICK).is_ok_and(|r| r.ok());
                (done, Some(pass))
            }
        };
        h.renew = Instant::now() + if done { RENEW } else { RENEW_AGAIN };
        if let Some(pass) = pass {
            self.hand_off(w, Some(&pass));
            self.deliver(w, &pass);
        }
    }

    /// Fetches what the server delivers into the game's delivery folder ([`crate::delivery`]), on a thread of its own
    /// so that the seat never waits for it, and at most every [`DELIVERY_EVERY`] ([`DELIVERY_AGAIN`] after a round that
    /// failed).
    fn deliver(&self, w: &mut Work, pass: &str) {
        let every = if self.delivery_failed.load(Ordering::Acquire) { DELIVERY_AGAIN } else { DELIVERY_EVERY };
        if w.delivered.is_some_and(|at| at.elapsed() < every) || self.delivering.swap(true, Ordering::AcqRel) {
            return;
        }
        w.delivered = Some(Instant::now());
        let (http, server, pass, folder, host, busy, known) =
            (w.http.clone(), w.server.clone(), pass.to_owned(), self.folder.join("news"), self.host, self.delivering.clone(), self.known.clone());
        let failed = self.delivery_failed.clone();
        let started = std::thread::Builder::new().name("inkypaintmp-delivery".into()).spawn(move || {
            let mut known = known.lock().unwrap_or_else(|e| e.into_inner());
            let got = crate::delivery::fetch(&http, &server, &pass, &folder, &mut known);
            failed.store(got.is_err(), Ordering::Release);
            match got {
                Ok(0) => {}
                Ok(n) => host.log(&format!("delivery cache: {n} new files from {server}")),
                Err(e) => host.log(&format!("delivery cache of {server}: {e}")),
            }
            busy.store(false, Ordering::Release);
        });
        if started.is_err() {
            self.delivering.store(false, Ordering::Release);
        }
    }

    /// Tells Inkypaint's launcher where the player plays and with which pass, so that its overlay shows that server's
    /// matchmaking, friends and festivals (the server's `web` pages): `{data}/mod-settings/inkypaintmp-online.json`.
    /// The pass is good for this server alone, for minutes: the file says until when, as the pass does. It is the
    /// player's own on Linux (mode 0600). On Windows it has the rights of the game's folder: a library on a drive other
    /// users read lets them read it too. `None` takes it away.
    fn hand_off(&self, w: &mut Work, pass: Option<&str>) {
        let Some(data) = self.folder.parent() else { return };
        let file = data.join("mod-settings").join(HANDOFF);
        let Some(pass) = pass else {
            let _ = std::fs::remove_file(&file);
            w.handed = None;
            return;
        };
        if w.handed.as_deref() == Some(pass) {
            return;
        }
        let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs());
        // How long the pass lasts, from now by this computer's clock: the launcher reads it by the same clock.
        let expires = infinity::token::lasts(pass).map_or(now + 60, |l| now + l.as_secs().saturating_sub(PASS_MARGIN));
        let text = json!({"server": w.server, "token": pass, "expires": expires}).to_string();
        match write_private(&file, text.as_bytes()) {
            Ok(()) => w.handed = Some(pass.to_owned()),
            Err(e) => self.host.log(&format!("{}: {e}", file.display())),
        }
    }

    fn leave(&self, w: &mut Work) {
        self.shown().forget_seat();
        self.hand_off(w, None);
        let Some(h) = w.held.take() else { return };
        w.inf.playing_on(None);
        let bearer = format!("Bearer {}", h.key);
        let _ = w.http.send(Method::Delete, &h.url, &[("Authorization", &bearer)], None, GOODBYE);
    }
}

/// Writes a file whole, readable by its owner alone where the system says so: into another one first, then in its place.
fn write_private(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension("part");
    // A new file each time: the mode below is given only to a file that is made.
    let _ = std::fs::remove_file(&part);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut out = o.open(&part)?;
    out.write_all(bytes)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&part, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_private_file_is_written_whole() {
        let dir = std::env::temp_dir().join(format!("inkypaintmp-handoff-{}", std::process::id()));
        let file = dir.join("mod-settings").join(HANDOFF);
        write_private(&file, b"{\"a\":1}").unwrap();
        write_private(&file, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"{\"a\":2}");
        assert!(!file.with_extension("part").exists());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_servers_address_is_https_but_on_this_computer() {
        let at = |t: &str| server_address(t);
        assert_eq!(at(" https://play.example:8460/ ").as_deref(), Some("https://play.example:8460"));
        assert_eq!(at("play.example").as_deref(), Some("https://play.example"));
        assert_eq!(at("http://127.0.0.1:7970").as_deref(), Some("http://127.0.0.1:7970"));
        assert!(["", "http://play.example", "ftp://play.example", "https://", "a b"].iter().all(|t| at(t).is_none()));
    }

    #[test]
    fn the_server_says_when_to_ask_again() {
        assert_eq!(next_poll(&json!({"nextPollMs": 15000})), Duration::from_secs(15));
        assert_eq!(next_poll(&json!({"nextPollMs": 1})), Duration::from_secs(1));
        assert_eq!(next_poll(&Value::Null), Duration::from_secs(10));
    }
}
