//! Port of app/game/engine/effects/te.ts.
//!
//! Thunder's Edge: expeditions, breakthroughs, action cards, relics, leaders,
//! promissory notes, technologies and legendary planets.
use crate::data::{is_ship, is_structure, technologies_by_id, unit_name, Anomaly};
use crate::engine::board::{
    adjacent_systems, controlled_planets, has_anomaly, is_home_system, is_legendary, planet_of, planet_of_mut,
    planet_resources, planet_tech_specialties, system_of, systems_with_ships,
};
use crate::engine::control::{check_elimination, check_victory, gain_control, victory_points, GainControlOptions};
use crate::engine::economy::{pay, Currency};
use crate::engine::effects::helpers::{
    destroy_units, own_planet, place_units, set_tactical_flag, target_planet, target_player, target_system,
    target_technology, Where,
};
use crate::engine::effects::leaders::{
    bot, ctx_player, ctx_system, forces_mut, js_splice_one, nothing, run, target_unit, targets, throw, usable,
    windows,
};
use crate::engine::effects::pok::research_request;
use crate::engine::effects::{Effect, EffectArea, EffectTable};
use crate::engine::helpers::{
    add_units, any_unit, count_of, draw_action_cards, ensure, galvanize, has_ships, log, player_name, player_of,
    player_of_mut, plural, remove_units, roll_die, shuffle, total_units, unit_of, unit_types, units_available,
    LogExtra,
};
use crate::engine::leaders::{leader_of, ready_leader};
use crate::engine::payment::find_payment;
use crate::engine::phases::available_strategy_cards;
use crate::engine::relics::{gain_command_tokens, gain_relic, purge_relic, Pool};
use crate::engine::strategic::ask_secondaries;
use crate::engine::tactical::describe_system;
use crate::engine::technology::research;
use crate::engine::thunders_edge::{
    exhaust_breakthrough, gain_breakthrough, has_breakthrough, ready_breakthrough, EXPEDITION_SLICES,
};
use crate::engine::Result;
use crate::state::{
    BorrowedTechnology, Duress, EffectTargets, GameState, LeaderStatus, LeaderType, PlayerId, SystemKey, UnitType,
    WindowContext, WindowId,
};

fn others(state: &GameState, id: PlayerId) -> Vec<PlayerId> {
    state.seating.iter().copied().filter(|&other| other != id && !state.players[&other].eliminated).collect()
}

fn own_turn_end(state: &GameState, id: PlayerId, context: &WindowContext) -> bool {
    context.player == Some(id) && state.turn_ending == Some(id)
}

/// At the end of the player's turn, once they have passed.
fn passing_now(state: &GameState, id: PlayerId, context: &WindowContext) -> bool {
    own_turn_end(state, id, context) && state.players[&id].passed
}

/// `Number(text)` for a choice: `NaN` when missing or not a number.
fn js_number(text: Option<&str>) -> f64 {
    let Some(text) = text else { return f64::NAN };
    let s = text.trim();
    if s.is_empty() {
        return 0.0;
    }
    let radix = |prefix: &str, radix: u32| {
        s.strip_prefix(prefix)
            .or_else(|| s.strip_prefix(&prefix.to_uppercase()))
            .map(|digits| u64::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64))
    };
    if let Some(n) = radix("0x", 16).or_else(|| radix("0o", 8)).or_else(|| radix("0b", 2)) {
        return n;
    }
    match s {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if s.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) {
        s.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

/// `state.expedition?.[slice - 1] === null`.
fn slice_open(state: &GameState, slice: i64) -> bool {
    slice >= 1
        && state
            .expedition
            .as_ref()
            .and_then(|e| e.get((slice - 1) as usize))
            .is_some_and(|claimed| claimed.is_none())
}

// --- Expeditions ------------------------------------------------------------------

/// What each slice of the expedition token costs, in order.
const SLICE_COSTS: [&str; 6] = [
    "spend 5 resources",
    "discard 2 action cards",
    "spend 5 influence",
    "discard 1 unscored secret objective",
    "exhaust a planet with a technology specialty",
    "spend 3 trade goods",
];

fn specialty_planets(state: &GameState, id: PlayerId) -> Vec<String> {
    controlled_planets(state, id)
        .into_iter()
        .filter(|p| !p.exhausted && !planet_tech_specialties(state, &p.name).is_empty())
        .map(|p| p.name.clone())
        .collect()
}

fn pay_for_slice(state: &mut GameState, id: PlayerId, slice: i64, targets: &EffectTargets) -> Result<()> {
    player_of(state, id)?;
    match slice {
        1 => {
            pay(state, id, targets.payment.as_ref(), Currency::Resources, 5, None)?;
        }
        2 => {
            let cards = targets.cards.clone().unwrap_or_default();
            let hand = &state.players[&id].action_cards;
            ensure(
                cards.len() == 2 && cards.iter().all(|c| hand.contains(c)),
                "Discard 2 of your action cards.",
            )?;
            for card in cards {
                let hand = &mut player_of_mut(state, id)?.action_cards;
                let index = hand.iter().position(|c| *c == card);
                js_splice_one(hand, index);
                state.decks.action_cards.discard.push(card);
            }
        }
        3 => {
            pay(state, id, targets.payment.as_ref(), Currency::Influence, 5, None)?;
        }
        4 => {
            let secret = targets.card.clone().unwrap_or_default();
            ensure(
                state.players[&id].secret_objectives.contains(&secret),
                "Discard 1 of your unscored secret objectives.",
            )?;
            let secrets = &mut player_of_mut(state, id)?.secret_objectives;
            let index = secrets.iter().position(|s| *s == secret);
            js_splice_one(secrets, index);
            let mut pile = state.decks.secret_objectives.draw.clone();
            pile.push(secret);
            state.decks.secret_objectives.draw = shuffle(state, &pile);
        }
        5 => {
            let planet = own_planet(state, id, targets)?;
            ensure(
                !planet.exhausted && !planet_tech_specialties(state, &planet.name).is_empty(),
                "Exhaust a ready planet with a technology specialty.",
            )?;
            let name = planet.name.clone();
            planet_of_mut(state, &name)?.exhausted = true;
        }
        6 => {
            let player = player_of_mut(state, id)?;
            ensure(player.trade_goods >= 3, "You need 3 trade goods.")?;
            player.trade_goods -= 3;
        }
        _ => {}
    }
    Ok(())
}

/// The cheapest expedition slice a bot could pay for, with the choices it needs.
fn bot_slice(state: &GameState, id: PlayerId) -> Option<EffectTargets> {
    let open = |slice: i64| slice_open(state, slice);
    let player = &state.players[&id];
    if open(6) && player.trade_goods >= 4 {
        return Some(EffectTargets { choice: Some("6".into()), ..Default::default() });
    }
    if open(2) && player.action_cards.len() >= 4 {
        return Some(EffectTargets {
            choice: Some("2".into()),
            cards: Some(player.action_cards[..2].to_vec()),
            ..Default::default()
        });
    }
    let specialty = specialty_planets(state, id).into_iter().next();
    if let (true, Some(planet)) = (open(5), specialty) {
        return Some(EffectTargets { choice: Some("5".into()), planet: Some(planet), ..Default::default() });
    }
    for (slice, currency) in [(1, Currency::Resources), (3, Currency::Influence)] {
        if !open(slice) {
            continue;
        }
        if let Some(payment) = find_payment(state, id, 5, currency) {
            return Some(EffectTargets { choice: Some(slice.to_string()), payment: Some(payment), ..Default::default() });
        }
    }
    None
}

fn expedition() -> Effect {
    Effect {
        windows: windows(&[WindowId::TurnEnd]),
        targets: targets(&["choice", "payment", "cards", "card", "planet"]),
        usable: usable(|state, id, context| {
            own_turn_end(state, id, context) && state.expedition.as_ref().is_some_and(|e| e.contains(&None))
        }),
        play: run(|state, id, targets, _| {
            let slice = js_number(targets.choice.as_deref());
            let valid = slice.fract() == 0.0
                && slice >= 1.0
                && slice <= EXPEDITION_SLICES as f64
                && slice_open(state, slice as i64);
            let costs: Vec<String> =
                SLICE_COSTS.iter().enumerate().map(|(i, c)| format!("{} ({c})", i + 1)).collect();
            ensure(valid, format!("Choose an unclaimed slice: {}.", costs.join(", ")))?;
            pay_for_slice(state, id, slice as i64, targets)
        }),
        resolve: run(|state, id, targets, _| {
            let slice = js_number(targets.choice.as_deref()) as i64;
            state.expedition.as_mut().expect("an expedition is in play")[(slice - 1) as usize] = Some(id);
            log(state, format!("{} claimed expedition slice {slice}.", player_name(state, id)), LogExtra::player(id));
            gain_breakthrough(state, id);
            if !state.expedition.as_ref().expect("an expedition is in play").contains(&None) {
                log(
                    state,
                    "The expedition is complete: Thunder's Edge is placed on the board by hand.",
                    LogExtra::default(),
                );
            }
            Ok(())
        }),
        // Bots go on an expedition for their breakthrough, then stop.
        bot: bot(|state, id, _| if has_breakthrough(state, id) { None } else { bot_slice(state, id) }),
        ..Default::default()
    }
}

// --- Breakthroughs ----------------------------------------------------------------

fn breakthroughs() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "arborecbt",
        Effect {
            action: true,
            targets: targets(&["system"]),
            usable: usable(|state, id, _| ready_breakthrough(state, id, "arborecbt")),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(!system.command_tokens.is_empty(), "Choose a system with a command token.")?;
                let infantry = count_of(system.space.get(&id), UnitType::Infantry)
                    + system.planets.iter().fold(0, |sum, p| {
                        sum + count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry)
                    });
                ensure(infantry > 0, "Choose a system with your infantry.")?;
                exhaust_breakthrough(state, id, "arborecbt")
            }),
            resolve: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                let key = system.key;
                let token =
                    if system.command_tokens.contains(&id) { Some(id) } else { system.command_tokens.first().copied() };
                let planet = system
                    .planets
                    .iter()
                    .find(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry) > 0)
                    .cloned();
                state.systems.get_mut(&key).expect("system exists").command_tokens.retain(|&t| Some(t) != token);
                place_units(state, id, UnitType::Infantry, 1, &Where { system: key, planet })?;
                let text = format!("Psychospore removed a command token from {}.", describe_system(state, key)?);
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                state
                    .systems
                    .values()
                    .find(|s| {
                        s.command_tokens.contains(&id)
                            && s.planets
                                .iter()
                                .any(|p| count_of(state.planets[p.as_str()].units.get(&id), UnitType::Infantry) > 0)
                    })
                    .map(|s| EffectTargets { system: Some(s.key), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "mahactbt",
        Effect {
            action: true,
            targets: targets(&["technology"]),
            usable: usable(|state, id, _| ready_breakthrough(state, id, "mahactbt")),
            play: run(|state, id, targets, _| {
                let tech = target_technology(targets)?;
                ensure(state.players[&id].technologies.contains(&tech), "Purge one of your technologies.")?;
                exhaust_breakthrough(state, id, "mahactbt")
            }),
            resolve: run(|state, id, targets, _| {
                let player = player_of_mut(state, id)?;
                player.technologies.retain(|t| Some(t) != targets.technology.as_ref());
                let name = targets
                    .technology
                    .as_deref()
                    .and_then(|t| technologies_by_id().get(t))
                    .map_or("undefined".to_string(), |t| t.name.clone());
                let text = format!("{} purged {name}.", player.name);
                log(state, text, LogExtra::player(id));
                gain_relic(state, id, None)?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "saarbt",
        Effect {
            action: true,
            targets: targets(&["planet", "payment"]),
            usable: usable(|state, id, _| ready_breakthrough(state, id, "saarbt")),
            play: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let fields: Vec<SystemKey> = systems_with_ships(state, id)
                    .into_iter()
                    .filter(|s| has_anomaly(s, Anomaly::AsteroidField))
                    .map(|s| s.key)
                    .collect();
                let near = |key: SystemKey| {
                    fields.iter().any(|&f| {
                        f == key
                            || adjacent_systems(state, f, None)
                                .into_iter()
                                .any(|k| k == key || adjacent_systems(state, k, None).contains(&key))
                    })
                };
                ensure(near(planet.system), "Choose a planet within 2 systems of an asteroid field with your ships.")?;
                exhaust_breakthrough(state, id, "saarbt")
            }),
            resolve: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
                let spent = targets
                    .payment
                    .as_ref()
                    .map_or(0, |p| p.planets.iter().fold(0, |sum, p| sum + planet_resources(state, p)))
                    + targets.payment.as_ref().map_or(0, |p| p.trade_goods);
                pay(state, id, targets.payment.as_ref(), Currency::Resources, spent, None)?;
                let mut hits = 0;
                for _ in 0..spent.max(0) {
                    if roll_die(state) >= 4 {
                        hits += 1;
                    }
                }
                let mut remaining = hits;
                for owner in owners {
                    if owner == id {
                        continue;
                    }
                    for kind in [UnitType::Infantry, UnitType::Mech] {
                        let count = remaining.min(count_of(state.planets[name.as_str()].units.get(&owner), kind));
                        remaining -= destroy_units(state, owner, &Where::planet(key, &name), kind, count, Some(id))?;
                    }
                }
                log(state, format!("Deorbit Barrage: {} on {name}.", plural(hits, "hit")), LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nomadbt",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            targets: targets(&["card"]),
            usable: usable(|state, id, _| {
                state.players[&id]
                    .leaders
                    .iter()
                    .any(|l| l.kind == LeaderType::Agent && l.status == LeaderStatus::Ready)
                    && state.seating.iter().any(|p| {
                        state.players[p]
                            .leaders
                            .iter()
                            .any(|l| l.kind == LeaderType::Agent && l.status == LeaderStatus::Exhausted)
                    })
            }),
            play: run(|state, id, targets, _| {
                let own = player_of_mut(state, id)?
                    .leaders
                    .iter_mut()
                    .find(|l| l.kind == LeaderType::Agent && l.status == LeaderStatus::Ready);
                // `targets.card && targets.card !== own.id`: own is only read once a card is named.
                let chosen = match targets.card.as_deref() {
                    Some(c) if !c.is_empty() => c != own.as_ref().expect("a ready agent").id,
                    _ => false,
                };
                ensure(chosen, "Choose another agent to ready.")?;
                own.expect("a ready agent").status = LeaderStatus::Exhausted;
                Ok(())
            }),
            resolve: run(|state, _id, targets, _| {
                let Some(card) = targets.card.as_deref() else { return Ok(()) };
                let owner = state.seating.iter().copied().find(|&p| leader_of(state, p, card).is_some());
                if let Some(owner) = owner {
                    ready_leader(state, owner, card);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "sardakkbt",
        Effect {
            windows: windows(&[WindowId::AfterCombat]),
            targets: targets(&["choice", "technology"]),
            resolve: run(|state, id, targets, _| {
                let technology = targets.technology.as_deref().filter(|t| !t.is_empty());
                if let (Some("research"), Some(technology)) = (targets.choice.as_deref(), technology) {
                    let tech = technologies_by_id().get(technology);
                    ensure(tech.is_some_and(|t| t.unit_upgrade), "Research a unit upgrade technology.")?;
                    research(state, id, &research_request(tech.expect("checked").id.clone(), None))
                } else {
                    gain_command_tokens(state, id, 1, Pool::Tactic);
                    Ok(())
                }
            }),
            bot: bot(|_, _, _| Some(EffectTargets { choice: Some("token".into()), ..Default::default() })),
            ..Default::default()
        },
    );
    t
}

// --- Action cards -----------------------------------------------------------------

fn action_cards() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "Strategize",
        Effect {
            action: true,
            targets: targets(&["card"]),
            play: run(|state, _id, targets, _| {
                ensure(
                    readied_cards(state).contains(&targets.card.clone().unwrap_or_default()),
                    "Choose a readied or unchosen strategy card.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                ask_secondaries(state, id, targets.card.as_deref().expect("targets.card is set"), &[id], &[]);
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let player = &state.players[&id];
                let card = readied_cards(state).into_iter().find(|c| !player.strategy_cards.iter().any(|h| h.id == *c));
                match card {
                    Some(card) if player.pools.strategy > 0 => {
                        Some(EffectTargets { card: Some(card), ..Default::default() })
                    }
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Brilliance",
        Effect {
            action: true,
            targets: targets(&["planet", "player"]),
            play: run(|state, id, targets, _| {
                if targets.player.is_some() {
                    target_player(state, id, targets, false)?;
                    return Ok(());
                }
                let planet = own_planet(state, id, targets)?;
                ensure(
                    !planet_tech_specialties(state, &planet.name).is_empty(),
                    "Choose a planet with a technology specialty.",
                )
            }),
            resolve: run(|state, _id, targets, _| {
                if let Some(player) = targets.player {
                    gain_breakthrough(state, player);
                } else {
                    let name = target_planet(state, targets)?.name.clone();
                    planet_of_mut(state, &name)?.exhausted = false;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                if has_breakthrough(state, id) {
                    None
                } else {
                    Some(EffectTargets { player: Some(id), ..Default::default() })
                }
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Rescue",
        Effect {
            windows: windows(&[WindowId::AfterMove]),
            targets: targets(&["system", "unit"]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.system.is_some_and(|key| has_ships(throw(system_of(state, key)).space.get(&id)))
            }),
            play: run(|state, id, targets, _| {
                let from = target_system(state, targets)?;
                ensure(!from.command_tokens.contains(&id), "Choose a system without your command token.")?;
                ensure(
                    targets.unit.is_some_and(|u| is_ship(u) && count_of(from.space.get(&id), u) > 0),
                    "Choose 1 of your ships there.",
                )
            }),
            resolve: run(|state, id, targets, context| {
                let from = target_system(state, targets)?.key;
                let to = system_of(state, ctx_system(context))?.key;
                let unit = target_unit(targets);
                remove_units(forces_mut(state, from, None)?, id, unit, 1, true)?;
                add_units(forces_mut(state, to, None)?, id, unit, 1, 0);
                let text = format!("{} moved a {} to the rescue.", player_name(state, id), unit_name(unit));
                log(state, text, LogExtra::player(id));
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Crisis",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            usable: usable(|state, _, _| {
                state.seating.iter().filter(|p| !state.players[p].passed && !state.players[p].eliminated).count() >= 2
            }),
            resolve: run(|state, _, _, _| {
                state.skip_turn = Some(true);
                log(state, "Crisis: the next player's turn is skipped.", LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Extreme Duress",
        Effect {
            windows: windows(&[WindowId::TurnStart]),
            usable: usable(|state, id, context| {
                context.player.is_some_and(|p| {
                    p != id && state.players[&p].strategy_cards.iter().any(|c| !c.exhausted)
                })
            }),
            resolve: run(|state, id, _targets, context| {
                state.duress = Some(Duress { player: ctx_player(context), by: id });
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

fn readied_cards(state: &GameState) -> Vec<String> {
    let mut cards = available_strategy_cards(state);
    for p in &state.seating {
        cards.extend(state.players[p].strategy_cards.iter().filter(|c| !c.exhausted).map(|c| c.id.clone()));
    }
    cards
}

// --- Relics -------------------------------------------------------------------------

fn relics() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "thesilverflame",
        Effect {
            action: true,
            play: run(|state, id, _, _| purge_relic(state, id, "thesilverflame")),
            resolve: run(|state, id, _, _| {
                let roll = roll_die(state);
                player_of(state, id)?;
                if roll == 10 {
                    player_of_mut(state, id)?.bonus_victory_points += 1;
                    let text = format!(
                        "{} rolled 10 with The Silver Flame and gained 1 victory point ({} VP).",
                        state.players[&id].name,
                        victory_points(state, id)
                    );
                    log(state, text, LogExtra::player(id));
                    check_victory(state);
                    return Ok(());
                }
                // The home system is lost, and with it the right to score publics.
                let home = system_of(state, state.players[&id].home)?.key;
                let owners: Vec<PlayerId> = state.systems[&home].space.keys().copied().collect();
                for owner in owners {
                    for kind in unit_types(state.systems[&home].space.get(&owner)) {
                        let count = count_of(state.systems[&home].space.get(&owner), kind);
                        destroy_units(state, owner, &Where::space(home), kind, count, None)?;
                    }
                }
                for name in state.systems[&home].planets.clone() {
                    let owners: Vec<PlayerId> = state.planets[name.as_str()].units.keys().copied().collect();
                    for owner in owners {
                        for kind in unit_types(state.planets[name.as_str()].units.get(&owner)) {
                            let count = count_of(state.planets[name.as_str()].units.get(&owner), kind);
                            destroy_units(state, owner, &Where::planet(home, &name), kind, count, None)?;
                        }
                    }
                    state.planets.shift_remove(&name);
                }
                state.systems.get_mut(&home).expect("system exists").planets = Vec::new();
                let player = player_of_mut(state, id)?;
                player.no_public_objectives = Some(true);
                state.fracture = Some(true);
                let text = format!(
                    "{} rolled {roll} with The Silver Flame and lost their home system.",
                    state.players[&id].name
                );
                log(state, text, LogExtra::player(id));
                check_elimination(state, id);
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

// --- Leaders --------------------------------------------------------------------------

fn leaders() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "bastionagent",
        Effect {
            windows: windows(&[WindowId::UnitDestroyedInCombat]),
            usable: usable(|state, _id, context| {
                let (Some(player), Some(key)) = (context.player, context.system) else { return false };
                !unit_types(throw(system_of(state, key)).space.get(&player)).is_empty()
            }),
            resolve: run(|state, _id, _targets, context| {
                let key = system_of(state, ctx_system(context))?.key;
                let player = ctx_player(context);
                let group = state.systems.get_mut(&key).expect("system exists").space.get_mut(&player);
                let kind = unit_types(group.as_deref()).into_iter().find(|t| {
                    let stack = group.as_deref().and_then(|g| g.get(t));
                    stack.and_then(|s| s.galvanized).unwrap_or(0) < stack.map_or(0, |s| s.count)
                });
                if let Some(kind) = kind {
                    galvanize(group, kind, 1);
                }
                Ok(())
            }),
            bot: bot(|_state, id, context| if context.player == Some(id) { nothing() } else { None }),
            ..Default::default()
        },
    );
    t.insert(
        "ralnelagent",
        Effect {
            action: true,
            targets: targets(&["player"]),
            play: run(|state, id, targets, _| {
                target_player(state, id, targets, true)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let before = player_of(state, id)?.action_cards.len();
                draw_action_cards(state, id, 2)?;
                let given = state.players[&id].action_cards.get(before).cloned();
                if let Some(given) = given {
                    let hand = &mut player_of_mut(state, id)?.action_cards;
                    let index = hand.iter().position(|c| *c == given);
                    js_splice_one(hand, index);
                    let to = target_player(state, id, targets, true)?;
                    player_of_mut(state, to)?.action_cards.push(given);
                }
                Ok(())
            }),
            bot: bot(|state, id, _| Some(EffectTargets { player: others(state, id).first().copied(), ..Default::default() })),
            ..Default::default()
        },
    );
    t.insert(
        "ralnelhero",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            usable: usable(|state, id, context| {
                own_turn_end(state, id, context) && state.seating.iter().all(|p| state.players[p].passed)
            }),
            resolve: run(|state, id, _, _| {
                player_of_mut(state, id)?.passed = false;
                gain_command_tokens(state, id, 2, Pool::Tactic);
                draw_action_cards(state, id, 1)?;
                log(state, format!("{} is no longer passed.", state.players[&id].name), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "xxchahero-te",
        Effect {
            action: true,
            targets: targets(&["planets"]),
            play: run(|state, id, targets, _| {
                let planets = targets.planets.clone().unwrap_or_default();
                ensure(!planets.is_empty() && planets.len() <= 4, "Choose up to 4 planets.")?;
                for name in &planets {
                    ensure(
                        state.planets.get(name).and_then(|p| p.controller) == Some(id),
                        format!("You do not control {name}."),
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                for name in targets.planets.iter().flatten() {
                    let key = planet_of(state, name)?.system;
                    let kind = if units_available(state, id, UnitType::Mech) > 0 { UnitType::Mech } else { UnitType::Pds };
                    place_units(state, id, kind, 1, &Where::planet(key, name))?;
                    planet_of_mut(state, name)?.exhausted = false;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut planets = controlled_planets(state, id);
                planets.sort_by(|a, b| planet_resources(state, &b.name).cmp(&planet_resources(state, &a.name)));
                Some(EffectTargets {
                    planets: Some(planets.iter().take(4).map(|p| p.name.clone()).collect()),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "naaluagent-te",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|_state, id, context| {
                context.player.is_some() && context.player != Some(id) && context.system.is_some()
            }),
            resolve: run(|state, _id, _targets, context| {
                let key = system_of(state, ctx_system(context))?.key;
                state.systems.get_mut(&key).expect("system exists").command_tokens.retain(|&t| Some(t) != context.player);
                let text = format!("Z'eu returned {}'s command token.", player_name(state, ctx_player(context)));
                log(state, text, LogExtra::default());
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "crimsoncommander",
        Effect {
            windows: windows(&[WindowId::CombatEnd]),
            resolve: run(|state, id, _, _| {
                let player = player_of_mut(state, id)?;
                if player.commodities > 0 {
                    player.commodities -= 1;
                    player.trade_goods += 1;
                } else if player.commodities < player.commodity_limit {
                    player.commodities += 1;
                }
                Ok(())
            }),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t
}

// --- Faction abilities, notes and technologies ---------------------------------------

fn abilities() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert("expedition", expedition());
    t.extend(breakthroughs());
    // Last Bastion: galvanize a unit that fought.
    t.insert(
        "phoenixstandard",
        Effect {
            windows: windows(&[WindowId::CombatEnd]),
            usable: usable(|_state, id, context| context.players.as_ref().is_some_and(|p| p.contains(&id))),
            resolve: run(|state, id, _, _| galvanize_one(state, id)),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    // Ral Nel: ships rush in from next door.
    t.insert(
        "survivalinstinct",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["transfers"]),
            usable: usable(|state, id, context| {
                context.player != Some(id)
                    && context.system.is_some_and(|key| has_ships(throw(system_of(state, key)).space.get(&id)))
            }),
            play: run(|state, id, targets, context| {
                let moves = targets.transfers.clone().unwrap_or_default();
                ensure(moves.iter().fold(0, |sum, m| sum + m.count) <= 2, "Move up to 2 ships.")?;
                for m in &moves {
                    let from = system_of(state, m.from.system)?;
                    ensure(
                        adjacent_systems(state, ctx_system(context), None).contains(&from.key),
                        "Move ships from adjacent systems.",
                    )?;
                    ensure(!from.command_tokens.contains(&id), "Not from systems with your command tokens.")?;
                    ensure(
                        is_ship(m.unit) && count_of(from.space.get(&id), m.unit) >= m.count,
                        "You do not have those ships there.",
                    )?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, context| {
                let to = system_of(state, ctx_system(context))?.key;
                for m in targets.transfers.iter().flatten() {
                    remove_units(forces_mut(state, m.from.system, None)?, id, m.unit, m.count, true)?;
                    add_units(forces_mut(state, to, None)?, id, m.unit, m.count, 0);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nanomachines",
        Effect {
            action: true,
            targets: targets(&["choice", "planet", "card"]),
            usable: usable(|state, id, _| !state.players[&id].exhausted_technologies.iter().any(|t| t == "nanomachines")),
            play: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("pds") {
                    own_planet(state, id, targets)?;
                }
                if targets.choice.as_deref() == Some("cards") {
                    let player = player_of(state, id)?;
                    ensure(
                        player.action_cards.contains(&targets.card.clone().unwrap_or_default()),
                        "Discard 1 of your action cards.",
                    )?;
                }
                player_of_mut(state, id)?.exhausted_technologies.push("nanomachines".into());
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                player_of(state, id)?;
                if targets.choice.as_deref() == Some("pds") {
                    let planet = own_planet(state, id, targets)?;
                    let (key, name) = (planet.system, planet.name.clone());
                    place_units(state, id, UnitType::Pds, 1, &Where::planet(key, &name))?;
                } else if targets.choice.as_deref() == Some("cards") {
                    let card = targets.card.clone().expect("targets.card is set");
                    let hand = &mut player_of_mut(state, id)?.action_cards;
                    let index = hand.iter().position(|c| *c == card);
                    js_splice_one(hand, index);
                    state.decks.action_cards.discard.push(card);
                    draw_action_cards(state, id, 1)?;
                } else {
                    let groups = state
                        .systems
                        .values_mut()
                        .map(|s| &mut s.space)
                        .chain(state.planets.values_mut().map(|p| &mut p.units));
                    for forces in groups {
                        for stack in forces.get_mut(&id).into_iter().flat_map(|g| g.values_mut()) {
                            stack.damaged = 0;
                        }
                    }
                    let text = format!("{} repaired all of their units.", state.players[&id].name);
                    log(state, text, LogExtra::player(id));
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "parasite-firm",
        Effect {
            windows: windows(&[WindowId::StatusStart]),
            targets: targets(&["planet"]),
            play: run(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                ensure(planet.system == state.players[&id].home, "Choose a planet in your home system.")
            }),
            resolve: run(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                let (key, name) = (planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 1, &Where::planet(key, &name))?;
                Ok(())
            }),
            bot: bot(|state, id, _| {
                controlled_planets(state, id)
                    .into_iter()
                    .find(|p| p.system == state.players[&id].home)
                    .map(|p| EffectTargets { planet: Some(p.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t
}

/// Galvanizes 1 of a player's units in the active system, the strongest first.
fn galvanize_one(state: &mut GameState, id: PlayerId) -> Result<()> {
    let places: Vec<Option<String>> = match state.tactical.as_ref() {
        Some(tactical) => {
            let system = system_of(state, tactical.system)?;
            std::iter::once(None).chain(system.planets.iter().cloned().map(Some)).collect()
        }
        None => Vec::new(),
    };
    let key = state.tactical.as_ref().map_or(0, |t| t.system);
    for kind in [
        UnitType::Warsun,
        UnitType::Flagship,
        UnitType::Dreadnought,
        UnitType::Mech,
        UnitType::Cruiser,
        UnitType::Carrier,
        UnitType::Destroyer,
        UnitType::Infantry,
        UnitType::Fighter,
    ] {
        for place in &places {
            let group = forces_mut(state, key, place.as_deref())?.get_mut(&id);
            if galvanize(group, kind, 1) > 0 {
                let text = format!("{} galvanized a {}.", player_name(state, id), unit_name(kind));
                log(state, text, LogExtra::player(id));
                return Ok(());
            }
        }
    }
    Ok(())
}

fn notes() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "raisethestandard",
        Effect {
            windows: windows(&[WindowId::CombatEnd]),
            usable: usable(|_state, id, context| context.players.as_ref().is_some_and(|p| p.contains(&id))),
            resolve: run(|state, id, _, _| galvanize_one(state, id)),
            bot: bot(|_, _, _| nothing()),
            ..Default::default()
        },
    );
    t.insert(
        "sever",
        Effect {
            action: true,
            targets: targets(&["system"]),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(
                    total_units(system.space.get(&id), any_unit) > 0
                        || system
                            .planets
                            .iter()
                            .any(|p| total_units(state.planets[p.as_str()].units.get(&id), any_unit) > 0),
                    "Choose a system with your units.",
                )
            }),
            resolve: run(|state, _id, targets, _| {
                let key = target_system(state, targets)?.key;
                state.severed.get_or_insert_with(Vec::new).push(key);
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "shareknowledge",
        Effect {
            action: true,
            targets: targets(&["technology"]),
            play: run(|state, id, targets, context| {
                let tech = technologies_by_id().get(&target_technology(targets)?);
                let owner = context.note_owner;
                ensure(
                    tech.is_some_and(|tech| {
                        tech.faction.is_none()
                            && !tech.unit_upgrade
                            && state.players[&owner.expect("context.noteOwner is set")].technologies.contains(&tech.id)
                            && !state.players[&id].technologies.contains(&tech.id)
                    }),
                    "Choose a non-faction, non-unit upgrade technology the Deepwrought own and you do not.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let technology = targets.technology.clone().expect("targets.technology is set");
                player_of_mut(state, id)?.technologies.push(technology.clone());
                state
                    .borrowed_technologies
                    .get_or_insert_with(Vec::new)
                    .push(BorrowedTechnology { player: id, technology });
                Ok(())
            }),
            ..Default::default()
        },
    );
    t.insert(
        "nanolink",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            targets: targets(&["transfers"]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            play: run(|state, id, targets, context| {
                for m in targets.transfers.iter().flatten() {
                    ensure(is_structure(m.unit), "Move structures.")?;
                    let from = match m.from.planet.as_deref().filter(|p| !p.is_empty()) {
                        Some(planet) => planet_of(state, planet)?.system,
                        None => m.from.system,
                    };
                    ensure(
                        adjacent_systems(state, ctx_system(context), None).contains(&from),
                        "Move them from adjacent systems.",
                    )?;
                    ensure(
                        !system_of(state, from)?.command_tokens.contains(&id),
                        "Not from systems with your command tokens.",
                    )?;
                    ensure(Some(planet_of(state, &m.to)?.system) == context.system, "Place them in the active system.")?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                for m in targets.transfers.iter().flatten() {
                    let planet = m.from.planet.as_deref().filter(|p| !p.is_empty());
                    if let Some(planet) = planet {
                        planet_of(state, planet)?;
                    }
                    remove_units(forces_mut(state, m.from.system, planet)?, id, m.unit, m.count, true)?;
                    add_units(&mut planet_of_mut(state, &m.to)?.units, id, m.unit, m.count, 0);
                }
                Ok(())
            }),
            ..Default::default()
        },
    );
    t
}

// --- Legendary planets ----------------------------------------------------------------

/// Faunus: a non-home, non-legendary planet with no units and no attachments.
fn faunus_target(state: &GameState, name: &str) -> bool {
    let planet = &state.planets[name];
    !is_home_system(&state.systems[&planet.system])
        && !is_legendary(state, name)
        && planet.attachments.is_empty()
        && planet.units.values().all(|group| total_units(Some(group), any_unit) == 0)
}

fn legendary() -> EffectTable {
    let mut t = EffectTable::new();
    t.insert(
        "Faunus",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planet"]),
            usable: usable(passing_now),
            play: run(|state, _id, targets, _| {
                let planet = target_planet(state, targets)?;
                ensure(
                    faunus_target(state, &planet.name),
                    "Choose a non-home, non-legendary planet with no units and no attachments.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                gain_control(state, id, &name, GainControlOptions::default())
            }),
            bot: bot(|state, id, _| {
                state
                    .planets
                    .values()
                    .find(|p| p.controller != Some(id) && faunus_target(state, &p.name))
                    .map(|p| EffectTargets { planet: Some(p.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Garbozia",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["card"]),
            usable: usable(|state, id, context| {
                passing_now(state, id, context) && !state.decks.action_cards.discard.is_empty()
            }),
            play: run(|state, _id, targets, _| {
                ensure(
                    state.decks.action_cards.discard.contains(&targets.card.clone().unwrap_or_default()),
                    "Choose a card from the discard pile.",
                )
            }),
            resolve: run(|state, id, targets, _| {
                let card = targets.card.clone().expect("targets.card is set");
                let discard = &mut state.decks.action_cards.discard;
                let index = discard.iter().rposition(|c| *c == card);
                js_splice_one(discard, index);
                player_of_mut(state, id)?.action_cards.push(card);
                Ok(())
            }),
            bot: bot(|state, _, _| {
                Some(EffectTargets { card: state.decks.action_cards.discard.last().cloned(), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Emelpar",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planet", "technology"]),
            usable: usable(own_turn_end),
            resolve: run(|state, id, targets, _| {
                if targets.planet.as_deref().is_some_and(|p| !p.is_empty()) {
                    let name = own_planet(state, id, targets)?.name.clone();
                    planet_of_mut(state, &name)?.exhausted = false;
                } else if let Some(technology) = targets.technology.as_ref().filter(|t| !t.is_empty()) {
                    player_of_mut(state, id)?.exhausted_technologies.retain(|t| t != technology);
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut planets: Vec<_> = controlled_planets(state, id)
                    .into_iter()
                    .filter(|p| p.exhausted && p.name != "Emelpar")
                    .collect();
                planets.sort_by(|a, b| planet_resources(state, &b.name).cmp(&planet_resources(state, &a.name)));
                planets.first().map(|p| EffectTargets { planet: Some(p.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    t.insert(
        "Tempesta",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|_state, id, context| context.player == Some(id)),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "tempesta", id)),
            ..Default::default()
        },
    );
    t.insert(
        "Industrex",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["system", "unit"]),
            usable: usable(passing_now),
            play: run(|state, id, targets, _| {
                let system = target_system(state, targets)?;
                ensure(has_ships(system.space.get(&id)), "Choose a system with your ships.")?;
                let upgraded = targets.unit.is_some_and(|kind| {
                    unit_of(state, id, kind).is_some_and(|u| u.required_tech_id.as_deref().is_some_and(|t| !t.is_empty()))
                        && is_ship(kind)
                        && units_available(state, id, kind) > 0
                });
                ensure(upgraded, "Choose a ship type you have upgraded.")
            }),
            resolve: run(|state, id, targets, _| {
                let unit = target_unit(targets);
                let key = target_system(state, targets)?.key;
                place_units(state, id, unit, 1, &Where::space(key))?;
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let unit = [UnitType::Dreadnought, UnitType::Cruiser, UnitType::Carrier, UnitType::Destroyer]
                    .into_iter()
                    .find(|&t| {
                        unit_of(state, id, t).is_some_and(|u| u.required_tech_id.as_deref().is_some_and(|r| !r.is_empty()))
                            && units_available(state, id, t) > 0
                    });
                let system = systems_with_ships(state, id).first().map(|s| s.key);
                match (unit, system) {
                    (Some(unit), Some(system)) => {
                        Some(EffectTargets { unit: Some(unit), system: Some(system), ..Default::default() })
                    }
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    t
}

/// `TE_EFFECTS`.
pub fn te_effects() -> EffectArea {
    EffectArea {
        action_cards: action_cards(),
        abilities: abilities(),
        notes: notes(),
        leaders: leaders(),
        relics: relics(),
        planets: legendary(),
        ..Default::default()
    }
}

#[cfg(test)]
#[path = "te_probe.rs"]
mod probe;
