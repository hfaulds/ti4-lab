//! Replays engine-rs/scripts/agenda_probe.ts's output (probe/agenda_probe.jsonl
//! beside the workspace) through the Rust port of agenda, transactions, setup
//! and testing. Skips when the probe file is missing. Calls that reach a
//! function not ported yet (`todo!`) are skipped and counted.
use std::collections::HashMap;
use std::fs;
use std::panic;
use std::path::PathBuf;

use serde_json::Value;
use ti4_engine::canon::{canonical, digest};
use ti4_engine::engine::agenda as A;
use ti4_engine::engine::setup::{create_game, GamePlayerSetup, GameSetup};
use ti4_engine::engine::testing::{test_map, TEST_SYSTEMS};
use ti4_engine::engine::transactions as X;
use ti4_engine::engine::Result;
use ti4_engine::state::{AgendaState, GameState, Phase, PromissoryNote, TransactionSide};

#[derive(Default)]
struct Tally {
    compared: usize,
    skipped: usize,
    skipped_by: HashMap<String, usize>,
    failures: Vec<String>,
}

impl Tally {
    fn check(&mut self, what: String, ok: bool) {
        self.compared += 1;
        if !ok && self.failures.len() < 40 {
            self.failures.push(what);
        } else if !ok {
            self.failures.push(String::new());
        }
    }
}

enum Run {
    Done(std::result::Result<GameState, String>),
    Skipped(String),
}

fn run(state: &GameState, f: impl FnOnce(&mut GameState) -> Result<()>) -> Run {
    let mut copy = state.clone();
    let result = panic::catch_unwind(panic::AssertUnwindSafe(|| f(&mut copy)));
    match result {
        Ok(Ok(())) => Run::Done(Ok(copy)),
        Ok(Err(e)) => Run::Done(Err(e.0)),
        Err(payload) => {
            let msg = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            if let Some(rest) = msg.strip_prefix("not yet implemented: ") {
                Run::Skipped(rest.to_string())
            } else {
                Run::Done(Err(format!("BUG: {msg}")))
            }
        }
    }
}

/// Compares a TypeScript `mutate` result with the Rust run.
fn compare(t: &mut Tally, what: String, before: &GameState, expected: &Value, f: impl FnOnce(&mut GameState) -> Result<()>) {
    match run(before, f) {
        Run::Skipped(by) => {
            t.skipped += 1;
            *t.skipped_by.entry(by).or_default() += 1;
        }
        Run::Done(Err(msg)) => {
            let ok = expected.get("error").and_then(Value::as_str) == Some(msg.as_str());
            t.check(format!("{what}: rust error {msg:?}, ts {expected}"), ok);
        }
        Run::Done(Ok(after)) => {
            let d = digest(&after);
            let log: Vec<&str> = after.log[before.log.len().min(after.log.len())..].iter().map(|l| l.text.as_str()).collect();
            let ts_log: Vec<&str> = expected
                .get("log")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let ok = expected.get("digest").and_then(Value::as_str) == Some(d.as_str()) && log == ts_log;
            t.check(format!("{what}: rust ok {log:?}, ts {expected}"), ok);
        }
    }
}

fn setup_from(json: &Value) -> GameSetup {
    GameSetup {
        players: json["players"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| GamePlayerSetup {
                id: p["id"].as_i64().unwrap() as i32,
                name: p["name"].as_str().unwrap().to_string(),
                faction: serde_json::from_value(p["faction"].clone()).unwrap(),
                faction_variant: p.get("factionVariant").map(|v| serde_json::from_value(v.clone()).unwrap()),
                color: p.get("color").and_then(Value::as_str).map(str::to_string),
                speaker_order: p["speakerOrder"].as_i64().unwrap() as i32,
            })
            .collect(),
        map: serde_json::from_value(json["map"].clone()).unwrap(),
        options: serde_json::from_value(json["options"].clone()).unwrap(),
        seed: json["seed"].as_i64().unwrap() as i32,
    }
}

fn note(v: &Value) -> PromissoryNote {
    serde_json::from_value(v.clone()).unwrap()
}

#[test]
fn agenda_probe() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let path = root.join("probe/agenda_probe.jsonl");
    let Ok(text) = fs::read_to_string(&path) else {
        eprintln!("skipping: {} not found", path.display());
        return;
    };
    let mut t = Tally::default();
    let mut files: HashMap<String, Vec<String>> = HashMap::new();

    for line in text.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        match v["kind"].as_str().unwrap() {
            "setup" => {
                let setup = setup_from(&v["setup"]);
                let what = format!("setup seed {} {:?}", setup.seed, setup.options.expansions);
                match (create_game(&setup), v.get("problem")) {
                    (Err(e), Some(p)) => t.check(format!("{what}: {e} vs {p}"), p.as_str() == Some(e.0.as_str())),
                    (Ok(state), None) => {
                        let ours = canonical(&state);
                        let theirs = canonical(&v["created"]);
                        if ours != theirs {
                            let a: Value = serde_json::from_str(&ours).unwrap();
                            let b: Value = serde_json::from_str(&theirs).unwrap();
                            let diff: Vec<String> = a
                                .as_object()
                                .unwrap()
                                .keys()
                                .filter(|k| a[*k] != b[*k])
                                .cloned()
                                .collect();
                            t.check(format!("{what}: created differs in {diff:?}"), false);
                        } else {
                            t.check(what, true);
                        }
                    }
                    (r, p) => t.check(format!("{what}: rust {:?} vs ts problem {p:?}", r.err()), false),
                }
            }
            "testMap" => {
                let n = v["players"].as_i64().unwrap() as i32;
                let ok = canonical(&test_map(n, &TEST_SYSTEMS)) == canonical(&v["map"]);
                t.check(format!("testMap {n}"), ok);
            }
            "state" => {
                let file = v["file"].as_str().unwrap().to_string();
                let index = v["index"].as_u64().unwrap() as usize;
                let lines = files.entry(file.clone()).or_insert_with(|| {
                    fs::read_to_string(root.join("traces/states").join(&file))
                        .unwrap()
                        .lines()
                        .map(str::to_string)
                        .collect()
                });
                let state: GameState = serde_json::from_str(&lines[index]).unwrap();
                let at = format!("{file}:{index}");

                for o in v["outcomes"].as_array().unwrap() {
                    let card = o["card"].as_str().unwrap();
                    let ours = serde_json::to_value(A::agenda_outcomes(&state, card)).unwrap();
                    t.check(format!("{at} outcomes {card}: {ours} vs {}", o["outcomes"]), ours == o["outcomes"]);
                }
                let tally: Vec<(String, i32)> = A::tally_votes(&state).into_iter().collect();
                let ours = serde_json::to_value(&tally).unwrap();
                t.check(format!("{at} tally {ours} vs {}", v["tally"]), ours == v["tally"]);
                for b in v["byName"].as_array().unwrap() {
                    let ours = A::player_by_name(&state, b["name"].as_str());
                    t.check(format!("{at} byName {b}"), serde_json::to_value(ours).unwrap() == b["id"]);
                }
                for e in v["nextEffects"].as_array().unwrap() {
                    let kind = serde_json::from_value(e["kind"].clone()).unwrap();
                    let players: Option<Vec<i32>> = serde_json::from_value(e["players"].clone()).unwrap();
                    compare(&mut t, format!("{at} nextEffects {e}"), &state, &e["result"], |s| {
                        s.next_strategy_effects =
                            Some(vec![ti4_engine::state::NextStrategyEffect { kind, players: players.clone() }]);
                        A::apply_next_strategy_effects(s);
                        Ok(())
                    });
                }
                for d in v["discardLaw"].as_array().unwrap() {
                    let law = d["law"].as_str().unwrap();
                    compare(&mut t, format!("{at} discardLaw {law}"), &state, &d["result"], |s| {
                        A::discard_law(s, law);
                        Ok(())
                    });
                }
                compare(&mut t, format!("{at} resolveFor"), &state, &v["resolveFor"], |s| {
                    if s.agenda.as_ref().is_some_and(|a| a.card.is_some()) {
                        A::resolve_agenda(s, "For");
                    }
                    Ok(())
                });
                for n in v["notes"].as_array().unwrap() {
                    let id = n["id"].as_i64().unwrap() as i32;
                    let pn = note(&n["note"]);
                    let op = n["op"].as_str().unwrap();
                    compare(&mut t, format!("{at} note {op} {id} {pn:?}"), &state, &n["result"], |s| match op {
                        "play" => X::play_promissory_note(s, id, &pn),
                        "return" => X::return_promissory_note(s, id, &pn),
                        _ => X::receive_note(s, id, pn.clone()),
                    });
                }
                for d in v["deals"].as_array().unwrap() {
                    if let Some(answer) = d.get("answer") {
                        let tid = answer.as_i64().unwrap() as i32;
                        let who = d["who"].as_i64().unwrap() as i32;
                        let accept = d["accept"].as_bool().unwrap();
                        compare(&mut t, format!("{at} answer {d}"), &state, &d["result"], |s| {
                            X::answer_transaction(s, who, tid, accept)
                        });
                        continue;
                    }
                    let from = d["from"].as_i64().unwrap() as i32;
                    let to = d["to"].as_i64().unwrap() as i32;
                    let give: TransactionSide = serde_json::from_value(d["give"].clone()).unwrap();
                    let receive: TransactionSide = serde_json::from_value(d["receive"].clone()).unwrap();
                    compare(&mut t, format!("{at} deal {d}"), &state, &d["result"], |s| {
                        X::propose_transaction(s, from, to, &give, &receive)?;
                        let offer = s.transactions.last().filter(|o| o.from == from && o.to == to).map(|o| o.id);
                        if let Some(offer) = offer {
                            X::answer_transaction(s, to, offer, true)?;
                        }
                        Ok(())
                    });
                }
                for r in v.get("resolved").and_then(Value::as_array).into_iter().flatten() {
                    let agenda: AgendaState = serde_json::from_value(r["agenda"].clone()).unwrap();
                    let card = agenda.card.clone().unwrap();
                    compare(&mut t, format!("{at} resolve {card}"), &state, &r["result"], |s| {
                        s.phase = Phase::Agenda;
                        s.agenda = Some(agenda.clone());
                        A::continue_agenda_phase(s).map(|_| ())
                    });
                }
            }
            other => panic!("unknown probe kind {other}"),
        }
    }

    let mut skipped: Vec<_> = t.skipped_by.iter().collect();
    skipped.sort_by(|a, b| b.1.cmp(a.1));
    eprintln!("agenda probe: {} compared, {} skipped ({skipped:?}), {} failed", t.compared, t.skipped, t.failures.len());
    for f in t.failures.iter().filter(|f| !f.is_empty()) {
        eprintln!("  {}", &f[..f.len().min(600)]);
    }
    assert!(t.failures.is_empty(), "{} probe mismatches", t.failures.len());
}
