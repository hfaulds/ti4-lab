//! Differential test of the tactical.rs and adjust.rs ports against the
//! TypeScript: computes what engine-rs/scripts/tactical_probe.ts computed for
//! each sampled state and compares the JSON.
//!
//! Regenerate the expectations, from the repo root, with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/tactical_probe.ts \
//!     --out engine-rs/engine/tests/data/tactical-probe.jsonl

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Map, Value};
use ti4_engine::actions::{Adjustment, Pool};
use ti4_engine::canon::digest;
use ti4_engine::data;
use ti4_engine::engine::adjust::adjust;
use ti4_engine::engine::tactical as ta;
use ti4_engine::engine::{GameError, Result};
use ti4_engine::state::{GameState, PlayerId, TacticalAction, TacticalStep, UnitType};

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

/// The same list as `adjustmentsFor` in tactical_probe.ts.
fn adjustments_for(state: &GameState, id: PlayerId) -> Vec<Adjustment> {
    use Adjustment as A;
    let player = &state.players[&id];
    let home = &state.systems[&player.home];
    let planet = state
        .planets
        .values()
        .find(|p| p.controller == Some(id))
        .map(|p| p.name.clone())
        .or_else(|| home.planets.first().cloned());
    let home_types: Vec<UnitType> = home.space.get(&id).map(|g| g.keys().copied().collect()).unwrap_or_default();
    let agendas = data::agendas();
    let relics = data::relics();
    let attachments = data::attachments();
    let idx = id as usize;
    let mut list = vec![
        A::TradeGoods { player: id, amount: 2 },
        A::TradeGoods { player: id, amount: -100 },
        A::Commodities { player: id, amount: 1 },
        A::CommandTokens { player: id, pool: Pool::Tactic, amount: -1 },
        A::CommandTokens { player: id, pool: Pool::Fleet, amount: -100 },
        A::VictoryPoints { player: id, amount: 1 },
        A::VictoryPoints { player: id, amount: 20 },
        A::Units { player: id, system: player.home, planet: None, unit: UnitType::Fighter, amount: 2 },
        A::Units { player: id, system: player.home, planet: None, unit: UnitType::Warsun, amount: -1 },
        A::Frontier { system: player.home, present: true },
        A::SystemToken { player: id, system: player.home, present: true },
        A::SystemToken { player: id, system: player.home, present: false },
        A::Wormhole { system: player.home, wormhole: "gamma".into(), present: true },
        A::Wormhole { system: player.home, wormhole: "Alpha".into(), present: false },
        A::Wormhole { system: player.home, wormhole: "zeta".into(), present: true },
        A::Technology { player: id, technology: "gd".into(), owned: true },
        A::Technology {
            player: id,
            technology: player.technologies.first().cloned().unwrap_or_else(|| "nope".into()),
            owned: false,
        },
        A::Technology { player: id, technology: "nope".into(), owned: true },
        A::DiscardActionCard { player: id, card: player.action_cards.first().cloned().unwrap_or_else(|| "nope".into()) },
        A::RelicFragment { player: id, fragment: "cultural".into(), owned: true },
        A::RelicFragment { player: id, fragment: "cultural".into(), owned: false },
        A::Speaker { player: id },
        A::Law { agenda: agendas[idx % agendas.len()].id.clone(), in_play: true, outcome: Some("For".into()) },
        A::Law { agenda: agendas[(idx + 3) % agendas.len()].id.clone(), in_play: false, outcome: None },
        A::Law { agenda: "nope".into(), in_play: true, outcome: None },
        A::Custodians { present: false },
        A::Relic { player: id, relic: Some(relics[idx % relics.len()].id.clone()), owned: true },
        A::Relic {
            player: id,
            relic: Some(player.relics.first().cloned().unwrap_or_else(|| relics[0].id.clone())),
            owned: false,
        },
        A::Relic { player: id, relic: None, owned: true },
        A::Relic { player: id, relic: None, owned: false },
        A::Note { text: format!("  hello from {id}  ") },
        A::Note { text: "   ".into() },
        A::DrawActionCards { player: id, count: 0 },
        A::DrawActionCards { player: id, count: 1 },
        A::DrawSecret { player: id },
        A::Units { player: 99, system: player.home, planet: None, unit: UnitType::Fighter, amount: 1 },
        A::Units { player: id, system: 9999, planet: None, unit: UnitType::Fighter, amount: 1 },
    ];
    for &kind in home_types.iter().take(2) {
        list.push(A::Units { player: id, system: player.home, planet: None, unit: kind, amount: -1 });
        list.push(A::Damage { player: id, system: player.home, planet: None, unit: kind, damaged: 1 });
        list.push(A::Damage { player: id, system: player.home, planet: None, unit: kind, damaged: 50 });
    }
    if let Some(planet) = planet {
        list.push(A::Units {
            player: id,
            system: player.home,
            planet: Some(planet.clone()),
            unit: UnitType::Infantry,
            amount: 2,
        });
        list.push(A::PlanetExhausted { planet: planet.clone(), exhausted: true });
        list.push(A::Attachment {
            planet: planet.clone(),
            attachment: attachments[idx % attachments.len()].id.clone(),
            attached: true,
        });
        list.push(A::Attachment { planet: planet.clone(), attachment: "nope".into(), attached: true });
        list.push(A::PlanetControl { planet, player: None });
    }
    if let Some(objective) = state.public_objectives.first() {
        list.push(A::ScorePublic { player: id, objective: objective.id.clone(), scored: true });
        list.push(A::ScorePublic { player: id, objective: objective.id.clone(), scored: false });
    }
    list.push(A::ScorePublic { player: id, objective: "nope".into(), scored: true });
    list
}

fn probe_state(state: &GameState) -> Value {
    let mut describe = Map::new();
    for &key in state.systems.keys() {
        describe.insert(key.to_string(), attempt(ta::describe_system(state, key).map(|s| json!(s))));
    }
    let mut players = Map::new();
    for &id in &state.seating {
        let mut bombarders = Map::new();
        let mut targets = Map::new();
        for system in state.systems.values() {
            if system.planets.is_empty() {
                continue;
            }
            bombarders.insert(system.key.to_string(), attempt(ta::bombarders(state, id, system.key).map(|g| val(&g))));
            let mut s = state.clone();
            s.tactical = Some(TacticalAction {
                player: id,
                system: system.key,
                step: TacticalStep::Bombardment,
                space_combat: None,
                ground_combat: None,
                invaded: vec![],
                resolved: vec![],
                bombarded: false,
                flags: Some(vec![format!("disable:{id}")]),
                notes_from: None,
                gained: None,
            });
            targets.insert(system.key.to_string(), attempt(ta::bombardment_targets(&s, id).map(|t| val(&t))));
        }
        let adjusted: Vec<Value> = adjustments_for(state, id)
            .into_iter()
            .map(|a| {
                mutate(state, |s| {
                    adjust(s, id, &a)?;
                    Ok(Value::Null)
                })
            })
            .collect();
        players.insert(
            id.to_string(),
            json!({
                "tacticalOf": attempt(ta::tactical_of(state, id).map(|t| val(t))),
                "noTargets": attempt(ta::bombardment_targets(state, id).map(|t| val(&t))),
                "bombarders": bombarders,
                "targets": targets,
                "adjust": adjusted,
            }),
        );
    }
    json!({ "describe": describe, "players": players })
}

/// Paths where two values differ, with both sides, up to `limit`.
fn differences(want: &Value, got: &Value, path: &str, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit || want == got {
        return;
    }
    match (want, got) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => differences(x, y, &format!("{path}.{key}"), out, limit),
                    (x, y) => out.push(format!("{path}.{key}: want {x:?}, got {y:?}")),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                differences(x, y, &format!("{path}[{i}]"), out, limit);
            }
        }
        _ => out.push(format!("{path}: want {want}, got {got}")),
    }
}

#[test]
fn tactical_matches_typescript() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/tactical-probe.jsonl");
    let Ok(text) = fs::read_to_string(&file) else {
        eprintln!("no {}; run engine-rs/scripts/tactical_probe.ts", file.display());
        return;
    };
    let states_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../traces/states");
    let mut cache: Option<(String, Vec<String>)> = None;
    let mut failures: Vec<String> = Vec::new();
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
    assert!(
        failures.is_empty(),
        "{} of {checked} probes differ from the TypeScript:\n{}",
        failures.len(),
        failures.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
    );
    eprintln!("{checked} probes match");
}
