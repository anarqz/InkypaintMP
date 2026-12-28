// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The players' records: what the game asks for as documents of its battles and shifts, kept beside the saves.
//!
//! The game reads a document, is told there is none, and asks for a first one. It asks again without end while the
//! answer lacks what it needs: with no rating in it, it stayed at "Creating room..." (2026-12-27).

use lobby::toyohr::{self, FirstRecord};
use lobby::value::{Document, Fields, Value};
use lobby::{code, users};

use crate::saves::{Answer, Saves};
use crate::{schedule, TENANT};

/// The names of the four ranked rules in the records: zones, tower, rainmaker, clams.
const RULES: [&str; 4] = ["ar", "lf", "gl", "cl"];
/// Turf war's.
const TURF: &str = "tw";

const RATE: f64 = 1_500.0;
const X_RATE: f64 = 2_000.0;
/// How unsure a first rating is, and how much it moves.
const DEVIATION: f64 = 350.0;
const VOLATILITY: f64 = 0.06;

fn rated(fields: &mut Fields, rule: &str, rate: f64) {
    fields.set(&format!("mmr_initialized_{rule}"), Value::Bool(true));
    fields.set(&format!("mmr_rate_{rule}"), Value::Double(rate));
    fields.set(&format!("mmr_rd_{rule}"), Value::Double(DEVIATION));
    fields.set(&format!("mmr_vol_{rule}"), Value::Double(VOLATILITY));
}

fn x_rated(fields: &mut Fields, rule: &str) {
    for name in ["x_power_initialized", "x_power_is_initial"] {
        fields.set(&format!("{name}_{rule}"), Value::Bool(true));
    }
    for (name, number) in [
        ("x_power", X_RATE), ("x_power_rd", DEVIATION), ("x_power_vol", VOLATILITY),
        ("x_mmr_rate", X_RATE), ("x_mmr_rd", DEVIATION), ("x_mmr_vol", VOLATILITY),
    ] {
        fields.set(&format!("{name}_{rule}"), Value::Double(number));
    }
    fields.set(&format!("x_power_status_{rule}"), Value::Int(0));
}

/// What a first record of the kind `asked` adds to `kept`, what the player has already.
fn begun(asked: &FirstRecord, mut kept: Fields) -> Fields {
    let mut first = Fields::new();
    if asked.coop {
        first = first.with("shift_id", Value::str("")).with("limited_shift_id", Value::str("")).with("mm_disable_limit", Value::Int(0));
        first = first.with("total_grade_point", Value::Int(0)).with("smell", Value::Int(0));
        // A new shift and its grade replace the last one's.
        if let Some(shift) = &asked.shift {
            kept.set("shift_id", Value::str(shift));
        }
        if let Some(grade) = asked.grade {
            kept.set("total_grade_point", Value::Int(grade as i64));
        }
    } else {
        for name in ["udemae", "udemae_point", "best_udemae"] {
            first.set(name, Value::Int(0));
        }
        first.set("is_udemae_reset", Value::Bool(false));
        first.set("season_id", Value::Int(i64::from(schedule::SEASON)));
        if let Some(season) = asked.season {
            kept.set("season_id", Value::Int(season as i64));
        }
        if let Some(rate) = asked.rate {
            rated(&mut first, TURF, if rate.is_finite() { rate } else { RATE });
        }
        for rule in &asked.rules {
            rated(&mut first, RULES[*rule], RATE);
        }
        for rule in &asked.x_rules {
            x_rated(&mut first, RULES[*rule]);
        }
    }
    for (name, value) in first.0 {
        if !kept.contains(&name) {
            kept.set(&name, value);
        }
    }
    kept
}

fn kind(coop: bool) -> &'static str {
    if coop { "CoopUserAttribute" } else { "VsUserAttribute" }
}

/// The game's name of the document `kind` of `user`.
fn name(user: &str, kind: &str) -> String {
    format!("{TENANT}/documents/services/GameRecord/users/{user}/{kind}/Data")
}

impl Saves {
    /// The answer to a first record `{1 attributes, 2 document}`.
    pub fn first_record(&self, user: &str, body: &[u8]) -> Answer {
        let asked = toyohr::first_record(body).map_err(|e| (code::INVALID_ARGUMENT, e.to_string()))?;
        let kind = kind(asked.coop);
        let record = begun(&asked, self.fields(user, kind)?.unwrap_or_default());
        self.keep_fields(user, kind, &record)?;
        Ok(toyohr::initialized(&record, &name(user, kind)))
    }

    /// The document a player asks for `{1 name}`: its own records, or there is none.
    pub fn document(&self, user: &str, body: &[u8], now: u64) -> Answer {
        let asked = lobby::wire::str_field(body, 1).ok().flatten().unwrap_or_default();
        let none = || (code::NOT_FOUND, "no such document".to_owned());
        let path = asked.split_once("/documents/services/GameRecord/users/").ok_or_else(none)?.1;
        let mut parts = path.split('/');
        let (Some(owner), Some(part), Some("Data"), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(none()) };
        let own = owner == "current" || users::same_user(owner, user);
        let kind = [kind(true), kind(false)].into_iter().find(|k| *k == part && own).ok_or_else(none)?;
        let fields = self.fields(user, kind)?.ok_or_else(none)?;
        Ok(Document::new(name(user, kind), fields, now).encode().into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::saves::tests::{Folder, USER};
    use lobby::wire::{self, Msg};

    fn attributes(answer: &[u8], field: u32) -> Fields {
        Fields::decode(wire::bytes_field(answer, field).unwrap().unwrap()).unwrap()
    }

    /// The three requests of the game's own, on its way to "Creating room...".
    #[test]
    fn a_first_record_has_what_it_was_asked_for_and_is_kept() {
        let dir = Folder::new("records");
        let saves = Saves::at(dir.0.clone());
        let user = Msg::new().bytes(1, "tenants/current/users/current");
        let read = |kind: &str| saves.document(USER, &Msg::new().bytes(1, format!("tenants/current/documents/services/GameRecord/users/{USER}/{kind}/Data")).0, 5);
        assert_eq!(read("VsUserAttribute").unwrap_err().0, 5);

        // {6 {1 season, 2 rate}}
        let body = user.clone().msg(6, &Msg::new().varint(1, 1).fixed64(2, 1200.5f64.to_bits()));
        let got = attributes(&saves.first_record(USER, &body.0).unwrap(), 1);
        assert_eq!((got.get("mmr_initialized_tw"), got.get("mmr_rate_tw")), (Some(&Value::Bool(true)), Some(&Value::Double(1200.5))));
        assert_eq!(attributes(&read("VsUserAttribute").unwrap(), 2), got);
        // {7 zones, 11 zones for X}: the rest stays.
        let got = attributes(&saves.first_record(USER, &user.clone().bytes(7, "").bytes(11, "").0).unwrap(), 1);
        assert_eq!((got.get("mmr_rate_ar"), got.get("x_power_ar")), (Some(&Value::Double(RATE)), Some(&Value::Double(X_RATE))));
        assert_eq!(got.get("mmr_rate_tw"), Some(&Value::Double(1200.5)));
        assert!(!got.contains("mmr_rate_cl"));

        // {15 {}}, then {16 {1 shift, 2 kind}}
        let shift = |m: &Msg| attributes(&saves.first_record(USER, &m.0).unwrap(), 1).get("shift_id").cloned();
        assert_eq!(shift(&user.clone().bytes(15, "")), Some(Value::str("")));
        assert_eq!(shift(&user.clone().msg(16, &Msg::new().bytes(1, "20261226080000").bytes(2, "Normal"))), Some(Value::str("20261226080000")));
    }

    #[test]
    fn a_player_reads_its_own_records_only() {
        let dir = Folder::new("others");
        let saves = Saves::at(dir.0.clone());
        saves.first_record(USER, &Msg::new().msg(18, &Msg::new().varint(1, 1)).0).unwrap();
        let other = "00000000-1111-2222-3333-4444444";
        for path in ["GameRecord/users/{}/VsUserAttribute/Data", "Hammer/users/{}/UserAttribute/Data", "GameRecord/users/{}/../Data"] {
            let body = Msg::new().bytes(1, format!("tenants/current/documents/services/{}", path.replace("{}", USER)));
            let own = saves.document(USER, &body.0, 5);
            assert_eq!(own.is_ok(), path.contains("Vs"), "{path}");
            assert_eq!(saves.document(other, &body.0, 5).unwrap_err().0, 5);
        }
    }
}
