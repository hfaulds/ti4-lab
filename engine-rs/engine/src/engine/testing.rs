//! Port of app/game/engine/testing.ts.
//!
//! Fixtures for exercising the rules engine: a ready-made six-player board
//! and a simple automatic player that always has a legal move to make.
use std::collections::BTreeSet;

use indexmap::IndexMap;

use crate::actions::{CargoPickup, GameAction, Landing, ShipMove, StrategicPayload};
use crate::data::{is_ground_force, is_ship, strategy_cards_by_id, ContentSource, ObjectivePhase};
use crate::engine::board::{
    adjacent_systems, find_route, move_rules_for, non_fighter_ships, systems_with_ships, MoveGroup, MECATOL_REX,
};
use crate::engine::combat::suggest_assignment;
use crate::engine::helpers::{
    count_of, open_prompts, tokens_on_board, total_tokens, unit_of, unit_types, COMMAND_TOKEN_LIMIT,
};
use crate::engine::index::settle;
use crate::engine::objectives::{objective_status, scorable_objectives, Met};
use crate::engine::phases::available_strategy_cards;
use crate::engine::reactions::effect_answers;
use crate::engine::setup::{create_game, GamePlayerSetup, GameSetup};
use crate::engine::strategic::{fleet_pool_limit, strategy_kind};
use crate::engine::apply_action;
use crate::state::{
    CommandPools, EffectTargets, Expansion, FactionId, GameOptions, GameState, Payment, Phase, PlayerId, Prompt,
    PromptBody, TacticalStep, TiMap, Tile, UnitCounts, UnitType,
};
use crate::util::draft;
use crate::util::map::generate_empty_map;

pub const TEST_SYSTEMS: [&str; 30] = [
    "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29", "30", "31", "32", "33", "34", "35", "36", "37",
    "38", "39", "40", "41", "42", "43", "44", "45", "46", "47", "48",
];

pub const TEST_FACTIONS: [FactionId; 6] =
    [FactionId::Sol, FactionId::Hacan, FactionId::Jolnar, FactionId::Xxcha, FactionId::Barony, FactionId::Yin];

/// `systems` is `TEST_SYSTEMS` in the usual call.
pub fn test_map(players: i32, systems: &[&str]) -> TiMap {
    let mut next = 0usize;
    generate_empty_map(&draft::milty())
        .into_iter()
        .map(|tile| match tile {
            Tile::Home { idx, position, seat, player_id } => {
                let s = seat.unwrap_or(0);
                if s < players {
                    Tile::Home { idx, position, seat, player_id: Some(s) }
                } else {
                    Tile::Home { idx, position, seat, player_id }
                }
            }
            Tile::Open { idx, position } => {
                let system_id = systems[next % systems.len()].to_string();
                next += 1;
                Tile::System { idx, position, system_id, rotation: None }
            }
            other => other,
        })
        .collect()
}

/// `testGame`'s options; each falls back to the same default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TestGameOptions {
    pub factions: Option<Vec<FactionId>>,
    pub expansions: Option<Vec<Expansion>>,
    pub seed: Option<i32>,
    pub victory_points: Option<i32>,
    pub map: Option<TiMap>,
}

pub fn test_game(options: TestGameOptions) -> GameState {
    let factions = options.factions.unwrap_or_else(|| TEST_FACTIONS.to_vec());
    let setup = GameSetup {
        players: factions
            .iter()
            .enumerate()
            .map(|(id, &faction)| GamePlayerSetup {
                id: id as PlayerId,
                name: format!("Player {}", id + 1),
                faction,
                faction_variant: if faction == FactionId::Keleres { Some(FactionId::Mentak) } else { None },
                color: None,
                speaker_order: id as i32,
            })
            .collect(),
        map: options.map.unwrap_or_else(|| test_map(factions.len() as i32, &TEST_SYSTEMS)),
        options: GameOptions {
            expansions: options.expansions.unwrap_or_default(),
            victory_points: options.victory_points.unwrap_or(10),
        },
        seed: options.seed.unwrap_or(1),
    };
    let created = create_game(&setup).unwrap_or_else(|e| panic!("{e}"));
    settle(&created).unwrap_or_else(|e| panic!("{e}"))
}

/// The `type` of an action, as in the TypeScript ("CAST_VOTES").
fn action_type(action: &GameAction) -> String {
    match serde_json::to_value(action) {
        Ok(serde_json::Value::Object(map)) => map.get("type").and_then(|t| t.as_str()).unwrap_or("").to_string(),
        _ => String::new(),
    }
}

/// Applies an action that is expected to be legal.
pub fn play(state: &GameState, player: PlayerId, action: &GameAction) -> GameState {
    match apply_action(state, player, action) {
        Ok(next) => next,
        Err(error) => panic!("{} by player {player}: {error}", action_type(action)),
    }
}

pub fn rejection(state: &GameState, player: PlayerId, action: &GameAction) -> Option<String> {
    apply_action(state, player, action).err().map(|e| e.0)
}

/// Answers every open setup decision so the game reaches round one.
pub fn skip_setup(state: &GameState) -> GameState {
    let mut current = state.clone();
    while current.phase == Phase::Setup {
        let Some(m) = bot_move(&current) else { break };
        current = play(&current, m.player, &m.action);
    }
    current
}

// --- Automatic player -------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct BotMove {
    pub player: PlayerId,
    pub action: GameAction,
}

fn pools_after_gaining(state: &GameState, id: PlayerId, gained: i32) -> CommandPools {
    let player = &state.players[&id];
    let room = COMMAND_TOKEN_LIMIT - total_tokens(player) - tokens_on_board(state, id);
    let received = 0.max(gained.min(room));
    let mut pools = CommandPools { tactic: player.pools.tactic + received, ..player.pools.clone() };
    // Fleet Regulations
    let limit = fleet_pool_limit(state);
    if pools.fleet > limit {
        pools.tactic += pools.fleet - limit;
        pools.fleet = limit;
    }
    pools
}

fn answer(state: &GameState, prompt: &Prompt) -> GameAction {
    let id = prompt.player;
    let player = &state.players[&id];
    match &prompt.body {
        PromptBody::ChooseSecret { options } => GameAction::ChooseSecret { keep: options[0].clone() },
        PromptBody::ChooseStartingTech { options, count } => GameAction::ChooseStartingTech {
            technologies: options.iter().take((*count).max(0) as usize).cloned().collect(),
        },
        PromptBody::PlaceStartingUnits { suggested, .. } => {
            GameAction::PlaceStartingUnits { placement: suggested.clone() }
        }
        PromptBody::Secondary { .. } => {
            GameAction::ResolveSecondary { prompt_id: prompt.id, payload: None, jae_mir_kan: None }
        }
        PromptBody::PoliticsAgenda { cards } => GameAction::OrderAgendas { top: cards.clone(), bottom: vec![] },
        PromptBody::SpaceCannon { .. } => {
            GameAction::FireSpaceCannon { prompt_id: prompt.id, fire: true, graviton_laser: None }
        }
        PromptBody::AssignHits { .. } => {
            GameAction::AssignHits { prompt_id: prompt.id, assignment: suggest_assignment(state, prompt).unwrap_or_else(|e| panic!("{e}")) }
        }
        PromptBody::AnnounceRetreat { options, required, .. } => GameAction::AnnounceRetreat {
            to: if required == &Some(true) { options.first().copied() } else { None },
        },
        PromptBody::ScoreObjectives {} => {
            let free: Vec<String> = scorable_objectives(state, id, ObjectivePhase::Status)
                .into_iter()
                .filter(|o| {
                    let status = objective_status(state, id, o);
                    status.met == Met::Bool(true) && status.cost.is_none()
                })
                .collect();
            let secrets: Vec<&String> = free.iter().filter(|o| player.secret_objectives.contains(o)).collect();
            let publics: Vec<&String> = free.iter().filter(|o| !secrets.contains(o)).collect();
            let home_held = state.systems[&player.home]
                .planets
                .iter()
                .all(|p| state.planets[p].controller == Some(id));
            GameAction::ScoreObjectives {
                public_objective: if home_held { publics.first().map(|s| (*s).clone()) } else { None },
                secret_objective: secrets.first().map(|s| (*s).clone()),
                payment: None,
                secret_payment: None,
            }
        }
        PromptBody::Redistribute { gained } => {
            GameAction::Redistribute { pools: pools_after_gaining(state, id, *gained) }
        }
        PromptBody::DiscardActionCards { count, .. } => GameAction::DiscardActionCards {
            cards: player.action_cards.iter().take((*count).max(0) as usize).cloned().collect(),
        },
        PromptBody::ReturnSecret {} => {
            GameAction::ReturnSecret { objective: player.secret_objectives.first().cloned().unwrap_or_default() }
        }
        PromptBody::Vote {} => GameAction::CastVotes {
            outcome: None,
            planets: vec![],
            extra_votes: None,
            predictive: None,
            trade_goods: None,
        },
        PromptBody::BreakTie { outcomes } => {
            GameAction::BreakTie { outcome: outcomes.first().cloned().unwrap_or_else(|| "For".to_string()) }
        }
        PromptBody::Resolve { .. } => GameAction::Resolve { prompt_id: prompt.id },
        PromptBody::Effect { optional, .. } => GameAction::ResolveEffect {
            prompt_id: prompt.id,
            targets: Some(if optional == &Some(true) {
                EffectTargets { decline: Some(true), ..Default::default() }
            } else {
                EffectTargets::default()
            }),
        },
        PromptBody::Window { .. } => GameAction::PassWindow { prompt_id: prompt.id },
        PromptBody::Research { .. } => GameAction::Research { prompt_id: prompt.id, research: vec![] },
    }
}

fn strategic_payload(state: &GameState, id: PlayerId) -> StrategicPayload {
    let card = state.players[&id].strategy_cards.iter().find(|c| !c.exhausted).expect("a ready strategy card");
    let kind = strategy_kind(&card.id);
    match kind.as_str() {
        "leadership" => StrategicPayload::Leadership { influence: None, pools: pools_after_gaining(state, id, 3) },
        "diplomacy" => StrategicPayload::Diplomacy { system: None, ready: vec![] },
        "politics" => StrategicPayload::Politics { speaker: None },
        "construction" => StrategicPayload::Construction { structures: vec![], system: None, production: None },
        "trade" => StrategicPayload::Trade { allow: None },
        "warfare" => {
            if strategy_cards_by_id()[&card.id].source == ContentSource::Te {
                StrategicPayload::Warfare {
                    remove_from: Some(state.players[&id].home),
                    pools: None,
                    production: None,
                }
            } else {
                StrategicPayload::Warfare { remove_from: None, pools: None, production: None }
            }
        }
        "technology" => StrategicPayload::Technology { research: None, second: None, payment: None },
        "imperial" => StrategicPayload::Imperial { objective: None, payment: None },
        other => panic!("no strategic payload for {other}"),
    }
}

fn movement(state: &GameState, id: PlayerId) -> GameAction {
    let tactical = state.tactical.as_ref().expect("a tactical action is in progress");
    let rules = move_rules_for(state, id, tactical.system, &MoveGroup::default());
    let fleet = state.players[&id].pools.fleet;
    let present = non_fighter_ships(state, tactical.system, id).unwrap_or_else(|e| panic!("{e}"));

    for origin in systems_with_ships(state, id) {
        if origin.key == tactical.system {
            continue;
        }
        if origin.command_tokens.contains(&id) {
            continue;
        }
        let mut ships: UnitCounts = IndexMap::new();
        let mut capacity = 0;
        let mut moving = 0;
        for kind in unit_types(origin.space.get(&id)) {
            let unit = unit_of(state, id, kind);
            let speed = unit.as_ref().and_then(|u| u.movement).unwrap_or(0);
            if !is_ship(kind) || kind == UnitType::Fighter || speed == 0 {
                continue;
            }
            if find_route(state, origin.key, speed, &rules).is_none() {
                continue;
            }
            let count = count_of(origin.space.get(&id), kind).min(0.max(fleet - present - moving));
            if count == 0 {
                continue;
            }
            ships.insert(kind, count);
            moving += count;
            capacity += unit.as_ref().and_then(|u| u.capacity).unwrap_or(0) * count;
        }
        if moving == 0 {
            continue;
        }

        let mut cargo = Vec::new();
        for name in &origin.planets {
            let infantry = count_of(state.planets[name].units.get(&id), UnitType::Infantry);
            // Leave a garrison behind.
            let lifted = capacity.min(0.max(infantry - 1));
            if lifted == 0 {
                continue;
            }
            cargo.push(CargoPickup {
                system: origin.key,
                planet: Some(name.clone()),
                units: IndexMap::from([(UnitType::Infantry, lifted)]),
            });
            capacity -= lifted;
        }
        return GameAction::MoveShips {
            moves: vec![ShipMove { from: origin.key, ships, path: None, gravity_drive: None }],
            cargo,
        };
    }
    GameAction::MoveShips { moves: vec![], cargo: vec![] }
}

fn landing(state: &GameState, id: PlayerId) -> GameAction {
    let system = &state.systems[&state.tactical.as_ref().expect("a tactical action is in progress").system];
    let mut units: UnitCounts = IndexMap::new();
    for kind in unit_types(system.space.get(&id)) {
        if is_ground_force(kind) {
            units.insert(kind, count_of(system.space.get(&id), kind));
        }
    }
    let planet = system
        .planets
        .iter()
        .find(|name| state.planets[*name].controller != Some(id) && !(*name == MECATOL_REX && state.custodians));
    GameAction::CommitGroundForces {
        landings: planet.map_or_else(Vec::new, |planet| vec![Landing { planet: planet.clone(), units }]),
        custodians: None,
        influence: None,
    }
}

fn choose_target(state: &GameState, id: PlayerId) -> Option<i32> {
    let mut candidates: BTreeSet<i32> = BTreeSet::new();
    for system in systems_with_ships(state, id) {
        if system.command_tokens.contains(&id) {
            continue;
        }
        for key in adjacent_systems(state, system.key, None) {
            if !state.systems[&key].command_tokens.contains(&id) {
                candidates.insert(key);
            }
        }
    }
    let options: Vec<i32> = candidates.into_iter().collect();
    if options.is_empty() {
        return None;
    }
    Some(options[state.version as usize % options.len()])
}

/// The next move for whoever the game is waiting on, if anyone.
pub fn bot_move(state: &GameState) -> Option<BotMove> {
    if state.phase == Phase::Finished {
        return None;
    }
    let prompt = open_prompts(state).first().copied();
    if let Some(prompt) = prompt {
        if matches!(prompt.body, PromptBody::Effect { .. }) {
            // The effect's own suggestion, or the first answer the rules accept.
            let action = effect_answers(state, prompt)
                .into_iter()
                .find(|a| apply_action(state, prompt.player, a).is_ok())
                .unwrap_or_else(|| answer(state, prompt));
            return Some(BotMove { player: prompt.player, action });
        }
        return Some(BotMove { player: prompt.player, action: answer(state, prompt) });
    }

    let id = state.active_player?;
    let player = &state.players[&id];

    if state.phase == Phase::Strategy {
        let cards = available_strategy_cards(state);
        return Some(BotMove {
            player: id,
            action: GameAction::PickStrategyCard { card: cards[state.version as usize % cards.len()].clone() },
        });
    }
    if state.phase != Phase::Action {
        return None;
    }

    if let Some(tactical) = &state.tactical {
        return match tactical.step {
            TacticalStep::Movement => Some(BotMove { player: id, action: movement(state, id) }),
            TacticalStep::Bombardment => Some(BotMove { player: id, action: GameAction::Bombard { targets: vec![] } }),
            TacticalStep::Commit => Some(BotMove { player: id, action: landing(state, id) }),
            TacticalStep::Production => Some(BotMove {
                player: id,
                action: GameAction::Produce {
                    units: vec![],
                    payment: Payment { planets: vec![], trade_goods: 0 },
                },
            }),
            _ => None,
        };
    }

    if state.actions_this_turn > 0 {
        return Some(BotMove { player: id, action: GameAction::EndTurn });
    }
    let target =
        if player.pools.tactic > 0 && state.version % 3 != 0 { choose_target(state, id) } else { None };
    if let Some(target) = target {
        return Some(BotMove { player: id, action: GameAction::ActivateSystem { system: target, influence: None } });
    }
    if player.strategy_cards.iter().any(|card| !card.exhausted) {
        return Some(BotMove {
            player: id,
            action: GameAction::StrategicAction { payload: strategic_payload(state, id) },
        });
    }
    Some(BotMove { player: id, action: GameAction::Pass })
}

/// Plays automatically until the game ends or the move budget runs out.
pub fn autoplay(state: &GameState, moves: i32) -> GameState {
    let mut current = state.clone();
    for _ in 0..moves {
        let Some(m) = bot_move(&current) else { return current };
        current = play(&current, m.player, &m.action);
    }
    current
}
