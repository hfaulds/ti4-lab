//! Differential test of the foundation modules against the TypeScript engine:
//! computes what engine-rs/scripts/probeFoundation.ts computed for each
//! sampled state (see that script) and compares the JSON.
//!
//! Regenerate the expectations with
//!   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/probeFoundation.ts
//! from the repo root.

use std::fs;
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Map, Value};
use ti4_engine::actions::ProductionOrder;
use ti4_engine::canon::digest;
use ti4_engine::data::{self, ExplorationDeck, ExplorationResolution, INFINITY};
use ti4_engine::engine::board::{self as b, MoveGroup, MoveRules};
use ti4_engine::engine::control as c;
use ti4_engine::engine::economy::{self as e, CapacityOptions, Currency};
use ti4_engine::engine::events as v;
use ti4_engine::engine::helpers as h;
use ti4_engine::engine::leaders as l;
use ti4_engine::engine::payment as p;
use ti4_engine::engine::relics::{self as r, Pool};
use ti4_engine::engine::thunders_edge as t;
use ti4_engine::engine::units as u;
use ti4_engine::engine::{GameError, Result};
use ti4_engine::state::{
    Breakthrough, CapturedUnit, Expansion, GameState, LeaderState, LeaderStatus, LeaderType, Payment,
    PromissoryNote, UnitType,
};
use ti4_engine::util::hex_distance::{build_hex_graph, get_positions_within_distance, BuildHexGraphOptions};

const UNIT_TYPES: [UnitType; 11] = data::ALL_UNIT_TYPES;

fn val<T: Serialize + ?Sized>(x: &T) -> Value {
    serde_json::to_value(x).expect("serializes")
}

/// JSON has no Infinity: the TypeScript writes null.
fn inf(n: i32) -> Value {
    if n == INFINITY {
        Value::Null
    } else {
        json!(n)
    }
}

fn opt<T: Serialize>(x: Option<T>) -> Value {
    x.map_or(Value::Null, |x| val(&x))
}

fn attempt(result: Result<Value>) -> Value {
    match result {
        Ok(v) => json!({ "ok": v }),
        Err(GameError(message)) => json!({ "error": message }),
    }
}

/// Runs a mutating function on a copy of the state.
fn mutate(state: &GameState, f: impl FnOnce(&mut GameState) -> Result<Value>) -> Value {
    let mut s = state.clone();
    let from = s.next_id;
    let result = attempt(f(&mut s));
    let log: Vec<&str> = s.log.iter().filter(|e| e.id >= from).map(|e| e.text.as_str()).collect();
    json!({ "result": result, "digest": digest(&s), "log": log })
}

// --- Data ---------------------------------------------------------------------

fn probe_data() -> Value {
    let all = vec![Expansion::Pok, Expansion::Codex1, Expansion::Codex2, Expansion::Codex3, Expansion::Codex4, Expansion::Te];
    let sets: Vec<Vec<Expansion>> = vec![vec![], vec![Expansion::Pok], vec![Expansion::Pok, Expansion::Te], all];
    let setups: Vec<_> = data::faction_setups().iter().map(|s| (s.faction, s.variant)).collect();
    let upgrades: Vec<String> = data::technologies().iter().filter(|t| t.unit_upgrade).map(|t| t.id.clone()).collect();
    let tech_sets: Vec<Vec<String>> = vec![
        vec![],
        upgrades,
        vec!["ws".into()],
        vec!["ff2".into(), "cv2".into(), "dd2".into()],
    ];
    let mut unit_fors = Vec::new();
    for (faction, _) in &setups {
        for expansions in &sets {
            for techs in &tech_sets {
                for kind in UNIT_TYPES {
                    unit_fors.push(opt(data::unit_for(*faction, kind, techs, expansions).map(|u| &u.id)));
                }
            }
        }
    }
    let ids = |items: Vec<&'static dyn data::Content>| -> Value {
        Value::Array(items.into_iter().map(|i| json!(i.id())).collect())
    };
    fn dyns<T: data::Content + 'static>(v: Vec<&'static T>) -> Vec<&'static dyn data::Content> {
        v.into_iter().map(|x| x as &dyn data::Content).collect()
    }
    json!({
        "unitFor": unit_fors,
        "availableTechnologies": setups.iter().map(|(f, _)| sets.iter().map(|e| {
            data::available_technologies(*f, e).iter().map(|t| t.id.clone()).collect::<Vec<_>>()
        }).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "strategyCardsFor": sets.iter().map(|e| data::strategy_cards_for(e).iter().map(|c| c.id.clone()).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "resolveTechnology": data::technologies().iter().map(|t| sets.iter().map(|e| opt(data::resolve_technology(&t.id, e).map(|x| &x.id))).collect::<Vec<_>>()).collect::<Vec<_>>(),
        "enabled": sets.iter().map(|e| json!([
            ids(dyns(data::enabled_in(data::action_cards(), e))),
            ids(dyns(data::enabled_in(data::agendas(), e))),
            ids(dyns(data::enabled_in(data::objectives(), e))),
            ids(dyns(data::enabled_in(data::relics(), e))),
            ids(dyns(data::enabled_in(data::technologies(), e))),
            ids(dyns(data::enabled_in(data::explorations(), e))),
        ])).collect::<Vec<_>>(),
        "factionSetupFor": setups.iter().map(|(f, variant)| match data::faction_setup_for(*f, *variant) {
            Some(s) => json!([val(&s.faction), opt(s.variant), s.home_planets]),
            None => Value::Null,
        }).collect::<Vec<_>>(),
        "systemIds": data::system_data().keys().collect::<Vec<_>>(),
        "factionIds": data::factions().keys().map(|f| data::faction_name(*f)).collect::<Vec<_>>(),
    })
}

// --- States -------------------------------------------------------------------

fn move_rules(rules: &MoveRules) -> Value {
    let mut m = Map::new();
    m.insert("player".into(), json!(rules.player));
    m.insert("destination".into(), json!(rules.destination));
    m.insert("ignoreBlockades".into(), json!(rules.ignore_blockades));
    m.insert("enterAsteroids".into(), json!(rules.enter_asteroids));
    m.insert("enterSupernovas".into(), json!(rules.enter_supernovas));
    m.insert("throughNebulae".into(), json!(rules.through_nebulae));
    m.insert("ignoreNebulae".into(), json!(rules.ignore_nebulae));
    m.insert("ignoreRifts".into(), json!(rules.ignore_rifts));
    if let Some(pass) = &rules.pass_through {
        m.insert("passThrough".into(), json!(pass));
    }
    if let Some(extra) = &rules.extra_adjacent {
        m.insert("extraAdjacent".into(), json!(extra));
    }
    Value::Object(m)
}

fn probe_state(state: &GameState) -> Value {
    let players = state.seating.clone();
    let keys: Vec<i32> = state.systems.keys().copied().collect();
    let planet_names: Vec<String> = state.planets.keys().cloned().collect();

    let helpers = json!({
        "activePlayers": h::active_players(state),
        "initiativeOrder": h::initiative_order(state),
        "openPrompts": h::open_prompts(state).iter().map(|p| p.id).collect::<Vec<_>>(),
        "mechAbilitiesActive": u::mech_abilities_active(state),
        "players": players.iter().map(|&id| json!({
            "name": h::player_name(state, id),
            "clockwise": h::clockwise_from(state, id),
            "initiative": h::initiative_of(state, id),
            "totalTokens": h::total_tokens(&state.players[&id]),
            "tokensOnBoard": h::tokens_on_board(state, id),
            "tokensHeldByOthers": h::tokens_held_by_others(state, id),
            "tokensInReinforcements": h::tokens_in_reinforcements(state, id),
            "handLimit": inf(h::hand_limit(state, id)),
            "secretObjectiveLimit": h::secret_objective_limit(state, id),
            "hasTech": h::has_tech(state, id, &["amd", "lwd", "gd"]),
            "units": UNIT_TYPES.iter().map(|&kind| {
                let unit = h::unit_of(state, id, kind);
                let unit_id = unit.as_ref().map_or("none".to_string(), |u| u.id.clone());
                json!({
                    "unit": unit.as_deref().map_or(Value::Null, val),
                    "movesAsShip": h::moves_as_ship(state, id, kind),
                    "onBoard": h::units_on_board(state, id, kind),
                    "captured": h::units_captured(state, id, kind),
                    "available": inf(h::units_available(state, id, kind)),
                    "unitIs": u::unit_is(state, id, kind, &[unit_id.as_str()]),
                    "groundForceFor": u::is_ground_force_for(state, id, kind),
                })
            }).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });

    let systems: Vec<Value> = keys
        .iter()
        .map(|&key| {
            let s = &state.systems[&key];
            let mut wormholes_in = vec![val(&b::wormholes_in(state, s, None))];
            wormholes_in.extend(players.iter().map(|&p| val(&b::wormholes_in(state, s, Some(p)))));
            let mut adjacent = vec![val(&b::adjacent_systems(state, key, None))];
            adjacent.extend(players.iter().map(|&p| val(&b::adjacent_systems(state, key, Some(p)))));
            json!({
                "key": key,
                "info": opt(b::info_of(s).map(|i| &i.id)),
                "anomalies": b::anomalies_of(s),
                "wormholesOf": b::wormholes_of(s),
                "wormholesIn": wormholes_in,
                "adjacent": adjacent,
                "physical": keys.iter().copied().filter(|&k| b::physically_adjacent(state, key, k)).collect::<Vec<_>>(),
                "onEdge": b::is_on_edge(state, key),
                "tears": b::tear_owners(state, s),
                "rift": b::is_gravity_rift(state, s),
                "home": b::is_home_system(s),
                "players": players.iter().map(|&p| json!({
                    "capacity": b::capacity_in(state, key, p).unwrap(),
                    "dockAllowance": b::dock_fighter_allowance(state, key, p).unwrap(),
                    "nonFighter": b::non_fighter_ships(state, key, p).unwrap(),
                    "fleetProblem": opt(b::fleet_problem(state, key, p).unwrap()),
                    "retreat": b::retreat_options(state, key, p),
                    "others": b::other_ship_owners(s, p),
                    "freeRiders": b::free_riders(state, p, s.space.get(&p)),
                    "groundForces": u::ground_forces_in(state, p, s.space.get(&p)),
                    "production": [
                        e::production_capacity(state, key, p, CapacityOptions::default()).unwrap(),
                        e::production_capacity(state, key, p, CapacityOptions { docks_only: true, exclude_docks: false }).unwrap(),
                        e::production_capacity(state, key, p, CapacityOptions { docks_only: false, exclude_docks: true }).unwrap(),
                    ],
                    "shipsPresent": c::ships_present(state, key, p).unwrap(),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();

    let planets: Vec<Value> = planet_names
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "info": opt(b::planet_info(state, name).map(|p| &p.name)),
                "resources": b::planet_resources(state, name),
                "influence": b::planet_influence(state, name),
                "tech": b::planet_tech_specialties(state, name),
                "traits": b::planet_traits(state, name),
                "legendary": b::is_legendary(state, name),
                "demilitarized": b::is_demilitarized(&state.planets[name]),
            })
        })
        .collect();

    let destinations: Vec<i32> = keys.iter().copied().take(8).collect();
    let player_results: Vec<Value> = players
        .iter()
        .map(|&id| {
            let controlled: Vec<String> = b::controlled_planets(state, id).iter().map(|p| p.name.clone()).collect();
            let home = state.players[&id].home;
            let mut routes = Vec::new();
            for origin in b::systems_with_ships(state, id) {
                for &to in destinations.iter().chain(std::iter::once(&home)) {
                    let ships: Vec<UnitType> =
                        h::unit_types(origin.space.get(&id)).into_iter().filter(|&k| data::is_ship(k)).collect();
                    let rules =
                        b::move_rules_for(state, id, to, &MoveGroup { origin: Some(origin.key), ships: Some(ships) });
                    let route = b::find_route(state, origin.key, 2, &rules);
                    let path = route.as_ref().map_or(vec![origin.key, to], |r| r.path.clone());
                    routes.push(json!({
                        "from": origin.key,
                        "to": to,
                        "route": route.as_ref().map_or(Value::Null, |r| json!({ "path": r.path, "rifts": r.rifts })),
                        "problem": opt(b::route_problem(state, &path, 1, &rules)),
                        "riftsExited": route.as_ref().map_or(Value::Null, |r| json!(b::rifts_exited(state, &r.path, Some(&rules)))),
                        "riftRolls": route.as_ref().map_or(Value::Null, |r| json!(b::rift_rolls(state, &r.path, &rules))),
                    }));
                }
            }
            let payment = Payment { planets: controlled.clone(), trade_goods: 2 };
            json!({
                "controlled": controlled,
                "withUnits": b::systems_with_units(state, id).iter().map(|s| s.key).collect::<Vec<_>>(),
                "withShips": b::systems_with_ships(state, id).iter().map(|s| s.key).collect::<Vec<_>>(),
                "presence": b::presence(state, id),
                "neighbors": b::neighbors_of(state, id),
                "areNeighbors": players.iter().map(|&o| b::are_neighbors(state, id, o)).collect::<Vec<_>>(),
                "fleetLimit": inf(b::fleet_limit(state, id)),
                "victoryPoints": c::victory_points(state, id),
                "scoredObjectives": c::scored_objectives(state, id),
                "commanderSources": l::commander_sources(state, id),
                "commandersFor": l::commanders_for(state, id),
                "usableLeaders": l::usable_leaders(state, id),
                "hasBreakthrough": t::has_breakthrough(state, id),
                "synergy": t::synergy_colors(state, id),
                "tradeGoodValue": e::trade_good_value(state, Some(id)),
                "productionOptions": {
                    "discount": e::production_options(state, id).discount,
                    "free": e::production_options(state, id).free,
                },
                "productionCost": UNIT_TYPES.iter().map(|&kind| {
                    let orders = vec![
                        ProductionOrder { unit: kind, count: 1, planet: None },
                        ProductionOrder { unit: UnitType::Fighter, count: 3, planet: None },
                        ProductionOrder { unit: kind, count: 2, planet: None },
                    ];
                    attempt(e::production_cost(state, id, &orders).map(|x| json!(x)))
                }).collect::<Vec<_>>(),
                "findPayment": ([0, 1, 3, 5, 8, 13]).iter().flat_map(|&amount| {
                    [Currency::Resources, Currency::Influence].map(|cur| opt(p::find_payment(state, id, amount, cur)))
                }).collect::<Vec<_>>(),
                "paymentValue": ([Currency::Resources, Currency::Influence, Currency::Either]).iter().flat_map(|&cur| [
                    e::payment_value(state, Some(&payment), cur, true, Some(id)),
                    e::payment_value(state, Some(&payment), cur, false, None),
                ]).collect::<Vec<_>>(),
                "fragmentSet": ([1, 2, 3]).map(|n| opt(r::fragment_set(state, id, n))),
                "moveRules": move_rules(&b::move_rules_for(state, id, home, &MoveGroup::default())),
                "routes": routes,
            })
        })
        .collect();

    let graph = build_hex_graph(&state.map, BuildHexGraphOptions::default());
    let hex = json!({
        "edges": graph.edges.iter().map(|(k, m)| json!([k, m.iter().map(|(n, c)| json!([n, c])).collect::<Vec<_>>()])).collect::<Vec<_>>(),
        "within": (0..state.map.len()).map(|i| {
            get_positions_within_distance(&graph, i, 2).iter().map(|(p, d)| json!([p, d])).collect::<Vec<_>>()
        }).collect::<Vec<_>>(),
    });

    let mut fragments: Vec<String> = Vec::new();
    for deck in [ExplorationDeck::Cultural, ExplorationDeck::Hazardous, ExplorationDeck::Industrial, ExplorationDeck::Frontier] {
        fragments.extend(
            data::explorations()
                .iter()
                .filter(|x| x.resolution == ExplorationResolution::Fragment && x.deck == deck)
                .map(|x| x.id.clone())
                .take(2),
        );
    }

    let player_mutations: Vec<Value> = players
        .iter()
        .enumerate()
        .map(|(index, &id)| {
            let other = players[(index + 1) % players.len()];
            let frags = fragments.clone();
            json!({
                "draw": mutate(state, |s| { h::draw_action_cards(s, id, 2)?; Ok(Value::Null) }),
                "secret": mutate(state, |s| { h::draw_secret_objective(s, id)?; Ok(Value::Null) }),
                "commodities": mutate(state, |s| Ok(json!([
                    r::gain_commodities(s, id, 2)?,
                    r::convert_commodities(s, id, Some(1))?,
                    r::convert_commodities(s, id, None)?,
                ]))),
                "tokens": mutate(state, |s| Ok(json!([
                    r::gain_command_tokens(s, id, 2, Pool::Fleet),
                    r::gain_command_tokens(s, id, 20, r::pool_choice(Some("nonsense"))),
                ]))),
                "pay": mutate(state, |s| {
                    let payment = p::find_payment(s, id, 3, Currency::Resources);
                    Ok(json!(e::pay(s, id, payment.as_ref(), Currency::Resources, 3, None)?))
                }),
                "payBad": mutate(state, |s| {
                    let payment = Payment {
                        planets: b::controlled_planets(s, id).iter().map(|p| p.name.clone()).collect(),
                        trade_goods: 1,
                    };
                    Ok(json!(e::pay(s, id, Some(&payment), Currency::Influence, 99, None)?))
                }),
                "relic": mutate(state, |s| {
                    let a = r::gain_relic(s, id, Some("shard"))?;
                    let b2 = r::gain_relic(s, id, None)?;
                    let c2 = r::gain_relic(s, id, Some("dynamiscore"))?;
                    r::exhaust_relic(s, id, "shard")?;
                    let ready = r::ready_relic(s, id, "shard");
                    r::transfer_relic(s, id, other, "shard")?;
                    r::purge_relic(s, id, "dynamiscore")?;
                    Ok(json!([a, b2, c2, null, ready, null, null]))
                }),
                "note": mutate(state, |s| {
                    let player = s.players.get_mut(&id).unwrap();
                    player.promissory_notes_in_play.push(PromissoryNote { id: "sftt".into(), owner: other });
                    player.bonus_victory_points += 1;
                    v::return_note_in_play(s, id, "sftt", other);
                    Ok(Value::Null)
                }),
                "fragments": mutate(state, |s| {
                    s.players.get_mut(&id).unwrap().relic_fragments = frags.clone();
                    let set = opt(r::fragment_set(s, id, 2));
                    let check = |s: &GameState, chosen: Option<Vec<String>>, count: i32, same: bool| {
                        attempt(r::check_fragments(s, id, chosen.as_deref(), count, same).map(|x| json!(x)))
                    };
                    let one = check(s, Some(frags[0..2].to_vec()), 2, true);
                    let two = check(s, Some(vec![frags[0].clone(), frags[2].clone()]), 2, true);
                    let three = check(s, Some(vec![frags[0].clone(), frags[0].clone()]), 2, true);
                    let four = check(s, None, 3, false);
                    r::purge_fragments(s, id, &frags[1..4])?;
                    Ok(json!([set, one, two, three, four, null]))
                }),
                "breakthrough": mutate(state, |s| {
                    let setup = data::faction_setup_for(s.players[&id].faction, None);
                    let bt = setup.and_then(|x| x.breakthrough.clone()).unwrap_or_else(|| "none".into());
                    s.players.get_mut(&id).unwrap().breakthrough =
                        Some(Breakthrough { id: bt.clone(), unlocked: false, exhausted: false });
                    t::gain_breakthrough(s, id);
                    Ok(json!([t::synergy_colors(s, id), t::ready_breakthrough(s, id, &bt)]))
                }),
                "eliminate": mutate(state, |s| {
                    for system in s.systems.values_mut() {
                        system.space.remove(&id);
                    }
                    for planet in s.planets.values_mut() {
                        planet.units.remove(&id);
                        if planet.controller == Some(id) {
                            planet.controller = None;
                        }
                    }
                    c::check_elimination(s, id);
                    Ok(Value::Null)
                }),
                "unlock": mutate(state, |s| {
                    s.options.expansions = vec![Expansion::Pok];
                    for pid in s.seating.clone() {
                        let player = s.players.get_mut(&pid).unwrap();
                        let faction = data::faction_name(player.faction);
                        player.leaders = vec![
                            LeaderState { id: format!("{faction}commander"), kind: LeaderType::Commander, status: LeaderStatus::Locked, trade_goods: None },
                            LeaderState { id: format!("{faction}hero"), kind: LeaderType::Hero, status: LeaderStatus::Locked, trade_goods: None },
                        ];
                    }
                    l::check_commander_unlocks(s);
                    c::unlock_leaders(s);
                    Ok(json!([l::commanders_for(s, id), l::usable_leaders(s, id)]))
                }),
                "removeUnits": mutate(state, |s| {
                    let Some(key) = b::systems_with_units(s, id).first().map(|x| x.key) else { return Ok(Value::Null) };
                    let kinds = h::unit_types(s.systems[&key].space.get(&id));
                    let space = &mut s.systems.get_mut(&key).unwrap().space;
                    Ok(Value::Array(kinds.into_iter().map(|kind| {
                        attempt((|| {
                            let a = h::remove_units(space, id, kind, 1, false)?;
                            let b2 = h::remove_units(space, id, kind, 9, true)?;
                            Ok(json!([a, b2]))
                        })())
                    }).collect()))
                }),
                "returnCaptured": mutate(state, |s| {
                    s.players.get_mut(&id).unwrap().captured = Some(vec![
                        CapturedUnit { owner: other, unit: UnitType::Fighter, count: 2 },
                        CapturedUnit { owner: other, unit: UnitType::Infantry, count: 1 },
                    ]);
                    Ok(json!([
                        e::return_captured(s, id, UnitType::Fighter, 3),
                        e::return_captured(s, id, UnitType::Infantry, 0),
                    ]))
                }),
            })
        })
        .collect();

    let mutations = json!({
        "players": player_mutations,
        "victory": mutate(state, |s| {
            s.options.victory_points = 1;
            c::check_victory(s);
            Ok(Value::Null)
        }),
        "statusEnd": mutate(state, |s| {
            for pid in s.seating.clone() {
                s.players.get_mut(&pid).unwrap().promissory_notes_in_play.push(PromissoryNote { id: "gift".into(), owner: pid });
            }
            v::status_end_effects(s)?;
            Ok(Value::Null)
        }),
        "nexus": mutate(state, |s| {
            c::activate_nexus(s);
            Ok(Value::Null)
        }),
    });

    json!({
        "helpers": helpers,
        "systems": systems,
        "planets": planets,
        "players": player_results,
        "hex": hex,
        "mutations": mutations,
    })
}

// --- Comparison -----------------------------------------------------------------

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
        _ => {
            let short = |v: &Value| {
                let s = v.to_string();
                if s.len() > 400 { format!("{}...", &s[..400]) } else { s }
            };
            out.push(format!("{path}: want {}, got {}", short(want), short(got)));
        }
    }
}

#[test]
fn foundation_matches_typescript() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../traces/probe-foundation.jsonl");
    let Ok(text) = fs::read_to_string(&file) else {
        eprintln!("no {}; run engine-rs/scripts/probeFoundation.ts", file.display());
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
        let want = &record["results"];
        let (got, seating) = if name == "data" {
            (probe_data(), Vec::new())
        } else {
            if cache.as_ref().is_none_or(|(n, _)| *n != name) {
                let content = fs::read_to_string(states_dir.join(&name)).unwrap();
                cache = Some((name.clone(), content.lines().map(String::from).collect()));
            }
            let state: GameState = serde_json::from_str(&cache.as_ref().unwrap().1[index]).unwrap();
            (probe_state(&state), state.seating.clone())
        };
        let mut diffs = Vec::new();
        differences(want, &got, "", &mut diffs, 8);
        if !diffs.is_empty() {
            failures.push(format!(
                "{name} line {index} (players by index: {seating:?}):\n  {}",
                diffs.join("\n  ")
            ));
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
