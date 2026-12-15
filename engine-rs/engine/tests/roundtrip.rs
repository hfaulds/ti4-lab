//! Every recorded state and action reads into the Rust types and writes back
//! as the same JSON (compared as values, so key order does not matter).

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use ti4_engine::actions::GameAction;
use ti4_engine::state::{GameState, Prompt};

fn traces(dir: &str) -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("traces").join(dir);
    let Ok(entries) = fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    files
}

fn roundtrip<T: Serialize + DeserializeOwned>(value: &Value, what: &str) {
    let typed: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|e| panic!("{what}: does not deserialize: {e}\n{value}"));
    let back = serde_json::to_value(&typed).unwrap();
    if &back != value {
        panic!("{what}: differs after round trip\n{}", first_difference(value, &back, ""));
    }
}

fn first_difference(a: &Value, b: &Value, path: &str) -> String {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for key in x.keys().chain(y.keys()) {
                match (x.get(key), y.get(key)) {
                    (Some(p), Some(q)) if p == q => {}
                    (Some(p), Some(q)) => return first_difference(p, q, &format!("{path}.{key}")),
                    (p, q) => return format!("{path}.{key}: {p:?} vs {q:?}"),
                }
            }
            String::new()
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                if p != q {
                    return first_difference(p, q, &format!("{path}[{i}]"));
                }
            }
            String::new()
        }
        _ => format!("{path}: {a} vs {b}"),
    }
}

#[test]
fn recorded_traces_round_trip() {
    let (mut states, mut actions) = (0, 0);
    for file in traces("base") {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        for (n, line) in fs::read_to_string(&file).unwrap().lines().enumerate() {
            let Ok(line) = serde_json::from_str::<Value>(line) else {
                continue; // a trace still being written
            };
            if let Some(initial) = line.get("initial") {
                roundtrip::<GameState>(initial, &format!("{name}:{} initial", n + 1));
                states += 1;
            }
            if let Some(action) = line.get("a") {
                roundtrip::<GameAction>(action, &format!("{name}:{} action", n + 1));
                actions += 1;
            }
        }
    }
    eprintln!("round-tripped {states} initial states and {actions} actions");
}

#[test]
fn dumped_states_round_trip() {
    let mut states = 0;
    for file in traces("states") {
        let name = file.file_name().unwrap().to_string_lossy().to_string();
        for (n, line) in fs::read_to_string(&file).unwrap().lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let state: Value = serde_json::from_str(line).unwrap();
            roundtrip::<GameState>(&state, &format!("states/{name}:{}", n + 1));
            states += 1;
        }
    }
    eprintln!("round-tripped {states} intermediate states");
}

#[test]
fn rare_actions_round_trip() {
    let targets = json!({
        "player": 1, "planet": "Abyz", "planets": ["Fria"], "system": 4, "unit": "mech",
        "units": { "infantry": 2, "fighter": 1 }, "technology": "gd", "card": "x",
        "cards": ["a"], "outcome": "for", "amount": 3,
        "payment": { "planets": [], "tradeGoods": 1 },
        "production": [{ "type": "fighter", "count": 2 }, { "type": "infantry", "count": 1, "planet": "Abyz" }],
        "pools": { "tactic": 1, "fleet": 0, "strategy": 2 },
        "transfers": [{ "from": { "system": 3 }, "to": "Abyz", "unit": "infantry", "count": 1 },
                      { "from": { "system": 3, "planet": "Fria" }, "to": "Abyz", "unit": "mech", "count": 1 }],
        "choice": "tradeGood", "fragments": ["f1"], "systems": [1, 2], "decline": true
    });
    let research = json!({ "technology": "gd", "skips": ["Abyz"], "useAida": true,
        "inheritance": { "planets": ["Fria"], "tradeGoods": 0 }, "prophetsTears": false, "riftmeld": true });
    let pay = json!({ "planets": ["Abyz"], "tradeGoods": 2 });
    let actions = [
        json!({ "type": "CHOOSE_STARTING_TECH", "technologies": ["a", "b"] }),
        json!({ "type": "ACTIVATE_SYSTEM", "system": 3, "influence": pay }),
        json!({ "type": "MOVE_SHIPS", "moves": [{ "from": 1, "ships": { "carrier": 1 }, "path": [1, 2], "gravityDrive": true }],
                "cargo": [{ "system": 1, "planet": "Abyz", "units": { "infantry": 2 } }] }),
        json!({ "type": "FIRE_SPACE_CANNON", "promptId": 3, "fire": true, "gravitonLaser": true }),
        json!({ "type": "ANNOUNCE_RETREAT" }),
        json!({ "type": "COMMIT_GROUND_FORCES", "landings": [], "custodians": pay, "influence": pay }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "leadership", "influence": pay, "pools": { "tactic": 1, "fleet": 1, "strategy": 1 } } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "diplomacy", "system": 2, "ready": ["Abyz"] } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "politics", "speaker": 2 } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "construction",
                "structures": [{ "type": "pds", "planet": "Abyz", "asMech": true }, { "type": "spacedock", "planet": "Fria" }],
                "system": 4, "production": { "system": 4, "units": [{ "type": "fighter", "count": 2 }], "payment": pay } } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "trade", "allow": [1, 2] } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "warfare", "removeFrom": 3,
                "pools": { "tactic": 1, "fleet": 1, "strategy": 1 }, "production": { "units": [], "payment": pay } } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "technology", "research": research,
                "second": { "technology": "x", "payment": pay, "skips": [] }, "payment": pay } }),
        json!({ "type": "STRATEGIC_ACTION", "payload": { "card": "imperial", "objective": "x",
                "payment": { "resources": pay, "influence": pay, "tradeGoods": 1, "tokens": { "tactic": 1, "strategy": 0 },
                             "actionCards": ["c"], "relicFragments": ["f"] } } }),
        json!({ "type": "RESOLVE_SECONDARY", "promptId": 4, "jaeMirKan": 2 }),
        json!({ "type": "PLAY_ACTION_CARD", "card": "sabotage", "targets": targets, "promptId": 2 }),
        json!({ "type": "USE_ABILITY", "ability": "x", "targets": {}, "promptId": 2, "source": "leader" }),
        json!({ "type": "RESOLVE_EFFECT", "promptId": 2, "targets": targets }),
        json!({ "type": "COMPONENT_ACTION", "description": "x" }),
        json!({ "type": "SCORE_OBJECTIVES", "publicObjective": "a", "secretObjective": "b", "payment": {}, "secretPayment": { "tradeGoods": 0 } }),
        json!({ "type": "SCORE_OBJECTIVE", "objective": "a" }),
        json!({ "type": "CAST_VOTES", "outcome": "for", "planets": [], "extraVotes": 1, "predictive": true, "tradeGoods": 2 }),
        json!({ "type": "RESEARCH", "promptId": 1, "research": [research] }),
        json!({ "type": "RESOLVE", "promptId": 1 }),
        json!({ "type": "PROPOSE_TRANSACTION", "to": 1, "give": { "tradeGoods": 1, "commodities": 2,
                "promissoryNotes": [{ "id": "x", "owner": 0 }], "relicFragments": [], "actionCards": ["a"] }, "receive": {} }),
        json!({ "type": "PLAY_PROMISSORY_NOTE", "note": "x", "owner": 1, "targets": {}, "promptId": 1 }),
        json!({ "type": "RETURN_PROMISSORY_NOTE", "note": "x", "owner": 1 }),
        json!({ "type": "SET_LEADER", "leader": "x", "status": "purged" }),
        json!({ "type": "SET_EXHAUSTED", "kind": "breakthrough", "id": "x", "exhausted": true }),
        json!({ "type": "SET_BREAKTHROUGH", "unlocked": true }),
        json!({ "type": "ADJUST", "adjustment": { "type": "commandTokens", "player": 1, "pool": "fleet", "amount": -1 } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "units", "player": 1, "system": 2, "planet": "Abyz", "unit": "pds", "amount": 1 } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "planetControl", "planet": "Abyz" } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "law", "agenda": "x", "inPlay": true, "outcome": "for" } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "relic", "player": 1, "owned": false } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "explore", "player": 1, "system": 3, "deck": "frontier" } }),
        json!({ "type": "ADJUST", "adjustment": { "type": "note", "text": "hi" } }),
    ];
    for (i, action) in actions.iter().enumerate() {
        roundtrip::<GameAction>(action, &format!("rare action {i}"));
    }
}

#[test]
fn rare_prompts_round_trip() {
    let context = json!({ "system": 1, "planet": "Abyz", "player": 2, "unit": "mech", "card": "x", "ref": 4,
        "amount": 1, "units": { "pds": 1 }, "noteOwner": 3, "cards": ["a"], "players": [1, 2] });
    let prompts = [
        json!({ "id": 1, "player": 0, "group": 1, "kind": "chooseStartingTech", "options": ["a"], "count": 2 }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "secondary", "card": "trade", "from": 2, "free": true }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "politicsAgenda", "cards": ["a", "b"] }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "spaceCannon", "system": 3, "planet": "Abyz", "target": 2 }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "assignHits", "hits": 2, "source": "barrageAllShips",
                "system": 3, "planet": "Abyz", "from": 1, "nonFighter": 1 }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "announceRetreat", "system": 3, "options": [], "required": true }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "scoreObjectives" }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "discardActionCards", "count": 1, "reason": "scheming" }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "returnSecret" }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "vote" }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "research", "count": 1 }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "window", "window": "afterSustainAny", "context": context,
                "options": [{ "kind": "promissoryNote", "id": "x", "owner": 2 }, { "kind": "planet", "id": "Abyz" }], "used": [] }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "effect", "reaction": { "kind": "exploration", "id": "x" },
                "context": {}, "optional": true }),
        json!({ "id": 1, "player": 0, "group": 1, "kind": "resolve", "title": "t", "text": "x", "card": "c" }),
    ];
    for (i, prompt) in prompts.iter().enumerate() {
        roundtrip::<Prompt>(prompt, &format!("rare prompt {i}"));
    }
}

#[test]
fn rare_state_fields_round_trip() {
    let path = traces("base").into_iter().next().expect("a trace");
    let first = fs::read_to_string(path).unwrap();
    let mut state: Value = serde_json::from_str::<Value>(first.lines().next().unwrap()).unwrap()["initial"].clone();
    let combat = json!({ "roundModifiers": { "1": 1 }, "modifiers": { "2": -1 }, "flags": ["x:1"],
        "rolls": [{ "player": 1, "unit": "cruiser", "target": 7, "dice": [3, 9], "hits": 1, "modifier": 1 }],
        "destroyed": ["fighter"], "damagedAtStart": { "1": ["dreadnought"] } });
    let mut space = json!({ "attacker": 1, "defender": 2, "round": 1, "stage": "roundStart", "retreat": { "player": 2, "to": 5 } });
    let mut ground = json!({ "planet": "Abyz", "attacker": 1, "defender": 2, "round": 2, "stage": "afb" });
    for (k, v) in combat.as_object().unwrap() {
        space[k] = v.clone();
        ground[k] = v.clone();
    }
    let extra = json!({
        "activePlayer": 1,
        "lastPick": { "player": 1, "card": "x", "bonus": 1 },
        "disgraced": { "player": 1, "card": "x" },
        "strategyEnding": true, "zeroToken": 2, "turnEnding": 1,
        "queuedStrategic": { "player": 1, "payload": { "card": "politics" } },
        "readyLimit": 3, "ionStorm": { "system": 4, "side": "BETA" }, "lastActivated": 4,
        "expedition": [null, 1, null], "fracture": true, "skipTurn": false,
        "duress": { "player": 1, "by": 2 },
        "borrowedTechnologies": [{ "player": 1, "technology": "x" }],
        "severed": [1], "executed": 2,
        "nextStrategyEffects": [{ "kind": "exhaustPerTech", "players": [1] }, { "kind": "exhaustCultural" }],
        "tactical": { "player": 1, "system": 3, "step": "groundCombat", "spaceCombat": space, "groundCombat": ground,
                      "invaded": ["Abyz"], "resolved": [], "bombarded": true, "flags": [], "notesFrom": [2], "gained": ["Abyz"] },
        "strategic": { "player": 1, "card": "warfare" },
        "agenda": { "number": 2, "card": "x", "votes": [{ "player": 1, "outcome": "for", "votes": 3 }], "voted": [1],
                    "result": "for", "silenced": [2], "barred": [], "step": "tie",
                    "predictions": [{ "player": 1, "card": "x", "outcome": "for", "planet": "Abyz", "system": 2 }],
                    "recombination": [{ "player": 1, "outcome": "for" }], "predictive": [1] },
        "statusStep": "redistribute",
        "transactions": [{ "id": 4, "from": 1, "to": 2, "give": {}, "receive": { "tradeGoods": 2 } }],
        "pending": [{ "id": 7, "player": 1, "reaction": { "kind": "relic", "id": "x" }, "targets": {}, "context": {},
                      "group": 3, "cancelled": true }],
        "laws": [{ "id": "x", "outcome": "Abyz", "owner": 1 }, { "id": "y" }],
        "winner": 1
    });
    for (k, v) in extra.as_object().unwrap() {
        state[k] = v.clone();
    }
    state["map"].as_array_mut().unwrap().extend([
        json!({ "idx": 40, "type": "HOME", "position": { "x": 1, "y": 2 }, "seat": 1, "playerId": 3 }),
        json!({ "idx": 41, "type": "OPEN", "position": { "x": 1, "y": 3 } }),
        json!({ "idx": 42, "type": "CLOSED", "position": { "x": 1, "y": 4 } }),
        json!({ "idx": 43, "type": "SYSTEM", "position": { "x": 1, "y": 5 }, "systemId": "83A", "rotation": 2 }),
    ]);
    let player = state["players"].as_object_mut().unwrap().values_mut().next().unwrap();
    for (k, v) in json!({
        "factionVariant": "keleres", "breakthrough": { "id": "x", "unlocked": true, "exhausted": false },
        "achievements": ["dtgs"], "revivingInfantry": 1, "used": [], "keepsStrategyCards": true,
        "explorationCards": ["e"], "captured": [{ "owner": 2, "type": "fighter", "count": 2 }],
        "edictTokens": [2], "revivingLegionnaires": 1, "noPublicObjectives": true,
        "leaders": [{ "id": "x", "type": "agent", "status": "exhausted", "tradeGoods": 2 }]
    }).as_object().unwrap() {
        player[k] = v.clone();
    }
    let planet = state["planets"].as_object_mut().unwrap().values_mut().next().unwrap();
    planet["controller"] = json!(1);
    planet["legendaryExhausted"] = json!(true);
    planet["sleeper"] = json!(true);
    planet["units"] = json!({ "1": { "infantry": { "count": 2, "damaged": 0, "galvanized": 1 } } });
    let system = state["systems"].as_object_mut().unwrap().values_mut().next().unwrap();
    system["homeOf"] = json!(1);
    system["addedWormholes"] = json!(["GAMMA", "EPSILON"]);
    state["log"].as_array_mut().unwrap().push(json!({ "id": 99, "round": 1, "phase": "agenda", "player": 1, "text": "x",
        "rolls": [], "manual": true, "visibleTo": [1] }));
    roundtrip::<GameState>(&state, "rare state fields");
}
