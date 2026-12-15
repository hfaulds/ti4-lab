//! Differential test of reactions.rs and effects/general.rs (with the effect
//! helpers and the registry) against the TypeScript: replays what
//! engine-rs/scripts/reactions_probe.ts recorded (see that script).
//!
//! Regenerate the expectations with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/reactions_probe.ts --out <this crate>/../probe/reactions.jsonl
//! from the repo root. Comparisons where the Rust reaches a function another
//! module has not ported yet (`todo!`) are skipped and counted.

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Map, Value};
use ti4_engine::canon::digest;
use ti4_engine::engine::effects::{effects, EffectTable};
use ti4_engine::engine::reactions as r;
use ti4_engine::engine::{GameError, Result};
use ti4_engine::state::{EffectTargets, GameState, PromptBody, Reaction, WindowContext, WindowId};

fn val<T: Serialize + ?Sized>(x: &T) -> Value {
    serde_json::to_value(x).expect("serializes")
}

fn tables() -> [(&'static str, &'static EffectTable); 7] {
    let all = effects();
    [
        ("actionCards", &all.action_cards),
        ("abilities", &all.abilities),
        ("notes", &all.notes),
        ("leaders", &all.leaders),
        ("relics", &all.relics),
        ("explorations", &all.explorations),
        ("planets", &all.planets),
    ]
}

fn table(name: &str) -> &'static EffectTable {
    tables().into_iter().find(|(n, _)| *n == name).expect("table").1
}

/// Runs a mutating function on a copy of the state, catching panics: a
/// `todo!` is reported as such, anything else as a crash.
fn mutate(state: &GameState, f: impl FnOnce(&mut GameState) -> Result<Value>) -> Value {
    let mut s = state.clone();
    let from = s.next_id;
    let outcome = catch_unwind(AssertUnwindSafe(|| f(&mut s)));
    let result = match outcome {
        Ok(Ok(v)) => json!({ "ok": v }),
        Ok(Err(GameError(message))) => json!({ "error": message }),
        Err(payload) => {
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            if message.starts_with("not yet implemented") {
                return json!({ "todo": message });
            }
            return json!({ "crash": message });
        }
    };
    let log: Vec<&str> = s.log.iter().filter(|e| e.id >= from).map(|e| e.text.as_str()).collect();
    json!({ "result": result, "digest": digest(&s), "log": log })
}

struct Tally {
    checked: usize,
    todo: Vec<String>,
    failures: Vec<String>,
    /// Failures by kind: the comparison without its indices, and the outcomes.
    kinds: std::collections::BTreeMap<String, (usize, String)>,
}

/// What kind of outcome a result is, for grouping failures.
fn outcome(v: &Value) -> String {
    if let Some(c) = v.get("crash") {
        return format!("crash {c}");
    }
    match v.get("result") {
        Some(r) if r.get("error").is_some() => format!("error {}", r["error"]),
        Some(_) => "ok".to_string(),
        None => "value".to_string(),
    }
}

impl Tally {
    fn fail(&mut self, what: &str, want: &Value, got: &Value, message: String) {
        let words: Vec<&str> = what.split_whitespace().collect();
        let kind = format!(
            "{} {} | want {} | got {}",
            words.get(1).copied().unwrap_or(""),
            if words.get(1) == Some(&"direct") { words.get(3).copied().unwrap_or("") } else { "" },
            outcome(want),
            outcome(got)
        );
        let entry = self.kinds.entry(kind).or_insert((0, message.clone()));
        entry.0 += 1;
        self.failures.push(message);
    }

    fn compare(&mut self, what: &str, want: &Value, got: &Value) {
        self.checked += 1;
        if let Some(todo) = got.get("todo") {
            self.todo.push(todo.as_str().unwrap_or_default().to_string());
            return;
        }
        if want.get("crash").is_some() {
            if got.get("crash").is_none() {
                let message = format!("{what}: TypeScript crashed ({}), Rust gave {got}", want["crash"]);
                self.fail(what, want, got, message);
            }
            return;
        }
        if want != got {
            let message = match (want.as_array(), got.as_array()) {
                // Lists of keys per context: name only what differs.
                (Some(w), Some(g)) if w.len() == g.len() && w.iter().all(Value::is_array) => {
                    let mut lines = Vec::new();
                    for (i, (w, g)) in w.iter().zip(g).enumerate() {
                        let (w, g) = (w.as_array().unwrap(), g.as_array().unwrap_or(&Vec::new()).clone());
                        let missing: Vec<&Value> = w.iter().filter(|k| !g.contains(k)).collect();
                        let extra: Vec<&Value> = g.iter().filter(|k| !w.contains(k)).collect();
                        if !missing.is_empty() || !extra.is_empty() {
                            lines.push(format!("    [{i}] missing {missing:?} extra {extra:?}"));
                        } else if *w != g {
                            lines.push(format!("    [{i}] same keys, different order"));
                        }
                    }
                    format!("{what}:\n{}", lines.join("\n"))
                }
                _ => format!("{what}:\n    want {want}\n    got  {got}"),
            };
            self.fail(what, want, got, message);
        }
    }
}

fn check_registry(header: &Value, tally: &mut Tally) {
    for (name, table) in tables() {
        let keys: Vec<&str> = table.keys().copied().collect();
        tally.compare(&format!("keys of {name}"), &header["keys"][name], &json!(keys));
        let meta: Vec<Value> = table
            .iter()
            .map(|(k, e)| {
                json!([
                    k,
                    e.windows.as_ref().map_or(Value::Null, |w| val(w)),
                    e.action,
                    e.targets.as_ref().map_or(Value::Null, |t| json!(t)),
                    e.keep
                ])
            })
            .collect();
        tally.compare(&format!("meta of {name}"), &header["meta"][name], &json!(meta));
    }
}

fn probe(state: &GameState, windows: &[(String, WindowId)], want: &Value, what: &str, tally: &mut Tally) {
    let contexts: Vec<WindowContext> = serde_json::from_value(want["contexts"].clone()).expect("contexts");
    for &id in &state.seating {
        let mut found = Map::new();
        for (name, window) in windows {
            for (i, context) in contexts.iter().enumerate() {
                let reactions = r::reactions_for(state, id, *window, context);
                if !reactions.is_empty() {
                    found.insert(format!("{name}|{i}"), val(&reactions));
                }
            }
        }
        let key = id.to_string();
        tally.compare(&format!("{what} reactionsFor {id}"), &want["reactions"][&key], &Value::Object(found));
        tally.compare(
            &format!("{what} componentActions {id}"),
            &want["components"][&key],
            &val(&r::component_actions(state, id)),
        );
        let usable: Vec<Vec<String>> = contexts
            .iter()
            .map(|context| {
                let mut keys = Vec::new();
                for (name, table) in tables() {
                    for (key, effect) in table {
                        let ok = match &effect.usable {
                            Some(usable) => usable(state, id, context),
                            None => true,
                        };
                        if ok {
                            keys.push(format!("{name}:{key}"));
                        }
                    }
                }
                keys
            })
            .collect();
        tally.compare(&format!("{what} usable {id}"), &want["usable"][&key], &json!(usable));
    }
    tally.compare(&format!("{what} pruneWindows"), &want["prune"], &mutate(state, |s| {
        r::prune_windows(s);
        Ok(Value::Null)
    }));
    if want.get("open").is_some() {
        for (i, (name, window)) in windows.iter().enumerate() {
            let got = mutate(state, |s| Ok(json!(r::open_window(s, *window, WindowContext::default(), None, None))));
            tally.compare(&format!("{what} openWindow {name}"), &want["open"][i][1], &got);
        }
    }
    for (i, play) in want["plays"].as_array().expect("plays").iter().enumerate() {
        let player = play["player"].as_i64().unwrap() as i32;
        if let Some(prompt) = play.get("pass") {
            let prompt = prompt.as_i64().unwrap() as i32;
            let got = mutate(state, |s| r::pass_window(s, player, prompt).map(|_| Value::Null));
            tally.compare(&format!("{what} passWindow {i}"), &play["result"], &got);
            continue;
        }
        let reaction: Reaction = serde_json::from_value(play["reaction"].clone()).expect("reaction");
        let prompt = play["promptId"].as_i64().unwrap() as i32;
        let got = mutate(state, |s| {
            r::play_reaction(s, player, reaction.clone(), EffectTargets::default(), Some(prompt)).map(|_| Value::Null)
        });
        tally.compare(&format!("{what} playReaction {i} {reaction:?}"), &play["play"], &got);
        let got = mutate(state, |s| {
            r::play_reaction(s, player, reaction.clone(), EffectTargets::default(), Some(prompt))?;
            let mut n = 0;
            while r::resolve_pending(s)? {
                n += 1;
            }
            Ok(json!(n))
        });
        tally.compare(&format!("{what} playReaction+resolvePending {i} {reaction:?}"), &play["resolve"], &got);
    }
    let effect_prompts: Vec<_> =
        state.prompts.iter().filter(|p| matches!(p.body, PromptBody::Effect { .. })).collect();
    for (i, prompt) in effect_prompts.iter().enumerate() {
        let got = mutate(state, |s| r::answer_effect(s, prompt.player, prompt.id, EffectTargets::default()).map(|_| Value::Null));
        tally.compare(&format!("{what} answerEffect {i}"), &want["answers"][i], &got);
    }
    let Some(direct) = want.get("direct") else { return };
    for (i, direct) in direct.as_array().expect("direct").iter().enumerate() {
        let player = direct["player"].as_i64().unwrap() as i32;
        let name = direct["table"].as_str().unwrap();
        let key = direct["key"].as_str().unwrap();
        let targets: EffectTargets = serde_json::from_value(direct["targets"].clone()).expect("targets");
        let context: WindowContext = serde_json::from_value(direct["context"].clone()).expect("context");
        let effect = table(name).get(key).expect("effect");
        let got = mutate(state, |s| {
            if let Some(play) = &effect.play {
                play(s, player, &targets, &context)?;
            }
            (effect.resolve.as_ref().expect("resolve"))(s, player, &targets, &context)?;
            Ok(Value::Null)
        });
        tally.compare(&format!("{what} direct {i} {name}:{key} by {player} {targets:?} {context:?}"), &direct["result"], &got);
    }
}

#[test]
fn reactions_match_typescript() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../probe/reactions.jsonl");
    let Ok(text) = fs::read_to_string(&file) else {
        eprintln!("no {}; run engine-rs/scripts/reactions_probe.ts", file.display());
        return;
    };
    std::panic::set_hook(Box::new(|_| {}));
    let states_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../traces/states");
    let mut cache: Option<(String, Vec<String>)> = None;
    let mut tally = Tally { checked: 0, todo: Vec::new(), failures: Vec::new(), kinds: Default::default() };
    let mut windows: Vec<(String, WindowId)> = Vec::new();
    let mut states = 0;
    for line in text.lines() {
        let record: Value = serde_json::from_str(line).unwrap();
        let name = record["file"].as_str().unwrap().to_string();
        if name == "registry" {
            windows = record["windows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| (w.as_str().unwrap().to_string(), serde_json::from_value(w.clone()).expect("window")))
                .collect();
            check_registry(&record, &mut tally);
            continue;
        }
        let index = record["line"].as_u64().unwrap() as usize;
        if cache.as_ref().is_none_or(|(n, _)| *n != name) {
            let content = fs::read_to_string(states_dir.join(&name)).unwrap();
            cache = Some((name.clone(), content.lines().map(String::from).collect()));
        }
        let state: GameState = serde_json::from_str(&cache.as_ref().unwrap().1[index]).unwrap();
        probe(&state, &windows, &record["results"], &format!("{name}:{index}"), &mut tally);
        states += 1;
    }
    let _ = std::panic::take_hook();
    let mut todo: Vec<String> = tally.todo.clone();
    todo.sort();
    todo.dedup();
    eprintln!(
        "{states} states, {} comparisons, {} skipped at unported functions: {todo:?}",
        tally.checked,
        tally.todo.len()
    );
    for (kind, (count, example)) in &tally.kinds {
        eprintln!("{count} x {kind}\n  e.g. {example}");
    }
    assert!(
        tally.failures.is_empty(),
        "{} comparisons differ from the TypeScript:\n{}",
        tally.failures.len(),
        tally.failures.iter().take(15).cloned().collect::<Vec<_>>().join("\n")
    );
}
