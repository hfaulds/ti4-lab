//! Differential test of the flow modules (phases, strategic, technology,
//! objectives) against the TypeScript engine: computes what
//! engine-rs/scripts/flow_probe.ts computed for each sampled state (see that
//! script) and compares the JSON.
//!
//! Regenerate the expectations with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/flow_probe.ts --out engine-rs/engine/tests/flow_probe.jsonl
//! from the repo root.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value};
use ti4_engine::actions::{ObjectivePayment, Research, TokenPayment};
use ti4_engine::canon::digest;
use ti4_engine::data::{self, ObjectivePhase, INFINITY};
use ti4_engine::engine::board::{controlled_planets, planet_tech_specialties};
use ti4_engine::engine::economy::Currency;
use ti4_engine::engine::objectives as o;
use ti4_engine::engine::payment::find_payment;
use ti4_engine::engine::phases as p;
use ti4_engine::engine::strategic as s;
use ti4_engine::engine::technology as t;
use ti4_engine::engine::{GameError, Result};
use ti4_engine::state::{CommandPools, Duress, FactionId, GameState, LastPick};

fn val<T: Serialize + ?Sized>(x: &T) -> Value {
    serde_json::to_value(x).expect("serializes")
}

fn inf(n: i32) -> Value {
    if n == INFINITY {
        Value::Null
    } else {
        json!(n)
    }
}

fn attempt(result: Result<Value>) -> Value {
    match result {
        Ok(v) => json!({ "ok": v }),
        Err(GameError(message)) => json!({ "error": message }),
    }
}

fn unit(result: Result<()>) -> Value {
    attempt(result.map(|()| Value::Null))
}

fn mutate(state: &GameState, f: impl FnOnce(&mut GameState) -> Result<Value>) -> Value {
    let mut s = state.clone();
    let from = s.next_id;
    let result = attempt(f(&mut s));
    let log: Vec<&str> = s.log.iter().filter(|e| e.id >= from).map(|e| e.text.as_str()).collect();
    json!({ "result": result, "digest": digest(&s), "log": log })
}

const PHASES: [ObjectivePhase; 3] = [ObjectivePhase::Status, ObjectivePhase::Action, ObjectivePhase::Agenda];

fn payment_for(state: &GameState, id: i32, objective: &str) -> Option<ObjectivePayment> {
    let cost = o::objective_status(state, id, objective).cost?;
    let mut payment = ObjectivePayment::default();
    let player = &state.players[&id];
    if let Some(r) = cost.resources.filter(|&r| r != 0) {
        payment.resources = find_payment(state, id, r, Currency::Resources);
    }
    if let Some(i) = cost.influence.filter(|&i| i != 0) {
        payment.influence = find_payment(state, id, i, Currency::Influence);
    }
    if let Some(tg) = cost.trade_goods.filter(|&t| t != 0) {
        payment.trade_goods = Some(tg);
    }
    if let Some(tokens) = cost.tokens.filter(|&t| t != 0) {
        let tactic = tokens.min(player.pools.tactic);
        payment.tokens = Some(TokenPayment { tactic, strategy: tokens - tactic });
    }
    if let Some(n) = cost.action_cards.filter(|&n| n != 0) {
        payment.action_cards = Some(player.action_cards.iter().take(n as usize).cloned().collect());
    }
    if let Some(n) = cost.relic_fragments.filter(|&n| n != 0) {
        payment.relic_fragments = Some(player.relic_fragments.iter().take(n as usize).cloned().collect());
    }
    Some(payment)
}

fn probe_state(state: &GameState) -> Value {
    let players = state.seating.clone();
    let objective_ids: Vec<&str> = data::objectives().iter().map(|o| o.id.as_str()).collect();
    let read = json!({
        "cardsPerPlayer": p::cards_per_player(state),
        "availableStrategyCards": p::available_strategy_cards(state),
        "fleetPoolLimit": inf(s::fleet_pool_limit(state)),
        "strategyKinds": data::strategy_cards().iter().map(|c| s::strategy_kind(&c.id)).collect::<Vec<_>>(),
        "requireObjectivePhase": objective_ids.iter().map(|o| {
            PHASES.iter().map(|&ph| unit(o::require_objective_phase(o, ph))).collect::<Vec<_>>()
        }).collect::<Vec<_>>(),
        "players": players.iter().map(|&id| json!({
            "actionsAllowed": p::actions_allowed(state, id),
            "requireTurn": unit(p::require_turn(state, id)),
            "requireAction": unit(p::require_action(state, id)),
            "ownedColors": t::owned_colors(state, id).iter().map(|(c, n)| json!([val(c), n])).collect::<Vec<_>>(),
            "researchable": t::researchable_technologies(state, id).iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
            "missing": data::technologies().iter().map(|tech| val(&t::missing_prerequisites(state, id, &tech.id))).collect::<Vec<_>>(),
            "status": objective_ids.iter().map(|ob| val(&o::objective_status(state, id, ob))).collect::<Vec<_>>(),
            "progress": objective_ids.iter().map(|ob| val(&o::objective_progress(state, id, ob))).collect::<Vec<_>>(),
            "scorable": PHASES.iter().map(|&ph| o::scorable_objectives(state, id, ph)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });

    let player_mutations: Vec<Value> = players
        .iter()
        .map(|&id| {
            let mut scorable: Vec<String> = Vec::new();
            for ph in PHASES {
                for ob in o::scorable_objectives(state, id, ph) {
                    if !scorable.contains(&ob) {
                        scorable.push(ob);
                    }
                }
            }
            let score: Vec<Value> = scorable
                .iter()
                .map(|ob| {
                    let payment = payment_for(state, id, ob);
                    json!({
                        "objective": ob,
                        "bare": mutate(state, |s| o::score_objective(s, id, ob, None).map(|()| Value::Null)),
                        "paid": mutate(state, |s| o::score_objective(s, id, ob, payment.as_ref()).map(|()| Value::Null)),
                    })
                })
                .collect();
            let publics: Vec<String> =
                state.public_objectives.iter().filter(|o| o.revealed).map(|o| o.id.clone()).collect();
            let secrets = state.players[&id].secret_objectives.clone();
            let public = publics.first().map(String::as_str);
            let payment = payment_for(state, id, public.unwrap_or(""));
            let status = mutate(state, |s| {
                p::score_status_objectives(s, id, public, secrets.first().map(String::as_str), payment.as_ref(), None)
                    .map(|()| Value::Null)
            });
            let status_none =
                mutate(state, |s| p::score_status_objectives(s, id, None, None, None, None).map(|()| Value::Null));
            let pools = state.players[&id].pools.clone();
            let redistribute = vec![
                mutate(state, |s| {
                    p::redistribute(s, id, 2, &CommandPools { tactic: pools.tactic + 2, ..pools.clone() })
                        .map(|()| Value::Null)
                }),
                mutate(state, |s| {
                    p::redistribute(s, id, 3, &CommandPools { strategy: pools.strategy + 3, ..pools.clone() })
                        .map(|()| Value::Null)
                }),
                mutate(state, |s| {
                    p::redistribute(s, id, 2, &CommandPools { tactic: pools.tactic + 5, ..pools.clone() })
                        .map(|()| Value::Null)
                }),
                mutate(state, |s| {
                    p::redistribute(s, id, 1, &CommandPools { fleet: pools.fleet + 1, tactic: -1, ..pools.clone() })
                        .map(|()| Value::Null)
                }),
            ];
            let ready: Vec<String> = controlled_planets(state, id)
                .into_iter()
                .filter(|pl| !pl.exhausted && !planet_tech_specialties(state, &pl.name).is_empty())
                .map(|pl| pl.name.clone())
                .collect();
            let mut research = Vec::new();
            let mut candidates: Vec<String> = state.players[&id].technologies.iter().take(1).cloned().collect();
            candidates.extend(t::researchable_technologies(state, id).iter().map(|t| t.id.clone()));
            for (i, tech) in candidates.iter().enumerate() {
                let mut requests = vec![json!({ "technology": tech }), json!({ "technology": tech, "skips": ready })];
                if i < 6 {
                    requests.push(json!({ "technology": tech, "skips": ready.iter().take(1).collect::<Vec<_>>(), "useAida": true, "prophetsTears": true }));
                }
                for request in requests {
                    let parsed: Research = serde_json::from_value(request.clone()).unwrap();
                    // Only failures (and the Nekro) are recorded, as in the TypeScript.
                    // A success opens a window, which may not be ported yet: a
                    // panic there means the research got that far.
                    let dry = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        t::research(&mut state.clone(), id, &parsed).is_err()
                    }));
                    let fails = dry.unwrap_or(false) || state.players[&id].faction == FactionId::Nekro;
                    if fails {
                        let mut result = mutate(state, |s| t::research(s, id, &parsed).map(|()| Value::Null));
                        result.as_object_mut().unwrap().insert("request".into(), request);
                        research.push(result);
                    }
                }
            }
            let duress = mutate(state, |s| {
                let other = *s.seating.iter().find(|&&q| q != id).unwrap();
                s.duress = Some(Duress { player: id, by: other });
                p::break_duress(s, id, false);
                Ok(Value::Null)
            });
            json!({ "score": score, "status": status, "statusNone": status_none, "redistribute": redistribute, "research": research, "duress": duress })
        })
        .collect();

    let mutations = json!({
        "players": player_mutations,
        "achievements": mutate(state, |s| {
            for id in s.seating.clone() {
                let secrets = s.players[&id].secret_objectives.clone();
                s.players.get_mut(&id).unwrap().achievements = Some(secrets);
            }
            let mut scored = Vec::new();
            for _ in 0..3 {
                scored.push(o::score_achievements(s)?);
            }
            Ok(json!(scored))
        }),
        "orderAgendas": mutate(state, |s| {
            let cards: Vec<String> = s.decks.agendas.draw.iter().take(2).cloned().collect();
            s::order_agendas(s, &cards, &cards[cards.len().min(1)..], &cards[..cards.len().min(1)]).map(|()| Value::Null)
        }),
        "orderAgendasBad": mutate(state, |s| {
            let cards: Vec<String> = s.decks.agendas.draw.iter().take(2).cloned().collect();
            s::order_agendas(s, &cards, &cards[cards.len().min(1)..], &[]).map(|()| Value::Null)
        }),
        "undoLastPick": mutate(state, |s| {
            let id = s.seating[0];
            let card = s.players[&id].strategy_cards.first().map(|c| c.id.clone()).unwrap_or_else(|| s.strategy_cards[0].clone());
            s.last_pick = Some(LastPick { player: id, card, bonus: 2 });
            p::undo_last_pick(s);
            Ok(Value::Null)
        }),
    });
    json!({ "read": read, "mutations": mutations })
}

fn first_difference(a: &Value, b: &Value, path: &str) -> String {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: BTreeMap<&String, ()> = x.keys().chain(y.keys()).map(|k| (k, ())).collect();
            for k in keys.keys() {
                let (va, vb) = (x.get(*k).unwrap_or(&Value::Null), y.get(*k).unwrap_or(&Value::Null));
                if va != vb {
                    return first_difference(va, vb, &format!("{path}.{k}"));
                }
            }
            path.to_string()
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                if va != vb {
                    return first_difference(va, vb, &format!("{path}[{i}]"));
                }
            }
            path.to_string()
        }
        _ => {
            let short = |v: &Value| v.to_string().chars().take(300).collect::<String>();
            format!("{path}: rust {} | ts {}", short(a), short(b))
        }
    }
}

#[test]
fn flow_matches_typescript() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let file = root.join("tests/flow_probe.jsonl");
    let Ok(text) = fs::read_to_string(&file) else {
        eprintln!("no {}; run engine-rs/scripts/flow_probe.ts", file.display());
        return;
    };
    let mut cache: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut count = 0;
    for line in text.lines() {
        let expected: Value = serde_json::from_str(line).unwrap();
        let name = expected["file"].as_str().unwrap().to_string();
        let index = expected["line"].as_u64().unwrap() as usize;
        let states = cache.entry(name.clone()).or_insert_with(|| {
            fs::read_to_string(root.join("../traces/states").join(&name))
                .unwrap()
                .lines()
                .map(String::from)
                .collect()
        });
        let state: GameState = serde_json::from_str(&states[index]).unwrap();
        let actual = probe_state(&state);
        count += 1;
        if actual != expected["results"] {
            failures.push(format!("{name}:{index}: {}", first_difference(&actual, &expected["results"], "")));
        }
    }
    for f in failures.iter().take(30) {
        eprintln!("{f}");
    }
    assert!(failures.is_empty(), "{} of {count} states differ", failures.len());
    eprintln!("{count} states match");
}
