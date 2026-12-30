// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 the InkypaintMP contributors. Part of InkypaintMP.
// Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow (AGPL-3.0-or-later + ADDITIONAL-TERMS.md)
//! What is played when: InkypaintMP's own rotation.
//!
//! It follows from the time alone, so every server has the same one, always, with nothing to keep or renew. The game
//! reads battles, shifts and seasons as one set and takes it only when each of them covers the present and the lists
//! go on after it.

use lobby::toyohr::{self, CoopSlot, Ruled, SeasonSlot, VsSlot};
use lobby::value::{Fields, Value};

/// The name of the set. Every list carries it. Change it with the rotation's making, or games keep parts of the old one.
const SET: &str = "inkypaintmp-1";

const VS_SECS: u64 = 2 * 3_600;
/// The turn before the present one, the present one, and ten more: the game holds 12.
const VS_SLOTS: u64 = 12;
/// The game's numbers of the stages.
const VS_STAGES: u32 = 26;

const COOP_SECS: u64 = 40 * 3_600;
const COOP_SLOTS: u64 = 4;
const COOP_STAGES: [u32; 7] = [1, 2, 4, 6, 7, 8, 9];
const COOP_BOSS: &str = "SakelienGiant";
const COOP_REWARD: (&str, u32) = ("Head", 21_010);

const SEASON_SECS: u64 = 92 * 86_400;
/// A row of the game's table of seasons.
pub const SEASON: u32 = 1;

const DAY: u64 = 86_400;
/// There are no festivals, and the game is told of one a year ahead: always as far, so it never begins. The letters are
/// the regions it is for.
pub const FEST: &str = "JUEA-00000";
const FEST_REGIONS: [&str; 4] = ["JP", "US", "EU", "AP"];

/// A client's clock further off than this is not believed.
const CLOCK_SECS: u64 = 86_400;

/// Numbers that look random and are the same for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffled(&mut self, mut of: Vec<u32>) -> Vec<u32> {
        for i in (1..of.len()).rev() {
            of.swap(i, (self.roll() % (i as u64 + 1)) as usize);
        }
        of
    }
}

/// Ten different stages for the five battles of a turn, and a different rule for each of the four ranked ones.
fn vs_slot(number: u64) -> VsSlot {
    let mut dice = Dice(number);
    let stages = dice.shuffled((1..=VS_STAGES).collect());
    let rules = dice.shuffled(vec![1, 2, 3, 4]);
    let pair = |n: usize| [stages[2 * n], stages[2 * n + 1]];
    let ranked = |n: usize| Ruled { rule: rules[n], stages: pair(n + 1) };
    VsSlot {
        number,
        start: number * VS_SECS,
        end: (number + 1) * VS_SECS,
        regular: pair(0),
        ranked: [ranked(0), ranked(1)],
        x: ranked(2),
        league: ranked(3),
    }
}

fn coop_slot(number: u64) -> CoopSlot {
    // Every stage once in seven shifts, in another order each time.
    let round = number / COOP_STAGES.len() as u64;
    let stages = Dice(round).shuffled(COOP_STAGES.to_vec());
    CoopSlot {
        number,
        start: number * COOP_SECS,
        end: (number + 1) * COOP_SECS,
        stage: stages[(number % COOP_STAGES.len() as u64) as usize],
        boss: COOP_BOSS.into(),
        reward: (COOP_REWARD.0.into(), COOP_REWARD.1),
    }
}

/// The game's switches that the server sets.
fn params() -> Fields {
    Fields::new()
        // Without the word the game keeps the matchmaking of its versions before 12.
        .with("XMatchmakeV12", Value::Bool(true))
        // A post for the plaza is kept as a picture and sent here. Without the word the game first shares it on a social
        // network, with a service of the console that Inkypaint lacks: it ends there (2026-12-30).
        .with("IsAbleToSendImageWithoutSns", Value::Bool(true))
}

/// The answer to a call of the game's schedules, if `path` is one.
pub fn answer(tenant: &str, path: &str, body: &[u8], now: f64) -> Option<Vec<u8>> {
    let now = now as u64;
    let at = toyohr::asked_time(path, body).filter(|t| t.abs_diff(now) <= CLOCK_SECS).unwrap_or(now);
    let target = toyohr::target(tenant, body);
    Some(match path {
        toyohr::VS_SCHEDULES => {
            let first = (at / VS_SECS).saturating_sub(1);
            toyohr::vs_schedules(&target, SET, &(first..first + VS_SLOTS).map(vs_slot).collect::<Vec<_>>())
        }
        toyohr::COOP_SCHEDULES => {
            let first = at / COOP_SECS;
            toyohr::coop_schedules(&target, SET, &(first..first + COOP_SLOTS).map(coop_slot).collect::<Vec<_>>())
        }
        toyohr::SEASON_SCHEDULES => {
            let number = at / SEASON_SECS;
            let season = SeasonSlot { number, season: SEASON, start: number * SEASON_SECS, end: (number + 1) * SEASON_SECS };
            toyohr::season_schedules(tenant, SET, &[season])
        }
        toyohr::FEST_SCHEDULE => {
            let open = (now / DAY + 365) * DAY;
            let times = [open, open + 7 * DAY, open + 8 * DAY, open + 9 * DAY, open + 10 * DAY];
            toyohr::fest_schedule(tenant, FEST, &FEST_REGIONS, "default", times)
        }
        // No events.
        toyohr::LEAGUE_SCHEDULES => Vec::new(),
        toyohr::VS_PARAMS => toyohr::vs_params(&target, SET, at / VS_SECS * VS_SECS, &params()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lobby::wire::{self, Msg};
    use std::collections::HashSet;

    const NOW: u64 = 1_798_400_000;

    fn asked(path: &str, at: u64) -> Vec<Vec<u8>> {
        let time = if path == toyohr::LEAGUE_SCHEDULES { 2 } else { 3 };
        let body = Msg::new().bytes(1, "tenants/current/targets/default").msg(time, &wire::seconds(at)).0;
        let got = answer("tenants/t", path, &body, NOW as f64).unwrap();
        wire::repeated_bytes(&got, 2).unwrap().into_iter().map(<[u8]>::to_vec).collect()
    }

    fn time(m: &[u8], field: u32) -> u64 {
        wire::varint_field(wire::bytes_field(m, field).unwrap().unwrap(), 1).unwrap().unwrap()
    }

    /// The present entry and what follows it, without a gap: what the game checks before its lobby opens.
    fn covers(list: &[Vec<u8>], start: u32, end: u32, at: u64, more: usize) {
        let present = list.iter().position(|m| time(m, start) <= at && at < time(m, end)).expect("the present one");
        assert!(list.len() > present + more);
        assert!(list.windows(2).all(|w| time(&w[0], end) == time(&w[1], start)));
    }

    #[test]
    fn every_list_covers_the_present_at_any_time_and_is_of_one_set() {
        for at in (0..400).map(|n| NOW - 80_000 + n * 401) {
            let (vs, coop, season) = (asked(toyohr::VS_SCHEDULES, at), asked(toyohr::COOP_SCHEDULES, at), asked(toyohr::SEASON_SCHEDULES, at));
            covers(&vs, 2, 3, at, 2);
            covers(&coop, 4, 5, at, 2);
            covers(&season, 4, 5, at, 0);
            assert!((5..=12).contains(&vs.len()));
            for (list, field) in [(&vs, 8), (&coop, 3), (&season, 7)] {
                assert!(list.iter().all(|m| wire::str_field(m, field).unwrap().as_deref() == Some(SET)));
            }
        }
        assert!(wire::str_field(&asked(toyohr::VS_SCHEDULES, NOW)[0], 1).unwrap().unwrap().starts_with("tenants/t/targets/default/vsSchedules/"));
    }

    #[test]
    fn a_turn_has_ten_stages_and_four_rules() {
        for n in 249_000..250_000 {
            let s = vs_slot(n);
            let ranked = [s.ranked[0], s.ranked[1], s.x, s.league];
            let stages: HashSet<u32> = ranked.iter().flat_map(|r| r.stages).chain(s.regular).collect();
            assert!(stages.len() == 10 && stages.iter().all(|n| (1..=VS_STAGES).contains(n)));
            assert_eq!(ranked.iter().map(|r| r.rule).collect::<HashSet<_>>(), (1..=4).collect());
        }
    }

    #[test]
    fn a_post_needs_no_social_network() {
        let sent = Fields::decode(wire::bytes_field(&asked(toyohr::VS_PARAMS, NOW)[0], 4).unwrap().unwrap()).unwrap();
        assert_eq!(sent.get("IsAbleToSendImageWithoutSns"), Some(&Value::Bool(true)));
        assert_eq!(sent.get("XMatchmakeV12"), Some(&Value::Bool(true)));
    }

    #[test]
    fn a_clock_that_is_far_off_is_not_believed() {
        assert_eq!(asked(toyohr::VS_SCHEDULES, u64::MAX), asked(toyohr::VS_SCHEDULES, NOW));
        assert_eq!(answer("tenants/t", toyohr::VS_SCHEDULES, &[], NOW as f64).unwrap(), answer("tenants/t", toyohr::VS_SCHEDULES, &[0xff], NOW as f64).unwrap());
    }
}
