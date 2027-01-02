// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! What the server keeps of its players: one SQLite database, `inkypaintmp.db`, in the folder `INKYPAINTMP_SAVES` names
//! (`saves` where the server runs).
//!
//! What the game sends is kept as it sent it, encoded. Beside it are only the columns the server looks things up by.
//! Times are milliseconds since 1970.
//!
//! The versions before had a file for each save and record (`<user>.save`). The database takes over every one that it does
//! not have or that is newer, as it is after a time with an older version of the server, and leaves the files where they
//! are. A save says when it was written. A record does not: its file is taken again only when its content is another one
//! too, so that a copy put back with a new time changes nothing. One that cannot be read is no reason to call its player new, whose game would then send another save: the player
//! is refused until it can be ([`Db::left_behind`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use lobby::toyohr::SaveRecord;
use lobby::{users, value};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

pub const FILE: &str = "inkypaintmp.db";

/// Why a call is refused: a gRPC status and its text.
pub type Refused = (u32, String);
pub type Answer = Result<Vec<u8>, Refused>;

/// The database's `user_version`.
const VERSION: i64 = 1;
const TABLES: &str = "
    CREATE TABLE players (
        user TEXT PRIMARY KEY, name TEXT NOT NULL, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL
    ) STRICT;
    -- data: the encoded map of the save
    CREATE TABLE saves (
        user TEXT PRIMARY KEY, data BLOB NOT NULL, created INTEGER NOT NULL, updated INTEGER NOT NULL
    ) STRICT;
    -- path: what follows `documents/` in the document's name. fields: its encoded map
    CREATE TABLE documents (
        path TEXT PRIMARY KEY, owner TEXT NOT NULL, fields BLOB NOT NULL, created INTEGER NOT NULL, updated INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX documents_owner ON documents (owner);
    CREATE TABLE attachments (
        path TEXT PRIMARY KEY REFERENCES documents (path) ON DELETE CASCADE,
        mime TEXT NOT NULL, body BLOB NOT NULL, created INTEGER NOT NULL
    ) STRICT;
    -- The plaza's posts. registered: when the game asked to show it; none until then
    CREATE TABLE posts (
        path TEXT PRIMARY KEY REFERENCES documents (path) ON DELETE CASCADE,
        type TEXT NOT NULL, hidden INTEGER NOT NULL, registered INTEGER
    ) STRICT;
    CREATE TABLE likes (
        path TEXT NOT NULL REFERENCES posts (path) ON DELETE CASCADE, user TEXT NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (path, user)
    ) STRICT;
    CREATE TABLE reports (
        id INTEGER PRIMARY KEY, user TEXT NOT NULL, target TEXT NOT NULL, category TEXT NOT NULL, reason TEXT NOT NULL,
        at INTEGER NOT NULL
    ) STRICT;
    -- Who may not post
    CREATE TABLE blocked (user TEXT PRIMARY KEY, at INTEGER NOT NULL) STRICT;
";

/// What was in a record's file when it was taken over. Not one of [`TABLES`]: the first version had none.
const TAKEN: &str = "CREATE TABLE IF NOT EXISTS taken (file TEXT PRIMARY KEY, sha256 BLOB NOT NULL) STRICT";

/// The records that were files, by the end of their names.
const RECORDS: [&str; 2] = ["VsUserAttribute", "CoopUserAttribute"];

/// The path of the record `kind` of `user`.
pub fn record(user: &str, kind: &str) -> String {
    format!("services/GameRecord/users/{user}/{kind}/Data")
}

pub fn failed(e: impl std::fmt::Display) -> Refused {
    warn!(what = %e, "the database could not be used");
    (14, "not available now".into())
}

pub fn invalid(e: impl std::fmt::Display) -> Refused {
    (lobby::code::INVALID_ARGUMENT, e.to_string())
}

/// The database, opened when it is first needed.
#[derive(Clone, Debug)]
pub struct Db {
    /// `None`: in memory.
    dir: Option<PathBuf>,
    open: Arc<Mutex<Option<Connection>>>,
    /// The files that the log has named already as left behind.
    named: Arc<Mutex<HashSet<String>>>,
    /// A connection that only reads ([`Db::reader`]).
    read_only: bool,
}

impl Default for Db {
    /// The server's. A test's is in memory.
    fn default() -> Self {
        if cfg!(test) {
            return Self { dir: None, open: Arc::default(), named: Arc::default(), read_only: false };
        }
        Self::at(std::env::var_os(crate::PRODUCT.env("SAVES")).map_or_else(|| "saves".into(), PathBuf::from))
    }
}

impl Db {
    pub fn at(dir: PathBuf) -> Self {
        Self { dir: Some(dir), open: Arc::default(), named: Arc::default(), read_only: false }
    }

    /// The same database through a connection of its own that only reads: for the web pages, whose callers then never
    /// wait for the game's calls, nor these for them. It is made, with its tables, first. One in memory is the same one.
    pub fn reader(&self) -> Result<Self, Refused> {
        self.with(|_| Ok(()))?;
        if self.dir.is_none() {
            return Ok(self.clone());
        }
        Ok(Self { dir: self.dir.clone(), open: Arc::default(), named: self.named.clone(), read_only: true })
    }

    /// The database's file, if it is in one.
    pub fn file(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(FILE))
    }

    /// `work` on it: all it changes stays, or nothing when it refuses.
    pub fn with<T>(&self, work: impl FnOnce(&Transaction) -> Result<T, Refused>) -> Result<T, Refused> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if open.is_none() {
            *open = Some(self.connect().map_err(failed)?);
        }
        let connection = open.as_mut().expect("just opened");
        let behavior = if self.read_only { TransactionBehavior::Deferred } else { TransactionBehavior::Immediate };
        let all = connection.transaction_with_behavior(behavior).map_err(failed)?;
        let done = work(&all)?;
        all.commit().map_err(failed)?;
        Ok(done)
    }

    fn connect(&self) -> rusqlite::Result<Connection> {
        if let (true, Some(file)) = (self.read_only, self.file()) {
            let c = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
            c.busy_timeout(Duration::from_secs(1))?;
            return Ok(c);
        }
        let mut c = match (&self.dir, self.file()) {
            (Some(dir), Some(file)) => {
                std::fs::create_dir_all(dir).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
                Connection::open(file)?
            }
            _ => Connection::open_in_memory()?,
        };
        // Another program at the same database is the server's own `plaza` command: quick.
        c.busy_timeout(Duration::from_secs(1))?;
        c.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        c.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
        let all = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match all.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => {
                all.execute_batch(TABLES)?;
                all.pragma_update(None, "user_version", VERSION)?;
            }
            VERSION => {}
            newer => {
                let text = format!("the database is of a newer version ({newer})");
                return Err(rusqlite::Error::ToSqlConversionFailure(text.into()));
            }
        }
        all.execute_batch(TAKEN)?;
        all.execute_batch(crate::fest::TABLES)?;
        if let Some(dir) = &self.dir {
            take_over(&all, dir)?;
        }
        all.commit()?;
        Ok(c)
    }

    /// Refuses a player of whom the database has no `kind` when there is a file of it: it could not be taken over.
    pub fn left_behind(&self, user: &str, kind: &str) -> Result<(), Refused> {
        let Some(dir) = self.dir.as_ref().filter(|_| users::is_user_id(user)) else { return Ok(()) };
        let file = format!("{user}.{kind}");
        if !dir.join(&file).try_exists().unwrap_or(true) {
            return Ok(());
        }
        let file = short(&file);
        if self.named.lock().unwrap_or_else(PoisonError::into_inner).insert(file.clone()) {
            warn!(file, "a player is refused: their file could not be read. Move it away, or repair it and start the server again");
        }
        Err((14, "not available now".into()))
    }
}

/// The name of a player's file for the log: enough of it to find it, and not the whole id.
fn short(file: &str) -> String {
    let (user, kind) = file.split_once('.').unwrap_or((file, ""));
    format!("{}*.{kind}", user.get(..8).unwrap_or(user))
}

/// The players' files of the versions before the database.
fn take_over(db: &Transaction, dir: &Path) -> rusqlite::Result<()> {
    let Ok(files) = std::fs::read_dir(dir) else { return Ok(()) };
    let mut taken = 0;
    for file in files.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some((user, kind)) = name.split_once('.').filter(|(u, k)| users::is_user_id(u) && (*k == "save" || RECORDS.contains(k))) else { continue };
        let Ok(bytes) = std::fs::read(file.path()) else {
            warn!(file = short(&name), "a player's file could not be read: it is not in the database");
            continue;
        };
        taken += if kind == "save" {
            let Ok(save) = SaveRecord::decode(&bytes) else {
                warn!(file = short(&name), "a save that is none: it is not in the database");
                continue;
            };
            db.execute(
                "INSERT INTO saves VALUES (?1, ?2, ?3, ?4) ON CONFLICT (user) DO UPDATE
                 SET data = excluded.data, created = excluded.created, updated = excluded.updated WHERE excluded.updated > updated",
                params![user, save.data, save.created as i64, save.updated as i64],
            )?
        } else {
            if value::Fields::decode(&bytes).is_err() {
                warn!(file = short(&name), "a record that is none: it is not in the database");
                continue;
            }
            let hash = Sha256::digest(&bytes).to_vec();
            if db.query_row("SELECT 1 FROM taken WHERE file = ?1 AND sha256 = ?2", params![name, hash], |_| Ok(())).optional()?.is_some() {
                continue;
            }
            db.execute("INSERT OR REPLACE INTO taken VALUES (?1, ?2)", params![name, hash])?;
            let time = file.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            let time = time.map_or(0, |t| t.as_millis() as i64);
            db.execute(
                "INSERT INTO documents VALUES (?1, ?2, ?3, ?4, ?4) ON CONFLICT (path) DO UPDATE
                 SET fields = excluded.fields, updated = excluded.updated WHERE excluded.updated > updated",
                params![record(user, kind), user, bytes, time],
            )?
        };
    }
    if taken > 0 {
        info!(files = taken, "the players' files are in the database now; the files stay as they are");
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lobby::value::{Fields, Value};
    use lobby::wire::Msg;

    pub const USER: &str = "9f3cac10-3fba-5e84-a27a-7dcd23d";
    pub const OTHER: &str = "7f891319-729a-51bc-b298-ca8a2af";

    /// A folder of the test's own, gone when it ends.
    pub struct Folder(pub PathBuf);
    impl Folder {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("inkypaintmp-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn count(db: &Db, table: &str) -> i64 {
        db.with(|t| t.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).map_err(failed)).unwrap()
    }

    #[test]
    fn the_files_of_the_versions_before_are_taken_over_and_stay() {
        let dir = Folder::new("take-over");
        let fields = Fields::new().with("PlayerRank", Value::Int(4)).encode();
        let save = SaveRecord::create(&Msg::new().msg(3, &Msg::new().msg(2, &fields)).0, 1_800_000_000.5).unwrap();
        let file = |name: String, bytes: &[u8]| std::fs::write(dir.0.join(name), bytes).unwrap();
        file(format!("{USER}.save"), &save.encode("tenants/t", USER));
        file(format!("{USER}.VsUserAttribute"), &fields.0);
        file(format!("{OTHER}.save"), b"\xff");
        file(format!("{USER}.save-new"), b"half");
        file("notes.save".into(), b"");

        let db = Db::at(dir.0.clone());
        let (data, created): (Vec<u8>, i64) =
            db.with(|t| t.query_row("SELECT data, created FROM saves WHERE user = ?1", [USER], |r| Ok((r.get(0)?, r.get(1)?))).map_err(failed)).unwrap();
        assert_eq!((data, created), (save.data, 1_800_000_000_500));
        assert_eq!((count(&db, "saves"), count(&db, "documents")), (1, 1));
        assert!(db.left_behind(OTHER, "save").is_err(), "not a new player");
        assert!(db.left_behind(OTHER, "VsUserAttribute").is_ok() && dir.0.join(format!("{USER}.save")).exists());

        // What the database has is newer than the file, then the file is: an older server ran in between.
        let data = |at: u64, n: i64| {
            let fields = Fields::new().with("PlayerRank", Value::Int(n)).encode().0;
            SaveRecord { data: fields, created: 1, updated: at }
        };
        let kept = || Db::at(dir.0.clone()).with(|t| t.query_row("SELECT data FROM saves WHERE user = ?1", [USER], |r| r.get::<_, Vec<u8>>(0)).map_err(failed)).unwrap();
        file(format!("{USER}.save"), &data(5, 1).encode("tenants/t", USER));
        assert_ne!(kept(), data(5, 1).data);
        let late = data(1_900_000_000_000, 9);
        file(format!("{USER}.save"), &late.encode("tenants/t", USER));
        file(format!("{OTHER}.save"), &late.encode("tenants/t", OTHER));
        assert_eq!((kept(), count(&Db::at(dir.0.clone()), "saves")), (late.data, 2), "and one that was repaired");
    }

    #[test]
    fn a_records_file_put_back_with_a_new_time_changes_nothing() {
        let dir = Folder::new("put-back");
        let rank = |n: i64| Fields::new().with("udemae", Value::Int(n)).encode().0;
        let name = format!("{USER}.VsUserAttribute");
        let file = |bytes: &[u8]| {
            std::fs::write(dir.0.join(&name), bytes).unwrap();
            let later = std::time::SystemTime::now() + Duration::from_secs(3_600);
            std::fs::File::options().write(true).open(dir.0.join(&name)).unwrap().set_modified(later).unwrap();
        };
        let kept = || {
            let sql = "SELECT fields FROM documents WHERE path = ?1";
            Db::at(dir.0.clone()).with(|t| t.query_row(sql, [record(USER, "VsUserAttribute")], |r| r.get::<_, Vec<u8>>(0)).map_err(failed)).unwrap()
        };
        std::fs::write(dir.0.join(&name), rank(1)).unwrap();
        assert_eq!(kept(), rank(1));
        Db::at(dir.0.clone()).with(|t| t.execute("UPDATE documents SET fields = ?1", [rank(2)]).map_err(failed)).unwrap();
        file(&rank(1));
        assert_eq!(kept(), rank(2), "the same file");
        file(&rank(3));
        assert_eq!(kept(), rank(3), "written by an older server");
        assert_eq!(short(&name), "9f3cac10*.VsUserAttribute");
    }

    #[test]
    fn what_is_refused_changes_nothing() {
        let db = Db::default();
        let block = |t: &Transaction| t.execute("INSERT INTO blocked VALUES ('x', 1)", []).map_err(failed);
        assert!(db.with(|t| block(t).and(Err::<(), _>((9, String::new())))).is_err());
        assert_eq!(count(&db, "blocked"), 0);
        db.with(block).unwrap();
        assert_eq!(count(&db, "blocked"), 1);
    }

    #[test]
    fn a_newer_database_is_left_alone() {
        let dir = Folder::new("newer");
        Connection::open(dir.0.join(FILE)).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert_eq!(Db::at(dir.0.clone()).with(|_| Ok(())).unwrap_err().0, 14);
    }
}
