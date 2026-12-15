//! Differential test of effects/combat.rs, effects/agenda.rs and
//! effects/exploration.rs against the TypeScript: compares `usable` and `bot`
//! of every effect, for every player of every recorded state, with what
//! engine-rs/scripts/effectscore_probe.ts computed. Effects that reach a
//! function not yet ported (a `todo!` stub) are skipped and counted.
//!
//! Regenerate the expectations with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/effectscore_probe.ts <copy>/probe/effectscore.jsonl
//! from the repo root.

use std::collections::HashMap;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use serde_json::Value;
use ti4_engine::engine::effects::agenda::agenda_effects;
use ti4_engine::engine::effects::combat::combat_effects;
use ti4_engine::engine::effects::exploration::exploration_effects;
use ti4_engine::engine::effects::{EffectArea, EffectTable};
use ti4_engine::state::{GameState, WindowContext};

fn table<'a>(area: &'a EffectArea, name: &str) -> &'a EffectTable {
    match name {
        "actionCards" => &area.action_cards,
        "abilities" => &area.abilities,
        "notes" => &area.notes,
        "leaders" => &area.leaders,
        "relics" => &area.relics,
        "explorations" => &area.explorations,
        "planets" => &area.planets,
        other => panic!("unknown table {other}"),
    }
}

#[test]
fn effects_core_match_typescript() {
    let probe = Path::new("../probe/effectscore.jsonl");
    if !probe.exists() {
        eprintln!("no probe output at {}; skipped", probe.display());
        return;
    }
    let areas: HashMap<&str, EffectArea> = [
        ("combat", combat_effects()),
        ("agenda", agenda_effects()),
        ("exploration", exploration_effects()),
    ]
    .into_iter()
    .collect();

    // Every effect of the TypeScript tables exists here, and no other.
    let mut ts_keys: HashMap<(String, String), Vec<String>> = HashMap::new();

    std::panic::set_hook(Box::new(|_| {}));
    let mut states: HashMap<String, Vec<String>> = HashMap::new();
    let (mut checked, mut skipped_usable, mut skipped_bot) = (0usize, 0usize, 0usize);
    let mut skipped_by: HashMap<String, usize> = HashMap::new();
    let mut mismatches: Vec<String> = Vec::new();
    let text = fs::read_to_string(probe).expect("probe output");
    for (n, line) in text.lines().enumerate() {
        let entry: Value = serde_json::from_str(line).expect("json");
        let file = entry["file"].as_str().unwrap().to_string();
        let index = entry["line"].as_u64().unwrap() as usize;
        let lines = states.entry(file.clone()).or_insert_with(|| {
            fs::read_to_string(format!("../traces/states/{file}"))
                .expect("states")
                .trim()
                .split('\n')
                .map(String::from)
                .collect()
        });
        let state: GameState = serde_json::from_str(&lines[index]).expect("state");
        let contexts: Vec<WindowContext> = serde_json::from_value(entry["contexts"].clone()).expect("contexts");
        for result in entry["results"].as_array().unwrap() {
            let r = result.as_array().unwrap();
            let (area, tname, key) = (r[0].as_str().unwrap(), r[1].as_str().unwrap(), r[2].as_str().unwrap());
            let id = r[3].as_i64().unwrap() as i32;
            let c = r[4].as_u64().unwrap() as usize;
            if n == 0 {
                let keys = ts_keys.entry((area.to_string(), tname.to_string())).or_default();
                if keys.last().map(String::as_str) != Some(key) {
                    keys.push(key.to_string());
                }
            }
            let Some(effect) = table(&areas[area], tname).get(key) else {
                mismatches.push(format!("{area}.{tname}.{key}: missing"));
                continue;
            };
            let mut context = contexts[c].clone();
            if tname == "notes" {
                if let Some(note) = state.players[&id].promissory_notes.iter().find(|n| n.id == key) {
                    context.note_owner = Some(note.owner);
                }
            }
            let usable = match &effect.usable {
                None => Some(true),
                Some(f) => catch_unwind(AssertUnwindSafe(|| f(&state, id, &context))).ok(),
            };
            let bot = match &effect.bot {
                None => Some(Value::Null),
                Some(f) => catch_unwind(AssertUnwindSafe(|| f(&state, id, &context)))
                    .ok()
                    .map(|t| t.map_or(Value::Null, |t| serde_json::to_value(t).unwrap())),
            };
            let place = format!("{file}:{index} {area}.{tname}.{key} player {id} context {c}");
            match usable {
                None => {
                    skipped_usable += 1;
                    *skipped_by.entry(format!("{key} usable")).or_default() += 1;
                }
                Some(u) => {
                    checked += 1;
                    if Some(u) != r[5].as_bool() {
                        mismatches.push(format!("{place}: usable {u}, TypeScript {}", r[5]));
                    }
                }
            }
            match bot {
                None => {
                    skipped_bot += 1;
                    *skipped_by.entry(format!("{key} bot")).or_default() += 1;
                }
                Some(b) => {
                    checked += 1;
                    if b != r[6] {
                        mismatches.push(format!("{place}: bot {b}, TypeScript {}", r[6]));
                    }
                }
            }
        }
    }
    let _ = std::panic::take_hook();
    for ((area, tname), keys) in &ts_keys {
        let ours: Vec<&str> = table(&areas[area.as_str()], tname).keys().copied().collect();
        if ours != keys.iter().map(String::as_str).collect::<Vec<_>>() {
            mismatches.push(format!("{area}.{tname}: keys {ours:?}, TypeScript {keys:?}"));
        }
    }
    let mut skipped: Vec<_> = skipped_by.into_iter().collect();
    skipped.sort();
    eprintln!("checked {checked}; skipped (unported stubs) usable {skipped_usable}, bot {skipped_bot}: {skipped:?}");
    for m in mismatches.iter().take(40) {
        eprintln!("{m}");
    }
    assert!(mismatches.is_empty(), "{} mismatches", mismatches.len());
}
