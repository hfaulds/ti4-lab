//! Differential test of odds.rs against the TypeScript: each line of
//! tests/data/combat_probe_odds.jsonl holds inputs and the TypeScript result
//! (engine-rs/scripts/combat_probe_odds.ts). Floats must match exactly, and
//! survivors in the same order with keys in the same order.

use serde::Deserialize;
use ti4_engine::engine::odds::{ground_combat_odds, space_combat_odds, CombatOdds, FleetOutcome, OddsOptions, OddsSide};
use ti4_engine::state::{UnitCounts, UnitType};

#[derive(Deserialize)]
struct Case {
    kind: String,
    attacker: OddsSide,
    defender: OddsSide,
    options: OddsOptions,
    result: CombatOdds,
}

fn ordered(c: &UnitCounts) -> Vec<(UnitType, i32)> {
    c.iter().map(|(&k, &v)| (k, v)).collect()
}

fn same_outcomes(a: &[FleetOutcome], b: &[FleetOutcome]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            ordered(&x.units) == ordered(&y.units)
                && ordered(&x.damaged) == ordered(&y.damaged)
                && x.probability.to_bits() == y.probability.to_bits()
        })
}

#[test]
fn odds_match_typescript() {
    let text = include_str!("data/combat_probe_odds.jsonl");
    let mut n = 0;
    for (i, line) in text.lines().filter(|l| !l.is_empty()).enumerate() {
        let case: Case = serde_json::from_str(line).expect("parses");
        let got = if case.kind == "space" {
            space_combat_odds(&case.attacker, &case.defender, &case.options)
        } else {
            ground_combat_odds(&case.attacker, &case.defender, &case.options)
        };
        let want = &case.result;
        assert_eq!(got.attacker_wins.to_bits(), want.attacker_wins.to_bits(), "case {i} attackerWins");
        assert_eq!(got.defender_wins.to_bits(), want.defender_wins.to_bits(), "case {i} defenderWins");
        assert_eq!(got.draw.to_bits(), want.draw.to_bits(), "case {i} draw");
        assert!(same_outcomes(&got.attacker_survivors, &want.attacker_survivors), "case {i} attackerSurvivors");
        assert!(same_outcomes(&got.defender_survivors, &want.defender_survivors), "case {i} defenderSurvivors");
        n += 1;
    }
    assert!(n >= 100);
}
