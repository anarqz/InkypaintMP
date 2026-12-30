// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The game's documents and their files: who may read and write which, and the game's calls about them.
//!
//! | Path | Read by | Written by |
//! |---|---|---|
//! | `users/<user>/…` | the player | the player |
//! | `services/GameRecord/users/<user>/…` | the player | the server ([`crate::records`]) |
//! | `services/toyohr/interfaces/canola/{picturePosts,deckPosts}/<uuid>` | everybody | who wrote it first |
//!
//! There is no document anywhere else. A drawing is a post's file: the game asks for an address, sends the file there over
//! HTTPS, and then commits the post with that address. Another player's game asks where the file is and fetches it.
//! An address is good for five minutes and cannot be guessed; the server never fetches one itself. What it keeps as a
//! drawing is the picture made anew, so that no other bytes of the sender's reach another player's game.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lobby::ugc::{self, Content, Query, Stored, When, Write};
use lobby::{code, users, Asked};
use hmac::{Hmac, Mac};
use rusqlite::{params, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};
use tracing::info;

use crate::db::{failed, invalid, Db, Refused};
use crate::{plaza, TENANT};

/// The largest file and the largest document. A drawing is some 4 KiB, its post 3.
const MAX_FILE: usize = 64 << 10;
const MAX_FIELDS: usize = 64 << 10;
/// A post is smaller: the game is given 32 of them in one message.
const MAX_POST: usize = 16 << 10;
/// What a player can have, and all of them together, saves included.
const MAX_DOCUMENTS: i64 = 200;
const MAX_BYTES: i64 = 2 << 20;
const MAX_DATABASE: i64 = 1 << 30;
/// The sides of a drawing: 320 by 120, or the other way round.
const MAX_SIDE: u32 = 320;

/// How long an address is good for, in milliseconds.
const LINK_MS: u64 = 5 * 60 * 1000;
/// Files on their way: they are in memory until their commit.
const MAX_UPLOADS: usize = 128;
const MAX_UPLOADS_EACH: usize = 8;

/// The host of an address: the tenant's own, which the lobby's certificate covers and the game reaches as the lobby.
const HOST: &str = "lp1.t.npln.srv.nintendo.net";

const POSTS: [&str; 2] = ["services/toyohr/interfaces/canola/picturePosts/", "services/toyohr/interfaces/canola/deckPosts/"];

const ALREADY_EXISTS: u32 = 6;
const PERMISSION_DENIED: u32 = 7;
const RESOURCE_EXHAUSTED: u32 = 8;
const FAILED_PRECONDITION: u32 = 9;

/// Where a document is, seen by a player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Own,
    Record,
    Post,
}

/// The path that the name of a document has in the database, for `user`. `None`: nothing of theirs can be there.
fn place(name: &str, user: &str) -> Option<(String, Place)> {
    let tenant = name.split_once("/documents/")?.0;
    if tenant != TENANT && tenant != "tenants/current" {
        return None;
    }
    let path = ugc::path(name)?;
    if path.split('/').count() % 2 != 0 {
        return None;
    }
    if POSTS.iter().any(|p| path.strip_prefix(p).is_some_and(is_uuid)) {
        return Some((path.to_owned(), Place::Post));
    }
    own(path, user).map(|p| (p, if path.starts_with("users/") { Place::Own } else { Place::Record }))
}

/// A path of a player's own, with their id in full.
fn own(path: &str, user: &str) -> Option<String> {
    ["users/", "services/GameRecord/users/"].iter().find_map(|prefix| {
        let (owner, rest) = path.strip_prefix(prefix)?.split_once('/').unwrap_or((path.strip_prefix(prefix)?, ""));
        let rest = if rest.is_empty() { String::new() } else { format!("/{rest}") };
        (owner == "current" || users::same_user(owner, user)).then(|| format!("{prefix}{user}{rest}"))
    })
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().enumerate().all(|(n, b)| if matches!(n, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}

pub fn is_post(path: &str) -> bool {
    POSTS.iter().any(|p| path.starts_with(p))
}

/// The path of a post by its name, whoever asks.
pub fn post(name: &str) -> Option<String> {
    place(name, "").filter(|(_, p)| *p == Place::Post).map(|(path, _)| path)
}

fn none() -> Refused {
    (code::NOT_FOUND, "no such document".into())
}

/// A document from a row `path, fields, created, updated, likes`, with its likes when it is a post.
pub fn from_row(r: &rusqlite::Row) -> rusqlite::Result<(String, Stored)> {
    let (path, mut fields): (String, Vec<u8>) = (r.get(0)?, r.get(1)?);
    if is_post(&path) {
        let likes = lobby::value::Value::Int(r.get(4)?).encode();
        fields = ugc::set(&fields, plaza::LIKES, Some(&likes.0)).unwrap_or(fields);
    }
    let document = Stored {
        name: format!("{TENANT}/documents/{path}"),
        fields,
        created: r.get::<_, i64>(2)? as u64,
        updated: r.get::<_, i64>(3)? as u64,
    };
    Ok((path, document))
}

pub const COLUMNS: &str = "d.path, d.fields, d.created, d.updated, (SELECT count(*) FROM likes l WHERE l.path = d.path)";

fn read(db: &Transaction, name: &str, user: &str) -> Result<Option<Stored>, Refused> {
    let Some((path, place)) = place(name, user) else { return Ok(None) };
    if place == Place::Post && !plaza::may_see(db, &path, user)? {
        return Ok(None);
    }
    let row = db.query_row(&format!("SELECT {COLUMNS} FROM documents d WHERE d.path = ?1"), [path], from_row);
    Ok(row.optional().map_err(failed)?.map(|(_, d)| d))
}

/// The file an upload brought, or that is still to come.
#[derive(Debug)]
struct Upload {
    user: String,
    until: u64,
    body: Option<Vec<u8>>,
}

/// The documents of all players.
#[derive(Clone, Debug)]
pub struct Documents {
    pub db: Db,
    uploads: Arc<Mutex<HashMap<String, Upload>>>,
    /// Signs the addresses to fetch files from, so that there is no list of them. A new one at every start.
    key: [u8; 32],
}

impl Default for Documents {
    fn default() -> Self {
        Self::new(Db::default())
    }
}

/// The picture of a drawing, made anew from what a player sent.
fn drawing(sent: &[u8]) -> Result<Vec<u8>, Refused> {
    use image::{codecs::jpeg, DynamicImage, ImageDecoder};
    let refused = |_| invalid("a post's file is a JPEG of its drawing");
    let decoder = jpeg::JpegDecoder::new(std::io::Cursor::new(sent)).map_err(refused)?;
    let (width, height) = decoder.dimensions();
    if width > MAX_SIDE || height > MAX_SIDE {
        return Err(invalid("a post's drawing is too large"));
    }
    let picture = DynamicImage::from_decoder(decoder).map_err(refused)?.into_rgb8();
    let mut out = Vec::new();
    jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&picture).map_err(refused)?;
    if out.len() > MAX_FILE {
        return Err((RESOURCE_EXHAUSTED, "the file is too large".into()));
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn token() -> String {
    hex(&rand::random::<[u8; 32]>())
}

/// What tells one path from another in an address, without saying it.
fn mark(path: &str) -> String {
    hex(&Sha256::digest(path)[..8])
}

fn address(port: u16, kind: &str, token: &str) -> String {
    format!("https://{}.{HOST}:{port}/files/{kind}/{token}", TENANT.trim_start_matches("tenants/"))
}

impl Documents {
    pub fn new(db: Db) -> Self {
        Self { db, uploads: Arc::default(), key: rand::random() }
    }

    fn uploads(&self) -> MutexGuard<'_, HashMap<String, Upload>> {
        self.uploads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The answer to a call about documents, if this is one. `now` in milliseconds.
    pub fn answer(&self, asked: &Asked, now: u64) -> Option<Result<Vec<Vec<u8>>, Refused>> {
        let user = asked.user;
        let one = |a: Result<Vec<u8>, Refused>| a.map(|m| vec![m]);
        Some(match asked.path {
            ugc::GET_DOCUMENT => one(ugc::get_request(asked.body).map_err(invalid).and_then(|wanted| {
                let found = self.db.with(|t| read(t, &wanted.name, user))?.ok_or_else(none)?;
                wanted.answer(found).map_err(invalid)
            })),
            ugc::BULK_GET => ugc::bulk_get_request(asked.body).map_err(invalid).and_then(|all| {
                self.db.with(|t| all.iter().map(|w| ugc::bulk_got(w, read(t, &w.name, user)?, now).map_err(invalid)).collect())
            }),
            ugc::RUN_QUERY => self.query(user, asked.body, now),
            ugc::COMMIT => one(self.commit(asked, now)),
            ugc::ISSUE_UPLOAD | plaza::REPORT_UPLOAD => one(self.upload(asked, now)),
            ugc::ISSUE_ATTACHMENT => one(self.attachment(asked, now).and_then(|uri| uri.map(|u| ugc::address(&u)).ok_or_else(none))),
            ugc::BULK_ISSUE_ATTACHMENT => one(self.attachment(asked, now).map(|uri| ugc::address(&uri.unwrap_or_default()))),
            _ => return None,
        })
    }

    /// A query finds a player's own documents only.
    fn query(&self, user: &str, body: &[u8], now: u64) -> Result<Vec<Vec<u8>>, Refused> {
        let mut query = Query::read(body).map_err(invalid)?;
        let mut mine = Vec::new();
        if let Some(parent) = own(&query.parent, user) {
            let sql = format!("SELECT {COLUMNS} FROM documents d WHERE d.owner = ?1 AND substr(d.path, 1, length(?2)) = ?2");
            let below = format!("{parent}/");
            mine = self.db.with(|t| {
                let mut s = t.prepare_cached(&sql).map_err(failed)?;
                let rows = s.query_map([user, &below], from_row).map_err(failed)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(failed)
            })?;
            query.parent = parent;
        }
        query.answer(mine.iter().map(|(p, d)| (p.as_str(), d)), MAX_DOCUMENTS as usize, now).map_err(invalid)
    }

    // ---- writes ------------------------------------------------------------------------------

    fn commit(&self, asked: &Asked, now: u64) -> Result<Vec<u8>, Refused> {
        let user = asked.user;
        let writes = ugc::commit(asked.body).map_err(invalid)?;
        let has = |t: &Transaction| -> Result<(i64, i64), Refused> {
            let sql = "SELECT count(*), coalesce(sum(length(d.fields) + coalesce(length(a.body), 0)), 0)
                       FROM documents d LEFT JOIN attachments a ON a.path = d.path WHERE d.owner = ?1";
            t.query_row(sql, [user], |r| Ok((r.get(0)?, r.get(1)?))).map_err(failed)
        };
        let results = self.db.with(|t| {
            let before = has(t)?;
            let results = writes.iter().map(|w| self.write(t, asked, w, now)).collect::<Result<Vec<_>, _>>()?;
            plaza::make_room(t, user)?;
            let (documents, bytes) = has(t)?;
            // Who has too much already, from a time with other limits, may still have less.
            if (documents > MAX_DOCUMENTS && documents > before.0) || (bytes > MAX_BYTES && bytes > before.1) {
                return Err((RESOURCE_EXHAUSTED, "this player has too much here".into()));
            }
            let adds = writes.iter().any(|w| !matches!(w, Write::Delete { .. } | Write::Detach { .. }));
            if adds && self.db_bytes(t)? > MAX_DATABASE {
                return Err(failed("the database is full: remove posts, or raise MAX_DATABASE"));
            }
            Ok(results)
        })?;
        // The files are in the database now.
        let mut uploads = self.uploads();
        for w in &writes {
            if let Write::Attach { content: Content::At(uri), .. } = w {
                uploads.remove(users::tail(uri));
            }
        }
        info!(user, writes = writes.len(), "documents written");
        Ok(ugc::committed(&results, now))
    }

    /// How much of the database is in use.
    fn db_bytes(&self, db: &Transaction) -> Result<i64, Refused> {
        let sql = "SELECT (page_count - freelist_count) * page_size FROM pragma_page_count, pragma_freelist_count, pragma_page_size";
        db.query_row(sql, [], |r| r.get(0)).map_err(failed)
    }

    /// One write. Its answer: the values its changes made.
    fn write(&self, db: &Transaction, asked: &Asked, write: &Write, now: u64) -> Result<Vec<Vec<u8>>, Refused> {
        let user = asked.user;
        let denied = || (PERMISSION_DENIED, "not this player's to write".to_owned());
        let (path, place) = place(write.name(), user).filter(|(_, p)| *p != Place::Record).ok_or_else(denied)?;
        let old: Option<(String, Vec<u8>, i64)> = db
            .query_row("SELECT owner, fields, updated FROM documents WHERE path = ?1", [&path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(failed)?;
        if old.as_ref().is_some_and(|(owner, ..)| owner != user) {
            return Err(denied());
        }
        let updated = old.as_ref().map(|(.., at)| *at as u64);
        let holds = |when: &Option<When>, updated: Option<u64>| match when {
            Some(w) if !w.holds(updated) => Err(match w {
                When::Exists(true) => none(),
                When::Exists(false) => (ALREADY_EXISTS, "there is one already".into()),
                When::Updated(_) => (FAILED_PRECONDITION, "written since".into()),
            }),
            _ => Ok(()),
        };
        let fields = old.map(|(_, f, _)| f).unwrap_or_default();
        let had = fields.len();
        let (fields, values) = match write {
            Write::Update { fields: new, mask, when, .. } => {
                holds(when, updated)?;
                (ugc::updated(&fields, new, mask.as_deref()).map_err(invalid)?, Vec::new())
            }
            Write::Transform { transforms, .. } => ugc::transformed(&fields, transforms, now).map_err(invalid)?,
            Write::Delete { when, .. } => {
                holds(when, updated)?;
                db.execute("DELETE FROM documents WHERE path = ?1", [path]).map_err(failed)?;
                return Ok(Vec::new());
            }
            Write::Detach { .. } => {
                db.execute("DELETE FROM attachments WHERE path = ?1", [path]).map_err(failed)?;
                return Ok(Vec::new());
            }
            Write::Attach { content, mime, when, .. } => {
                updated.ok_or_else(none)?;
                let there = db.query_row("SELECT created FROM attachments WHERE path = ?1", [&path], |r| r.get::<_, i64>(0)).optional();
                holds(when, there.map_err(failed)?.map(|c| c as u64))?;
                let body = match content {
                    Content::Here(b) => b.clone(),
                    Content::At(uri) => self.uploaded(asked, uri, now)?,
                };
                if body.len() > MAX_FILE || mime.len() > 100 {
                    return Err((RESOURCE_EXHAUSTED, "the file is too large".into()));
                }
                let body = if place == Place::Post { drawing(&body)? } else { body };
                info!(user, path, mime, bytes = body.len(), "a file for a document");
                db.execute("INSERT OR REPLACE INTO attachments VALUES (?1, ?2, ?3, ?4)", params![path, mime, body, now as i64]).map_err(failed)?;
                return Ok(Vec::new());
            }
        };
        let fields = if place == Place::Post { plaza::signed(db, user, asked.name, fields)? } else { fields };
        let most = if place == Place::Post { MAX_POST } else { MAX_FIELDS };
        if fields.len() > most && fields.len() >= had {
            return Err((RESOURCE_EXHAUSTED, "the document is too large".into()));
        }
        // The time of a write always grows: the next one may name it.
        let at = now.max(updated.map_or(0, |u| u + 1)) as i64;
        db.execute(
            "INSERT INTO documents VALUES (?1, ?2, ?3, ?4, ?4) ON CONFLICT (path) DO UPDATE SET fields = excluded.fields, updated = excluded.updated",
            params![path, user, fields, at],
        )
        .map_err(failed)?;
        if place == Place::Post {
            plaza::keep(db, &path, &fields)?;
        }
        Ok(values)
    }

    // ---- files -------------------------------------------------------------------------------

    /// The file at an address of ours that this player was given.
    fn uploaded(&self, asked: &Asked, uri: &str, now: u64) -> Result<Vec<u8>, Refused> {
        let token = users::tail(uri);
        let uploads = self.uploads();
        let upload = uploads.get(token).filter(|u| uri == address(asked.port, "up", token) && u.user == asked.user && now < u.until);
        upload.and_then(|u| u.body.clone()).ok_or_else(|| (FAILED_PRECONDITION, "no file came to that address".into()))
    }

    fn upload(&self, asked: &Asked, now: u64) -> Result<Vec<u8>, Refused> {
        let user = asked.user;
        let mut uploads = self.uploads();
        uploads.retain(|_, u| now < u.until);
        if uploads.len() >= MAX_UPLOADS || uploads.values().filter(|u| u.user == user).count() >= MAX_UPLOADS_EACH {
            return Err((RESOURCE_EXHAUSTED, "too many files on their way".into()));
        }
        let token = token();
        let uri = address(asked.port, "up", &token);
        uploads.insert(token, Upload { user: user.to_owned(), until: now + LINK_MS, body: None });
        Ok(ugc::address(&uri))
    }

    /// Where the file of a document is, if it has one and this player may see it.
    fn attachment(&self, asked: &Asked, now: u64) -> Result<Option<String>, Refused> {
        let user = asked.user;
        let name = ugc::attachment_request(asked.body).map_err(invalid)?;
        let Some((path, place)) = place(&name, user) else { return Ok(None) };
        let there = self.db.with(|t| {
            let row = t.query_row("SELECT rowid FROM attachments WHERE path = ?1", [&path], |r| r.get::<_, i64>(0)).optional().map_err(failed)?;
            Ok(if place != Place::Post || plaza::may_see(t, &path, user)? { row } else { None })
        })?;
        Ok(there.map(|row| {
            let until = now + LINK_MS;
            let file = format!("{row}-{until}-{}", mark(&path));
            let signed = hex(&self.signature(&file).finalize().into_bytes());
            address(asked.port, "down", &format!("{file}-{signed}"))
        }))
    }

    /// Of an address to fetch from: `<row of the attachments>-<until when>-<mark of the document's path>`.
    fn signature(&self, file: &str) -> Hmac<Sha256> {
        Hmac::<Sha256>::new_from_slice(&self.key).expect("any length will do").chain_update(file)
    }

    /// The file that an address leads to, if we gave it and its time is not over.
    fn fetched(&self, token: &str, now: u64) -> Option<Result<Vec<u8>, Refused>> {
        // Anybody can ask, so nothing is looked up before the signature is ours.
        let (file, signed) = token.rsplit_once('-')?;
        if signed.len() != 64 || !signed.is_ascii() {
            return None;
        }
        let signed: Vec<u8> = (0..64).step_by(2).map(|n| u8::from_str_radix(&signed[n..n + 2], 16)).collect::<Result<_, _>>().ok()?;
        self.signature(file).verify_slice(&signed).ok()?;
        let mut parts = file.splitn(3, '-');
        let (row, until, of) = (parts.next()?.parse::<i64>().ok()?, parts.next()?.parse::<u64>().ok()?, parts.next()?);
        if now >= until {
            return None;
        }
        let found = self.db.with(|t| {
            let sql = "SELECT path, body FROM attachments WHERE rowid = ?1";
            t.query_row(sql, [row], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).optional().map_err(failed)
        });
        let (path, body) = match found {
            Ok(found) => found?,
            Err(e) => return Some(Err(e)),
        };
        // The row can be another document's by now.
        (mark(&path) == of).then_some(Ok(body))
    }

    /// How large a file may be that is sent to an address. `None`: we gave no such address, or its time is over.
    pub fn file_limit(&self, name: &str, now: u64) -> Option<usize> {
        self.uploads().get(name.strip_prefix("up/")?).filter(|u| now < u.until).map(|_| MAX_FILE)
    }

    /// A file sent to an address, or fetched from one. `Err`: an HTTP status.
    pub fn file(&self, name: &str, sent: Option<&[u8]>, now: u64) -> Result<Vec<u8>, u16> {
        match (name.split_once('/'), sent) {
            (Some(("up", token)), Some(body)) => {
                let mut uploads = self.uploads();
                let upload = uploads.get_mut(token).filter(|u| now < u.until).ok_or(404u16)?;
                if body.is_empty() || body.len() > MAX_FILE {
                    return Err(if body.is_empty() { 400 } else { 413 });
                }
                // The same again is a second try; another file is not.
                if upload.body.as_ref().is_some_and(|b| b != body) {
                    return Err(409);
                }
                upload.body = Some(body.to_vec());
                Ok(Vec::new())
            }
            (Some(("down", token)), None) => {
                self.fetched(token, now).ok_or(404u16)?.map_err(|_| 503)
            }
            _ => Err(404),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{OTHER, USER};
    use lobby::value::{Fields, Value};
    use lobby::wire::{self, Msg};

    const NOW: u64 = 1_800_000_000_000;

    fn ask(d: &Documents, user: &str, path: &str, body: &Msg) -> Result<Vec<Vec<u8>>, Refused> {
        d.answer(&Asked { path, user, name: None, body: &body.0, friends: None, port: 8905 }, NOW).unwrap()
    }
    fn update(name: &str, n: i64) -> Msg {
        let doc = Msg::new().bytes(1, name).msg(2, &Fields::new().with("n", Value::Int(n)).encode());
        Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &doc)))
    }
    fn name(path: &str) -> String {
        format!("tenants/current/documents/{path}")
    }

    #[test]
    fn a_player_reads_and_writes_only_what_is_theirs() {
        let d = Documents::default();
        let mine = name("users/current/things/1");
        ask(&d, USER, ugc::COMMIT, &update(&mine, 1)).unwrap();
        let get = |user: &str, n: &str| ask(&d, user, ugc::GET_DOCUMENT, &Msg::new().bytes(1, n));
        let whole = name(&format!("users/{USER}/things/1"));
        assert_eq!(get(USER, &whole).unwrap(), get(USER, &mine).unwrap());
        assert_eq!(wire::str_field(&get(USER, &mine).unwrap()[0], 1).unwrap().unwrap(), format!("{TENANT}/documents/users/{USER}/things/1"));
        assert_eq!((get(OTHER, &whole).unwrap_err().0, get(OTHER, &mine).unwrap_err().0), (5, 5));
        for bad in [
            whole.as_str(), &name("services/toyohr/interfaces/canola/other/1"), &name("things/1"), "tenants/other/documents/users/current/a/b",
            &name("services/toyohr/interfaces/canola/picturePosts/not-an-id"), &name(&format!("services/GameRecord/users/{OTHER}/VsUserAttribute/Data")),
        ] {
            assert_eq!(ask(&d, OTHER, ugc::COMMIT, &update(bad, 2)).unwrap_err().0, PERMISSION_DENIED, "{bad}");
        }
        let query = |parent: &str| {
            let q = Msg::new().bytes(1, parent).msg(2, &Msg::new().msg(2, &Msg::new().bytes(2, "things")));
            let got = ask(&d, USER, ugc::RUN_QUERY, &q).unwrap();
            got.iter().filter(|m| wire::bytes_field(m, 1).unwrap().is_some()).count()
        };
        assert_eq!((query("tenants/current/documents/users/current"), query(&name(&format!("users/{OTHER}"))), query("tenants/current/documents")), (1, 0, 0));
        let bulk = ask(&d, USER, ugc::BULK_GET, &Msg::new().bytes(2, &mine).bytes(2, name("users/current/things/2"))).unwrap();
        assert!(wire::bytes_field(&bulk[0], 1).unwrap().is_some() && wire::bytes_field(&bulk[1], 2).unwrap().is_some());
    }

    #[test]
    fn a_commit_is_whole_or_nothing_and_its_conditions_hold() {
        let d = Documents::default();
        let (a, b) = (name("users/current/things/a"), name("users/current/things/b"));
        let first = |n: &str| Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &Msg::new().bytes(1, n)).msg(3, &Msg::new().varint(1, 0))));
        ask(&d, USER, ugc::COMMIT, &first(&a)).unwrap();
        assert_eq!(ask(&d, USER, ugc::COMMIT, &first(&b).raw(&first(&a).0)).unwrap_err().0, ALREADY_EXISTS);
        let get = |n: &str| ask(&d, USER, ugc::GET_DOCUMENT, &Msg::new().bytes(1, n));
        assert!(get(&a).is_ok() && get(&b).is_err());
        let large = Msg::new().bytes(1, &b).msg(2, &Fields::new().with("x", Value::str("x".repeat(MAX_FIELDS))).encode());
        assert_eq!(ask(&d, USER, ugc::COMMIT, &Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &large)))).unwrap_err().0, RESOURCE_EXHAUSTED);
        ask(&d, USER, ugc::COMMIT, &Msg::new().msg(2, &Msg::new().msg(2, &Msg::new().bytes(1, &a)))).unwrap();
        assert!(get(&a).is_err());
        for n in 0..MAX_DOCUMENTS {
            ask(&d, USER, ugc::COMMIT, &update(&name(&format!("users/current/things/{n}")), 1)).unwrap();
        }
        assert_eq!(ask(&d, USER, ugc::COMMIT, &update(&b, 1)).unwrap_err().0, RESOURCE_EXHAUSTED);
    }

    #[test]
    fn who_has_too_much_may_have_less() {
        let d = Documents::default();
        let mine = name("users/current/things/1");
        ask(&d, USER, ugc::COMMIT, &update(&mine, 1)).unwrap();
        let with = |size: usize| {
            let doc = Msg::new().bytes(1, &mine).msg(2, &Fields::new().with("x", Value::str("x".repeat(size))).encode());
            Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &doc)))
        };
        let large = Fields::new().with("x", Value::str("x".repeat(3 << 20))).encode().0;
        d.db.with(|t| t.execute("UPDATE documents SET fields = ?1", [large]).map_err(failed)).unwrap();
        assert_eq!(ask(&d, USER, ugc::COMMIT, &with(4 << 20)).unwrap_err().0, RESOURCE_EXHAUSTED);
        ask(&d, USER, ugc::COMMIT, &with(5 << 19)).unwrap();
        assert_eq!(ask(&d, USER, ugc::COMMIT, &with(5 << 19)).unwrap_err().0, RESOURCE_EXHAUSTED, "no less");
        ask(&d, USER, ugc::COMMIT, &with(10)).unwrap();
    }

    #[test]
    fn a_posts_file_is_a_picture_and_only_that() {
        let d = Documents::default();
        let post = name("services/toyohr/interfaces/canola/picturePosts/11111111-2222-4333-8444-555555555555");
        let with = |file: &[u8]| update(&post, 1).msg(2, &Msg::new().msg(3, &Msg::new().bytes(1, &post).bytes(2, file)));
        let jpeg = |width: u32, height: u32| {
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new(&mut out).encode_image(&image::RgbImage::new(width, height)).unwrap();
            out
        };
        // A line, with the frame, the 4:2:0 sampling and the Huffman tables of the game's own drawings (2026-12-30).
        let games = include_bytes!("../tests/drawing.jpg");
        let made = image::load_from_memory(&drawing(games).unwrap()).unwrap().into_luma8();
        assert_eq!((made.dimensions(), made.get_pixel(160, 60).0[0] < 60, made.get_pixel(20, 20).0[0] > 200), ((320, 120), true, true));

        for bad in [b"MZ".to_vec(), vec![0xff, 0xd8, 0xff, 0xe0], jpeg(321, 120)] {
            assert_eq!(ask(&d, USER, ugc::COMMIT, &with(&bad)).unwrap_err().0, code::INVALID_ARGUMENT);
        }
        assert!(ask(&d, USER, ugc::GET_DOCUMENT, &Msg::new().bytes(1, &post)).is_err(), "nor the post");
        ask(&d, USER, ugc::COMMIT, &with(&[jpeg(320, 120), b"something else".to_vec()].concat())).unwrap();
        let kept: Vec<u8> = d.db.with(|t| t.query_row("SELECT body FROM attachments", [], |r| r.get(0)).map_err(failed)).unwrap();
        assert!(kept.starts_with(&[0xff, 0xd8, 0xff]) && !kept.windows(9).any(|w| w == b"something"));

        let large = Fields::new().with("x", Value::str("x".repeat(MAX_POST))).encode();
        let large = Msg::new().msg(2, &Msg::new().msg(1, &Msg::new().msg(1, &Msg::new().bytes(1, &post).msg(2, &large))));
        assert_eq!(ask(&d, USER, ugc::COMMIT, &large).unwrap_err().0, RESOURCE_EXHAUSTED);
    }

    #[test]
    fn a_file_goes_up_is_attached_and_comes_down() {
        let d = Documents::default();
        let uri = |answer: Vec<Vec<u8>>| wire::str_field(&answer[0], 1).unwrap().unwrap();
        let on = |uri: &str| uri.split_once("/files/").unwrap().1.to_owned();
        let up = uri(ask(&d, USER, ugc::ISSUE_UPLOAD, &Msg::new()).unwrap());
        assert!(up.starts_with("https://t-dce9377b-lp1.lp1.t.npln.srv.nintendo.net:8905/files/up/"));
        let mine = name("users/current/things/1");
        let attach = |uri: &str| {
            let import = Msg::new().bytes(1, &mine).bytes(2, uri).bytes(3, "image/x");
            update(&mine, 1).msg(2, &Msg::new().msg(5, &import))
        };
        assert_eq!(ask(&d, USER, ugc::COMMIT, &attach(&up)).unwrap_err().0, FAILED_PRECONDITION, "nothing came yet");
        assert_eq!((d.file_limit(&on(&up), NOW), d.file_limit("up/guess", NOW), d.file_limit(&on(&up), NOW + LINK_MS)), (Some(MAX_FILE), None, None));
        assert_eq!(d.file(&on(&up), Some(&vec![0; MAX_FILE + 1]), NOW), Err(413));
        assert_eq!(d.file(&on(&up), Some(b"drawing"), NOW), Ok(vec![]));
        assert_eq!((d.file(&on(&up), Some(b"drawing"), NOW), d.file(&on(&up), Some(b"other"), NOW)), (Ok(vec![]), Err(409)));
        assert_eq!((d.file(&on(&up), None, NOW), d.file("up/guess", Some(b"x"), NOW), d.file("x", None, NOW)), (Err(404), Err(404), Err(404)));
        assert_eq!(ask(&d, OTHER, ugc::COMMIT, &attach(&up)).unwrap_err().0, FAILED_PRECONDITION, "not theirs");
        assert_eq!(ask(&d, USER, ugc::COMMIT, &attach("https://example.com/files/up/1")).unwrap_err().0, FAILED_PRECONDITION);
        ask(&d, USER, ugc::COMMIT, &attach(&up)).unwrap();

        let where_ = |user: &str, path| ask(&d, user, path, &Msg::new().bytes(1, name(&format!("users/{USER}/things/1"))));
        let down = uri(where_(USER, ugc::ISSUE_ATTACHMENT).unwrap());
        assert_eq!(d.file(&on(&down), None, NOW), Ok(b"drawing".to_vec()));
        let later = on(&down).replace(&(NOW + LINK_MS).to_string(), &(NOW + 9 * LINK_MS).to_string());
        assert_eq!((d.file(&later, None, NOW), Documents::new(d.db.clone()).file(&on(&down), None, NOW)), (Err(404), Err(404)), "not as we signed it");
        for bad in ["down/", "down/1", "down/1-2-3", "down/1-99999999999999-é"] {
            assert_eq!(d.file(bad, None, NOW), Err(404));
        }
        assert_eq!((d.file(&on(&down), None, NOW + LINK_MS), d.file(&on(&down), Some(b"x"), NOW)), (Err(404), Err(404)));
        assert_eq!(where_(OTHER, ugc::ISSUE_ATTACHMENT).unwrap_err().0, 5);
        assert_eq!(uri(where_(OTHER, ugc::BULK_ISSUE_ATTACHMENT).unwrap()), "");

        for _ in 0..MAX_UPLOADS_EACH {
            ask(&d, USER, ugc::ISSUE_UPLOAD, &Msg::new()).unwrap();
        }
        assert_eq!(ask(&d, USER, ugc::ISSUE_UPLOAD, &Msg::new()).unwrap_err().0, RESOURCE_EXHAUSTED);

        // The file's row is another document's in the end.
        let moved = "PRAGMA defer_foreign_keys = ON; UPDATE documents SET path = path || '9'; UPDATE attachments SET path = path || '9'";
        d.db.with(|t| t.execute_batch(moved).map_err(failed)).unwrap();
        assert_eq!(d.file(&on(&down), None, NOW), Err(404));
    }
}
