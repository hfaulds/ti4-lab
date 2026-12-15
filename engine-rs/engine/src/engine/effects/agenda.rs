//! Port of app/game/engine/effects/agenda.ts: action cards, abilities,
//! promissory notes and laws used around the agenda phase, and the laws whose
//! owners choose when to use them.
use crate::data::{agendas_by_id, AgendaTarget, PlanetTrait};
use crate::engine::agenda::{add_votes, agenda_outcomes, discard_law, player_by_name, replace_agenda};
use crate::engine::board::{controlled_planets, planet_traits, system_of};
use crate::engine::economy::{produce, production_capacity, CapacityOptions, ProduceOptions};
use crate::engine::effects::helpers::{spend_strategy_token, target_player, target_system};
use crate::engine::effects::types::{Effect, EffectArea, EffectTable};
use crate::engine::helpers::{ensure, log, player_name, player_of, player_of_mut, total_units, any_unit, LogExtra};
use crate::engine::phases::end_turn_now;
use crate::engine::reactions::close_windows;
use crate::engine::tactical::describe_system;
use crate::engine::Result;
use crate::state::{AgendaState, GameState, PlayerId, Prediction, WindowId};

use super::combat::{name_of, no_payment, orders_of, run, targets, usable, windows};

fn agenda_of(state: &GameState) -> Option<&AgendaState> {
    state.agenda.as_ref()
}

fn current_card(state: &GameState) -> Option<&str> {
    agenda_of(state)?.card.as_deref()
}

fn elects_player(state: &GameState) -> bool {
    current_card(state).is_some_and(|card| agendas_by_id().get(card).is_some_and(|a| a.target == AgendaTarget::Player))
}

fn bar(state: &mut GameState, id: PlayerId) {
    let agenda = state.agenda.as_mut().expect("an agenda is in progress");
    agenda.barred.get_or_insert_with(Vec::new).push(id);
}

/// "Predict 1 of this agenda's outcomes": `play`'s check.
fn check_prediction(state: &GameState, outcome: Option<&String>) -> Result<()> {
    let outcomes = agenda_outcomes(state, current_card(state).expect("an agenda is revealed"));
    ensure(
        outcome.is_some_and(|o| outcomes.is_empty() || outcomes.contains(o)),
        "Predict 1 of this agenda's outcomes.",
    )
}

/// A rider: predict an outcome, give up voting, collect if right.
fn rider(name: &'static str) -> Effect {
    Effect {
        windows: windows(&[WindowId::AfterAgendaRevealed]),
        targets: targets(&["outcome", "planet", "system"]),
        usable: usable(move |state, id, _| {
            current_card(state).is_some()
                && !agenda_of(state)
                    .and_then(|a| a.predictions.as_ref())
                    .is_some_and(|p| p.iter().any(|p| p.player == id && p.card == name))
        }),
        play: run(|state, _, targets, _| check_prediction(state, targets.outcome.as_ref())),
        resolve: run(move |state, id, targets, _| {
            if state.agenda.is_none() {
                return Ok(());
            }
            bar(state, id);
            let agenda = state.agenda.as_mut().expect("an agenda is in progress");
            agenda.predictions.get_or_insert_with(Vec::new).push(Prediction {
                player: id,
                card: name.to_string(),
                outcome: targets.outcome.clone().expect("an outcome was predicted"),
                planet: targets.planet.clone(),
                system: targets.system,
            });
            Ok(())
        }),
        ..Default::default()
    }
}

/// `KELERES_RIDERS`: the Keleres Rider promissory notes predict like a rider.
pub fn keleres_riders() -> EffectTable {
    let mut table = EffectTable::new();
    for id in ["rider", "ridera", "riderm", "riderx"] {
        table.insert(id, rider("Keleres Rider"));
    }
    table
}

fn action_cards() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "Ancient Burial Sites",
        Effect {
            windows: windows(&[WindowId::AgendaStart]),
            targets: targets(&["player"]),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, false)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, false)?;
                let cultural: Vec<String> = controlled_planets(state, victim)
                    .into_iter()
                    .filter(|p| planet_traits(state, &p.name).contains(&PlanetTrait::Cultural))
                    .map(|p| p.name.clone())
                    .collect();
                for name in cultural {
                    state.planets.get_mut(&name).expect("planet exists").exhausted = true;
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Assassinate Representative",
        Effect {
            windows: windows(&[WindowId::AfterAgendaRevealed]),
            targets: targets(&["player"]),
            usable: usable(|state, _, _| current_card(state).is_some()),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, false)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let victim = target_player(state, id, targets, false)?;
                bar(state, victim);
                log(state, format!("{} cannot vote on this agenda.", player_name(state, victim)), LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Bribery",
        Effect {
            windows: windows(&[WindowId::AfterSpeakerVotes]),
            targets: targets(&["amount"]),
            usable: usable(|state, id, _| {
                state.players[&id].trade_goods > 0 && agenda_of(state).is_some_and(|a| a.votes.iter().any(|v| v.player == id))
            }),
            play: run(|state, id, targets, _| {
                let amount = targets.amount.unwrap_or(0);
                ensure(
                    amount > 0 && amount <= state.players[&id].trade_goods,
                    "Spend a whole number of trade goods you have.",
                )?;
                player_of_mut(state, id)?.trade_goods -= amount;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| add_votes(state, id, targets.amount.expect("an amount was chosen"))),
            ..Default::default()
        },
    );
    table.insert(
        "Distinguished Councilor",
        Effect {
            windows: windows(&[WindowId::AfterVote]),
            usable: usable(|state, id, _| agenda_of(state).is_some_and(|a| a.votes.iter().any(|v| v.player == id))),
            resolve: run(|state, id, _, _| add_votes(state, id, 5)),
            ..Default::default()
        },
    );
    table.insert(
        "Confusing Legal Text",
        Effect {
            windows: windows(&[WindowId::WhenElected]),
            targets: targets(&["player"]),
            usable: usable(|state, id, _| {
                player_by_name(state, agenda_of(state).and_then(|a| a.result.as_deref())) == Some(id)
            }),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let other = target_player(state, id, targets, true)?;
                let name = state.players[&other].name.clone();
                state.agenda.as_mut().expect("an agenda is in progress").result = Some(name);
                log(state, format!("{} is elected instead.", player_name(state, other)), LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Veto",
        Effect {
            windows: windows(&[WindowId::AgendaRevealed]),
            usable: usable(|state, _, _| current_card(state).is_some()),
            resolve: run(|state, _, _, _| {
                replace_agenda(state);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert("Construction Rider", rider("Construction Rider"));
    table.insert("Diplomacy Rider", rider("Diplomacy Rider"));
    table.insert("Imperial Rider", rider("Imperial Rider"));
    table.insert("Leadership Rider", rider("Leadership Rider"));
    table.insert("Politics Rider", rider("Politics Rider"));
    table.insert("Technology Rider", rider("Technology Rider"));
    table.insert("Trade Rider", rider("Trade Rider"));
    table.insert("Warfare Rider", rider("Warfare Rider"));
    table
}

fn abilities() -> EffectTable {
    let mut table = EffectTable::new();
    // Xxcha
    table.insert(
        "quash",
        Effect {
            windows: windows(&[WindowId::AgendaRevealed]),
            usable: usable(|state, id, _| current_card(state).is_some() && state.players[&id].pools.strategy > 0),
            play: run(|state, id, _, _| spend_strategy_token(state, id)),
            resolve: run(|state, _, _, _| {
                replace_agenda(state);
                Ok(())
            }),
            ..Default::default()
        },
    );
    // Nekro
    table.insert(
        "galactic_threat",
        Effect {
            windows: windows(&[WindowId::AfterAgendaRevealed]),
            targets: targets(&["outcome"]),
            usable: usable(|state, id, _| {
                current_card(state).is_some()
                    && !state.players[&id].used.as_ref().is_some_and(|u| u.iter().any(|u| u == "galactic_threat"))
            }),
            play: run(|state, id, targets, _| {
                check_prediction(state, targets.outcome.as_ref())?;
                player_of_mut(state, id)?.used.get_or_insert_with(Vec::new).push("galactic_threat".to_string());
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let Some(agenda) = state.agenda.as_mut() else { return Ok(()) };
                agenda.predictions.get_or_insert_with(Vec::new).push(Prediction {
                    player: id,
                    card: "Galactic Threat".to_string(),
                    outcome: targets.outcome.clone().expect("an outcome was predicted"),
                    planet: None,
                    system: None,
                });
                Ok(())
            }),
            ..Default::default()
        },
    );

    // Laws whose owners choose when to use them
    table.insert(
        "committee",
        Effect {
            windows: windows(&[WindowId::AfterAgendaRevealed]),
            targets: targets(&["player"]),
            usable: usable(|state, _, _| elects_player(state) && agenda_of(state).is_some_and(|a| a.result.is_none())),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, false)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let chosen = target_player(state, id, targets, false)?;
                discard_law(state, "committee");
                let name = state.players[&chosen].name.clone();
                state.agenda.as_mut().expect("an agenda is in progress").result = Some(name);
                log(
                    state,
                    format!("Committee Formation: {} is elected without a vote.", player_name(state, chosen)),
                    LogExtra::default(),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "arbiter",
        Effect {
            windows: windows(&[WindowId::StrategyEnd]),
            targets: targets(&["player", "card", "choice"]),
            usable: usable(|state, id, _| !state.players[&id].strategy_cards.is_empty()),
            play: run(|state, id, targets, _| {
                let other = player_of(state, target_player(state, id, targets, true)?)?;
                ensure(
                    state.players[&id].strategy_cards.iter().any(|c| Some(&c.id) == targets.card.as_ref()),
                    "Choose 1 of your strategy cards to give.",
                )?;
                ensure(
                    other.strategy_cards.iter().any(|c| Some(&c.id) == targets.choice.as_ref()),
                    format!("Choose 1 of {}'s strategy cards to take.", other.name),
                )
            }),
            resolve: run(|state, id, targets, _| {
                let other_id = targets.player.expect("a player was chosen");
                let me = player_of(state, id)?;
                let other = player_of(state, other_id)?;
                let mine = me.strategy_cards.iter().position(|c| Some(&c.id) == targets.card.as_ref());
                let theirs = other.strategy_cards.iter().position(|c| Some(&c.id) == targets.choice.as_ref());
                let (Some(mine), Some(theirs)) = (mine, theirs) else { return Ok(()) };
                let my_card = me.strategy_cards[mine].clone();
                let their_card = other.strategy_cards[theirs].clone();
                let (my_name, other_name) = (me.name.clone(), other.name.clone());
                state.players.get_mut(&id).expect("player exists").strategy_cards[mine] = their_card;
                state.players.get_mut(&other_id).expect("player exists").strategy_cards[theirs] = my_card;
                discard_law(state, "arbiter");
                log(
                    state,
                    format!("Imperial Arbiter: {my_name} swapped strategy cards with {other_name}."),
                    LogExtra::default(),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "minister_peace",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, _, context| {
                let (Some(active), Some(key)) = (context.player, context.system) else { return false };
                let Ok(system) = system_of(state, key) else { return false };
                // The TypeScript throws (so the law is not usable) on a planet it cannot find.
                if system.planets.iter().any(|p| !state.planets.contains_key(p)) {
                    return false;
                }
                // Any other player with units there.
                for (&owner, group) in &system.space {
                    if owner != active && total_units(Some(group), any_unit) > 0 {
                        return true;
                    }
                }
                for planet in &system.planets {
                    let planet = &state.planets[planet];
                    for (&owner, group) in &planet.units {
                        if owner != active && total_units(Some(group), any_unit) > 0 {
                            return true;
                        }
                    }
                }
                false
            }),
            resolve: run(|state, _, _, context| {
                discard_law(state, "minister_peace");
                log(
                    state,
                    format!("Minister of Peace ends {}'s turn.", name_of(state, context.player)),
                    LogExtra::default(),
                );
                close_windows(state, &[WindowId::AfterActivate]);
                end_turn_now(state, context.player.expect("context.player"))
            }),
            ..Default::default()
        },
    );
    table.insert(
        "minister_war",
        Effect {
            windows: windows(&[WindowId::AfterAction]),
            targets: targets(&["system"]),
            usable: usable(|state, id, _| state.active_player == Some(id) && state.actions_this_turn > 0),
            play: run(|state, id, targets, _| {
                if targets.system.is_some() {
                    ensure(
                        target_system(state, targets)?.command_tokens.contains(&id),
                        "You have no command token there.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                if targets.system.is_some() {
                    let key = target_system(state, targets)?.key;
                    let system = state.systems.get_mut(&key).expect("system exists");
                    system.command_tokens.retain(|&t| t != id);
                    let text = format!("{} took back their token from {}.", player_name(state, id), describe_system(state, key)?);
                    log(state, text, LogExtra::player(id));
                }
                discard_law(state, "minister_war");
                state.actions_this_turn -= 1;
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "minister_industry",
        Effect {
            windows: windows(&[WindowId::AfterPlaceDock]),
            targets: targets(&["production", "payment"]),
            usable: usable(|_, _, context| context.system.is_some()),
            resolve: run(|state, id, targets, context| {
                let orders = orders_of(targets);
                if orders.is_empty() {
                    return Ok(());
                }
                let key = context.system.expect("context.system");
                let payment = targets.payment.clone().unwrap_or_else(no_payment);
                let limit = production_capacity(state, key, id, CapacityOptions::default())?;
                produce(state, id, key, &orders, &payment, ProduceOptions { limit: Some(limit), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table
}

/// The owner of a promissory note held by another player.
fn held_note_owner(state: &GameState, id: PlayerId, note: &str) -> Option<PlayerId> {
    state.players[&id].promissory_notes.iter().find(|n| n.id == note).map(|n| n.owner)
}

fn notes() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "ps",
        Effect {
            windows: windows(&[WindowId::AgendaRevealed]),
            usable: usable(|state, id, _| {
                let owner = held_note_owner(state, id, "ps");
                owner.is_some() && owner != Some(id) && current_card(state).is_some()
            }),
            resolve: run(|state, _, _, context| {
                let owner = context.note_owner;
                let (Some(agenda), Some(owner)) = (state.agenda.as_mut(), owner) else { return Ok(()) };
                agenda.silenced.get_or_insert_with(Vec::new).push(owner);
                log(
                    state,
                    format!(
                        "{} cannot vote, play action cards or use faction abilities on this agenda.",
                        player_name(state, owner)
                    ),
                    LogExtra::default(),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "favor",
        Effect {
            windows: windows(&[WindowId::AgendaRevealed]),
            usable: usable(|state, id, _| {
                let owner = held_note_owner(state, id, "favor");
                owner.is_some() && owner != Some(id) && current_card(state).is_some()
            }),
            resolve: run(|state, _, _, context| {
                if let Some(owner) = context.note_owner {
                    let pools = &mut state.players.get_mut(&owner).expect("player exists").pools;
                    if pools.strategy > 0 {
                        pools.strategy -= 1;
                    }
                }
                replace_agenda(state);
                Ok(())
            }),
            ..Default::default()
        },
    );
    table
}

/// `AGENDA_EFFECTS`.
pub fn agenda_effects() -> EffectArea {
    EffectArea { action_cards: action_cards(), abilities: abilities(), notes: notes(), ..Default::default() }
}
