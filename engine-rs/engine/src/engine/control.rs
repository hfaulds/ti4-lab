//! Port of app/game/engine/control.ts: victory, exploration and planet control.
use crate::data::{
    attachments_by_id, explorations_by_id, is_structure, objectives_by_id, ExplorationDeck, ExplorationResolution,
    PlanetTrait,
};
use crate::engine::board::{
    is_legendary, planet_of, planet_tech_specialties, planet_traits, system_of, system_of_mut, MALLICE,
    WORMHOLE_NEXUS_ID,
};
use crate::engine::events::after_gaining_control;
use crate::engine::helpers::{
    ask, count_of, draw, has_ships, has_tech, initiative_order, log, player_name, player_of, total_units,
    unit_types, LogExtra, NewPrompt,
};
use crate::engine::reactions::{effect_for, open_window, owns_ability, resolve_or_ask};
use crate::engine::Result;
use crate::state::{
    Deck, Decks, Expansion, GameState, Phase, PlayerId, PromptBody, Reaction, SystemKey, UnitCounts, UnitType,
    WindowContext, WindowId,
};

// --- Victory ----------------------------------------------------------------

pub fn victory_points(state: &GameState, id: PlayerId) -> i32 {
    let player = &state.players[&id];
    let publics: i32 = state
        .public_objectives
        .iter()
        .filter(|o| o.scored_by.contains(&id))
        .map(|o| objectives_by_id().get(&o.id).map_or(0, |d| d.points))
        .sum();
    let secrets: i32 =
        player.scored_secrets.iter().map(|s| objectives_by_id().get(s).map_or(1, |d| d.points)).sum();
    // Holy Planet of Ixth is worth a point to whoever controls it.
    let holy = state
        .planets
        .values()
        .filter(|p| p.controller == Some(id) && p.attachments.iter().any(|a| a == "holy_planet_of_ixth"))
        .count() as i32;
    publics + secrets + player.bonus_victory_points + holy
}

pub fn scored_objectives(state: &GameState, id: PlayerId) -> i32 {
    state.public_objectives.iter().filter(|o| o.scored_by.contains(&id)).count() as i32
        + state.players[&id].scored_secrets.len() as i32
}

/// Ends the game once a player reaches the victory point goal (LRR 98.7).
pub fn check_victory(state: &mut GameState) {
    if state.phase == Phase::Finished {
        return;
    }
    let winners: Vec<PlayerId> = initiative_order(state)
        .into_iter()
        .filter(|&id| victory_points(state, id) >= state.options.victory_points)
        .collect();
    if let Some(&winner) = winners.first() {
        finish_game(state, winner);
    }
}

pub fn finish_game(state: &mut GameState, winner: PlayerId) {
    state.phase = Phase::Finished;
    state.winner = Some(winner);
    state.prompts = Vec::new();
    state.tactical = None;
    state.strategic = None;
    state.active_player = None;
    let text = format!("{} wins with {} victory points.", player_name(state, winner), victory_points(state, winner));
    log(state, text, LogExtra::default());
}

/// Heroes unlock at three scored objectives (LRR 51.10).
pub fn unlock_leaders(state: &mut GameState) {
    for id in state.seating.clone() {
        let locked = state.players[&id]
            .leaders
            .iter()
            .find(|l| l.kind == crate::state::LeaderType::Hero)
            .is_some_and(|h| h.status == crate::state::LeaderStatus::Locked);
        if locked && scored_objectives(state, id) >= 3 {
            let player = state.players.get_mut(&id).expect("seated player");
            let hero = player
                .leaders
                .iter_mut()
                .find(|l| l.kind == crate::state::LeaderType::Hero)
                .expect("hero exists");
            hero.status = crate::state::LeaderStatus::Ready;
            let name = player.name.clone();
            log(state, format!("{name} unlocked their hero."), LogExtra::player(id));
        }
    }
}

// --- Exploration ------------------------------------------------------------

const RESEARCH_FACILITIES: [&str; 4] = ["biotic", "cybernetic", "propulsion", "warfare"];

/// `state.decks[deck]` for an exploration deck.
pub fn exploration_deck(decks: &mut Decks, deck: ExplorationDeck) -> &mut Deck {
    match deck {
        ExplorationDeck::Cultural => &mut decks.cultural,
        ExplorationDeck::Hazardous => &mut decks.hazardous,
        ExplorationDeck::Industrial => &mut decks.industrial,
        ExplorationDeck::Frontier => &mut decks.frontier,
    }
}

fn draw_exploration(state: &mut GameState, deck: ExplorationDeck) -> Option<String> {
    let GameState { rng, decks, .. } = state;
    draw(rng, exploration_deck(decks, deck))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExploreTarget {
    pub planet: Option<String>,
    pub system: Option<SystemKey>,
}

pub fn explore(state: &mut GameState, id: PlayerId, deck: ExplorationDeck, target: &ExploreTarget) -> Result<()> {
    let Some(card_id) = draw_exploration(state, deck) else { return Ok(()) };
    let planet = target.planet.as_ref().and_then(|p| state.planets.get(p));
    // Distant Suns: with a mech on the planet, the Naaz-Rokha draw 2 and choose 1.
    if let Some(planet) = planet {
        let planet_system = planet.system;
        if count_of(planet.units.get(&id), UnitType::Mech) > 0 && owns_ability(state, id, "distant_suns") {
            if let Some(second) = draw_exploration(state, deck) {
                let name = target.planet.clone().expect("planet target");
                log(
                    state,
                    format!("{} explored {name} with Distant Suns.", player_name(state, id)),
                    LogExtra::player(id),
                );
                ask(
                    state,
                    vec![NewPrompt::new(
                        id,
                        PromptBody::Effect {
                            reaction: Reaction::Ability { id: "distant_suns".to_string() },
                            context: WindowContext {
                                planet: Some(name),
                                system: Some(planet_system),
                                cards: Some(vec![card_id, second]),
                                ..Default::default()
                            },
                            optional: None,
                        },
                    )],
                );
                return Ok(());
            }
        }
    }
    resolve_exploration(state, id, &card_id, target)
}

/// Exploration cards that stay in the player's play area.
const KEPT_IN_PLAY: [&str; 1] = ["Enigmatic Device"];

/// Resolves an exploration card that has been drawn.
pub fn resolve_exploration(state: &mut GameState, id: PlayerId, card_id: &str, target: &ExploreTarget) -> Result<()> {
    let player_name_text = player_of(state, id)?.name.clone();
    let card = explorations_by_id()
        .get(card_id)
        .copied()
        .unwrap_or_else(|| panic!("Cannot read properties of undefined (reading 'name')"));
    let place = target.planet.clone().unwrap_or_else(|| "the frontier".to_string());
    log(state, format!("{player_name_text} explored {place}: {}.", card.name), LogExtra::player(id));
    let system = match target.system {
        Some(system) => Some(system),
        None => match &target.planet {
            Some(p) => Some(planet_of(state, p)?.system),
            None => None,
        },
    };
    let context = WindowContext {
        planet: target.planet.clone(),
        system,
        card: Some(card_id.to_string()),
        ..Default::default()
    };
    let kept = KEPT_IN_PLAY.contains(&card.name.as_str());

    if card.resolution == ExplorationResolution::Fragment {
        state.players.get_mut(&id).expect("player exists").relic_fragments.push(card.id.clone());
    } else {
        match (&target.planet, &card.attachment_id) {
            (Some(planet_name), Some(attachment_id)) if card.resolution == ExplorationResolution::Attach => {
                planet_of(state, planet_name)?;
                // A research facility on a planet that already has a specialty gives
                // +1 resource and +1 influence instead.
                let already_specialised = RESEARCH_FACILITIES.contains(&attachment_id.as_str())
                    && !planet_tech_specialties(state, planet_name).is_empty();
                let attachment =
                    if already_specialised { format!("{attachment_id}stat") } else { attachment_id.clone() };
                if attachments_by_id().contains_key(&attachment) {
                    state.planets.get_mut(planet_name).expect("planet exists").attachments.push(attachment);
                }
            }
            _ => {
                if kept {
                    state
                        .players
                        .get_mut(&id)
                        .expect("player exists")
                        .exploration_cards
                        .get_or_insert_with(Vec::new)
                        .push(card.id.clone());
                } else if card.resolution == ExplorationResolution::Instant {
                    exploration_deck(&mut state.decks, card.deck).discard.push(card.id.clone());
                }
            }
        }
        // Wormhole tokens and the Mirage are purged once placed.
        let reaction = Reaction::Exploration { id: card_id.to_string() };
        if kept {
            // Used later, from the play area.
        } else if effect_for(&reaction).is_some() {
            resolve_or_ask(state, id, reaction, context, None)?;
        } else if card.resolution != ExplorationResolution::Attach {
            ask(
                state,
                vec![NewPrompt::new(
                    id,
                    PromptBody::Resolve {
                        title: format!("Exploration: {}", card.name),
                        text: card.text.clone(),
                        card: Some(card.id.clone()),
                    },
                )],
            );
        }
    }
    if let Some(planet) = &target.planet {
        after_exploring_planet(state, id, planet);
    }
    Ok(())
}

fn after_exploring_planet(state: &mut GameState, id: PlayerId, name: &str) {
    // Pre-Fab Arcologies
    if has_tech(state, id, &["pfa"]) && state.planets.get(name).and_then(|p| p.controller) == Some(id) {
        state.planets.get_mut(name).expect("planet exists").exhausted = false;
    }
    // Terragenesis
    let system = state.planets.get(name).map(|p| p.system);
    open_window(
        state,
        WindowId::AfterExplore,
        WindowContext { planet: Some(name.to_string()), system, ..Default::default() },
        Some(vec![id]),
        None,
    );
}

pub fn explore_planet(state: &mut GameState, id: PlayerId, name: &str) -> Result<()> {
    if !state.options.expansions.contains(&Expansion::Pok) {
        return Ok(());
    }
    let traits = planet_traits(state, name);
    let Some(&first) = traits.first() else { return Ok(()) };
    // Planets with several traits let the player choose; the first is taken
    // here and the table can redraw from another deck by hand.
    let deck = match first {
        PlanetTrait::Cultural => ExplorationDeck::Cultural,
        PlanetTrait::Hazardous => ExplorationDeck::Hazardous,
        PlanetTrait::Industrial => ExplorationDeck::Industrial,
    };
    explore(state, id, deck, &ExploreTarget { planet: Some(name.to_string()), system: None })
}

pub fn explore_frontier(state: &mut GameState, id: PlayerId, key: SystemKey) -> Result<()> {
    let system = system_of_mut(state, key)?;
    if !system.frontier {
        return Ok(());
    }
    system.frontier = false;
    explore(state, id, ExplorationDeck::Frontier, &ExploreTarget { planet: None, system: Some(key) })
}

// --- Control ----------------------------------------------------------------

pub fn activate_nexus(state: &mut GameState) {
    let Some(nexus) = state.systems.values_mut().find(|s| s.system_id == WORMHOLE_NEXUS_ID) else { return };
    if nexus.inactive_wormholes.is_empty() {
        return;
    }
    nexus.inactive_wormholes = Vec::new();
    log(state, "The wormhole nexus is now active.", LogExtra::default());
}

/// `gainControl`'s options; both default to true.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GainControlOptions {
    pub exhaust: Option<bool>,
    pub explore: Option<bool>,
}

pub fn gain_control(state: &mut GameState, id: PlayerId, name: &str, options: GainControlOptions) -> Result<()> {
    let planet = planet_of(state, name)?;
    if planet.controller == Some(id) {
        return Ok(());
    }
    let player_name_text = player_of(state, id)?.name.clone();
    let previous = planet.controller;

    // Structures belonging to anyone else do not survive the takeover.
    let mut lost = UnitCounts::new();
    let planet = state.planets.get_mut(name).expect("planet exists");
    let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
    for owner in owners {
        if owner == id {
            continue;
        }
        for kind in unit_types(planet.units.get(&owner)) {
            if !is_structure(kind) {
                continue;
            }
            let group = planet.units.get_mut(&owner).expect("owner has units");
            *lost.entry(kind).or_insert(0) += group[&kind].count;
            group.shift_remove(&kind);
        }
        if unit_types(planet.units.get(&owner)).is_empty() {
            planet.units.remove(&owner);
        }
    }

    planet.controller = Some(id);
    planet.exhausted = options.exhaust.unwrap_or(true);
    let text = match previous {
        None => format!("{player_name_text} took control of {name}."),
        Some(previous) => format!("{player_name_text} took {name} from {}.", player_name(state, previous)),
    };
    log(state, text, LogExtra::player(id));

    if name == MALLICE {
        activate_nexus(state);
    }
    if is_legendary(state, name) {
        let planet = state.planets.get_mut(name).expect("planet exists");
        planet.legendary_exhausted = if previous.is_some() { planet.legendary_exhausted } else { Some(false) };
    }
    if previous.is_none() && options.explore.unwrap_or(true) {
        explore_planet(state, id, name)?;
    }
    if let Some(previous) = previous {
        check_elimination(state, previous);
    }
    after_gaining_control(state, id, name, previous, &lost)
}

/// Removes a player who has no ground forces, no unit with PRODUCTION and no
/// planets from the game (LRR 33).
pub fn check_elimination(state: &mut GameState, id: PlayerId) {
    let Some(player) = state.players.get(&id) else { return };
    if player.eliminated {
        return;
    }
    let ground = |t: UnitType| t == UnitType::Infantry || t == UnitType::Mech;
    let has_ground_forces = state.planets.values().any(|p| total_units(p.units.get(&id), ground) > 0)
        || state.systems.values().any(|s| total_units(s.space.get(&id), ground) > 0);
    let dock = |t: UnitType| t == UnitType::Spacedock;
    let has_production = state.planets.values().any(|p| total_units(p.units.get(&id), dock) > 0)
        || state.systems.values().any(|s| total_units(s.space.get(&id), dock) > 0);
    let has_planets = state.planets.values().any(|p| p.controller == Some(id));
    if has_ground_forces || has_production || has_planets {
        return;
    }

    let player = state.players.get_mut(&id).expect("player exists");
    player.eliminated = true;
    player.passed = true;
    // Support for the Throne is worth nothing once its owner is gone.
    for other in state.seating.clone() {
        let holder = state.players.get_mut(&other).expect("seated player");
        let notes = holder.promissory_notes_in_play.iter().filter(|n| n.id == "sftt" && n.owner == id).count();
        if notes == 0 {
            continue;
        }
        holder.promissory_notes_in_play.retain(|n| !(n.id == "sftt" && n.owner == id));
        holder.bonus_victory_points -= notes as i32;
    }
    for system in state.systems.values_mut() {
        system.space.remove(&id);
        system.command_tokens.retain(|&t| t != id);
    }
    let player = state.players.get_mut(&id).expect("player exists");
    let action_cards = std::mem::take(&mut player.action_cards);
    let mut secrets = std::mem::take(&mut player.secret_objectives);
    secrets.extend(player.scored_secrets.iter().cloned());
    player.strategy_cards = Vec::new();
    let name = player.name.clone();
    state.decks.action_cards.discard.extend(action_cards);
    state.decks.secret_objectives.draw.extend(secrets);
    state.laws.retain(|law| law.owner != Some(id));
    state.prompts.retain(|p| p.player != id);
    if state.speaker == id {
        let seats: Vec<PlayerId> =
            state.seating.iter().copied().filter(|s| !state.players[s].eliminated).collect();
        let index = state.seating.iter().position(|&s| s == id);
        // `indexOf` is -1 when the speaker is not seated: slice(0) and slice(0, -1).
        let (after, before): (Vec<PlayerId>, Vec<PlayerId>) = match index {
            Some(i) => (state.seating[i + 1..].to_vec(), state.seating[..i].to_vec()),
            None => (
                state.seating.clone(),
                state.seating[..state.seating.len().saturating_sub(1)].to_vec(),
            ),
        };
        if let Some(next) = after.into_iter().chain(before).find(|s| seats.contains(s)) {
            state.speaker = next;
        }
    }
    log(state, format!("{name} has been eliminated."), LogExtra::player(id));
}

pub fn ships_present(state: &GameState, key: SystemKey, id: PlayerId) -> Result<bool> {
    Ok(has_ships(system_of(state, key)?.space.get(&id)))
}
