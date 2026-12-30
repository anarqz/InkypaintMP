// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! The players' records: what the game asks for as documents of its battles and shifts. They are documents like the rest
//! ([`crate::documents`]), but the server alone writes them.
//!
//! The game reads a document, is told there is none, and asks for a first one. It asks again without end while the
//! answer lacks what it needs: with no rating in it, it stayed at "Creating room..." (2026-12-27).

use lobby::toyohr::{self, FirstRecord};
use lobby::value::{Fields, Value};
use rusqlite::{params, OptionalExtension};

use crate::db::{self, failed, invalid, Answer, Db};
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

/// The answer to a first record `{1 attributes, 2 document}`. `now` in milliseconds.
pub fn first(db: &Db, user: &str, body: &[u8], now: u64) -> Answer {
    let asked = toyohr::first_record(body).map_err(invalid)?;
    let kind = kind(asked.coop);
    let path = db::record(user, kind);
    let record = db.with(|t| {
        let kept: Option<Vec<u8>> = t.query_row("SELECT fields FROM documents WHERE path = ?1", [&path], |r| r.get(0)).optional().map_err(failed)?;
        if kept.is_none() {
            db.left_behind(user, kind)?;
        }
        let record = begun(&asked, kept.map(|k| Fields::decode(&k)).transpose().map_err(failed)?.unwrap_or_default());
        t.execute(
            "INSERT INTO documents VALUES (?1, ?2, ?3, ?4, ?4) ON CONFLICT (path) DO UPDATE SET fields = excluded.fields, updated = excluded.updated",
            params![path, user, record.encode().0, now as i64],
        )
        .map_err(failed)?;
        Ok(record)
    })?;
    Ok(toyohr::initialized(&record, &format!("{TENANT}/documents/{path}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::USER;
    use crate::documents::Documents;
    use lobby::wire::{self, Msg};
    use lobby::{ugc, Asked};

    fn read(documents: &Documents, user: &str, path: &str) -> Answer {
        let body = Msg::new().bytes(1, format!("tenants/current/documents/services/{path}")).0;
        documents.answer(&Asked { path: ugc::GET_DOCUMENT, user, name: None, body: &body, friends: None, port: 8905 }, 5).unwrap().map(|mut m| m.remove(0))
    }

    fn attributes(answer: &[u8], field: u32) -> Fields {
        Fields::decode(wire::bytes_field(answer, field).unwrap().unwrap()).unwrap()
    }

    /// The three requests of the game's own, on its way to "Creating room...".
    #[test]
    fn a_first_record_has_what_it_was_asked_for_and_is_kept() {
        let documents = Documents::default();
        let first = |body: &[u8]| first(&documents.db, USER, body, 5);
        let user = Msg::new().bytes(1, "tenants/current/users/current");
        let read = |kind: &str| read(&documents, USER, &format!("GameRecord/users/{USER}/{kind}/Data"));
        assert_eq!(read("VsUserAttribute").unwrap_err().0, 5);

        // {6 {1 season, 2 rate}}
        let body = user.clone().msg(6, &Msg::new().varint(1, 1).fixed64(2, 1200.5f64.to_bits()));
        let got = attributes(&first(&body.0).unwrap(), 1);
        assert_eq!((got.get("mmr_initialized_tw"), got.get("mmr_rate_tw")), (Some(&Value::Bool(true)), Some(&Value::Double(1200.5))));
        assert_eq!(attributes(&read("VsUserAttribute").unwrap(), 2), got);
        // {7 zones, 11 zones for X}: the rest stays.
        let got = attributes(&first(&user.clone().bytes(7, "").bytes(11, "").0).unwrap(), 1);
        assert_eq!((got.get("mmr_rate_ar"), got.get("x_power_ar")), (Some(&Value::Double(RATE)), Some(&Value::Double(X_RATE))));
        assert_eq!(got.get("mmr_rate_tw"), Some(&Value::Double(1200.5)));
        assert!(!got.contains("mmr_rate_cl"));

        // {15 {}}, then {16 {1 shift, 2 kind}}
        let shift = |m: &Msg| attributes(&first(&m.0).unwrap(), 1).get("shift_id").cloned();
        assert_eq!(shift(&user.clone().bytes(15, "")), Some(Value::str("")));
        assert_eq!(shift(&user.clone().msg(16, &Msg::new().bytes(1, "20261226080000").bytes(2, "Normal"))), Some(Value::str("20261226080000")));
    }

    #[test]
    fn a_player_reads_its_own_records_only() {
        let documents = Documents::default();
        first(&documents.db, USER, &Msg::new().msg(18, &Msg::new().varint(1, 1)).0, 5).unwrap();
        let other = "00000000-1111-2222-3333-4444444";
        for path in ["GameRecord/users/{}/VsUserAttribute/Data", "Hammer/users/{}/UserAttribute/Data", "GameRecord/users/{}/../Data"] {
            let path = path.replace("{}", USER);
            assert_eq!(read(&documents, USER, &path).is_ok(), path.contains("Vs"), "{path}");
            assert_eq!(read(&documents, other, &path).unwrap_err().0, 5);
        }
    }
}
