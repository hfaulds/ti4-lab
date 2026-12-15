//! Port of app/game/engine/effects/pok.ts.
//!
//! Prophecy of Kings action cards, faction abilities, technologies, units and
//! promissory notes.
use std::collections::BTreeMap;

use indexmap::IndexMap;

use crate::actions::{ProductionOrder, Research};
use crate::data::{
    action_cards_by_id, agendas_by_id, explorations_by_id, is_ship, is_structure, technologies_by_id, unit_name,
    units_by_id, ExplorationDeck, ExplorationResolution, PlanetTrait,
};
use crate::engine::agenda::{agenda_outcomes, can_vote, player_by_name};
use crate::engine::board::{
    adjacent_systems, anomalies_of, are_neighbors, controlled_planets, is_home_system, planet_influence, planet_of,
    planet_of_mut, planet_resources, planet_tech_specialties, planet_traits, system_of, systems_with_ships,
    MECATOL_REX,
};
use crate::engine::combat::{combat_flag, enforce_fleet_supply, remove_excess_cargo, set_combat_flag};
use crate::engine::control::{explore_frontier, explore_planet, exploration_deck, resolve_exploration, ExploreTarget};
use crate::engine::economy::{pay, produce, Currency, ProduceOptions};
use crate::engine::effects::agenda::keleres_riders;
use crate::engine::effects::general::{transfer_ground_forces, TransferOptions};
use crate::engine::effects::helpers::{
    exhaust_tech, own_planet, place_command_token, place_units, ready_tech, set_tactical_flag, target_planet,
    target_player, target_system, target_technology, Where,
};
use crate::engine::effects::leaders::{
    bot, ctx_player, ctx_system, current_combat_mut, current_combat_sides, forces_mut, nothing, run, space_combat_mut,
    target_unit, targets, throw, unique, unit_str, unit_type_of, usable, windows,
};
use crate::engine::effects::{Effect, EffectArea, EffectTable};
use crate::engine::helpers::{
    add_units, any_unit, ask, count_of, draw, ensure, log, player_name, player_of, player_of_mut, plural,
    remove_units, shuffle, tokens_in_reinforcements, total_units, unit_of, unit_types, units_available, LogExtra,
    NewPrompt,
};
use crate::engine::leaders::ready_leader;
use crate::engine::payment::find_payment;
use crate::engine::phases::{available_strategy_cards, end_turn_now};
use crate::engine::reactions::cancel_pending;
use crate::engine::relics::{check_fragments, fragment_set, gain_command_tokens, gain_relic, pool_choice, purge_fragments};
use crate::engine::tactical::describe_system;
use crate::engine::technology::{missing_prerequisites, research, researchable_technologies};
use crate::engine::transactions::receive_note;
use crate::engine::units::{holds_unit, unit_is};
use crate::engine::Result;
use crate::state::{
    AgendaStep, CapturedUnit, EffectTargets, FactionId, GameState, Payment, PlayerId, ProductionTarget, PromptBody,
    Recombination, SystemKey, SystemState, TacticalStep, UnitType, WindowId, Wormhole,
};

fn no_payment() -> Payment {
    Payment { planets: vec![], trade_goods: 0 }
}

/// A `Research` request: `{ technology, skips }`.
pub(crate) fn research_request(technology: String, skips: Option<Vec<String>>) -> Research {
    Research {
        technology,
        skips,
        use_aida: None,
        inheritance: None,
        prophets_tears: None,
        riftmeld: None,
    }
}

fn others(state: &GameState, id: PlayerId) -> Vec<PlayerId> {
    state.seating.iter().copied().filter(|&other| other != id && !state.players[&other].eliminated).collect()
}

/// Whether a player has units in a system, in space or on its planets.
fn has_units_in(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    let system = throw(system_of(state, key));
    total_units(system.space.get(&id), any_unit) > 0
        || system.planets.iter().any(|p| total_units(state.planets[p.as_str()].units.get(&id), any_unit) > 0)
}

fn active_system(state: &GameState) -> Option<&SystemState> {
    state.tactical.as_ref().map(|t| throw(system_of(state, t.system)))
}

/// `activeSystem(state)?.planets ?? []`.
fn active_planets(state: &GameState) -> Vec<String> {
    active_system(state).map_or(Vec::new(), |s| s.planets.clone())
}

/// Hands a random promissory note from one player to another, if they have one.
pub fn take_note(state: &mut GameState, from: PlayerId, to: PlayerId) -> Result<()> {
    let giver = player_of(state, from)?;
    // Hubris: nobody gives the Mahact their Alliance.
    let eligible: Vec<usize> = (0..giver.promissory_notes.len())
        .filter(|&i| !(giver.promissory_notes[i].id == "an" && state.players[&to].faction == FactionId::Mahact))
        .collect();
    if eligible.is_empty() {
        return Ok(());
    }
    // Shuffling indexes draws the same numbers as shuffling the notes.
    let index = shuffle(state, &eligible)[0];
    let giver = player_of_mut(state, from)?;
    let note = giver.promissory_notes.remove(index);
    let name = giver.name.clone();
    receive_note(state, to, note)?;
    log(state, format!("{name} gave a promissory note to {}.", player_name(state, to)), LogExtra::default());
    Ok(())
}

fn trait_name(t: PlanetTrait) -> &'static str {
    match t {
        PlanetTrait::Industrial => "industrial",
        PlanetTrait::Hazardous => "hazardous",
        PlanetTrait::Cultural => "cultural",
    }
}

fn deck_of(choice: Option<&str>) -> Option<ExplorationDeck> {
    serde_json::from_value(serde_json::Value::String(choice?.to_string())).ok()
}

// --- Action cards ---------------------------------------------------------------

fn action_cards() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "Archaeological Expedition",
        Effect {
            action: true,
            targets: targets(&["choice"]),
            play: run(|state, id, targets, _| {
                let deck = targets.choice.as_deref();
                ensure(
                    controlled_planets(state, id)
                        .iter()
                        .any(|p| planet_traits(state, &p.name).into_iter().any(|t| Some(trait_name(t)) == deck)),
                    "Choose the exploration deck of a planet trait you control.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let deck = deck_of(targets.choice.as_deref()).expect("targets.choice is an exploration deck");
                player_of(state, id)?;
                let mut fragments = 0;
                for _ in 0..3 {
                    let Some(card) = draw(&mut state.rng, exploration_deck(&mut state.decks, deck)) else { break };
                    if explorations_by_id().get(&card).is_some_and(|e| e.resolution == ExplorationResolution::Fragment) {
                        player_of_mut(state, id)?.relic_fragments.push(card);
                        fragments += 1;
                    } else {
                        exploration_deck(&mut state.decks, deck).discard.push(card);
                    }
                }
                let text = format!("{} found {}.", state.players[&id].name, plural(fragments, "relic fragment"));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut counts: IndexMap<&'static str, i32> = IndexMap::new();
                for planet in controlled_planets(state, id) {
                    for t in planet_traits(state, &planet.name) {
                        *counts.entry(trait_name(t)).or_insert(0) += 1;
                    }
                }
                let mut entries: Vec<(&str, i32)> = counts.into_iter().collect();
                entries.sort_by(|a, b| b.1.cmp(&a.1));
                entries.first().map(|best| EffectTargets { choice: Some(best.0.to_string()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Confounding Legal Text",
        Effect {
            windows: windows(&[WindowId::WhenElected]),
            usable: usable(|state, id, _| {
                let elected = player_by_name(state, state.agenda.as_ref().and_then(|a| a.result.as_deref()));
                elected.is_some() && elected != Some(id)
            }),
            resolve: run(|state, id, _, _| {
                let name = state.players[&id].name.clone();
                state.agenda.as_mut().expect("an agenda is in progress").result = Some(name);
                log(state, format!("{} is elected instead.", player_name(state, id)), LogExtra::default());
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "Coup d'Etat",
        Effect {
            windows: windows(&[WindowId::BeforeStrategicAction]),
            usable: usable(|state, id, context| {
                context.player.is_some() && context.player != Some(id) && state.queued_strategic.is_some()
            }),
            resolve: run(|state, _id, _targets, context| {
                state.queued_strategic = None;
                let player = ctx_player(context);
                log(state, format!("{}'s turn ends.", player_name(state, player)), LogExtra::default());
                end_turn_now(state, player)
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Deadly Plot",
        Effect {
            windows: windows(&[WindowId::WhenOutcomeResolved]),
            usable: usable(|state, id, _| {
                let Some(agenda) = state.agenda.as_ref() else { return false };
                if agenda.card.as_deref().is_none_or(str::is_empty) || agenda.result.is_none() {
                    return false;
                }
                let result = agenda.result.as_ref();
                agenda.votes.iter().any(|v| v.player == id && Some(&v.outcome) != result && v.votes > 0)
                    || agenda
                        .predictions
                        .as_ref()
                        .is_some_and(|ps| ps.iter().any(|p| p.player == id && Some(&p.outcome) != result))
            }),
            resolve: run(|state, id, _, _| {
                let agenda = state.agenda.as_ref().expect("an agenda is in progress");
                let Some(card) = agenda.card.clone().filter(|c| !c.is_empty() && agenda.step == Some(AgendaStep::Outcome))
                else {
                    return Ok(());
                };
                state.decks.agendas.discard.push(card.clone());
                let name = agendas_by_id().get(&card).map_or(card.clone(), |a| a.name.clone());
                log(state, format!("{name} was discarded with no effect."), LogExtra::default());
                let agenda = state.agenda.as_mut().expect("an agenda is in progress");
                agenda.result = None;
                agenda.step = Some(AgendaStep::Done);
                let names: Vec<String> = controlled_planets(state, id).iter().map(|p| p.name.clone()).collect();
                for name in names {
                    state.planets.get_mut(&name).expect("planet exists").exhausted = true;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Decoy Operation",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["transfers"]),
            usable: usable(|state, id, context| {
                let Some(key) = context.system.filter(|_| context.player != Some(id)) else { return false };
                throw(system_of(state, key)).planets.iter().any(|p| {
                    let planet = &state.planets[p.as_str()];
                    total_units(planet.units.get(&id), is_structure) > 0 && planet.controller == Some(id)
                })
            }),
            play: run(|state, _id, targets, context| {
                for transfer in targets.transfers.iter().flatten() {
                    ensure(
                        Some(planet_of(state, &transfer.to)?.system) == context.system,
                        "Place them on a planet you control in the active system.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| transfer_ground_forces(state, id, targets, TransferOptions { limit: 2, ..Default::default() })),
            ..Default::default()
        },
    );
    t.insert(
        "Diplomatic Pressure",
        Effect {
            windows: windows(&[WindowId::AgendaRevealed]),
            targets: targets(&["player"]),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let from = target_player(state, id, targets, true)?;
                take_note(state, from, id)
            }),
            bot: bot(|state, id, _| {
                let mut ranked = others(state, id);
                ranked.sort_by(|a, b| {
                    state.players[b].promissory_notes.len().cmp(&state.players[a].promissory_notes.len())
                });
                let target = ranked.first().copied()?;
                if state.players[&target].promissory_notes.is_empty() {
                    return None;
                }
                Some(EffectTargets { player: Some(target), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Divert Funding",
        Effect {
            action: true,
            targets: targets(&["card", "technology", "planets"]),
            play: run(|state, id, targets, _| {
                let returned = technologies_by_id().get(targets.card.as_deref().unwrap_or(""));
                ensure(
                    returned.is_some_and(|r| state.players[&id].technologies.contains(&r.id)),
                    "Choose a technology you own to return.",
                )?;
                let returned = returned.expect("checked");
                ensure(
                    !returned.unit_upgrade && returned.faction.is_none(),
                    "Return a non-unit upgrade, non-faction technology.",
                )?;
                target_technology(targets)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let player = player_of_mut(state, id)?;
                player.technologies.retain(|t| Some(t) != targets.card.as_ref());
                player.exhausted_technologies.retain(|t| Some(t) != targets.card.as_ref());
                let card = targets.card.as_deref().expect("targets.card is set");
                let text = format!("{} returned {}.", player.name, technologies_by_id()[card].name);
                log(state, text, LogExtra::player(id));
                research(state, id, &research_request(target_technology(targets)?, targets.planets.clone()))
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Exploration Probe",
        Effect {
            action: true,
            targets: targets(&["system"]),
            usable: usable(|state, id, _| !probe_targets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let keys = probe_targets(state, id);
                ensure(
                    keys.contains(&target_system(state, targets)?.key),
                    "Choose a frontier token in or next to a system with your ships.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                explore_frontier(state, id, key)
            }),
            bot: bot(|state, id, _| {
                probe_targets(state, id).first().map(|&system| EffectTargets { system: Some(system), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Manipulate Investments",
        Effect {
            windows: windows(&[WindowId::StrategyStart]),
            targets: targets(&["cards"]),
            play: run(|state, _id, targets, _| {
                let cards = targets.cards.clone().unwrap_or_default();
                ensure(cards.len() == 5, "Place 5 trade goods.")?;
                ensure(unique(cards.iter()).len() >= 3, "Place them on at least 3 different strategy cards.")?;
                let open = available_strategy_cards(state);
                ensure(cards.iter().all(|c| open.contains(c)), "Place them on strategy cards nobody holds.")
            }),
            resolve: run(|state, _id, targets, _| {
                for card in targets.cards.iter().flatten() {
                    *state.strategy_card_bonus.entry(card.clone()).or_insert(0) += 1;
                }
                Ok(())
            }),
            bot: bot(|state, _, _| {
                let open = available_strategy_cards(state);
                if open.len() < 3 {
                    return None;
                }
                let cards = vec![open[0].clone(), open[0].clone(), open[1].clone(), open[1].clone(), open[2].clone()];
                Some(EffectTargets { cards: Some(cards), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Nav Suite",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, context| {
                context.player == Some(id) && state.tactical.as_ref().is_some_and(|t| t.step == TacticalStep::Movement)
            }),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "navsuite", id)),
            ..Default::default()
        },
    );
    t.insert(
        "Refit Troops",
        Effect {
            action: true,
            targets: targets(&["planets"]),
            usable: usable(|state, id, _| {
                units_available(state, id, UnitType::Mech) > 0
                    && controlled_planets(state, id).iter().any(|p| count_of(p.units.get(&id), UnitType::Infantry) > 0)
            }),
            play: run(|state, id, targets, _| {
                let planets = targets.planets.clone().unwrap_or_default();
                ensure(!planets.is_empty() && planets.len() <= 2, "Choose 1 or 2 infantry.")?;
                ensure(
                    units_available(state, id, UnitType::Mech) >= planets.len() as i32,
                    "You do not have that many mechs.",
                )?;
                for name in unique(planets.iter()) {
                    let needed = planets.iter().filter(|p| *p == name).count() as i32;
                    ensure(
                        count_of(planet_of(state, name)?.units.get(&id), UnitType::Infantry) >= needed,
                        format!("You do not have {needed} infantry on {name}."),
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                for name in targets.planets.iter().flatten() {
                    let planet = planet_of(state, name)?;
                    if count_of(planet.units.get(&id), UnitType::Infantry) == 0
                        || units_available(state, id, UnitType::Mech) == 0
                    {
                        continue;
                    }
                    let units = &mut planet_of_mut(state, name)?.units;
                    remove_units(units, id, UnitType::Infantry, 1, true)?;
                    add_units(units, id, UnitType::Mech, 1, 0);
                }
                log(state, format!("{} refit infantry into mechs.", player_name(state, id)), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let limit = 2.min(units_available(state, id, UnitType::Mech)).max(0) as usize;
                let planets: Vec<String> = controlled_planets(state, id)
                    .iter()
                    .filter(|p| count_of(p.units.get(&id), UnitType::Infantry) > 0)
                    .map(|p| p.name.clone())
                    .take(limit)
                    .collect();
                if planets.is_empty() {
                    None
                } else {
                    Some(EffectTargets { planets: Some(planets), ..Default::default() })
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Reveal Prototype",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            targets: targets(&["technology", "payment"]),
            usable: usable(|state, id, _| {
                current_combat_sides(state).is_some_and(|(a, d)| a == id || d == id) && !prototypes(state, id).is_empty()
            }),
            play: run(|state, id, targets, _| {
                let options = prototypes(state, id);
                ensure(
                    options.contains(&target_technology(targets)?),
                    "Choose a unit upgrade for a unit in this combat.",
                )?;
                pay(state, id, targets.payment.as_ref(), Currency::Resources, 4, None)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| research(state, id, &research_request(target_technology(targets)?, None))),
            bot: bot(|state, id, _| {
                let technology = prototypes(state, id).into_iter().next();
                let payment = find_payment(state, id, 4, Currency::Resources);
                match (technology, payment) {
                    (Some(technology), Some(payment)) => Some(EffectTargets {
                        technology: Some(technology),
                        payment: Some(payment),
                        ..Default::default()
                    }),
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Reverse Engineer",
        Effect {
            windows: windows(&[WindowId::AfterActionCardDiscarded]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.card.as_deref().is_some_and(|card| {
                        !card.is_empty()
                            && action_cards_by_id().get(card).is_some_and(|c| c.component_action)
                            && state.decks.action_cards.discard.iter().any(|c| c == card)
                    })
            }),
            resolve: run(|state, id, _targets, context| {
                let card = context.card.clone().expect("context.card is set");
                let discard = &mut state.decks.action_cards.discard;
                let Some(index) = discard.iter().rposition(|c| *c == card) else { return Ok(()) };
                discard.remove(index);
                player_of_mut(state, id)?.action_cards.push(card);
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "Rout",
        Effect {
            windows: windows(&[WindowId::AnnounceRetreats]),
            usable: usable(|state, id, _| {
                state.tactical.as_ref().and_then(|t| t.space_combat.as_ref()).is_some_and(|c| c.defender == id)
            }),
            resolve: run(|state, id, _, _| {
                set_combat_flag(space_combat_mut(state), "r.rout", id);
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Scuttle",
        Effect {
            action: true,
            targets: targets(&["system", "units"]),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                let ships: Vec<(UnitType, i32)> =
                    targets.units.iter().flatten().map(|(&t, &n)| (t, n)).collect();
                let total = ships.iter().fold(0, |sum, &(_, n)| sum + n);
                ensure((1..=2).contains(&total), "Choose 1 or 2 ships.")?;
                for (kind, count) in ships {
                    ensure(is_ship(kind) && kind != UnitType::Fighter, "Choose non-fighter ships.")?;
                    ensure(
                        count_of(system.space.get(&id), kind) >= count,
                        format!("You do not have that many {} there.", unit_name(kind)),
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                let mut value = 0;
                for (&kind, &count) in targets.units.iter().flatten() {
                    let removed = count.min(count_of(state.systems[&key].space.get(&id), kind));
                    if removed <= 0 {
                        continue;
                    }
                    remove_units(&mut state.systems.get_mut(&key).expect("system exists").space, id, kind, removed, true)?;
                    value += unit_of(state, id, kind).and_then(|u| u.cost).unwrap_or(0) * removed;
                }
                remove_excess_cargo(state, key, id)?;
                player_of_mut(state, id)?.trade_goods += value;
                let text = format!("{} scuttled ships for {}.", player_name(state, id), plural(value, "trade good"));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Seize Artifact",
        Effect {
            action: true,
            targets: targets(&["player", "fragments"]),
            usable: usable(|state, id, _| !seizable(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                ensure(seizable(state, id).contains(&victim), "Choose a neighbor with a relic fragment.")?;
                let fragment = targets.fragments.as_ref().and_then(|f| f.first());
                ensure(
                    fragment.is_none_or(|f| state.players[&victim].relic_fragments.contains(f)),
                    "Choose one of their relic fragments.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                let held = &player_of(state, victim)?.relic_fragments;
                let fragment = targets.fragments.as_ref().and_then(|f| f.first()).or(held.first()).cloned();
                let Some(fragment) = fragment.filter(|f| !f.is_empty() && held.contains(f)) else { return Ok(()) };
                let victim = player_of_mut(state, victim)?;
                let index = victim.relic_fragments.iter().position(|f| *f == fragment).expect("held");
                victim.relic_fragments.remove(index);
                let victim_name = victim.name.clone();
                player_of_mut(state, id)?.relic_fragments.push(fragment);
                let text = format!("{} took a relic fragment from {victim_name}.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                seizable(state, id).first().map(|&player| EffectTargets { player: Some(player), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Waylay",
        Effect {
            windows: windows(&[WindowId::BeforeAfb]),
            usable: usable(|state, id, _| {
                state
                    .tactical
                    .as_ref()
                    .and_then(|t| t.space_combat.as_ref())
                    .is_some_and(|c| !combat_flag(Some(c), "waylay", id))
            }),
            resolve: run(|state, id, _, _| {
                set_combat_flag(space_combat_mut(state), "waylay", id);
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

/// Frontier tokens in or next to a system with the player's ships.
fn probe_targets(state: &GameState, id: PlayerId) -> Vec<SystemKey> {
    let mut keys = Vec::new();
    for system in systems_with_ships(state, id) {
        for key in std::iter::once(system.key).chain(adjacent_systems(state, system.key, None)) {
            if state.systems.get(&key).is_some_and(|s| s.frontier) {
                keys.push(key);
            }
        }
    }
    unique(keys)
}

/// Unit upgrades for unit types the player has in the current combat.
fn prototypes(state: &GameState, id: PlayerId) -> Vec<String> {
    let Some(tactical) = state.tactical.as_ref() else { return Vec::new() };
    let group = match &tactical.ground_combat {
        Some(ground) => state.planets[ground.planet.as_str()].units.get(&id),
        None => throw(system_of(state, tactical.system)).space.get(&id),
    };
    let types = unit_types(group);
    researchable_technologies(state, id)
        .into_iter()
        .filter(|tech| {
            if !tech.unit_upgrade || !missing_prerequisites(state, id, &tech.id).is_empty() {
                return false;
            }
            types.iter().any(|&kind| {
                unit_of(state, id, kind).is_some_and(|u| u.upgrades_to_unit_id.as_deref().is_some_and(|s| !s.is_empty()))
                    && upgrade_tech_for(state, id, kind).as_deref() == Some(tech.id.as_str())
            })
        })
        .map(|tech| tech.id.clone())
        .collect()
}

fn upgrade_tech_for(state: &GameState, id: PlayerId, kind: UnitType) -> Option<String> {
    let unit = unit_of(state, id, kind)?;
    let upgrade = unit.upgrades_to_unit_id.as_deref().filter(|s| !s.is_empty())?;
    units_by_id().get(upgrade)?.required_tech_id.clone()
}

fn seizable(state: &GameState, id: PlayerId) -> Vec<PlayerId> {
    others(state, id)
        .into_iter()
        .filter(|&other| !state.players[&other].relic_fragments.is_empty() && are_neighbors(state, id, other))
        .collect()
}

// --- Abilities, technologies and units -------------------------------------------

fn sleeper_count(state: &GameState) -> usize {
    state.planets.values().filter(|p| p.sleeper == Some(true)).count()
}

/// Planets in the active system with sleeper tokens.
fn sleepers_here(state: &GameState) -> Vec<String> {
    active_planets(state).into_iter().filter(|p| state.planets[p.as_str()].sleeper == Some(true)).collect()
}

fn abilities() -> EffectTable {
    let mut t = EffectTable::new();
    // Naaz-Rokha: choose 1 of the 2 cards drawn; the other is discarded.
    t.insert(
        "distant_suns",
        Effect {
            targets: targets(&["card"]),
            resolve: run(|state, id, targets, context| {
                let cards = context.cards.clone().unwrap_or_default();
                let chosen = targets.card.clone().or_else(|| cards.first().cloned());
                ensure(chosen.as_ref().is_some_and(|c| cards.contains(c)), "Choose 1 of the cards you drew.")?;
                let chosen = chosen.expect("checked");
                for card in &cards {
                    if *card == chosen {
                        continue;
                    }
                    let deck = explorations_by_id()[card.as_str()].deck;
                    exploration_deck(&mut state.decks, deck).discard.push(card.clone());
                }
                resolve_exploration(
                    state,
                    id,
                    &chosen,
                    &ExploreTarget { planet: context.planet.clone(), system: context.system },
                )
            }),
            bot: bot(|_state, _id, context| {
                let cards = context.cards.clone().unwrap_or_default();
                // Relic fragments and attachments are worth more than most instant cards.
                let resolution =
                    |c: &String, r: ExplorationResolution| explorations_by_id().get(c).is_some_and(|e| e.resolution == r);
                let best = cards
                    .iter()
                    .find(|c| resolution(c, ExplorationResolution::Attach))
                    .or_else(|| cards.iter().find(|c| resolution(c, ExplorationResolution::Fragment)))
                    .or(cards.first())
                    .cloned();
                Some(EffectTargets { card: best, ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "fabrication",
        Effect {
            action: true,
            targets: targets(&["fragments", "choice"]),
            usable: usable(|state, id, _| !state.players[&id].relic_fragments.is_empty()),
            play: run(|state, id, targets, _| {
                let count = if targets.fragments.as_ref().is_some_and(|f| f.len() == 2) { 2 } else { 1 };
                let fragments = check_fragments(state, id, targets.fragments.as_deref(), count, true)?;
                purge_fragments(state, id, &fragments)
            }),
            resolve: run(|state, id, targets, _| {
                if targets.fragments.as_ref().is_some_and(|f| f.len() == 2) {
                    gain_relic(state, id, None)?;
                } else {
                    gain_command_tokens(state, id, 1, pool_choice(targets.choice.as_deref()));
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                fragment_set(state, id, 2).map(|pair| EffectTargets { fragments: Some(pair), ..Default::default() })
            }),
            ..Default::default()
        },
    );

    // Titans
    t.insert(
        "terragenesis",
        Effect {
            windows: windows(&[WindowId::AfterExplore]),
            usable: usable(|state, _id, context| {
                context.planet.as_deref().is_some_and(|p| {
                    !p.is_empty() && state.planets.get(p).and_then(|p| p.sleeper) != Some(true)
                })
            }),
            resolve: run(|state, id, _targets, context| {
                if sleeper_count(state) >= 5 {
                    // All 5 are out: move one here.
                    if let Some(from) = state.planets.values_mut().find(|p| p.sleeper == Some(true)) {
                        from.sleeper = Some(false);
                    }
                }
                let planet = context.planet.clone().expect("context.planet is set");
                state.planets.get_mut(&planet).expect("planet exists").sleeper = Some(true);
                let text = format!("{} placed a sleeper token on {planet}.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, _, _| if sleeper_count(state) < 5 { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "awaken",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && !sleepers_here(state).is_empty()
                    && units_available(state, id, UnitType::Pds) > 0
            }),
            resolve: run(|state, id, _, _| {
                for name in sleepers_here(state) {
                    let planet = state.planets.get_mut(&name).expect("planet exists");
                    planet.sleeper = Some(false);
                    let key = planet.system;
                    if place_units(state, id, UnitType::Pds, 1, &Where::planet(key, &name))? == 0 {
                        continue;
                    }
                    // Coalescence: Hel-Titans placed beside other players' ground forces fight them.
                    let planet = &state.planets[name.as_str()];
                    let hostile = planet.units.keys().any(|&owner| {
                        owner != id
                            && total_units(planet.units.get(&owner), |t| t == UnitType::Infantry || t == UnitType::Mech)
                                > 0
                    });
                    let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                    if hostile && !tactical.invaded.contains(&name) {
                        tactical.invaded.push(name);
                    }
                }
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "titans_flagship",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && unit_is(state, id, UnitType::Flagship, &["titans_flagship"])
                    && units_available(state, id, UnitType::Flagship) > 0
                    && active_planets(state)
                        .iter()
                        .any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Pds) > 0)
            }),
            play: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let active = state.tactical.as_ref().expect("a tactical action is in progress").system;
                ensure(
                    planet.system == active && count_of(planet.units.get(&id), UnitType::Pds) > 0,
                    "Choose a planet in the active system with your PDS.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                remove_units(&mut planet_of_mut(state, &name)?.units, id, UnitType::Pds, 1, true)?;
                add_units(forces_mut(state, key, None)?, id, UnitType::Flagship, 1, 0);
                log(state, format!("{} deployed Ouranos.", player_name(state, id)), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                active_planets(state)
                    .into_iter()
                    .find(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Pds) > 0)
                    .map(|planet| EffectTargets { planet: Some(planet), ..Default::default() })
            }),
            ..Default::default()
        },
    );

    // Empyrean
    t.insert(
        "aetherpassage",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|_state, id, context| context.player.is_some() && context.player != Some(id)),
            resolve: run(|state, id, _targets, context| {
                set_tactical_flag(state, &format!("aether@{id}"), ctx_player(context))
            }),
            ..Default::default()
        },
    );
    t.insert(
        "as",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, context| {
                let (Some(player), Some(key)) = (context.player, context.system) else { return false };
                if !ready_tech(state, id, "as") {
                    return false;
                }
                if player != id && !are_neighbors(state, id, player) {
                    return false;
                }
                adjacent_systems(state, key, None).into_iter().any(|k| !anomalies_of(&state.systems[&k]).is_empty())
            }),
            play: run(|state, id, _, _| exhaust_tech(state, id, "as")),
            resolve: run(|state, _id, _targets, context| set_tactical_flag(state, "aetherstream", ctx_player(context))),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "empyrean_mech",
        Effect {
            windows: windows(&[WindowId::ActionCardPlayed]),
            usable: usable(|state, id, context| {
                context.player.is_some_and(|other| other != id && watcher_near(state, id, other).is_some())
            }),
            resolve: run(|state, id, _targets, context| {
                let Some((key, planet)) = watcher_near(state, id, ctx_player(context)) else { return Ok(()) };
                remove_units(forces_mut(state, key, planet.as_deref())?, id, UnitType::Mech, 1, true)?;
                cancel_pending(state, context.reference);
                let text = format!("{} removed a Watcher to cancel the card.", player_name(state, id));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "empyrean_flagship",
        Effect {
            windows: windows(&[WindowId::AfterSustainAny]),
            targets: targets(&["payment"]),
            usable: usable(|state, id, context| {
                let Some(key) = context.system else { return false };
                if !unit_is(state, id, UnitType::Flagship, &["empyrean_flagship"]) {
                    return false;
                }
                std::iter::once(key)
                    .chain(adjacent_systems(state, key, None))
                    .any(|k| count_of(state.systems[&k].space.get(&id), UnitType::Flagship) > 0)
            }),
            play: run(|state, id, targets, _| {
                pay(state, id, targets.payment.as_ref(), Currency::Influence, 2, None)?;
                Ok(())
            }),
            resolve: run(|state, _id, _targets, context| {
                let owner = ctx_player(context);
                let key = system_of(state, ctx_system(context))?.key;
                let ground = state.tactical.as_ref().and_then(|t| t.ground_combat.as_ref()).map(|g| g.planet.clone());
                if let Some(unit) = context.unit {
                    let in_space =
                        state.systems[&key].space.get(&owner).is_some_and(|g| g.contains_key(&unit));
                    let stack = if in_space {
                        state.systems.get_mut(&key).and_then(|s| s.space.get_mut(&owner)).and_then(|g| g.get_mut(&unit))
                    } else {
                        ground.and_then(|planet| {
                            state
                                .planets
                                .get_mut(&planet)
                                .expect("planet exists")
                                .units
                                .get_mut(&owner)
                                .and_then(|g| g.get_mut(&unit))
                        })
                    };
                    if let Some(stack) = stack {
                        if stack.damaged > 0 {
                            stack.damaged -= 1;
                        }
                    }
                }
                let text = format!(
                    "Dynamo repaired {}'s {}.",
                    player_name(state, owner),
                    context.unit.map_or("undefined", unit_name)
                );
                log(state, text, LogExtra::default());
                Ok(())
            }),
            bot: bot(|state, id, context| {
                if context.player != Some(id) {
                    return None;
                }
                find_payment(state, id, 2, Currency::Influence)
                    .map(|payment| EffectTargets { payment: Some(payment), ..Default::default() })
            }),
            ..Default::default()
        },
    );

    // Mahact
    t.insert(
        "gr",
        Effect {
            windows: windows(&[WindowId::BeforeVote]),
            targets: targets(&["player", "outcome"]),
            usable: usable(|state, id, _| {
                ready_tech(state, id, "gr")
                    && state.agenda.as_ref().is_some_and(|a| a.card.as_deref().is_some_and(|c| !c.is_empty()))
            }),
            play: run(|state, id, targets, _| {
                let voter = target_player(state, id, targets, true)?;
                ensure(can_vote(state, voter), "That player cannot vote on this agenda.")?;
                let card = state.agenda.as_ref().and_then(|a| a.card.clone()).expect("an agenda is revealed");
                ensure(
                    agenda_outcomes(state, &card).iter().any(|o| *o == targets.outcome.clone().unwrap_or_default()),
                    "Choose an outcome of this agenda.",
                )?;
                exhaust_tech(state, id, "gr")
            }),
            resolve: run(|state, id, targets, _| {
                let voter = target_player(state, id, targets, true)?;
                let outcome = targets.outcome.clone().expect("targets.outcome is set");
                let agenda = state.agenda.as_mut().expect("an agenda is in progress");
                agenda
                    .recombination
                    .get_or_insert_with(Vec::new)
                    .push(Recombination { player: voter, outcome: outcome.clone() });
                let text =
                    format!("{} must vote for {outcome} or lose a fleet token.", player_name(state, voter));
                log(state, text, LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "mahact_mech",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, context| {
                let Some(active) = context.player else { return false };
                let Some(key) = context.system.filter(|_| active != id) else { return false };
                if !state.players[&id].edict_tokens.as_ref().is_some_and(|t| t.contains(&active)) {
                    return false;
                }
                throw(has_mech_in(state, id, key, false)) && unit_is(state, id, UnitType::Mech, &["mahact_mech"])
            }),
            resolve: run(|state, id, _targets, context| {
                let active = ctx_player(context);
                let mahact = player_of_mut(state, id)?;
                let tokens = mahact.edict_tokens.take().unwrap_or_default();
                let first = tokens.iter().position(|&t| t == active);
                mahact.edict_tokens =
                    Some(tokens.into_iter().enumerate().filter(|&(i, _)| Some(i) != first).map(|(_, t)| t).collect());
                // A smaller fleet pool may leave too many ships somewhere.
                enforce_fleet_supply(state, id)?;
                let player = player_of_mut(state, active)?;
                player.pools.tactic += 1;
                let text = format!("Starlancer: {} ended {}'s turn.", state.players[&id].name, state.players[&active].name);
                log(state, text, LogExtra::player(id));
                end_turn_now(state, active)
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );

    // Naaz-Rokha
    t.insert(
        "sc",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            usable: usable(|state, id, _| {
                current_combat_sides(state).is_some_and(|(a, d)| a == id || d == id) && ready_tech(state, id, "sc")
            }),
            play: run(|state, id, _, _| exhaust_tech(state, id, "sc")),
            resolve: run(|state, id, _, _| {
                let combat = current_combat_mut(state).expect("a combat is in progress");
                let modifiers = combat.round_modifiers.get_or_insert_with(BTreeMap::new);
                *modifiers.entry(id).or_insert(0) += 1;
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );

    // Vuil'raith
    t.insert(
        "vtx",
        Effect {
            action: true,
            targets: targets(&["player", "unit"]),
            usable: usable(|state, id, _| ready_tech(state, id, "vtx") && !vortex_targets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                ensure(
                    vortex_targets(state, id).iter().any(|&(p, u)| p == victim && Some(u) == targets.unit),
                    "Choose a unit of theirs next to one of your space docks.",
                )?;
                exhaust_tech(state, id, "vtx")
            }),
            resolve: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, true)?;
                let kind = target_unit(targets);
                if units_available(state, victim, kind) <= 0 {
                    return Ok(());
                }
                let captured = player_of_mut(state, id)?.captured.get_or_insert_with(Vec::new);
                if let Some(existing) = captured.iter_mut().find(|c| c.owner == victim && c.unit == kind) {
                    existing.count += 1;
                } else {
                    captured.push(CapturedUnit { owner: victim, unit: kind, count: 1 });
                }
                let text = format!(
                    "{} captured a {} of {}.",
                    player_name(state, id),
                    unit_name(kind),
                    player_name(state, victim)
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut ranked = vortex_targets(state, id);
                let cost = |p: PlayerId, u: UnitType| unit_of(state, p, u).and_then(|u| u.cost).unwrap_or(0);
                ranked.sort_by(|a, b| cost(b.0, b.1).cmp(&cost(a.0, a.1)));
                ranked.first().map(|&(player, unit)| EffectTargets {
                    player: Some(player),
                    unit: Some(unit),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );

    // Technologies
    t.insert(
        "sr",
        Effect {
            action: true,
            targets: targets(&["system", "production", "payment"]),
            usable: usable(|state, id, _| ready_tech(state, id, "sr")),
            play: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                ensure(dock_in(state, id, key)?, "Choose a system with your space dock.")?;
                let orders: Vec<&ProductionTarget> = targets.production.iter().flatten().filter(|o| o.count > 0).collect();
                ensure(orders.len() == 1 && orders[0].count == 1 && is_ship(orders[0].unit), "Produce 1 ship.")?;
                exhaust_tech(state, id, "sr")
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                let orders: Vec<ProductionOrder> = targets
                    .production
                    .as_ref()
                    .expect("targets.production is set")
                    .iter()
                    .map(|o| ProductionOrder { unit: o.unit, count: o.count, planet: o.planet.clone() })
                    .collect();
                let payment = targets.payment.clone().unwrap_or_else(no_payment);
                produce(state, id, key, &orders, &payment, ProduceOptions { limit: Some(1), ..Default::default() })
            }),
            bot: bot(|state, id, _| {
                let home = state.players[&id].home;
                let kind =
                    if units_available(state, id, UnitType::Cruiser) > 0 { UnitType::Cruiser } else { UnitType::Destroyer };
                let cost = unit_of(state, id, kind).and_then(|u| u.cost).unwrap_or(2);
                let payment = find_payment(state, id, cost, Currency::Resources)?;
                if !throw(dock_in(state, id, home)) {
                    return None;
                }
                Some(EffectTargets {
                    system: Some(home),
                    production: Some(vec![ProductionTarget { unit: kind, count: 1, planet: None }]),
                    payment: Some(payment),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "pa",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planets"]),
            usable: usable(|state, id, context| context.player == Some(id) && !specialty_planets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                for name in targets.planets.iter().flatten() {
                    ensure(
                        specialty_planets(state, id).contains(name),
                        format!("{name} cannot be exhausted for a trade good."),
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let planets = targets.planets.clone().unwrap_or_default();
                for name in &planets {
                    state.planets.get_mut(name).expect("planet exists").exhausted = true;
                }
                player_of_mut(state, id)?.trade_goods += planets.len() as i32;
                if !planets.is_empty() {
                    let text = format!(
                        "{} gained {} from Psychoarchaeology.",
                        player_name(state, id),
                        plural(planets.len() as i32, "trade good")
                    );
                    log(state, text, LogExtra::player(id));
                }
                Ok(())
            }),
            // Only once there is nothing left this round to spend them on.
            bot: bot(|state, id, _| {
                if state.players[&id].passed {
                    Some(EffectTargets { planets: Some(specialty_planets(state, id)), ..Default::default() })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "bs",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planet", "technology"]),
            usable: usable(|state, id, context| context.player == Some(id) && ready_tech(state, id, "bs")),
            play: run(|state, id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let planet = own_planet(state, id, targets)?;
                    ensure(
                        !planet_tech_specialties(state, &planet.name).is_empty(),
                        "Choose a planet with a technology specialty.",
                    )?;
                } else {
                    let tech = target_technology(targets)?;
                    ensure(
                        tech != "bs" && state.players[&id].exhausted_technologies.contains(&tech),
                        "Choose another exhausted technology.",
                    )?;
                }
                exhaust_tech(state, id, "bs")
            }),
            resolve: run(|state, id, targets, _| {
                match targets.planet.as_deref().filter(|p| !p.is_empty()) {
                    Some(planet) => planet_of_mut(state, planet)?.exhausted = false,
                    None => {
                        let player = player_of_mut(state, id)?;
                        player.exhausted_technologies.retain(|t| Some(t) != targets.technology.as_ref());
                    }
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut planets: Vec<_> = controlled_planets(state, id)
                    .into_iter()
                    .filter(|p| p.exhausted && !planet_tech_specialties(state, &p.name).is_empty())
                    .collect();
                planets.sort_by(|a, b| planet_resources(state, &b.name).cmp(&planet_resources(state, &a.name)));
                if let Some(planet) = planets.first() {
                    if !state.players[&id].passed {
                        return Some(EffectTargets { planet: Some(planet.name.clone()), ..Default::default() });
                    }
                }
                let tech = state.players[&id].exhausted_technologies.iter().find(|t| *t != "bs");
                tech.map(|t| EffectTargets { technology: Some(t.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "sar",
        Effect {
            windows: windows(&[WindowId::AfterProduce]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && ready_tech(state, id, "sar")
                    && units_available(state, id, UnitType::Mech) > 0
                    && context.system.is_some_and(|key| {
                        throw(system_of(state, key))
                            .planets
                            .iter()
                            .any(|p| state.planets[p.as_str()].controller == Some(id))
                    })
            }),
            play: run(|state, id, targets, context| {
                ensure(
                    Some(own_planet(state, id, targets)?.system) == context.system,
                    "Choose a planet you control in that system.",
                )?;
                exhaust_tech(state, id, "sar")
            }),
            resolve: run(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                place_units(state, id, UnitType::Mech, 1, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|state, id, context| {
                throw(system_of(state, ctx_system(context)))
                    .planets
                    .iter()
                    .find(|p| state.planets[p.as_str()].controller == Some(id))
                    .map(|planet| EffectTargets { planet: Some(planet.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "sdn",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| context.player == Some(id) && !scan_targets(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let options = scan_targets(state, id);
                ensure(
                    options.contains(&target_planet(state, targets)?.name),
                    "Choose a planet with your units in the active system.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                explore_planet(state, id, &name)
            }),
            bot: bot(|state, id, _| {
                scan_targets(state, id)
                    .into_iter()
                    .next()
                    .map(|planet| EffectTargets { planet: Some(planet), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "pi",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            usable: usable(|state, id, context| context.player == Some(id) && ready_tech(state, id, "pi")),
            play: run(|state, id, _, _| exhaust_tech(state, id, "pi")),
            resolve: run(|state, id, _, _| {
                ask(state, vec![NewPrompt::new(id, PromptBody::Redistribute { gained: 0 })]);
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "tcs",
        Effect {
            windows: windows(&[WindowId::AfterAgentExhausted]),
            usable: usable(|state, id, context| ready_tech(state, id, "tcs") && context.card.is_some()),
            play: run(|state, id, _, _| exhaust_tech(state, id, "tcs")),
            resolve: run(|state, _id, _targets, context| {
                let owner = state
                    .seating
                    .iter()
                    .copied()
                    .find(|p| state.players[p].leaders.iter().any(|l| Some(&l.id) == context.card.as_ref()));
                if let Some(owner) = owner {
                    ready_leader(state, owner, context.card.as_deref().expect("context.card is set"));
                }
                log(state, "Temporal Command Suite readied the agent.", LogExtra::default());
                Ok(())
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "aida",
        Effect {
            windows: windows(&[WindowId::ProductionStart]),
            usable: usable(|state, id, context| {
                context.player == Some(id)
                    && ready_tech(state, id, "aida")
                    && state.players[&id].technologies.iter().any(|t| is_unit_upgrade(t))
            }),
            play: run(|state, id, _, _| exhaust_tech(state, id, "aida")),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "aida", id)),
            bot: bot(|state, id, _| {
                if state.players[&id].technologies.iter().filter(|t| is_unit_upgrade(t)).count() >= 2 {
                    nothing()
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );

    // Mechs of the base factions
    t.insert(
        "ghost_mech",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["system", "choice"]),
            usable: usable(|state, id, _| {
                unit_is(state, id, UnitType::Mech, &["ghost_mech"]) && !mech_systems(state, id).is_empty()
            }),
            play: run(|state, id, targets, _| {
                let systems = mech_systems(state, id);
                ensure(systems.contains(&target_system(state, targets)?.key), "Choose a system with your mech.")?;
                ensure(
                    matches!(targets.choice.as_deref(), Some("alpha") | Some("beta")),
                    "Choose the \"alpha\" or \"beta\" token.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                let key = system.key;
                let planet = if has_mech_in(state, id, key, true)? {
                    None
                } else {
                    Some(
                        system
                            .planets
                            .iter()
                            .find(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Mech) > 0)
                            .cloned()
                            .expect("a planet with the mech"),
                    )
                };
                remove_units(forces_mut(state, key, planet.as_deref())?, id, UnitType::Mech, 1, true)?;
                let wormhole = if targets.choice.as_deref() == Some("beta") { Wormhole::Beta } else { Wormhole::Alpha };
                for other in state.systems.values_mut() {
                    other.added_wormholes.retain(|&w| w != wormhole);
                }
                state.systems.get_mut(&key).expect("system exists").added_wormholes.push(wormhole);
                let name = if wormhole == Wormhole::Beta { "beta" } else { "alpha" };
                let text = format!(
                    "{} moved the {name} wormhole token to {}.",
                    player_name(state, id),
                    describe_system(state, key)?
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "letnev_mech",
        Effect {
            windows: windows(&[WindowId::RoundStart]),
            targets: targets(&["payment"]),
            usable: usable(|state, id, _| {
                let Some(ground) = state.tactical.as_ref().and_then(|t| t.ground_combat.as_ref()) else {
                    return false;
                };
                if ground.attacker != id && ground.defender != id {
                    return false;
                }
                unit_is(state, id, UnitType::Mech, &["letnev_mech"])
                    && units_available(state, id, UnitType::Mech) > 0
                    && count_of(state.planets[ground.planet.as_str()].units.get(&id), UnitType::Infantry) > 0
            }),
            play: run(|state, id, targets, _| {
                pay(state, id, targets.payment.as_ref(), Currency::Resources, 2, None)?;
                Ok(())
            }),
            resolve: run(|state, id, _, _| {
                let planet = state
                    .tactical
                    .as_ref()
                    .and_then(|t| t.ground_combat.as_ref())
                    .expect("a ground combat is in progress")
                    .planet
                    .clone();
                let units = &mut state.planets.get_mut(&planet).expect("planet exists").units;
                if count_of(units.get(&id), UnitType::Infantry) == 0 {
                    return Ok(());
                }
                remove_units(units, id, UnitType::Infantry, 1, true)?;
                add_units(units, id, UnitType::Mech, 1, 0);
                log(state, format!("{} deployed a Dunlain Reaper.", player_name(state, id)), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                find_payment(state, id, 2, Currency::Resources)
                    .map(|payment| EffectTargets { payment: Some(payment), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "saar_mech",
        Effect {
            windows: windows(&[WindowId::AfterGainControl]),
            usable: usable(|state, id, context| {
                context.planet.as_deref().is_some_and(|p| {
                    !p.is_empty() && state.planets.get(p).and_then(|p| p.controller) == Some(id)
                }) && unit_is(state, id, UnitType::Mech, &["saar_mech"])
                    && units_available(state, id, UnitType::Mech) > 0
                    && state.players[&id].trade_goods > 0
            }),
            play: run(|state, id, _, _| {
                player_of_mut(state, id)?.trade_goods -= 1;
                Ok(())
            }),
            resolve: run(|state, id, _targets, context| {
                let planet = planet_of(state, context.planet.as_deref().expect("context.planet is set"))?;
                let (key, name) = (planet.system, planet.name.clone());
                place_units(state, id, UnitType::Mech, 1, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "winnu_mech",
        Effect {
            windows: windows(&[WindowId::AfterTacticalAction]),
            targets: targets(&["planet", "choice"]),
            usable: usable(|state, id, context| {
                context.player == Some(id) && !reclaimable(state, id, context.cards.as_ref()).is_empty()
            }),
            play: run(|state, id, targets, context| {
                let options = reclaimable(state, id, context.cards.as_ref());
                ensure(
                    options.contains(&target_planet(state, targets)?.name),
                    "Choose a planet you just took with your mech on it.",
                )?;
                ensure(
                    matches!(targets.choice.as_deref(), Some("pds") | Some("spacedock")),
                    "Choose \"pds\" or \"spacedock\".",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                let kind = unit_type_of(targets.choice.as_deref()).expect("targets.choice is a unit type");
                place_units(state, id, kind, 1, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|state, id, context| {
                let planet = reclaimable(state, id, context.cards.as_ref()).into_iter().next()?;
                let choice = if units_available(state, id, UnitType::Spacedock) > 0 { "spacedock" } else { "pds" };
                Some(EffectTargets { planet: Some(planet), choice: Some(choice.into()), ..Default::default() })
            }),
            ..Default::default()
        },
    );

    // Agendas that elect a player who then chooses.
    t.insert(
        "grant_reallocation",
        Effect {
            targets: targets(&["technology"]),
            play: run(|state, id, targets, _| {
                let tech = target_technology(targets)?;
                ensure(
                    researchable_technologies(state, id).iter().any(|t| t.id == tech),
                    "Choose a technology you do not own.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let tech = technologies_by_id()[target_technology(targets)?.as_str()];
                let player = player_of_mut(state, id)?;
                player.technologies.push(tech.id.clone());
                let lost = (tech.prerequisites.len() as i32).min(player.pools.fleet);
                player.pools.fleet -= lost;
                enforce_fleet_supply(state, id)?;
                let text = format!(
                    "{} gained {} and returned {}.",
                    state.players[&id].name,
                    tech.name,
                    plural(lost, "fleet token")
                );
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let fleet = state.players[&id].pools.fleet;
                let mut options: Vec<_> = researchable_technologies(state, id)
                    .into_iter()
                    .filter(|t| t.prerequisites.len() as i32 <= 0.max(fleet - 2))
                    .collect();
                options.sort_by(|a, b| b.prerequisites.len().cmp(&a.prerequisites.len()));
                match options.first() {
                    Some(tech) => Some(EffectTargets { technology: Some(tech.id.clone()), ..Default::default() }),
                    None => Some(EffectTargets {
                        technology: researchable_technologies(state, id).first().map(|t| t.id.clone()),
                        ..Default::default()
                    }),
                }
            }),
            ..Default::default()
        },
    );
    t
}

fn is_unit_upgrade(tech: &str) -> bool {
    technologies_by_id().get(tech).is_some_and(|t| t.unit_upgrade)
}

/// `hasMechIn(state, id, key, only)`; `space_only` is `only === "space"`.
fn has_mech_in(state: &GameState, id: PlayerId, key: SystemKey, space_only: bool) -> Result<bool> {
    let system = system_of(state, key)?;
    if count_of(system.space.get(&id), UnitType::Mech) > 0 {
        return Ok(true);
    }
    Ok(!space_only && system.planets.iter().any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Mech) > 0))
}

fn mech_systems(state: &GameState, id: PlayerId) -> Vec<SystemKey> {
    state.systems.values().filter(|s| throw(has_mech_in(state, id, s.key, false))).map(|s| s.key).collect()
}

/// A Watcher in or next to a system holding another player's units: the
/// system, and the planet it is on (`None` in space).
fn watcher_near(state: &GameState, id: PlayerId, other: PlayerId) -> Option<(SystemKey, Option<String>)> {
    if !unit_is(state, id, UnitType::Mech, &["empyrean_mech"]) {
        return None;
    }
    for key in mech_systems(state, id) {
        if !std::iter::once(key).chain(adjacent_systems(state, key, None)).any(|k| has_units_in(state, other, k)) {
            continue;
        }
        let system = throw(system_of(state, key));
        if count_of(system.space.get(&id), UnitType::Mech) > 0 {
            return Some((key, None));
        }
        let planet = system.planets.iter().find(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Mech) > 0);
        if let Some(planet) = planet {
            return Some((key, Some(planet.clone())));
        }
    }
    None
}

fn dock_in(state: &GameState, id: PlayerId, key: SystemKey) -> Result<bool> {
    let system = system_of(state, key)?;
    Ok(count_of(system.space.get(&id), UnitType::Spacedock) > 0
        || system.planets.iter().any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Spacedock) > 0))
}

/// Units of other players that Vortex can capture: types they have next to the Vuil'raith's docks.
fn vortex_targets(state: &GameState, id: PlayerId) -> Vec<(PlayerId, UnitType)> {
    let docks: Vec<&SystemState> = state.systems.values().filter(|s| throw(dock_in(state, id, s.key))).collect();
    let near = unique(docks.iter().flat_map(|s| adjacent_systems(state, s.key, None)));
    let mut found: Vec<(PlayerId, UnitType)> = Vec::new();
    for key in near {
        let system = throw(system_of(state, key));
        for other in others(state, id) {
            let groups = std::iter::once(system.space.get(&other))
                .chain(system.planets.iter().map(|p| state.planets[p.as_str()].units.get(&other)));
            for kind in groups.flat_map(unit_types) {
                if is_structure(kind) || units_available(state, other, kind) <= 0 {
                    continue;
                }
                if !found.iter().any(|&(p, u)| p == other && u == kind) {
                    found.push((other, kind));
                }
            }
        }
    }
    found
}

fn specialty_planets(state: &GameState, id: PlayerId) -> Vec<String> {
    controlled_planets(state, id)
        .into_iter()
        .filter(|p| !p.exhausted && !planet_tech_specialties(state, &p.name).is_empty())
        .map(|p| p.name.clone())
        .collect()
}

/// Planets in the active system with the player's units that can be explored.
fn scan_targets(state: &GameState, id: PlayerId) -> Vec<String> {
    active_planets(state)
        .into_iter()
        .filter(|p| {
            total_units(state.planets[p.as_str()].units.get(&id), any_unit) > 0 && !planet_traits(state, p).is_empty()
        })
        .collect()
}

/// Planets taken this tactical action that hold a Reclaimer.
fn reclaimable(state: &GameState, id: PlayerId, gained: Option<&Vec<String>>) -> Vec<String> {
    gained
        .into_iter()
        .flatten()
        .filter(|p| {
            state.planets.get(p.as_str()).and_then(|p| p.controller) == Some(id)
                && holds_unit(state, id, state.planets[p.as_str()].units.get(&id), UnitType::Mech, &["winnu_mech"])
        })
        .cloned()
        .collect()
}

// --- Promissory notes -------------------------------------------------------------

fn notes() -> EffectTable {
    let mut t = EffectTable::new();
    // Placed in the play area when played; they work from there.
    t.insert("blood_pact", Effect { action: true, resolve: run(|_, _, _, _| Ok(())), ..Default::default() });
    t.insert("dark_pact", Effect { action: true, resolve: run(|_, _, _, _| Ok(())), ..Default::default() });
    t.insert(
        "scepter",
        Effect {
            windows: windows(&[WindowId::StrategyStart]),
            targets: targets(&["system"]),
            usable: usable(|state, id, context| !scepter_players(state, id, context.note_owner).is_empty()),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(
                    !is_home_system(system) && has_units_in(state, id, system.key),
                    "Choose a non-home system with your units.",
                )
            }),
            resolve: run(|state, id, targets, context| {
                let key = target_system(state, targets)?.key;
                for other in scepter_players(state, id, context.note_owner) {
                    place_command_token(state, other, key)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                state
                    .systems
                    .values()
                    .find(|s| !is_home_system(s) && has_units_in(state, id, s.key))
                    .map(|s| EffectTargets { system: Some(s.key), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "bmf",
        Effect {
            action: true,
            targets: targets(&["fragments"]),
            usable: usable(|state, id, _| fragment_set(state, id, 2).is_some()),
            play: run(|state, id, targets, _| {
                let fragments = check_fragments(state, id, targets.fragments.as_deref(), 2, true)?;
                purge_fragments(state, id, &fragments)
            }),
            resolve: run(|state, id, _, _| {
                gain_relic(state, id, None)?;
                Ok(())
            }),
            bot: bot(|state, id, _| Some(EffectTargets { fragments: fragment_set(state, id, 2), ..Default::default() })),
            ..Default::default()
        },
    );
    t.insert(
        "cavalry",
        Effect {
            windows: windows(&[WindowId::CombatStart]),
            targets: targets(&["unit"]),
            usable: usable(|state, id, context| {
                state
                    .tactical
                    .as_ref()
                    .and_then(|t| t.space_combat.as_ref())
                    .is_some_and(|c| c.attacker == id || c.defender == id)
                    && context.player != context.note_owner
            }),
            play: run(|state, id, targets, _| {
                let present = match targets.unit {
                    Some(kind) if is_ship(kind) && kind != UnitType::Fighter => {
                        let key = state.tactical.as_ref().expect("a tactical action is in progress").system;
                        count_of(system_of(state, key)?.space.get(&id), kind) > 0
                    }
                    _ => false,
                };
                ensure(present, "Choose 1 of your non-fighter ships in this combat.")
            }),
            resolve: run(|state, id, targets, _| {
                let flag = format!("cavalry@{}", unit_str(targets.unit));
                set_combat_flag(space_combat_mut(state), &flag, id);
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let key = state.tactical.as_ref().expect("a tactical action is in progress").system;
                let space = throw(system_of(state, key)).space.get(&id);
                [UnitType::Destroyer, UnitType::Cruiser, UnitType::Carrier, UnitType::Dreadnought]
                    .into_iter()
                    .find(|&t| count_of(space, t) > 0)
                    .map(|unit| EffectTargets { unit: Some(unit), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "crucible",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "crucible", id)),
            ..Default::default()
        },
    );
    t.insert(
        "terraform",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            play: run(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                ensure(
                    !is_home_system(system_of(state, planet.system)?) && planet.name != MECATOL_REX,
                    "Choose a non-home planet other than Mecatol Rex.",
                )
            }),
            resolve: run(|state, id, targets, context| {
                let name = own_planet(state, id, targets)?.name.clone();
                planet_of_mut(state, &name)?.attachments.push("titanspn".into());
                let player = player_of_mut(state, id)?;
                player
                    .promissory_notes_in_play
                    .retain(|n| !(n.id == "terraform" && Some(n.owner) == context.note_owner));
                let text = format!("{} terraformed {name}.", player.name);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut planets: Vec<_> = controlled_planets(state, id)
                    .into_iter()
                    .filter(|p| !is_home_system(&state.systems[&p.system]) && p.name != MECATOL_REX)
                    .collect();
                let worth = |name: &str| planet_resources(state, name) + planet_influence(state, name);
                planets.sort_by(|a, b| worth(&b.name).cmp(&worth(&a.name)));
                planets.first().map(|p| EffectTargets { planet: Some(p.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t
}

/// Players with a token on the Mahact player's command sheet, other than the holder.
fn scepter_players(state: &GameState, id: PlayerId, mahact: Option<PlayerId>) -> Vec<PlayerId> {
    let Some(mahact) = mahact else { return Vec::new() };
    unique(state.players[&mahact].edict_tokens.iter().flatten().copied())
        .into_iter()
        .filter(|&other| other != id && tokens_in_reinforcements(state, other) > 0)
        .collect()
}

/// `POK_EFFECTS`.
pub fn pok_effects() -> EffectArea {
    let mut notes = notes();
    notes.extend(keleres_riders());
    EffectArea { action_cards: action_cards(), abilities: abilities(), notes, ..Default::default() }
}

#[cfg(test)]
pub(crate) mod tables {
    //! The tables without the parts owned by other modules, for tests.
    pub fn action_cards() -> super::EffectTable {
        super::action_cards()
    }
    pub fn abilities() -> super::EffectTable {
        super::abilities()
    }
    pub fn notes() -> super::EffectTable {
        super::notes()
    }
}
