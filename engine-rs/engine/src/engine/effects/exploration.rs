//! Port of app/game/engine/effects/exploration.ts: Prophecy of Kings
//! exploration cards, relic fragments, relics and the legendary planets'
//! abilities.
use crate::actions::Research;
use crate::data::{is_ground_force, technologies_by_id};
use crate::engine::board::{
    adjacent_systems, controlled_planets, is_home_system, is_legendary, planet_influence, planet_of, planet_resources,
    system_of, system_of_mut, systems_with_ships, MECATOL_REX, MIRAGE,
};
use crate::engine::combat::roll_hits;
use crate::engine::control::{check_elimination, check_victory, explore_planet, victory_points};
use crate::engine::economy::{pay, produce, replenish_commodities, Currency, ProduceOptions};
use crate::engine::effects::helpers::{Where,
    destroy_units, own_planet, place_units, set_tactical_flag, target_planet, target_system, target_technology,
};
use crate::engine::effects::types::{Effect, EffectArea, EffectTable};
use crate::engine::events::gain_trade_goods_from;
use crate::engine::helpers::{
    add_units, count_of, draw_action_cards, draw_secret_objective, ensure, has_ships, log, player_name,
    player_of_mut, plural, remove_units, roll_die, unit_of, unit_types, units_available, LogExtra,
};
use crate::engine::payment::find_payment;
use crate::engine::relics::{
    check_fragments, convert_commodities, exhaust_relic, fragment_set, gain_command_tokens, gain_commodities,
    gain_relic, pool_choice, purge_fragments, purge_relic, ready_relic,
};
use crate::engine::technology::{missing_prerequisites, research, researchable_technologies};
use crate::engine::Result;
use crate::state::{
    CombatRoll, EffectTargets, GameState, IonStorm, IonStormSide, Phase, PlanetState, PlayerId, ProductionTarget,
    SystemKey, TacticalStep, UnitType, WindowContext, WindowId, Wormhole,
};

use super::combat::{bot, no_payment, orders_of, run, targets, usable, windows};

/// The planet an exploration card was drawn for.
fn explored_planet<'a>(state: &'a GameState, context: &WindowContext) -> Result<&'a PlanetState> {
    let planet = context.planet.as_deref().filter(|p| !p.is_empty());
    ensure(planet.is_some(), "This card resolves on a planet.")?;
    planet_of(state, planet.expect("checked"))
}

fn has_mech_on(state: &GameState, id: PlayerId, planet: &str) -> bool {
    count_of(state.planets.get(planet).and_then(|p| p.units.get(&id)), UnitType::Mech) > 0
}

/// "If you have at least 1 mech on this planet, or if you remove 1 infantry
/// from this planet": checks the condition, removing the infantry if asked.
/// Returns whether the card's reward applies.
fn mech_or_infantry(state: &mut GameState, id: PlayerId, planet: &str, targets: &EffectTargets) -> Result<bool> {
    if has_mech_on(state, id, planet) {
        return Ok(true);
    }
    if targets.unit != Some(UnitType::Infantry) {
        return Ok(false);
    }
    let units = &planet_of(state, planet)?.units;
    ensure(count_of(units.get(&id), UnitType::Infantry) > 0, format!("You have no infantry on {planet}."))?;
    let units = &mut state.planets.get_mut(planet).expect("planet exists").units;
    remove_units(units, id, UnitType::Infantry, 1, true)?;
    log(state, format!("{} removed 1 infantry from {planet}.", player_name(state, id)), LogExtra::player(id));
    Ok(true)
}

fn mech_or_infantry_bot(state: &GameState, id: PlayerId, planet: Option<&str>) -> EffectTargets {
    match planet.filter(|p| !p.is_empty()) {
        Some(planet)
            if !has_mech_on(state, id, planet)
                && count_of(state.planets.get(planet).and_then(|p| p.units.get(&id)), UnitType::Infantry) > 0 =>
        {
            EffectTargets { unit: Some(UnitType::Infantry), ..Default::default() }
        }
        _ => EffectTargets::default(),
    }
}

/// A pool for gained command tokens: the bot keeps its tactic pool stocked.
fn bot_pool(state: &GameState, id: PlayerId) -> &'static str {
    let pools = &state.players[&id].pools;
    if pools.tactic <= pools.fleet {
        "tactic"
    } else if pools.strategy < 2 {
        "strategy"
    } else {
        "fleet"
    }
}

fn choice(value: &str) -> Option<EffectTargets> {
    Some(EffectTargets { choice: Some(value.to_string()), ..Default::default() })
}

fn place_wormhole_token(state: &mut GameState, key: Option<SystemKey>, wormhole: Wormhole) -> Result<()> {
    let Some(key) = key else { return Ok(()) };
    system_of_mut(state, key)?.added_wormholes.push(wormhole);
    log(state, "A gamma wormhole token was placed.", LogExtra::default());
    Ok(())
}

/// Spending 1 trade good, or a commodity if they have one.
fn spend_trade_good_or_commodity(state: &mut GameState, id: PlayerId) -> Result<()> {
    let player = player_of_mut(state, id)?;
    if player.commodities > 0 {
        player.commodities -= 1;
    } else {
        ensure(player.trade_goods > 0, "You have no trade goods or commodities to spend.")?;
        player.trade_goods -= 1;
    }
    Ok(())
}

/// Places units on the planet an exploration card was drawn for.
fn place_on_explored(state: &mut GameState, id: PlayerId, context: &WindowContext, kind: UnitType, count: i32) -> Result<()> {
    let planet = explored_planet(state, context)?;
    let (system, name) = (planet.system, planet.name.clone());
    place_units(state, id, kind, count, &Where { system, planet: Some(name.to_string()) })?;
    Ok(())
}

// --- Exploration cards ----------------------------------------------------------

fn entropic_field(amount: i32, source: &'static str) -> Effect {
    Effect {
        targets: targets(&["choice"]),
        resolve: run(move |state, id, targets, _| {
            gain_command_tokens(state, id, 1, pool_choice(targets.choice.as_deref()));
            gain_trade_goods_from(state, id, amount, source);
            Ok(())
        }),
        bot: bot(|state, id, _| choice(bot_pool(state, id))),
        ..Default::default()
    }
}

fn explorations() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "Freelancers",
        Effect {
            targets: targets(&["production", "payment"]),
            resolve: run(|state, id, targets, context| {
                let orders = orders_of(targets);
                let Some(key) = context.system else { return Ok(()) };
                if orders.is_empty() {
                    return Ok(());
                }
                let payment = targets.payment.clone().unwrap_or_else(no_payment);
                produce(
                    state,
                    id,
                    key,
                    &orders,
                    &payment,
                    ProduceOptions { limit: Some(1), currency: Some(Currency::Either), ..Default::default() },
                )
            }),
            bot: bot(|state, id, context| {
                let system = state.systems.get(&context.system?)?;
                let blockaded = system.space.iter().any(|(&other, group)| other != id && has_ships(Some(group)));
                let kind = if !blockaded && units_available(state, id, UnitType::Destroyer) > 0 {
                    UnitType::Destroyer
                } else {
                    UnitType::Infantry
                };
                let cost = unit_of(state, id, kind).and_then(|u| u.cost).unwrap_or(1);
                let payment = find_payment(state, id, cost, Currency::Resources)?;
                Some(EffectTargets {
                    production: Some(vec![ProductionTarget {
                        unit: kind,
                        count: 1,
                        planet: if kind == UnitType::Infantry { context.planet.clone() } else { None },
                    }]),
                    payment: Some(payment),
                    ..Default::default()
                })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Mercenary Outfit",
        Effect {
            resolve: run(|state, id, _, context| place_on_explored(state, id, context, UnitType::Infantry, 1)),
            ..Default::default()
        },
    );
    table.insert(
        "Gamma Wormhole",
        Effect {
            resolve: run(|state, _, _, context| place_wormhole_token(state, context.system, Wormhole::Gamma)),
            ..Default::default()
        },
    );
    table.insert(
        "Gamma Relay",
        Effect {
            resolve: run(|state, _, _, context| place_wormhole_token(state, context.system, Wormhole::Gamma)),
            ..Default::default()
        },
    );
    table.insert(
        "Demilitarized Zone",
        Effect {
            resolve: run(|state, id, _, context| {
                let planet = explored_planet(state, context)?;
                let (name, key) = (planet.name.clone(), planet.system);
                system_of(state, key)?;
                for kind in unit_types(planet.units.get(&id)) {
                    let units = &mut state.planets.get_mut(&name).expect("planet exists").units;
                    let count = count_of(units.get(&id), kind);
                    remove_units(units, id, kind, count, true)?;
                    if is_ground_force(kind) {
                        let space = &mut state.systems.get_mut(&key).expect("system exists").space;
                        add_units(space, id, kind, count, 0);
                    }
                }
                log(
                    state,
                    format!("{} cleared {name} for the demilitarized zone.", player_name(state, id)),
                    LogExtra::player(id),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Volatile Fuel Source",
        Effect {
            targets: targets(&["unit", "choice"]),
            resolve: run(|state, id, targets, context| {
                let planet = explored_planet(state, context)?.name.clone();
                if mech_or_infantry(state, id, &planet, targets)? {
                    gain_command_tokens(state, id, 1, pool_choice(targets.choice.as_deref()));
                }
                Ok(())
            }),
            bot: bot(|state, id, context| {
                Some(EffectTargets {
                    choice: Some(bot_pool(state, id).to_string()),
                    ..mech_or_infantry_bot(state, id, context.planet.as_deref())
                })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Expedition",
        Effect {
            targets: targets(&["unit"]),
            resolve: run(|state, id, targets, context| {
                let planet = explored_planet(state, context)?.name.clone();
                if mech_or_infantry(state, id, &planet, targets)? {
                    state.planets.get_mut(&planet).expect("planet exists").exhausted = false;
                }
                Ok(())
            }),
            bot: bot(|state, id, context| Some(mech_or_infantry_bot(state, id, context.planet.as_deref()))),
            ..Default::default()
        },
    );
    table.insert(
        "Core Mine",
        Effect {
            targets: targets(&["unit"]),
            resolve: run(|state, id, targets, context| {
                let planet = explored_planet(state, context)?.name.clone();
                if mech_or_infantry(state, id, &planet, targets)? {
                    gain_trade_goods_from(state, id, 1, "Core Mine");
                }
                Ok(())
            }),
            bot: bot(|state, id, context| Some(mech_or_infantry_bot(state, id, context.planet.as_deref()))),
            ..Default::default()
        },
    );
    table.insert(
        "Abandoned Warehouses",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("convert") {
                    convert_commodities(state, id, Some(2))?;
                } else {
                    gain_commodities(state, id, 2)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| choice(if state.players[&id].commodities > 0 { "convert" } else { "commodities" })),
            ..Default::default()
        },
    );
    table.insert(
        "Functioning Base",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("actionCard") {
                    spend_trade_good_or_commodity(state, id)?;
                    draw_action_cards(state, id, 1)?;
                } else {
                    gain_commodities(state, id, 1)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let player = &state.players[&id];
                choice(if player.commodities > 0 || player.trade_goods > 1 { "actionCard" } else { "commodity" })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Local Fabricators",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, id, targets, context| {
                if targets.choice.as_deref() == Some("mech") {
                    let planet = explored_planet(state, context)?;
                    let (system, name) = (planet.system, planet.name.clone());
                    ensure(
                        units_available(state, id, UnitType::Mech) > 0,
                        "You have no mechs in your reinforcements.",
                    )?;
                    spend_trade_good_or_commodity(state, id)?;
                    place_units(state, id, UnitType::Mech, 1, &Where { system, planet: Some(name.to_string()) })?;
                } else {
                    gain_commodities(state, id, 1)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let player = &state.players[&id];
                let can_pay = player.commodities > 0 || player.trade_goods > 0;
                choice(if can_pay && units_available(state, id, UnitType::Mech) > 0 { "mech" } else { "commodity" })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Derelict Vessel",
        Effect { resolve: run(|state, id, _, _| draw_secret_objective(state, id)), ..Default::default() },
    );
    table.insert(
        "Enigmatic Device",
        Effect {
            // Kept in the play area when drawn; used to research for 6 resources.
            action: true,
            targets: targets(&["technology", "payment", "planets"]),
            usable: usable(|state, id, _| {
                state.players[&id].exploration_cards.as_ref().is_some_and(|c| c.iter().any(|c| c.starts_with("ed")))
            }),
            play: run(|state, id, targets, _| {
                target_technology(targets)?;
                pay(state, id, targets.payment.as_ref(), Currency::Resources, 6, None)?;
                let player = player_of_mut(state, id)?;
                let cards = player.exploration_cards.as_mut().expect("exploration cards");
                let card = cards.iter().find(|c| c.starts_with("ed")).expect("an Enigmatic Device").clone();
                cards.retain(|c| *c != card);
                let name = player.name.clone();
                log(state, format!("{name} purged Enigmatic Device."), LogExtra::player(id));
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let technology = target_technology(targets)?;
                research(
                    state,
                    id,
                    &Research {
                        technology,
                        skips: targets.planets.clone(),
                        use_aida: None,
                        inheritance: None,
                        prophets_tears: None,
                        riftmeld: None,
                    },
                )
            }),
            bot: bot(|state, id, _| {
                let tech = researchable_technologies(state, id)
                    .into_iter()
                    .find(|t| missing_prerequisites(state, id, &t.id).is_empty());
                let payment = find_payment(state, id, 6, Currency::Resources);
                match (tech, payment) {
                    (Some(tech), Some(payment)) => Some(EffectTargets {
                        technology: Some(tech.id.clone()),
                        payment: Some(payment),
                        ..Default::default()
                    }),
                    _ => None,
                }
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Ion Storm",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, _, targets, context| {
                let Some(key) = context.system else { return Ok(()) };
                let side = if targets.choice.as_deref() == Some("beta") { IonStormSide::Beta } else { IonStormSide::Alpha };
                let old = state.ion_storm.clone();
                for system in state.systems.values_mut() {
                    let system_key = system.key;
                    system.added_wormholes.retain(|&w| {
                        !old.as_ref().is_some_and(|storm| storm.system == system_key && w == wormhole_of(storm.side))
                    });
                }
                state.ion_storm = Some(IonStorm { system: key, side });
                system_of_mut(state, key)?.added_wormholes.push(wormhole_of(side));
                let label = match side {
                    IonStormSide::Alpha => "alpha",
                    IonStormSide::Beta => "beta",
                };
                log(state, format!("The ion storm was placed with its {label} side up."), LogExtra::default());
                Ok(())
            }),
            bot: bot(|_, _, _| choice("alpha")),
            ..Default::default()
        },
    );
    table.insert(
        "Lost Crew",
        Effect { resolve: run(|state, id, _, _| draw_action_cards(state, id, 2)), ..Default::default() },
    );
    table.insert(
        "Merchant Station",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("convert") {
                    convert_commodities(state, id, None)?;
                } else {
                    replenish_commodities(state, id)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let player = &state.players[&id];
                choice(if player.commodities >= player.commodity_limit { "convert" } else { "replenish" })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Mirage",
        Effect {
            resolve: run(|state, id, _, context| {
                let Some(key) = context.system else { return Ok(()) };
                if state.planets.contains_key(MIRAGE) {
                    return Ok(());
                }
                let system = system_of_mut(state, key)?;
                system.planets.push(MIRAGE.to_string());
                let system_key = system.key;
                state.planets.insert(
                    MIRAGE.to_string(),
                    PlanetState {
                        name: MIRAGE.to_string(),
                        system: system_key,
                        controller: Some(id),
                        exhausted: false,
                        units: Default::default(),
                        attachments: vec![],
                        legendary_exhausted: Some(false),
                        sleeper: None,
                    },
                );
                log(
                    state,
                    format!("{} found the Mirage and took control of it.", player_name(state, id)),
                    LogExtra::player(id),
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table.insert("Minor Entropic Field", entropic_field(1, "Minor Entropic Field"));
    table.insert("Entropic Field", entropic_field(2, "Entropic Field"));
    table.insert("Major Entropic Field", entropic_field(3, "Major Entropic Field"));
    table.insert(
        "Keleres Ship",
        Effect {
            targets: targets(&["choice"]),
            resolve: run(|state, id, targets, _| {
                gain_command_tokens(state, id, 2, pool_choice(targets.choice.as_deref()));
                Ok(())
            }),
            bot: bot(|state, id, _| choice(bot_pool(state, id))),
            ..Default::default()
        },
    );
    table.insert(
        "Dead World",
        Effect {
            resolve: run(|state, id, _, _| {
                gain_relic(state, id, None)?;
                Ok(())
            }),
            ..Default::default()
        },
    );
    for name in [
        "Cultural Relic Fragment",
        "Hazardous Relic Fragment",
        "Industrial Relic Fragment",
        "Unknown Relic Fragment",
    ] {
        table.insert(name, fragment_action());
    }
    table
}

fn wormhole_of(side: IonStormSide) -> Wormhole {
    match side {
        IonStormSide::Alpha => Wormhole::Alpha,
        IonStormSide::Beta => Wormhole::Beta,
    }
}

/// Purging 3 relic fragments of one type for a relic.
fn fragment_action() -> Effect {
    Effect {
        action: true,
        targets: targets(&["fragments"]),
        usable: usable(|state, id, _| fragment_set(state, id, 3).is_some()),
        play: run(|state, id, targets, _| {
            let fragments = check_fragments(state, id, targets.fragments.as_deref(), 3, true)?;
            purge_fragments(state, id, &fragments)
        }),
        resolve: run(|state, id, _, _| {
            gain_relic(state, id, None)?;
            Ok(())
        }),
        bot: bot(|state, id, _| Some(EffectTargets { fragments: fragment_set(state, id, 3), ..Default::default() })),
        ..Default::default()
    }
}

// --- Relics ---------------------------------------------------------------------

/// Units with BOMBARDMENT that a player has in a system.
fn has_bombardment_in(state: &GameState, id: PlayerId, key: SystemKey) -> bool {
    let system = &state.systems[&key];
    let mut groups = vec![system.space.get(&id)];
    groups.extend(system.planets.iter().map(|p| state.planets[p].units.get(&id)));
    groups.into_iter().any(|group| {
        unit_types(group).into_iter().any(|kind| unit_of(state, id, kind).is_some_and(|u| u.bombardment.is_some()))
    })
}

/// Planets the Stellar Converter can destroy.
fn convertible(state: &GameState, id: PlayerId) -> Vec<&PlanetState> {
    state
        .planets
        .values()
        .filter(|planet| {
            let system = &state.systems[&planet.system];
            if is_home_system(system) || is_legendary(state, &planet.name) || planet.name == MECATOL_REX {
                return false;
            }
            adjacent_systems(state, planet.system, None).into_iter().any(|key| has_bombardment_in(state, id, key))
        })
        .collect()
}

/// Removes a planet from the game: its units, attachments and card.
fn destroy_planet(state: &mut GameState, name: &str, by: PlayerId) -> Result<()> {
    let planet = planet_of(state, name)?;
    let key = planet.system;
    let owners: Vec<PlayerId> = planet.units.keys().copied().collect();
    for owner in owners {
        let kinds = unit_types(state.planets.get(name).and_then(|p| p.units.get(&owner)));
        for kind in kinds {
            let count = count_of(state.planets.get(name).and_then(|p| p.units.get(&owner)), kind);
            destroy_units(state, owner, &Where { system: key, planet: Some(name.to_string()) }, kind, count, Some(by))?;
        }
    }
    let planet = planet_of(state, name)?;
    let (controller, key) = (planet.controller, planet.system);
    let system = system_of_mut(state, key)?;
    system.planets.retain(|p| p != name);
    state.planets.shift_remove(name);
    log(state, format!("{name} was destroyed."), LogExtra::default());
    if let Some(controller) = controller {
        check_elimination(state, controller);
    }
    Ok(())
}

fn tech_name(id: &str) -> String {
    technologies_by_id().get(id).map_or_else(|| id.to_string(), |t| t.name.clone())
}

fn relics() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "dominusorb",
        Effect {
            windows: windows(&[WindowId::AfterActivate]),
            usable: usable(|state, id, context| {
                context.player == Some(id) && state.tactical.as_ref().is_some_and(|t| t.step == TacticalStep::Movement)
            }),
            play: run(|state, id, _, _| purge_relic(state, id, "dominusorb")),
            resolve: run(|state, id, _, _| set_tactical_flag(state, "dominus", id)),
            ..Default::default()
        },
    );
    table.insert(
        "mawofworlds",
        Effect {
            windows: windows(&[WindowId::AgendaStart]),
            targets: targets(&["technology"]),
            play: run(|state, id, targets, _| {
                let tech = target_technology(targets)?;
                ensure(
                    researchable_technologies(state, id).iter().any(|t| t.id == tech),
                    "Choose a technology you do not own.",
                )?;
                purge_relic(state, id, "mawofworlds")?;
                let planets: Vec<String> = controlled_planets(state, id).into_iter().map(|p| p.name.clone()).collect();
                for name in planets {
                    state.planets.get_mut(&name).expect("planet exists").exhausted = true;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let tech = target_technology(targets)?;
                state.players.get_mut(&id).expect("player exists").technologies.push(tech.clone());
                log(state, format!("{} gained {}.", player_name(state, id), tech_name(&tech)), LogExtra::player(id));
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let mut options: Vec<_> = researchable_technologies(state, id)
                    .into_iter()
                    .filter(|t| missing_prerequisites(state, id, &t.id).len() >= 2)
                    .collect();
                options.sort_by(|a, b| b.prerequisites.len().cmp(&a.prerequisites.len()));
                let best = options.first()?;
                Some(EffectTargets { technology: Some(best.id.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "stellarconverter",
        Effect {
            action: true,
            targets: targets(&["planet"]),
            usable: usable(|state, id, _| !convertible(state, id).is_empty()),
            play: run(|state, id, targets, _| {
                let planet = target_planet(state, targets)?;
                ensure(
                    convertible(state, id).iter().any(|p| p.name == planet.name),
                    "Choose a non-home, non-legendary planet other than Mecatol Rex next to your units with BOMBARDMENT.",
                )?;
                purge_relic(state, id, "stellarconverter")
            }),
            resolve: run(|state, id, targets, _| {
                let name = target_planet(state, targets)?.name.clone();
                destroy_planet(state, &name, id)
            }),
            bot: bot(|state, id, _| {
                let value = |p: &PlanetState| planet_resources(state, &p.name) + planet_influence(state, &p.name);
                let mut options: Vec<&PlanetState> = convertible(state, id)
                    .into_iter()
                    .filter(|p| p.controller.is_some() && p.controller != Some(id))
                    .collect();
                options.sort_by(|a, b| value(b).cmp(&value(a)));
                let best = options.first()?;
                if value(best) >= 4 {
                    Some(EffectTargets { planet: Some(best.name.clone()), ..Default::default() })
                } else {
                    None
                }
            }),
            ..Default::default()
        },
    );
    table.insert(
        "codex",
        Effect {
            action: true,
            targets: targets(&["cards"]),
            usable: usable(|state, _, _| !state.decks.action_cards.discard.is_empty()),
            play: run(|state, id, targets, _| {
                let cards = targets.cards.clone().unwrap_or_default();
                ensure(cards.len() <= 3, "Take up to 3 action cards.")?;
                let distinct: std::collections::HashSet<&String> = cards.iter().collect();
                ensure(distinct.len() == cards.len(), "Choose different action cards.")?;
                for card in &cards {
                    ensure(state.decks.action_cards.discard.contains(card), "That card is not in the discard pile.")?;
                }
                purge_relic(state, id, "codex")
            }),
            resolve: run(|state, id, targets, _| {
                let cards = targets.cards.clone().unwrap_or_default();
                state.decks.action_cards.discard.retain(|card| !cards.contains(card));
                player_of_mut(state, id)?.action_cards.extend(cards.iter().cloned());
                log(
                    state,
                    format!(
                        "{} took {} from the discard pile.",
                        player_name(state, id),
                        plural(cards.len() as i32, "action card")
                    ),
                    LogExtra::player(id),
                );
                Ok(())
            }),
            bot: bot(|state, _, _| {
                let discard = &state.decks.action_cards.discard;
                let start = discard.len().saturating_sub(3);
                Some(EffectTargets { cards: Some(discard[start..].to_vec()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "emphidia",
        Effect {
            windows: windows(&[WindowId::AfterTacticalAction, WindowId::StatusEnd]),
            targets: targets(&["planet"]),
            usable: usable(|state, id, context| {
                if state.phase == Phase::Status {
                    return tomb_controlled(state, id);
                }
                context.player == Some(id) && ready_relic(state, id, "emphidia")
            }),
            play: run(|state, id, targets, _| {
                if state.phase == Phase::Status {
                    return purge_relic(state, id, "emphidia");
                }
                own_planet(state, id, targets)?;
                exhaust_relic(state, id, "emphidia")
            }),
            resolve: run(|state, id, targets, _| {
                if state.phase == Phase::Status {
                    state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
                    log(
                        state,
                        format!(
                            "{} gained 1 victory point ({} VP).",
                            player_name(state, id),
                            victory_points(state, id)
                        ),
                        LogExtra::player(id),
                    );
                    check_victory(state);
                    return Ok(());
                }
                let name = own_planet(state, id, targets)?.name.clone();
                explore_planet(state, id, &name)
            }),
            bot: bot(|state, id, _| {
                if state.phase == Phase::Status {
                    return Some(EffectTargets::default());
                }
                let planet = controlled_planets(state, id).into_iter().find(|p| !is_home_system(&state.systems[&p.system]))?;
                Some(EffectTargets { planet: Some(planet.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "thalnos",
        Effect {
            windows: windows(&[WindowId::AfterRolls]),
            usable: usable(|state, id, _| {
                let Some(tactical) = state.tactical.as_ref() else { return false };
                let rolls = match (&tactical.ground_combat, &tactical.space_combat) {
                    (Some(ground), _) => ground.rolls.as_ref(),
                    (None, Some(space)) => space.rolls.as_ref(),
                    (None, None) => None,
                };
                rolls.is_some_and(|rolls| {
                    rolls.iter().any(|r| {
                        r.player == id && r.dice.iter().any(|d| d + r.modifier.unwrap_or(0) < r.target)
                    })
                })
            }),
            resolve: run(|state, id, _, _| {
                let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                let key = tactical.system;
                let planet = tactical.ground_combat.as_ref().map(|g| g.planet.clone());
                let slot = match (&mut tactical.ground_combat, &mut tactical.space_combat) {
                    (Some(ground), _) => &mut ground.rolls,
                    (None, Some(space)) => &mut space.rolls,
                    (None, None) => panic!("a combat is in progress"),
                };
                let mut rolls = slot.take().unwrap_or_default();
                let mut rerolls: Vec<CombatRoll> = Vec::new();
                for roll in rolls.iter_mut() {
                    if roll.player != id {
                        continue;
                    }
                    let modifier = roll.modifier.unwrap_or(0);
                    let missed: Vec<i32> = roll.dice.iter().copied().filter(|d| d + modifier < roll.target).collect();
                    if missed.is_empty() {
                        continue;
                    }
                    roll.dice.retain(|d| d + modifier >= roll.target);
                    roll.hits = roll_hits(state, roll);
                    // Rerolled dice get +1, so they become a roll of their own.
                    let mut again = CombatRoll {
                        dice: missed.iter().map(|_| roll_die(state)).collect(),
                        modifier: Some(modifier + 1),
                        ..roll.clone()
                    };
                    again.hits = roll_hits(state, &again);
                    rerolls.push(again);
                }
                rolls.extend(rerolls.iter().cloned());
                let tactical = state.tactical.as_mut().expect("a tactical action is in progress");
                let slot = match (&mut tactical.ground_combat, &mut tactical.space_combat) {
                    (Some(ground), _) => &mut ground.rolls,
                    (None, Some(space)) => &mut space.rolls,
                    (None, None) => unreachable!(),
                };
                *slot = Some(rolls);
                for roll in &rerolls {
                    let modifier = roll.modifier.expect("set above");
                    let failed = roll.dice.iter().filter(|&&d| d + modifier < roll.target).count() as i32;
                    if failed > 0 {
                        destroy_units(state, id, &Where { system: key, planet: planet.as_deref().map(str::to_string) }, roll.unit, failed, None)?;
                    }
                }
                log(
                    state,
                    format!("{} rerolled with The Crown of Thalnos.", player_name(state, id)),
                    LogExtra { player: Some(id), rolls: Some(rerolls), ..Default::default() },
                );
                Ok(())
            }),
            ..Default::default()
        },
    );
    table
}

fn tomb_controlled(state: &GameState, id: PlayerId) -> bool {
    controlled_planets(state, id).iter().any(|p| p.attachments.iter().any(|a| a == "tombofemphidia"))
}

// --- Legendary planets ------------------------------------------------------------

fn at_turn_end(state: &GameState, id: PlayerId, context: &WindowContext) -> bool {
    context.player == Some(id) && state.turn_ending == Some(id)
}

fn legendary() -> EffectTable {
    let mut table = EffectTable::new();
    table.insert(
        "Primor",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["planet"]),
            usable: usable(at_turn_end),
            play: run(|state, id, targets, _| {
                own_planet(state, id, targets)?;
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                let planet = own_planet(state, id, targets)?;
                let (system, name) = (planet.system, planet.name.clone());
                place_units(state, id, UnitType::Infantry, 2, &Where { system, planet: Some(name.to_string()) })?;
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let planet = controlled_planets(state, id).into_iter().find(|p| is_home_system(&state.systems[&p.system]))?;
                Some(EffectTargets { planet: Some(planet.name.clone()), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Hope's End",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["choice", "planet"]),
            usable: usable(at_turn_end),
            play: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("mech") {
                    own_planet(state, id, targets)?;
                }
                Ok(())
            }),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("mech") {
                    let planet = own_planet(state, id, targets)?;
                    let (system, name) = (planet.system, planet.name.clone());
                    place_units(state, id, UnitType::Mech, 1, &Where { system, planet: Some(name.to_string()) })?;
                } else {
                    draw_action_cards(state, id, 1)?;
                }
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let planet = controlled_planets(state, id).into_iter().find(|p| p.name == "Hope's End");
                match planet {
                    Some(planet) if units_available(state, id, UnitType::Mech) > 0 => Some(EffectTargets {
                        choice: Some("mech".to_string()),
                        planet: Some(planet.name.clone()),
                        ..Default::default()
                    }),
                    _ => choice("actionCard"),
                }
            }),
            ..Default::default()
        },
    );
    table.insert(
        "Mallice",
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["choice"]),
            usable: usable(at_turn_end),
            resolve: run(|state, id, targets, _| {
                if targets.choice.as_deref() == Some("convert") {
                    convert_commodities(state, id, None)?;
                } else {
                    gain_trade_goods_from(state, id, 2, "Mallice");
                }
                Ok(())
            }),
            bot: bot(|state, id, _| choice(if state.players[&id].commodities > 2 { "convert" } else { "tradeGoods" })),
            ..Default::default()
        },
    );
    table.insert(
        MIRAGE,
        Effect {
            windows: windows(&[WindowId::TurnEnd]),
            targets: targets(&["system"]),
            usable: usable(|state, id, context| {
                at_turn_end(state, id, context) && units_available(state, id, UnitType::Fighter) > 0
            }),
            play: run(|state, id, targets, _| {
                ensure(has_ships(target_system(state, targets)?.space.get(&id)), "Choose a system with your ships.")
            }),
            resolve: run(|state, id, targets, _| {
                let key = target_system(state, targets)?.key;
                place_units(state, id, UnitType::Fighter, 2, &Where::space(key))?;
                Ok(())
            }),
            bot: bot(|state, id, _| {
                let has_carrier = unit_of(state, id, UnitType::Carrier).is_some();
                let mut systems = systems_with_ships(state, id);
                systems.sort_by(|a, b| {
                    if has_carrier {
                        count_of(b.space.get(&id), UnitType::Carrier).cmp(&count_of(a.space.get(&id), UnitType::Carrier))
                    } else {
                        std::cmp::Ordering::Equal
                    }
                });
                let system = systems.first()?;
                Some(EffectTargets { system: Some(system.key), ..Default::default() })
            }),
            ..Default::default()
        },
    );
    table
}

/// `EXPLORATION_EFFECTS`.
pub fn exploration_effects() -> EffectArea {
    EffectArea { explorations: explorations(), relics: relics(), planets: legendary(), ..Default::default() }
}
