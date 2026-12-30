// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The plaza's posts: which ones a player sees, their likes, the players' reports, and the commands of whoever runs the
//! server ([`command`]).
//!
//! A post is a document ([`crate::documents`]) that the game then asks to show. Everybody sees it, and it carries the
//! account's name, whatever the game wrote. A player has the last [`MAX_EACH`], the server the last [`MAX_POSTS`].

use std::path::Path;

use lobby::ugc;
use lobby::value::Value;
use lobby::wire::{self, Msg};
use lobby::{code, toyohr, Asked};
use rusqlite::{params, OptionalExtension, Transaction};
use tracing::info;

use crate::db::{failed, invalid, Db, Refused};
use crate::documents::{self, post, COLUMNS};
use crate::TENANT;

const REGISTER: &str = "/nn.npln.toyohr.v1.Canola/RegisterDocument";
const LIKE: &str = "/nn.npln.toyohr.v1.Canola/IkasuDocument";
const REPORTS: [&str; 3] = [
    "/nn.npln.ugcstore.v1.Screening/CreateReport",
    "/nn.npln.ugcstore.v1.Screening/CreateDocumentReport",
    "/nn.npln.toyohr.v1.UserScreening/CreateReport",
];
/// Where to send what goes with a report. It is not kept.
pub const REPORT_UPLOAD: &str = "/nn.npln.ugcstore.v1.Screening/IssueUploadUri";

/// A post's own count of its likes.
pub const LIKES: &str = "IkasuNum";
/// The type of a post without a picture.
const DECK: &str = "Deck";

const MAX_EACH: i64 = 20;
const MAX_POSTS: i64 = 2_000;
/// How many the game is given at once.
const SHOWN: usize = 32;

/// The last reports are kept, and so many of one player's in a day.
const MAX_REPORTS: i64 = 5_000;
const REPORTS_A_DAY: i64 = 20;
const DAY_MS: u64 = 24 * 3_600 * 1000;

const PERMISSION_DENIED: u32 = 7;

/// A post that `?1` may see: shown to all, or their own.
const VISIBLE: &str = "(d.owner = ?1 OR (p.hidden = 0 AND p.registered IS NOT NULL AND d.owner NOT IN (SELECT user FROM blocked)))";

pub fn may_see(db: &Transaction, path: &str, user: &str) -> Result<bool, Refused> {
    let sql = format!("SELECT 1 FROM posts p JOIN documents d ON d.path = p.path WHERE p.path = ?2 AND {VISIBLE}");
    Ok(db.query_row(&sql, [user, path], |_| Ok(())).optional().map_err(failed)?.is_some())
}

/// What a player writes as a post, with their account's `name` on it. Refused for one who may not post.
pub fn signed(db: &Transaction, user: &str, name: Option<&str>, fields: Vec<u8>) -> Result<Vec<u8>, Refused> {
    if db.query_row("SELECT 1 FROM blocked WHERE user = ?1", [user], |_| Ok(())).optional().map_err(failed)?.is_some() {
        return Err((PERMISSION_DENIED, "this player may not post".into()));
    }
    match name {
        Some(name) if ugc::get(&fields, "Player").map_err(invalid)?.is_some() => {
            ugc::set(&fields, "Player.UserName", Some(&Value::str(name).encode().0)).map_err(invalid)
        }
        _ => Ok(fields),
    }
}

/// The server's own row of a post, after a write of its document.
pub fn keep(db: &Transaction, path: &str, fields: &[u8]) -> Result<(), Refused> {
    let kind = ugc::text(fields, "Picture.PostType").unwrap_or_else(|| DECK.into());
    let hidden = ["Picture.IsHidden", "Deck.IsHidden"].iter().any(|p| matches!(ugc::get(fields, p), Ok(Some(v)) if Value::decode(v) == Ok(Value::Bool(true))));
    db.execute(
        "INSERT INTO posts VALUES (?1, ?2, ?3, NULL) ON CONFLICT (path) DO UPDATE SET type = excluded.type, hidden = excluded.hidden",
        params![path, kind, hidden],
    )
    .map_err(failed)?;
    Ok(())
}

/// The oldest posts go when there are too many, of this player's or of all.
pub fn make_room(db: &Transaction, user: &str) -> Result<(), Refused> {
    let old = "SELECT p.path FROM posts p JOIN documents d ON d.path = p.path";
    let last = "ORDER BY d.created DESC, d.rowid DESC LIMIT -1 OFFSET";
    db.execute(&format!("DELETE FROM documents WHERE path IN ({old} WHERE d.owner = ?1 {last} ?2)"), params![user, MAX_EACH]).map_err(failed)?;
    db.execute(&format!("DELETE FROM documents WHERE path IN ({old} {last} ?1)"), [MAX_POSTS]).map_err(failed)?;
    Ok(())
}

/// The answer to a call about posts, if this is one. `now` in milliseconds.
pub fn answer(db: &Db, asked: &Asked, now: u64) -> Option<Result<Vec<u8>, Refused>> {
    Some(match asked.path {
        toyohr::CANOLA_DOCUMENTS => select(db, asked),
        REGISTER => register(db, asked, now),
        LIKE => like(db, asked, now),
        p if REPORTS.contains(&p) => report(db, asked, now),
        _ => return None,
    })
}

/// `SelectDocumentsRequest {1 tenant, 2 type, 3 params}`: friends' posts first, then the newest.
fn select(db: &Db, asked: &Asked) -> Result<Vec<u8>, Refused> {
    let kind = wire::str_field(asked.body, 2).map_err(invalid)?.unwrap_or_default();
    // "Normal" is the plaza of every day: all but a festival's.
    let of = if kind == "Normal" { "p.type NOT LIKE 'Fest%' AND ?2 = ?2" } else { "p.type = ?2" };
    let sql = |what: &str, more: &str| {
        format!("SELECT {what} FROM posts p JOIN documents d ON d.path = p.path WHERE p.registered IS NOT NULL AND {of} AND {VISIBLE} {more}")
    };
    let documents = db.with(|t| {
        let mut s = t.prepare_cached(&sql("p.path, d.owner", "ORDER BY p.registered DESC, d.rowid DESC")).map_err(failed)?;
        let all = s.query_map([asked.user, &kind], |r| Ok((r.get(0)?, r.get(1)?))).map_err(failed)?;
        let mut all: Vec<(String, String)> = all.collect::<Result<_, _>>().map_err(failed)?;
        all.sort_by_key(|(_, owner)| !asked.is_friend(owner)); // keeps the order otherwise
        let mut one = t.prepare_cached(&format!("SELECT {COLUMNS} FROM documents d WHERE d.path = ?1")).map_err(failed)?;
        all.iter().take(SHOWN).map(|(path, _)| one.query_row([path], documents::from_row).map_err(failed)).collect::<Result<Vec<_>, _>>()
    })?;
    Ok(documents.iter().fold(Msg::new(), |m, (_, d)| m.msg(1, &d.encode())).0)
}

/// `{1 name, …}`: the post a call is about.
fn named(asked: &Asked) -> Result<String, Refused> {
    let name = wire::str_field(asked.body, 1).map_err(invalid)?.unwrap_or_default();
    post(&name).ok_or_else(no_post)
}

fn no_post() -> Refused {
    (code::NOT_FOUND, "no such post".into())
}

/// The game wrote a post and asks to show it.
fn register(db: &Db, asked: &Asked, now: u64) -> Result<Vec<u8>, Refused> {
    let path = named(asked)?;
    let sql = "UPDATE posts SET registered = coalesce(registered, ?1) WHERE path = ?2 AND path IN (SELECT path FROM documents WHERE owner = ?3)";
    if db.with(|t| t.execute(sql, params![now as i64, path, asked.user]).map_err(failed))? == 0 {
        return Err(no_post());
    }
    info!(user = asked.user, path, "a post in the plaza");
    Ok(Vec::new())
}

/// One like of a player for a post, and none for one's own.
fn like(db: &Db, asked: &Asked, now: u64) -> Result<Vec<u8>, Refused> {
    let path = named(asked)?;
    db.with(|t| {
        if !may_see(t, &path, asked.user)? {
            return Err(no_post());
        }
        let sql = "INSERT OR IGNORE INTO likes SELECT path, ?1, ?2 FROM documents WHERE path = ?3 AND owner <> ?1";
        t.execute(sql, params![asked.user, now as i64, path]).map_err(failed)
    })?;
    Ok(Vec::new())
}

/// `CreateReportRequest {1 parent, 2 Report {1 name, 2 category, 3 reason, 6 target}}` → `Report`.
fn report(db: &Db, asked: &Asked, now: u64) -> Result<Vec<u8>, Refused> {
    let report = wire::bytes_field(asked.body, 2).map_err(invalid)?.unwrap_or_default();
    let text = |n| Ok::<String, Refused>(wire::str_field(report, n).map_err(invalid)?.unwrap_or_default().chars().take(500).collect());
    let (category, reason, target) = (text(2)?, text(3)?, text(6)?);
    let id = db.with(|t| {
        let since = now.saturating_sub(DAY_MS) as i64;
        let count = t.query_row("SELECT count(*) FROM reports WHERE user = ?1 AND at > ?2", params![asked.user, since], |r| r.get::<_, i64>(0));
        if count.map_err(failed)? >= REPORTS_A_DAY {
            return Err((8, "enough reports for a day".into()));
        }
        let sql = "INSERT INTO reports (user, target, category, reason, at) VALUES (?1, ?2, ?3, ?4, ?5)";
        t.execute(sql, params![asked.user, target, category, reason, now as i64]).map_err(failed)?;
        let id = t.last_insert_rowid();
        t.execute("DELETE FROM reports WHERE id <= ?1", [id - MAX_REPORTS]).map_err(failed)?;
        Ok(id)
    })?;
    info!(user = asked.user, id, category, "a report");
    // As it came, with its name: the last of a field counts.
    let kept = if report.len() <= 16 << 10 { report } else { &[] };
    Ok(Msg::new().raw(kept).bytes(1, format!("{TENANT}/reports/{id}")).0)
}

// ---- for whoever runs the server --------------------------------------------------------------

pub const USAGE: &str = "server plaza list                   the posts, the newest first
server plaza picture <post> <file>  write a post's picture into a file
server plaza remove <post>          remove a post
server plaza block <player>         nobody sees the player's posts, and they can write no more
server plaza unblock <player>
server plaza blocked                who is blocked
server plaza reports                what players reported, the newest first
server plaza backup <file>          a copy of the whole database, also while the server runs

<post> is the beginning of its id, <player> a name or the beginning of an id.
The database is in the folder INKYPAINTMP_SAVES names (\"saves\" where the command runs).";

/// `YYYY-MM-DD hh:mm` in UTC, by SQLite.
const AT: &str = "strftime('%Y-%m-%d %H:%M', {} / 1000, 'unixepoch')";

fn at(column: &str) -> String {
    AT.replace("{}", column)
}

/// Text of a player's, on one line and without anything a terminal would obey.
fn plain(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn lines(t: &Transaction, sql: &str, none: &str) -> Result<String, Refused> {
    let mut s = t.prepare(sql).map_err(failed)?;
    let rows = s.query_map([], |r| r.get::<_, String>(0)).map_err(failed)?.collect::<Result<Vec<_>, _>>().map_err(failed)?;
    Ok(if rows.is_empty() { none.into() } else { rows.iter().map(|r| plain(r)).collect::<Vec<_>>().join("\n") })
}

/// The only one of `found`, or why not.
fn only(found: rusqlite::Result<Vec<String>>, what: &str, asked: &str) -> Result<String, Refused> {
    let mut found = found.map_err(failed)?;
    match (found.pop(), found.is_empty()) {
        (Some(one), true) => Ok(one),
        (None, _) => Err((5, format!("no {what} \"{asked}\""))),
        _ => Err((3, format!("more than one {what} \"{asked}\": give more of the id"))),
    }
}

fn find_post(t: &Transaction, id: &str) -> Result<String, Refused> {
    let id = id.to_ascii_lowercase();
    let mut s = t.prepare("SELECT path FROM posts").map_err(failed)?;
    let all = s.query_map([], |r| r.get::<_, String>(0)).map_err(failed)?;
    let is = |p: &String| !id.is_empty() && p.rsplit('/').next().is_some_and(|i| i.to_ascii_lowercase().starts_with(&id));
    only(all.filter(|p| p.as_ref().map_or(true, is)).collect(), "post", &id)
}

fn find_player(t: &Transaction, who: &str) -> Result<String, Refused> {
    let sql = "SELECT user FROM players WHERE name = ?1 COLLATE NOCASE OR (length(?1) >= 8 AND substr(user, 1, length(?1)) = ?1)";
    let mut s = t.prepare(sql).map_err(failed)?;
    let found = s.query_map([who], |r| r.get::<_, String>(0)).map_err(failed)?;
    only(found.collect(), "player", who)
}

/// One of [`USAGE`]'s commands. The server may be running: it sees the change at once.
pub fn command(db: &Db, args: &[&str], now: u64) -> Result<String, String> {
    let id = |p: &str| format!("substr({p}, length(rtrim({p}, replace({p}, '/', ''))) + 1, 8)");
    let name = |u: &str| format!("coalesce((SELECT name FROM players WHERE user = {u}), {u})");
    let done = db.with(|t| match args {
        ["list"] => lines(
            t,
            &format!(
                "SELECT {} || '  ' || {} || '  ' || {} || '  ' || p.type || '  likes ' || (SELECT count(*) FROM likes l WHERE l.path = p.path)
                 || CASE WHEN EXISTS (SELECT 1 FROM attachments a WHERE a.path = p.path) THEN '' ELSE '  no picture' END
                 || CASE WHEN p.registered IS NULL THEN '  not shown yet' ELSE '' END || CASE WHEN p.hidden THEN '  hidden by the player' ELSE '' END
                 || CASE WHEN d.owner IN (SELECT user FROM blocked) THEN '  blocked' ELSE '' END
                 || CASE WHEN EXISTS (SELECT 1 FROM reports r WHERE r.target LIKE '%' || p.path) THEN '  REPORTED' ELSE '' END
                 FROM posts p JOIN documents d ON d.path = p.path ORDER BY d.created DESC",
                id("p.path"), at("d.created"), name("d.owner")
            ),
            "no posts",
        ),
        ["picture", which, file] => {
            let path = find_post(t, which)?;
            let found = t.query_row("SELECT mime, body FROM attachments WHERE path = ?1", [path], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)));
            let (mime, body) = found.optional().map_err(failed)?.ok_or_else(|| (5, "the post has no picture".to_owned()))?;
            if Path::new(file).exists() {
                return Err((6, format!("{file} is there already")));
            }
            std::fs::write(file, &body).map_err(|e| (14, format!("{file}: {e}")))?;
            Ok(format!("{file}: {} bytes, {}", body.len(), plain(&mime)))
        }
        ["remove", which] => {
            let path = find_post(t, which)?;
            t.execute("DELETE FROM documents WHERE path = ?1", [&path]).map_err(failed)?;
            Ok(format!("removed {}", path.rsplit('/').next().unwrap_or_default()))
        }
        ["block", who] => {
            let user = find_player(t, who)?;
            t.execute("INSERT OR IGNORE INTO blocked VALUES (?1, ?2)", params![user, now as i64]).map_err(failed)?;
            Ok(format!("blocked {user}"))
        }
        ["unblock", who] => {
            let user = find_player(t, who)?;
            t.execute("DELETE FROM blocked WHERE user = ?1", [&user]).map_err(failed)?;
            Ok(format!("unblocked {user}"))
        }
        ["blocked"] => lines(t, &format!("SELECT {} || '  ' || {} || '  ' || b.user FROM blocked b ORDER BY b.at DESC", at("b.at"), name("b.user")), "nobody"),
        ["reports"] => lines(
            t,
            &format!(
                "SELECT {} || '  by ' || {} || '  ' || r.category || '  ' || r.target || '  ' || r.reason FROM reports r ORDER BY r.id DESC",
                at("r.at"), name("r.user")
            ),
            "no reports",
        ),
        _ => Err((3, USAGE.into())),
    });
    done.map_err(|(_, why)| why)
}

/// `server plaza` with `args`, on the server's database, which has to be there.
pub fn run(args: &[&str], now: u64) -> Result<String, String> {
    let db = Db::default();
    let file = db.file().ok_or("no database")?;
    if args.is_empty() {
        return Err(USAGE.into());
    }
    if !file.exists() {
        return Err(format!("no database at {}: run this where the server runs, or set INKYPAINTMP_SAVES", file.display()));
    }
    if let ["backup", to] = args {
        if Path::new(to).exists() {
            return Err(format!("{to} is there already"));
        }
        let copy = rusqlite::Connection::open(&file).and_then(|c| c.execute("VACUUM INTO ?1", [to]));
        return copy.map(|_| format!("{to}: a copy of {}", file.display())).map_err(|e| e.to_string());
    }
    command(&db, args, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{OTHER, USER};
    use crate::documents::Documents;
    use lobby::value::Fields;
    use std::collections::HashSet;

    const NOW: u64 = 1_800_000_000_000;
    const THIRD: &str = "00000000-1111-2222-3333-4444444";

    fn name(n: u32) -> String {
        format!("tenants/current/documents/services/toyohr/interfaces/canola/picturePosts/{n:08x}-1111-4222-8333-444444444444")
    }

    fn commit(d: &Documents, user: &str, n: u32, kind: &str, hidden: bool, now: u64) -> Result<Vec<Vec<u8>>, Refused> {
        let picture = Fields::new().with("PostType", Value::str(kind)).with("IsHidden", Value::Bool(hidden));
        let player = Fields::new().with("UserName", Value::str("Somebody else")).with("CallSign", Value::Int(3));
        let fields = Fields::new().with("UID", Value::str(user)).with("Player", Value::Map(player)).with("Picture", Value::Map(picture));
        let doc = Msg::new().bytes(1, name(n)).msg(2, &fields.encode());
        let body = Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &doc))).0;
        d.answer(&Asked { path: ugc::COMMIT, user, name: Some("Ana_1"), body: &body, friends: None, port: 8905 }, now).unwrap()
    }

    fn ask(d: &Documents, user: &str, path: &str, body: &Msg) -> Result<Vec<u8>, Refused> {
        answer(&d.db, &Asked { path, user, name: None, body: &body.0, friends: None, port: 8905 }, NOW).unwrap()
    }

    fn put(d: &Documents, user: &str, n: u32, now: u64) {
        commit(d, user, n, "Normal", false, now).unwrap();
        answer(&d.db, &Asked { path: REGISTER, user, name: None, body: &Msg::new().bytes(1, name(n)).0, friends: None, port: 8905 }, now).unwrap().unwrap();
    }

    /// The numbers of the posts a player is shown, with their fields.
    fn shown(d: &Documents, user: &str, kind: &str, friend: Option<&str>) -> Vec<(u32, Fields)> {
        let friends: HashSet<String> = friend.into_iter().map(str::to_owned).collect();
        let body = Msg::new().bytes(1, "tenants/current").bytes(2, kind).0;
        let got = answer(&d.db, &Asked { path: toyohr::CANOLA_DOCUMENTS, user, name: None, body: &body, friends: Some(&friends), port: 8905 }, NOW).unwrap().unwrap();
        let read = |m: &[u8]| {
            let name = wire::str_field(m, 1).unwrap().unwrap();
            assert!(name.starts_with(TENANT));
            let id = name.rsplit('/').next().unwrap()[..8].to_owned();
            (u32::from_str_radix(&id, 16).unwrap(), Fields::decode(wire::bytes_field(m, 2).unwrap().unwrap()).unwrap())
        };
        wire::repeated_bytes(&got, 1).unwrap().into_iter().map(read).collect()
    }
    fn numbers(d: &Documents, user: &str, friend: Option<&str>) -> Vec<u32> {
        shown(d, user, "Normal", friend).into_iter().map(|(n, _)| n).collect()
    }

    #[test]
    fn a_post_is_seen_by_all_once_it_is_registered_friends_first() {
        let d = Documents::default();
        commit(&d, USER, 1, "Normal", false, NOW).unwrap();
        assert!(numbers(&d, OTHER, None).is_empty(), "not registered yet");
        let get = |user: &str| d.answer(&Asked { path: ugc::GET_DOCUMENT, user, name: None, body: &Msg::new().bytes(1, name(1)).0, friends: None, port: 8905 }, NOW).unwrap();
        assert!(get(USER).is_ok() && get(OTHER).is_err());
        assert_eq!(ask(&d, OTHER, REGISTER, &Msg::new().bytes(1, name(1))).unwrap_err().0, 5, "another's");
        assert_eq!(ask(&d, USER, REGISTER, &Msg::new().bytes(1, name(1))), Ok(Vec::new()));
        assert!(get(OTHER).is_ok());
        put(&d, THIRD, 2, NOW + 1);
        assert_eq!((numbers(&d, OTHER, None), numbers(&d, OTHER, Some(USER))), (vec![2, 1], vec![1, 2]));
        let post = &shown(&d, OTHER, "Normal", None)[1].1;
        let player = post.get("Player").unwrap().entries().unwrap();
        assert_eq!((player.get("UserName"), player.get("CallSign")), (Some(&Value::str("Ana_1")), Some(&Value::Int(3))), "the account's name");
        assert_eq!(commit(&d, OTHER, 1, "Normal", false, NOW).unwrap_err().0, PERMISSION_DENIED, "who wrote it first has it");

        commit(&d, USER, 1, "Normal", true, NOW + 2).unwrap();
        assert_eq!((numbers(&d, OTHER, None), numbers(&d, USER, None)), (vec![2], vec![2, 1]), "hidden by its player");
        commit(&d, THIRD, 2, "FestVote", false, NOW + 2).unwrap();
        assert!(numbers(&d, OTHER, None).is_empty());
        assert_eq!(shown(&d, OTHER, "FestVote", None).len(), 1);
    }

    #[test]
    fn a_like_counts_once_and_not_for_oneself() {
        let d = Documents::default();
        put(&d, USER, 1, NOW);
        for user in [OTHER, OTHER, USER, THIRD] {
            assert_eq!(ask(&d, user, LIKE, &Msg::new().bytes(1, name(1))), Ok(Vec::new()));
        }
        let likes = || shown(&d, OTHER, "Normal", None)[0].1.get(LIKES).cloned();
        assert_eq!(likes(), Some(Value::Int(2)));
        commit(&d, USER, 1, "Normal", false, NOW + 1).unwrap();
        assert_eq!(likes(), Some(Value::Int(2)), "a new write keeps them");
        assert_eq!(ask(&d, OTHER, LIKE, &Msg::new().bytes(1, name(9))).unwrap_err().0, 5);
    }

    #[test]
    fn the_oldest_make_room() {
        let d = Documents::default();
        for n in 0..MAX_EACH as u32 + 3 {
            put(&d, USER, n, NOW + u64::from(n));
        }
        put(&d, OTHER, 100, NOW + 100);
        let all = numbers(&d, THIRD, None);
        assert_eq!((all.len(), all[0], all[1], *all.last().unwrap()), (MAX_EACH as usize + 1, 100, 22, 3));
        for n in 200..220 {
            put(&d, THIRD, n, NOW + u64::from(n));
        }
        assert_eq!(numbers(&d, THIRD, None).len(), SHOWN);
    }

    #[test]
    fn whoever_runs_the_server_removes_and_blocks() {
        let d = Documents::default();
        let run = |args: &[&str]| command(&d.db, args, NOW);
        assert_eq!(run(&["list"]).unwrap(), "no posts");
        d.db.with(|t| t.execute("INSERT INTO players VALUES (?1, 'Ana_1', 1, 1)", [USER]).map_err(failed)).unwrap();
        put(&d, USER, 1, NOW);
        put(&d, USER, 2, NOW + 1);
        let target = format!("{TENANT}/documents/{}", post(&name(1)).unwrap());
        let made = ask(&d, OTHER, REPORTS[0], &Msg::new().msg(2, &Msg::new().bytes(2, "Bad").bytes(3, "why\u{1b}[2J").bytes(6, &target))).unwrap();
        assert_eq!(wire::str_field(&made, 6).unwrap(), Some(target));
        assert!(wire::str_field(&made, 1).unwrap().unwrap().ends_with("/reports/1"));

        let list = run(&["list"]).unwrap();
        let lines: Vec<&str> = list.lines().collect();
        assert!(lines[0].starts_with("00000002  2027-01-15 08:00  Ana_1  Normal  likes 0  no picture"), "{list}");
        assert!(lines[1].starts_with("00000001") && lines[1].ends_with("REPORTED"), "{list}");
        let reports = run(&["reports"]).unwrap();
        assert!(reports.contains("Bad") && !reports.contains('\u{1b}'));

        assert!(run(&["remove", "0000000"]).unwrap_err().contains("more than one"));
        assert!(run(&["remove", "00000001"]).is_ok() && run(&["remove", "00000001"]).is_err());
        assert_eq!(numbers(&d, OTHER, None), [2]);
        assert!(run(&["block", "nobody"]).is_err());
        run(&["block", "ana_1"]).unwrap();
        assert!(run(&["blocked"]).unwrap().contains("Ana_1"));
        assert!(numbers(&d, OTHER, None).is_empty());
        assert_eq!(commit(&d, USER, 3, "Normal", false, NOW).unwrap_err().0, PERMISSION_DENIED);
        run(&["unblock", USER]).unwrap();
        assert_eq!(numbers(&d, OTHER, None), [2]);
        assert_eq!(run(&["what"]).unwrap_err(), USAGE);
        for _ in 1..REPORTS_A_DAY {
            ask(&d, OTHER, REPORTS[2], &Msg::new()).unwrap();
        }
        assert_eq!(ask(&d, OTHER, REPORTS[2], &Msg::new()).unwrap_err().0, 8);
    }
}
