//! Differential test of combat.rs against the TypeScript: computes what
//! engine-rs/scripts/combat_probe.ts computed for each sampled state and
//! compares the JSON (tests/data/combat_probe.jsonl).

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};
use ti4_engine::canon::digest;
use ti4_engine::data::{is_ground_force, is_ship};
use ti4_engine::engine::combat::{self as c, Ability, RollOptions, RollResult};
use ti4_engine::engine::helpers::unit_types;
use ti4_engine::engine::{GameError, Result};
use ti4_engine::actions::HitAssignment;
use ti4_engine::state::{GameState, HitSource, Prompt, PromptBody, UnitCounts, UnitType};

fn val<T: Serialize + ?Sized>(x: &T) -> Value {
    serde_json::to_value(x).expect("serializes")
}

fn attempt(result: Result<Value>) -> Value {
    match result {
        Ok(v) => json!({ "ok": v }),
        Err(GameError(message)) => json!({ "error": message }),
    }
}

fn mutate(state: &GameState, f: impl FnOnce(&mut GameState) -> Result<Value>) -> Value {
    let mut s = state.clone();
    let from = s.next_id;
    let result = attempt(f(&mut s));
    let log: Vec<&str> = s.log.iter().filter(|e| e.id >= from).map(|e| e.text.as_str()).collect();
    json!({ "result": result, "digest": digest(&s), "log": log })
}

const ABILITIES: [Ability; 4] = [Ability::Combat, Ability::Afb, Ability::Bombardment, Ability::SpaceCannon];
const SPACE: [HitSource; 6] = [
    HitSource::SpaceCannonOffense,
    HitSource::AntiFighterBarrage,
    HitSource::SpaceCombat,
    HitSource::DestroyShips,
    HitSource::DestroyNonFighterShips,
    HitSource::BarrageAllShips,
];
const GROUND: [HitSource; 3] = [HitSource::GroundCombat, HitSource::Bombardment, HitSource::SpaceCannonDefense];

fn prompt(player: i32, hits: i32, source: HitSource, system: i32, planet: Option<&str>, non_fighter: Option<i32>) -> Prompt {
    Prompt {
        id: 0,
        player,
        group: 0,
        body: PromptBody::AssignHits {
            hits,
            source,
            system,
            planet: planet.map(String::from),
            from: None,
            non_fighter,
        },
    }
}

fn suggest(state: &GameState, p: &Prompt) -> Value {
    attempt(c::suggest_assignment(state, p).map(|a| {
        let destroy: Vec<Value> = a.destroy.iter().map(|(t, n)| json!([val(t), n])).collect();
        json!({ "sustain": val(&a.sustain), "destroy": destroy })
    }))
}

/// `apply_hits` on assignments that destroy nothing, or fail before destroying.
fn applies(state: &GameState, id: i32, key: i32, planet: Option<&str>, sources: &[HitSource], group: &ti4_engine::state::UnitGroup) -> Vec<Value> {
    let types = unit_types(Some(group));
    let mut outs = Vec::new();
    for &source in sources {
        for hits in [1, 2] {
            let p = prompt(id, hits, source, key, planet, None);
            let sustain = c::suggest_assignment(state, &p).map(|a| a.sustain).unwrap_or_default();
            let first: Vec<UnitType> = types.iter().take(1).copied().collect();
            let mut destroy_first = UnitCounts::new();
            if let Some(&t) = types.first() {
                destroy_first.insert(t, group[&t].count + 1);
            }
            let mut destroy_second = UnitCounts::new();
            if types.len() > 1 {
                destroy_second.insert(types[1], 99);
            }
            let assignments = [
                HitAssignment { sustain, destroy: UnitCounts::new() },
                HitAssignment { sustain: first.clone(), destroy: UnitCounts::new() },
                HitAssignment { sustain: [first.clone(), first.clone()].concat(), destroy: UnitCounts::new() },
                HitAssignment { sustain: vec![], destroy: destroy_first },
                HitAssignment { sustain: vec![], destroy: destroy_second },
            ];
            for a in &assignments {
                outs.push(mutate(state, |s| c::apply_hits(s, &p, a).map(|_| Value::Null)));
            }
        }
    }
    outs
}

fn roll_json(r: &RollResult) -> Value {
    json!({ "rolls": val(&r.rolls), "hits": r.hits })
}

fn rolls(s: &mut GameState, id: i32, key: i32) -> Result<Value> {
    let shooters = |s: &GameState, a: Ability| {
        c::shooters_in(s, id, s.systems[&key].space.get(&id), a, |_| true)
    };
    let sh = shooters(s, Ability::Combat);
    let mut r1 = c::roll_ability(s, id, &sh, Ability::Combat, &RollOptions::default());
    let um = |_: &GameState, t: UnitType| if t == UnitType::Fighter { 1 } else { 0 };
    let df = |_: &GameState, t: UnitType| if t == UnitType::Cruiser { Some(2) } else { None };
    let ed = |_: &GameState, t: UnitType| if t == UnitType::Dreadnought { 1 } else { 0 };
    let mut r2 = c::roll_ability(
        s,
        id,
        &sh,
        Ability::Combat,
        &RollOptions {
            modifier: Some(1),
            bonus_dice: Some(1),
            unit_modifier: Some(&um),
            dice_for: Some(&df),
            extra_dice: Some(&ed),
        },
    );
    let sh = shooters(s, Ability::Afb);
    let r3 = c::roll_unit_ability(s, id, &sh, Ability::Afb, &RollOptions::default());
    let sh = shooters(s, Ability::SpaceCannon);
    let r4 = c::roll_unit_ability(
        s,
        id,
        &sh,
        Ability::SpaceCannon,
        &RollOptions { modifier: Some(-1), bonus_dice: Some(1), ..Default::default() },
    );
    let mut misses: Vec<UnitType> = Vec::new();
    let mut on_miss = |r: &ti4_engine::state::CombatRoll| misses.push(r.unit);
    c::reroll_misses(s, &mut r1.rolls, |r| r.unit != UnitType::Fighter, Some(&mut on_miss));
    c::reroll_all(s, &mut r2.rolls);
    let hits: Vec<i32> = r1.rolls.iter().map(|r| c::roll_hits(s, r)).collect();
    Ok(json!({
        "r1": roll_json(&r1), "r2": roll_json(&r2), "r3": roll_json(&r3), "r4": roll_json(&r4),
        "misses": val(&misses), "hits": hits,
    }))
}

fn probe_state(state: &GameState) -> Value {
    let players = state.seating.clone();
    let per_player: Vec<Value> = players
        .iter()
        .map(|&id| {
            json!({
                "plasma": c::plasma_scoring(state, id),
                "perSustain": c::hits_per_sustain(state, id),
                "zgrav": c::zgrav_fights(state, id),
                "enforce": mutate(state, |s| c::enforce_fleet_supply(s, id).map(|_| Value::Null)),
            })
        })
        .collect();
    let mut systems = Vec::new();
    for (&key, system) in &state.systems {
        for &id in &players {
            let Some(group) = system.space.get(&id) else { continue };
            let raw = group;
            let group = Some(group);
            let types = unit_types(group);
            let shooters: Vec<Value> = ABILITIES
                .iter()
                .map(|&a| {
                    let list: Vec<Value> =
                        c::shooters_in(state, id, group, a, |_| true).iter().map(|s| json!([val(&s.kind), s.count])).collect();
                    json!(list)
                })
                .collect();
            let mut suggests = Vec::new();
            for source in SPACE {
                for hits in [1, 3, 7] {
                    for nf in [None, Some(2)] {
                        suggests.push(suggest(state, &prompt(id, hits, source, key, None, nf)));
                    }
                }
            }
            systems.push(json!({
                "key": key,
                "id": id,
                "shooters": shooters,
                "absorbable": [
                    attempt(c::absorbable(state, id, group, is_ship, true, Some(key)).map(|n| json!(n))),
                    attempt(c::absorbable(state, id, group, is_ship, false, Some(key)).map(|n| json!(n))),
                    attempt(c::absorbable(state, id, group, |t| t != UnitType::Fighter, true, None).map(|n| json!(n))),
                ],
                "canSustain": types.iter().map(|&t| json!([
                    attempt(c::can_sustain(state, id, t, Some(key)).map(|b| json!(b))),
                    attempt(c::can_sustain(state, id, t, None).map(|b| json!(b))),
                ])).collect::<Vec<_>>(),
                "naalu": attempt(c::naalu_fighters_land(state, id, key).map(|b| json!(b))),
                "suggest": suggests,
                "rolls": mutate(state, |s| rolls(s, id, key)),
                "excessShips": mutate(state, |s| c::remove_excess_ships(s, key, id).map(|_| Value::Null)),
                "excessCargo": mutate(state, |s| c::remove_excess_cargo(s, key, id).map(|_| Value::Null)),
                "shrunk": mutate(state, |s| {
                    s.players.get_mut(&id).unwrap().pools.fleet = 1;
                    c::enforce_fleet_supply(s, id).map(|_| Value::Null)
                }),
                "unloaded": mutate(state, |s| {
                    s.systems.get_mut(&key).unwrap().space.get_mut(&id).unwrap().shift_remove(&UnitType::Carrier);
                    c::remove_excess_cargo(s, key, id)?;
                    c::remove_excess_ships(s, key, id).map(|_| Value::Null)
                }),
                "apply": applies(state, id, key, None, &[HitSource::SpaceCombat, HitSource::AntiFighterBarrage, HitSource::SpaceCannonOffense, HitSource::DestroyShips], raw),
            }));
        }
    }
    let mut planets = Vec::new();
    for (name, planet) in &state.planets {
        let key = state.systems.iter().find(|(_, s)| s.planets.contains(name)).map_or(0, |(&k, _)| k);
        for &id in &players {
            let Some(group) = planet.units.get(&id) else { continue };
            let raw = group;
            let group = Some(group);
            let mut suggests = Vec::new();
            for source in GROUND {
                for hits in [1, 2, 5] {
                    suggests.push(suggest(state, &prompt(id, hits, source, key, Some(name), None)));
                }
            }
            planets.push(json!({
                "name": name,
                "id": id,
                "canSustain": unit_types(group).iter().map(|&t| attempt(c::can_sustain(state, id, t, None).map(|b| json!(b)))).collect::<Vec<_>>(),
                "absorbable": attempt(c::absorbable(state, id, group, is_ground_force, true, None).map(|n| json!(n))),
                "apply": applies(state, id, key, Some(name), &[HitSource::GroundCombat, HitSource::Bombardment], raw),
                "suggest": suggests,
            }));
        }
    }
    json!({ "perPlayer": per_player, "systems": systems, "planets": planets })
}

fn differences(want: &Value, got: &Value, path: &str, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                differences(v, b.get(k).unwrap_or(&Value::Null), &format!("{path}.{k}"), out, limit);
            }
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                out.push(format!("{path}.{k}: extra"));
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differences(x, y, &format!("{path}[{i}]"), out, limit);
            }
        }
        _ if want == got => {}
        _ => out.push(format!("{path}: want {want}, got {got}")),
    }
}

#[test]
fn combat_matches_typescript() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = fs::read_to_string(dir.join("tests/data/combat_probe.jsonl")).expect("probe file");
    let states_dir = dir.join("../traces/states");
    let mut cache: Option<(String, Vec<String>)> = None;
    let mut failures = Vec::new();
    let mut checked = 0;
    for line in text.lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        let name = record["file"].as_str().unwrap().to_string();
        let index = record["line"].as_u64().unwrap() as usize;
        if cache.as_ref().is_none_or(|(n, _)| *n != name) {
            let content = fs::read_to_string(states_dir.join(&name)).unwrap();
            cache = Some((name.clone(), content.lines().map(String::from).collect()));
        }
        let state: GameState = serde_json::from_str(&cache.as_ref().unwrap().1[index]).unwrap();
        let got = probe_state(&state);
        let mut diffs = Vec::new();
        differences(&record["results"], &got, "", &mut diffs, 8);
        if !diffs.is_empty() {
            failures.push(format!("{name} line {index}:\n  {}", diffs.join("\n  ")));
        }
        checked += 1;
    }
    assert!(checked > 0);
    assert!(failures.is_empty(), "{} of {checked} states differ:\n{}", failures.len(), failures.iter().take(5).cloned().collect::<Vec<_>>().join("\n"));
}
