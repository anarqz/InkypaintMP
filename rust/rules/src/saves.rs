// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The players' saves: one file for each, in the folder `INKYPAINTMP_SAVES` names (`saves` where the server runs).
//!
//! A player without one is told so, and its game then sends the save it has. Nothing of a save is logged.
//!
//! A player's name in the game is that of their save, and the game calls whoever has none there "Player". So the server
//! puts the name of the player's account into every save, over whatever the game or the player chose.

use std::io::ErrorKind;
use std::path::PathBuf;

use lobby::toyohr::{self, SaveRecord};
use lobby::value::{Fields, Value};
use lobby::{code, users};
use tracing::{info, warn};

/// A save is some tens of kilobytes.
const MAX_BYTES: usize = 1 << 20;

/// The four digits behind a player's name: the server's to give.
const IDENTIFIER: &str = "Identifier";
/// The name every other player sees.
const USER_NAME: &str = "UserName";

const ALREADY_EXISTS: u32 = 6;

pub type Answer = Result<Vec<u8>, (u32, String)>;

#[derive(Clone, Debug)]
pub struct Saves {
    dir: PathBuf,
}

impl Default for Saves {
    fn default() -> Self {
        Self { dir: std::env::var_os(crate::PRODUCT.env("SAVES")).map_or_else(|| "saves".into(), PathBuf::from) }
    }
}

fn unavailable(what: impl std::fmt::Display) -> (u32, String) {
    warn!(%what, "a save could not be read or kept");
    (14, "the save is not available now".into())
}

fn invalid(e: impl std::fmt::Display) -> (u32, String) {
    (code::INVALID_ARGUMENT, format!("the save: {e}"))
}

fn not_found(user: &str) -> (u32, String) {
    (code::NOT_FOUND, format!("saveRecords/{user} not found"))
}

/// What the server puts into every save: the account's `name`, the digits behind it where there are none, and that the
/// player has seen what the game shows after a first battle. It opens private battles only then, and a first battle takes eight players.
fn completed(save: &mut SaveRecord, user: &str, name: Option<&str>) -> Result<String, (u32, String)> {
    let digits = save.text(IDENTIFIER).filter(|d| !d.is_empty()).unwrap_or_else(|| {
        let n = user.bytes().fold(0u32, |n, b| n.wrapping_mul(31).wrapping_add(u32::from(b)));
        format!("{:04}", n % 10_000)
    });
    let lobby = Fields::new().with("IsWatchedAfterFirstBattle", Value::Bool(true));
    let mut fields = Fields::new().with(IDENTIFIER, Value::str(&digits)).with("LobbyVersus", Value::Map(lobby));
    if let Some(name) = name {
        fields.set(USER_NAME, Value::str(name));
    }
    save.set(&fields).map_err(invalid)?;
    Ok(digits)
}

impl Saves {
    #[cfg(test)]
    pub fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self, user: &str, kind: &str) -> Result<PathBuf, (u32, String)> {
        // The id is of a token of ours; it still names no other file than its own.
        if !users::is_user_id(user) {
            return Err(unavailable("not a user id"));
        }
        Ok(self.dir.join(format!("{user}.{kind}")))
    }

    fn read(&self, user: &str, kind: &str) -> Result<Option<Vec<u8>>, (u32, String)> {
        match std::fs::read(self.file(user, kind)?) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(unavailable(e)),
        }
    }

    /// The record `kind` of a player, where it has one.
    pub fn fields(&self, user: &str, kind: &str) -> Result<Option<Fields>, (u32, String)> {
        self.read(user, kind)?.map(|b| Fields::decode(&b)).transpose().map_err(unavailable)
    }

    pub fn keep_fields(&self, user: &str, kind: &str, fields: &Fields) -> Result<(), (u32, String)> {
        self.write(user, kind, &fields.encode().0)
    }

    fn load(&self, user: &str) -> Result<Option<SaveRecord>, (u32, String)> {
        self.read(user, "save")?.map(|b| SaveRecord::decode(&b)).transpose().map_err(unavailable)
    }

    fn keep(&self, tenant: &str, user: &str, save: &SaveRecord) -> Result<(), (u32, String)> {
        self.write(user, "save", &save.encode(tenant, user))
    }

    /// Whole or not at all: a server that stops here leaves the file before.
    fn write(&self, user: &str, kind: &str, bytes: &[u8]) -> Result<(), (u32, String)> {
        let file = self.file(user, kind)?;
        if bytes.len() > MAX_BYTES {
            return Err((8, "the save is too large".into()));
        }
        let new = file.with_extension(format!("{kind}-new"));
        std::fs::create_dir_all(&self.dir).and_then(|()| std::fs::write(&new, bytes)).and_then(|()| std::fs::rename(&new, &file)).map_err(unavailable)
    }

    /// The answer to a call about the save of `user`, if `path` is one. `name`: their account's.
    pub fn answer(&self, tenant: &str, path: &str, user: &str, name: Option<&str>, body: &[u8], now: f64) -> Option<Answer> {
        Some(match path {
            toyohr::GET_SAVE => self.get(tenant, user, name),
            toyohr::CREATE_SAVE => self.create(tenant, user, name, body, now),
            toyohr::WRITE_SAVE => self.change(tenant, user, name, |save| save.write(body, now).map_err(invalid)).map(|(save, _)| save.written()),
            toyohr::CHANGE_USER_NAME => match toyohr::asked_user_name(body) {
                // It is taken, for the game's sake, but the account's name stays.
                Some(asked) => self
                    .change(tenant, user, name, |save| {
                        save.touch(now);
                        save.set(&Fields::new().with(USER_NAME, Value::str(asked))).map_err(invalid)
                    })
                    .map(|(save, digits)| save.renamed(&digits)),
                None => Err(invalid("no name")),
            },
            _ => return None,
        })
    }

    fn get(&self, tenant: &str, user: &str, name: Option<&str>) -> Answer {
        let mut save = self.load(user)?.ok_or_else(|| not_found(user))?;
        completed(&mut save, user, name)?;
        Ok(save.encode(tenant, user))
    }

    /// Keeps a player's first save, and then says that there is one already. A game told "done" goes on with the save it
    /// has, without what [`completed`] put in, until it is started again: its player is called "Player" and has no private
    /// battles. Told this, it shows its news once more and reads the save on its way into the lobby (2026-12-29).
    fn create(&self, tenant: &str, user: &str, name: Option<&str>, body: &[u8], now: f64) -> Answer {
        if self.load(user)?.is_none() {
            let mut save = SaveRecord::create(body, now).map_err(invalid)?;
            completed(&mut save, user, name)?;
            self.keep(tenant, user, &save)?;
            info!(user, bytes = save.data.len(), "a player's first save");
        }
        Err((ALREADY_EXISTS, "there is a save already".into()))
    }

    fn change(
        &self,
        tenant: &str,
        user: &str,
        name: Option<&str>,
        change: impl FnOnce(&mut SaveRecord) -> Result<(), (u32, String)>,
    ) -> Result<(SaveRecord, String), (u32, String)> {
        let mut save = self.load(user)?.ok_or_else(|| not_found(user))?;
        change(&mut save)?;
        let digits = completed(&mut save, user, name)?;
        self.keep(tenant, user, &save)?;
        Ok((save, digits))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lobby::wire::{self, Msg};

    pub const USER: &str = "9f3cac10-3fba-5e84-a27a-7dcd23d";

    /// A folder of the test's own, gone when it ends.
    pub struct Folder(pub PathBuf);
    impl Folder {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("inkypaintmp-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn data(answer: &[u8]) -> Fields {
        Fields::decode(wire::bytes_field(answer, 2).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn a_player_creates_writes_and_renames_its_save() {
        let dir = Folder::new("saves");
        let saves = Saves::at(dir.0.clone());
        let call = |path: &str, body: &[u8], now: f64| saves.answer("tenants/t", path, USER, None, body, now).unwrap();
        assert_eq!(call(toyohr::GET_SAVE, &[], 1.0).unwrap_err().0, 5, "the game sends its own save then");
        assert_eq!(call(toyohr::WRITE_SAVE, &[], 1.0).unwrap_err().0, 5);

        let record = |f: Fields| Msg::new().msg(2, &f.encode());
        let first = Fields::new().with("PlayerRank", Value::Int(0)).with("LobbyVersus", Value::Map(Fields::new().with("Other", Value::Int(7))));
        assert_eq!(call(toyohr::CREATE_SAVE, &Msg::new().msg(3, &record(first)).0, 1_800_000_000.0).unwrap_err().0, 6, "so that it reads it");
        let made = call(toyohr::GET_SAVE, &[], 1.0).unwrap();
        assert_eq!(wire::str_field(&made, 1).unwrap().unwrap(), format!("tenants/t/saveRecords/{USER}"));
        let other = Fields::new().with("PlayerRank", Value::Int(9));
        assert_eq!(call(toyohr::CREATE_SAVE, &Msg::new().msg(3, &record(other)).0, 1.0).unwrap_err().0, 6);
        assert_eq!(call(toyohr::GET_SAVE, &[], 1.0).unwrap(), made, "the first one stays");

        let written = call(toyohr::WRITE_SAVE, &Msg::new().msg(5, &record(Fields::new().with("PlayerRank", Value::Int(4)))).0, 1_800_000_001.0).unwrap();
        assert_eq!(wire::bytes_field(&written, 1).unwrap().unwrap(), wire::seconds(1_800_000_001).0);
        let renamed = call(toyohr::CHANGE_USER_NAME, &Msg::new().bytes(2, "Bia").0, 1_800_000_002.0).unwrap();
        let digits = wire::str_field(&renamed, 1).unwrap().unwrap();
        assert!(digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()));

        let got = data(&call(toyohr::GET_SAVE, &[], 1.0).unwrap());
        assert_eq!((got.get("PlayerRank"), got.get("UserName")), (Some(&Value::Int(4)), Some(&Value::str("Bia"))));
        assert_eq!(got.get(IDENTIFIER), Some(&Value::str(digits)));
        let lobby = got.get("LobbyVersus").unwrap().entries().unwrap();
        assert_eq!((lobby.get("Other"), lobby.get("IsWatchedAfterFirstBattle")), (Some(&Value::Int(7)), Some(&Value::Bool(true))));
    }

    /// The game sends an empty name, one of an earlier start, or what the player typed: the account's is what it gets.
    #[test]
    fn the_accounts_name_is_the_saves() {
        let dir = Folder::new("account-name");
        let saves = Saves::at(dir.0.clone());
        let ask = |path: &str, name: Option<&str>, body: &[u8]| saves.answer("tenants/t", path, USER, name, body, 1_800_000_000.0).unwrap();
        let call = |path: &str, name: Option<&str>, body: &[u8]| ask(path, name, body).unwrap();
        let named = |n: &str| Msg::new().msg(2, &Fields::new().with(USER_NAME, Value::str(n)).encode());
        let is = |answer: &[u8]| data(answer).get(USER_NAME).cloned();
        assert!(ask(toyohr::CREATE_SAVE, Some("Bia_2"), &Msg::new().msg(3, &named("")).0).is_err());
        assert_eq!(is(&call(toyohr::GET_SAVE, None, &[])), Some(Value::str("Bia_2")));
        call(toyohr::WRITE_SAVE, Some("Bia_2"), &Msg::new().msg(5, &named("Player")).0);
        assert_eq!(is(&call(toyohr::GET_SAVE, None, &[])), Some(Value::str("Bia_2")), "kept, too");
        call(toyohr::CHANGE_USER_NAME, Some("Bia_2"), &Msg::new().bytes(2, "Somebody").0);
        assert_eq!(is(&call(toyohr::GET_SAVE, None, &[])), Some(Value::str("Bia_2")));
        assert_eq!(is(&call(toyohr::GET_SAVE, Some("BiaNew"), &[])), Some(Value::str("BiaNew")), "renamed on Infinity");
    }

    #[test]
    fn a_user_id_names_no_other_file() {
        let dir = Folder::new("names");
        for user in ["", "..", "../x", "a/b", "current"] {
            assert_eq!(Saves::at(dir.0.clone()).answer("tenants/t", toyohr::GET_SAVE, user, None, &[], 1.0).unwrap().unwrap_err().0, 14);
        }
    }
}
