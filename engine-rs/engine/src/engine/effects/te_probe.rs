//! Differential test of the expansion effects (leaders.rs, pok.rs, te.rs)
//! against the TypeScript: computes what engine-rs/scripts/effectsexp_probe.ts
//! recorded (see that script) and compares. Calls that reach a function
//! another module has not ported yet (`todo!`) are skipped and counted.
//!
//! Regenerate the expectations, from the repo root, with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/effectsexp_probe.ts --out <engine-rs>/probe/effectsexp.jsonl
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use serde_json::{json, Value};

use crate::canon::digest;
use crate::data::{explorations, ExplorationResolution};
use crate::engine::effects::leaders::leader_effects;
use crate::engine::effects::pok::tables;
use crate::engine::effects::te::te_effects;
use crate::engine::effects::{Effect, EffectArea, EffectTable};
use crate::engine::GameError;
use crate::state::{Expansion, GameState, PlayerId, UnitType, WindowContext};

enum Outcome<T> {
    Done(T),
    /// A panic: "X", as a TypeScript exception.
    Threw,
    /// Reached a function another module has not ported yet.
    Stub,
}

fn attempt<T>(f: impl FnOnce() -> T) -> Outcome<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Outcome::Done(v),
        Err(payload) => {
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            if message.starts_with("not yet implemented") {
                Outcome::Stub
            } else {
                Outcome::Threw
            }
        }
    }
}

fn enrich(state: &mut GameState) {
    state.options.expansions = vec![Expansion::Pok, Expansion::Te];
    state.turn_ending = Some(state.active_player.unwrap_or(state.seating[0]));
    state.expedition = Some(vec![Some(state.seating[1]), None, None, None, None, None]);
    for system in state.systems.values_mut() {
        if system.planets.is_empty() && system.home_of.is_none() {
            system.frontier = true;
        }
    }
    let fragments: Vec<String> = explorations()
        .iter()
        .filter(|e| e.resolution == ExplorationResolution::Fragment)
        .map(|e| e.id.clone())
        .collect();
    for (i, p) in state.seating.clone().into_iter().enumerate() {
        let player = state.players.get_mut(&p).unwrap();
        player.relic_fragments = fragments[..(2 + i % 2).min(fragments.len())].to_vec();
        player.commodities = player.commodity_limit;
        player.trade_goods += 3;
    }
    let (a, b, c) = (state.seating[0], state.seating[1], state.seating[2]);
    state.players.get_mut(&a).unwrap().edict_tokens = Some(vec![b, c, b]);
}

fn contexts(state: &GameState, q: PlayerId) -> Vec<WindowContext> {
    let index = state.seating.iter().position(|&p| p == q).unwrap();
    let next = state.seating[(index + 1) % state.seating.len()];
    let home = state.players[&q].home;
    let planet = state.systems.get(&home).and_then(|s| s.planets.first().cloned());
    let active = state.tactical.as_ref().map_or(home, |t| t.system);
    vec![
        WindowContext::default(),
        WindowContext { player: Some(q), ..Default::default() },
        WindowContext {
            player: Some(q),
            system: Some(home),
            planet: planet.clone(),
            unit: Some(UnitType::Infantry),
            amount: Some(2),
            players: Some(vec![q, next]),
            cards: planet.clone().map(|p| vec![p]),
            ..Default::default()
        },
        WindowContext {
            player: Some(next),
            system: Some(home),
            planet,
            unit: Some(UnitType::Cruiser),
            card: state.decks.action_cards.discard.last().cloned(),
            reference: state.prompts.first().map(|p| p.id),
            note_owner: Some(next),
            ..Default::default()
        },
        WindowContext { player: Some(next), system: Some(active), players: Some(vec![next, q]), ..Default::default() },
    ]
}

fn effects() -> Vec<(String, Effect)> {
    let pok = EffectArea {
        action_cards: tables::action_cards(),
        abilities: tables::abilities(),
        notes: tables::notes(),
        ..Default::default()
    };
    let mut list = Vec::new();
    for area in [leader_effects(), pok, te_effects()] {
        let tables: [(&str, EffectTable); 7] = [
            ("actionCards", area.action_cards),
            ("abilities", area.abilities),
            ("notes", area.notes),
            ("leaders", area.leaders),
            ("relics", area.relics),
            ("explorations", area.explorations),
            ("planets", area.planets),
        ];
        for (table, entries) in tables {
            for (id, effect) in entries {
                list.push((format!("{table}:{id}"), effect));
            }
        }
    }
    list
}

#[derive(Default)]
struct Tally {
    compared: usize,
    stubbed: usize,
    mismatches: Vec<String>,
}

impl Tally {
    fn check(&mut self, what: impl FnOnce() -> String, want: &Value, got: Outcome<Value>) {
        match got {
            Outcome::Stub => self.stubbed += 1,
            Outcome::Threw => self.compare(what, want, &json!("X")),
            Outcome::Done(v) => self.compare(what, want, &v),
        }
    }

    fn compare(&mut self, what: impl FnOnce() -> String, want: &Value, got: &Value) {
        self.compared += 1;
        if want != got {
            self.mismatches.push(format!("{}: want {want}, got {got}", what()));
        }
    }
}

#[test]
fn expansion_effects_match_typescript() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../probe/effectsexp.jsonl");
    let Ok(text) = fs::read_to_string(&file) else {
        eprintln!("skipping: {} not found (run engine-rs/scripts/effectsexp_probe.ts)", file.display());
        return;
    };
    let states_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../traces/states");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let effects = effects();
    let names: Vec<&str> = effects.iter().map(|(n, _)| n.as_str()).collect();
    let want_names: Vec<&str> = header["effects"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(names, want_names, "effect tables differ");

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let (mut usable, mut bots, mut runs) = (Tally::default(), Tally::default(), Tally::default());
    let mut cache: Option<(String, Vec<String>)> = None;
    let mut ran = std::collections::BTreeSet::new();
    for line in lines {
        let expected: Value = serde_json::from_str(line).unwrap();
        let file = expected["file"].as_str().unwrap().to_string();
        if cache.as_ref().is_none_or(|(f, _)| *f != file) {
            let content = fs::read_to_string(states_dir.join(&file)).unwrap();
            cache = Some((file.clone(), content.lines().map(str::to_string).collect()));
        }
        let index = expected["line"].as_u64().unwrap() as usize;
        let mut state: GameState = serde_json::from_str(&cache.as_ref().unwrap().1[index]).unwrap();
        enrich(&mut state);
        let at = |what: String| format!("{file}:{index} {what}");

        let mut i = 0;
        for (name, effect) in &effects {
            for &q in &state.seating {
                for (c, context) in contexts(&state, q).iter().enumerate() {
                    let what = || at(format!("{name} q={q} c={c}"));
                    let got = match &effect.usable {
                        Some(f) => attempt(|| json!(f(&state, q, context))),
                        None => Outcome::Done(Value::Null),
                    };
                    usable.check(|| format!("usable {}", what()), &expected["usable"][i], got);
                    let got = match &effect.bot {
                        Some(f) => attempt(|| f(&state, q, context).map_or(Value::Null, |t| serde_json::to_value(t).unwrap())),
                        None => Outcome::Done(Value::Null),
                    };
                    bots.check(|| format!("bot {}", what()), &expected["bots"][i], got);
                    i += 1;
                }
            }
        }

        for run in expected["runs"].as_array().unwrap() {
            let name = run["name"].as_str().unwrap();
            let q = run["q"].as_i64().unwrap() as PlayerId;
            let c = run["c"].as_u64().unwrap() as usize;
            let effect = &effects.iter().find(|(n, _)| n == name).unwrap().1;
            let context = &contexts(&state, q)[c];
            let what = || at(format!("run {name} q={q} c={c}"));
            let targets = match attempt(|| effect.bot.as_ref().unwrap()(&state, q, context)) {
                Outcome::Done(Some(t)) => t,
                Outcome::Stub => {
                    runs.stubbed += 1;
                    continue;
                }
                _ => {
                    runs.compare(what, run, &json!("no targets"));
                    continue;
                }
            };
            let mut s = state.clone();
            let from = s.next_id;
            let result = attempt(|| {
                if let Some(play) = &effect.play {
                    play(&mut s, q, &targets, context)?;
                }
                effect.resolve.as_ref().unwrap()(&mut s, q, &targets, context)
            });
            let got = match result {
                Outcome::Stub => Outcome::Stub,
                Outcome::Threw => Outcome::Done(json!({ "result": "X", "digest": null, "log": null })),
                Outcome::Done(r) => {
                    let result = match r {
                        Ok(()) => json!("ok"),
                        Err(GameError(message)) => json!({ "error": message }),
                    };
                    let log: Vec<&str> = s.log.iter().filter(|e| e.id >= from).map(|e| e.text.as_str()).collect();
                    Outcome::Done(json!({ "result": result, "digest": digest(&s), "log": log }))
                }
            };
            if !matches!(got, Outcome::Stub) {
                ran.insert(name.to_string());
            }
            let want = json!({ "result": run["result"], "digest": run["digest"], "log": run["log"] });
            runs.check(what, &want, got);
        }
    }
    std::panic::set_hook(hook);

    for (label, tally) in [("usable", &usable), ("bot", &bots), ("run", &runs)] {
        eprintln!(
            "{label}: {} compared, {} skipped at unported functions, {} mismatches",
            tally.compared,
            tally.stubbed,
            tally.mismatches.len()
        );
        for m in tally.mismatches.iter().take(15) {
            eprintln!("  {m}");
        }
    }
    eprintln!("effects run through play and resolve: {}", ran.into_iter().collect::<Vec<_>>().join(", "));
    assert!(
        usable.mismatches.is_empty() && bots.mismatches.is_empty() && runs.mismatches.is_empty(),
        "expansion effects differ from the TypeScript"
    );
}
