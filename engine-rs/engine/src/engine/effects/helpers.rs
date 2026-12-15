//! Port of app/game/engine/effects/helpers.ts: checks and steps shared by many
//! cards and abilities.
use crate::data::{faction_setup_for, is_ship, is_structure, technologies_by_id, unit_name};
use crate::engine::board::{planet_of, planet_of_mut, system_of, system_of_mut};
use crate::engine::combat::{remove_excess_cargo, remove_excess_ships};
use crate::engine::helpers::{
    add_units, count_of, ensure, fail, has_tech, log, player_name, player_of, player_of_mut, plural, remove_units, roll_die,
    tokens_in_reinforcements, unit_of, unit_types, units_available, LogExtra,
};
use crate::engine::leaders::has_commander;
use crate::engine::units::holds_unit;
use crate::engine::Result;
use crate::state::{CapturedUnit, EffectTargets, GameState, PlanetState, PlayerId, SystemKey, SystemState, UnitType};

/// `where` in `placeUnits` and `destroyUnits`: a system's space area, or a
/// planet in it.
/// The same shape as `TransferOrigin` (`{ system, planet? }`), so it is that type.
pub use crate::state::TransferOrigin as Where;

impl Where {
    /// `{ system }`.
    pub fn space(system: SystemKey) -> Self {
        Where { system, planet: None }
    }

    /// `{ system, planet }`.
    pub fn planet(system: SystemKey, planet: impl Into<String>) -> Self {
        Where { system, planet: Some(planet.into()) }
    }

    /// The planet, when one is named (`where.planet` is truthy).
    pub(crate) fn planet_name(&self) -> Option<&str> {
        self.planet.as_deref().filter(|p| !p.is_empty())
    }
}

/// `targetPlayer`; `other` is `options.other`, true in the usual call.
pub fn target_player(state: &GameState, id: PlayerId, targets: &EffectTargets, other: bool) -> Result<PlayerId> {
    let Some(target) = targets.player else {
        return fail("Choose a player.")
    };
    let player = state.players.get(&target);
    ensure(player.is_some_and(|p| !p.eliminated), "Choose a player in the game.")?;
    if other {
        ensure(target != id, "Choose another player.")?;
    }
    Ok(target)
}

pub fn target_planet<'a>(state: &'a GameState, targets: &EffectTargets) -> Result<&'a PlanetState> {
    let name = targets.planet.as_deref().filter(|p| !p.is_empty());
    ensure(name.is_some(), "Choose a planet.")?;
    planet_of(state, name.unwrap_or_default())
}

pub fn own_planet<'a>(state: &'a GameState, id: PlayerId, targets: &EffectTargets) -> Result<&'a PlanetState> {
    let planet = target_planet(state, targets)?;
    ensure(planet.controller == Some(id), format!("You do not control {}.", planet.name))?;
    Ok(planet)
}

pub fn target_system<'a>(state: &'a GameState, targets: &EffectTargets) -> Result<&'a SystemState> {
    let Some(key) = targets.system else {
        return fail("Choose a system.")
    };
    system_of(state, key)
}

pub fn target_technology(targets: &EffectTargets) -> Result<String> {
    let tech = targets.technology.as_deref().filter(|t| !t.is_empty() && technologies_by_id().contains_key(*t));
    ensure(tech.is_some(), "Choose a technology.")?;
    Ok(tech.unwrap_or_default().to_string())
}

/// The Scepter of Emelpar can stand in for a strategy token.
fn emelpar_ready(state: &GameState, id: PlayerId) -> bool {
    let player = &state.players[&id];
    player.relics.iter().any(|r| r == "emelpar")
        && !player.exhausted_relics.iter().any(|r| r == "emelpar")
        && tokens_in_reinforcements(state, id) > 0
}

/// Whether a player could spend a token from their strategy pool.
pub fn can_spend_strategy_token(state: &GameState, id: PlayerId) -> bool {
    state.players[&id].pools.strategy > 0 || emelpar_ready(state, id)
}

/// Spends a token from the strategy pool, as many abilities ask. The Scepter
/// of Emelpar is used in its place while it is ready.
pub fn spend_strategy_token(state: &mut GameState, id: PlayerId) -> Result<()> {
    player_of(state, id)?;
    if emelpar_ready(state, id) {
        let player = player_of_mut(state, id)?;
        player.exhausted_relics.push("emelpar".to_string());
        let name = player.name.clone();
        log(
            state,
            format!("{name} spent a token from their reinforcements with the Scepter of Emelpar."),
            LogExtra::player(id),
        );
        return Ok(());
    }
    ensure(state.players[&id].pools.strategy > 0, "Your strategy pool is empty.")?;
    player_of_mut(state, id)?.pools.strategy -= 1;
    // Magmus
    if has_commander(state, id, "muaatcommander") {
        let player = player_of_mut(state, id)?;
        player.trade_goods += 1;
        let name = player.name.clone();
        log(state, format!("Magmus: {name} gained 1 trade good."), LogExtra::player(id));
    }
    Ok(())
}

pub fn is_exhausted(state: &GameState, id: PlayerId, tech: &str) -> bool {
    state.players[&id].exhausted_technologies.iter().any(|t| t == tech)
}

pub fn ready_tech(state: &GameState, id: PlayerId, tech: &str) -> bool {
    has_tech(state, id, &[tech]) && !is_exhausted(state, id, tech)
}

pub fn exhaust_tech(state: &mut GameState, id: PlayerId, tech: &str) -> Result<()> {
    ensure(
        ready_tech(state, id, tech),
        format!("{} is exhausted.", technologies_by_id().get(tech).map_or(tech, |t| t.name.as_str())),
    )?;
    state.players.get_mut(&id).expect("player exists").exhausted_technologies.push(tech.to_string());
    Ok(())
}

/// Places units from reinforcements, up to what is left there.
pub fn place_units(state: &mut GameState, id: PlayerId, kind: UnitType, count: i32, place: &Where) -> Result<i32> {
    let placed = count.min(units_available(state, id, kind));
    if placed <= 0 {
        return Ok(0);
    }
    let forces = match place.planet_name() {
        Some(planet) => &mut planet_of_mut(state, planet)?.units,
        None => &mut system_of_mut(state, place.system)?.space,
    };
    add_units(forces, id, kind, placed, 0);
    // Ships placed beyond the fleet pool, or cargo beyond capacity, are removed.
    if place.planet_name().is_none() {
        remove_excess_ships(state, place.system, id)?;
    }
    let location = match place.planet_name() {
        Some(planet) => format!("on {planet}"),
        None => "in space".to_string(),
    };
    log(
        state,
        format!("{} placed {placed} {} {location}.", player_name(state, id), unit_name(kind)),
        LogExtra::player(id),
    );
    Ok(placed)
}

/// Places a player's command token in a system from their reinforcements,
/// if they have one left. Returns whether it was placed.
pub fn place_command_token(state: &mut GameState, id: PlayerId, key: SystemKey) -> Result<bool> {
    let system = system_of(state, key)?;
    if system.command_tokens.contains(&id) {
        return Ok(false);
    }
    if tokens_in_reinforcements(state, id) <= 0 {
        return Ok(false);
    }
    system_of_mut(state, key)?.command_tokens.push(id);
    Ok(true)
}

pub fn gain_trade_goods(state: &mut GameState, id: PlayerId, amount: i32) -> Result<()> {
    if amount <= 0 {
        return Ok(());
    }
    player_of_mut(state, id)?.trade_goods += amount;
    log(
        state,
        format!("{} gained {}.", player_name(state, id), plural(amount, "trade good")),
        LogExtra::player(id),
    );
    Ok(())
}

fn forces_count(state: &GameState, owner: PlayerId, place: &Where, kind: UnitType) -> Result<i32> {
    Ok(match place.planet_name() {
        Some(planet) => count_of(planet_of(state, planet)?.units.get(&owner), kind),
        None => count_of(system_of(state, place.system)?.space.get(&owner), kind),
    })
}

/// Destroys a player's units in one place, with the abilities that trigger
/// when units are destroyed: Infantry II coming back, Destroy Their Greatest
/// Ship, and the Yin flagship. `by` is the player responsible, if any.
/// Returns the number destroyed.
pub fn destroy_units(
    state: &mut GameState,
    owner: PlayerId,
    place: &Where,
    kind: UnitType,
    count: i32,
    by: Option<PlayerId>,
) -> Result<i32> {
    let destroyed = count.min(forces_count(state, owner, place, kind)?);
    if destroyed <= 0 {
        return Ok(0);
    }
    {
        let forces = match place.planet_name() {
            Some(planet) => &mut planet_of_mut(state, planet)?.units,
            None => &mut system_of_mut(state, place.system)?.space,
        };
        remove_units(forces, owner, kind, destroyed, true)?;
    }
    // Outside a space combat there, cargo without a ship to carry it is lost.
    let fighting = state.tactical.as_ref().is_some_and(|t| t.system == place.system && t.space_combat.is_some());
    if place.planet_name().is_none() && is_ship(kind) && !fighting {
        remove_excess_cargo(state, place.system, owner)?;
    }

    let unit = unit_of(state, owner, kind);
    if kind == UnitType::Infantry
        && unit.as_ref().is_some_and(|u| u.ability.as_deref().is_some_and(|a| a.starts_with("After this unit is destroyed")))
    {
        let unit = unit.as_ref().expect("infantry unit");
        let needed = if unit.id == "sol_infantry2" { 5 } else { 6 };
        let rolls: Vec<i32> = (0..destroyed).map(|_| roll_die(state)).collect();
        let saved = rolls.iter().filter(|&&roll| roll >= needed).count() as i32;
        if saved > 0 {
            let player = player_of_mut(state, owner)?;
            player.reviving_infantry = Some(player.reviving_infantry.unwrap_or(0) + saved);
            let name = player.name.clone();
            let rolled: Vec<String> = rolls.iter().map(|r| r.to_string()).collect();
            log(
                state,
                format!("{name}'s {} rolled {}: {} will return.", unit.name, rolled.join(", "), plural(saved, "unit")),
                LogExtra::player(owner),
            );
        }
    }
    if let Some(by) = by {
        if by != owner && (kind == UnitType::Warsun || kind == UnitType::Flagship) {
            achieve(state, by, "dtgs")?;
        }
    }
    capture_destroyed(state, owner, place, kind, destroyed, by)?;
    // Ipswitch, Loose Cannon
    let ipswitch = state
        .tactical
        .as_ref()
        .and_then(|t| t.space_combat.as_ref())
        .and_then(|c| c.flags.as_ref())
        .and_then(|flags| {
            flags
                .iter()
                .filter(|flag| flag.starts_with("ipswitch:"))
                .filter_map(|flag| flag.split(':').nth(1).and_then(|n| n.parse::<PlayerId>().ok()))
                .find(|&mentak| mentak != owner)
        });
    if let Some(ipswitch) = ipswitch {
        if is_ship(kind) && place.planet_name().is_none() {
            place_units(state, ipswitch, kind, destroyed, &Where::space(place.system))?;
        }
    }
    if kind == UnitType::Infantry && unit.as_ref().is_some_and(|u| u.id.starts_with("mahact_infantry")) {
        // Crimson Legionnaire: a commodity, or one converted, per unit lost.
        let player = player_of_mut(state, owner)?;
        for _ in 0..destroyed {
            if player.commodities > 0 {
                player.commodities -= 1;
                player.trade_goods += 1;
            } else if player.commodities < player.commodity_limit {
                player.commodities += 1;
            }
        }
        if unit.as_ref().is_some_and(|u| u.id == "mahact_infantry2") {
            player.reviving_legionnaires = Some(player.reviving_legionnaires.unwrap_or(0) + destroyed);
        }
    }
    // Self-Assembly Routines
    if kind == UnitType::Mech && has_tech(state, owner, &["sar"]) {
        player_of_mut(state, owner)?.trade_goods += destroyed;
        log(
            state,
            format!(
                "Self-Assembly Routines: {} gained {}.",
                player_name(state, owner),
                plural(destroyed, "trade good")
            ),
            LogExtra::player(owner),
        );
    }
    if kind == UnitType::Flagship
        && unit.as_ref().is_some_and(|u| u.id == "yin_flagship")
        && place.planet_name().is_none()
    {
        // Van Hauge takes every ship in the system with it.
        let others: Vec<PlayerId> = system_of(state, place.system)?.space.keys().copied().collect();
        for other in others {
            let types: Vec<UnitType> =
                unit_types(system_of(state, place.system)?.space.get(&other)).into_iter().filter(|&t| is_ship(t)).collect();
            for ship_type in types {
                let count = count_of(system_of(state, place.system)?.space.get(&other), ship_type);
                destroy_units(state, other, place, ship_type, count, Some(owner))?;
            }
        }
        log(state, "Van Hauge destroyed every ship in the system.", LogExtra::player(owner));
    }
    Ok(destroyed)
}

/// Vuil'raith captures: Devour takes what they destroy in combat, The Terror
/// Between takes everything destroyed in its system, and Reanimator keeps
/// their own infantry.
fn capture_destroyed(
    state: &mut GameState,
    owner: PlayerId,
    place: &Where,
    kind: UnitType,
    count: i32,
    by: Option<PlayerId>,
) -> Result<()> {
    if is_structure(kind) {
        return Ok(());
    }
    let in_combat = state.tactical.as_ref().is_some_and(|t| t.space_combat.is_some() || t.ground_combat.is_some());
    let system = system_of(state, place.system)?;
    let captor = state.seating.iter().copied().find(|&id| {
        if state.players[&id].faction != crate::state::FactionId::Vulraith {
            return false;
        }
        if id != owner && Some(id) == by && in_combat && owns_ability_id(state, id, "devour") {
            return true;
        }
        if holds_unit(state, id, system.space.get(&id), UnitType::Flagship, &["cabal_flagship"])
            && !(id == owner && kind == UnitType::Flagship)
        {
            return true;
        }
        id == owner
            && kind == UnitType::Infantry
            && place.planet.is_some()
            && holds_unit(
                state,
                id,
                place.planet.as_ref().and_then(|p| state.planets.get(p)).and_then(|p| p.units.get(&id)),
                UnitType::Mech,
                &["cabal_mech"],
            )
    });
    let Some(captor) = captor else { return Ok(()) };
    let player = player_of_mut(state, captor)?;
    let captured = player.captured.get_or_insert_with(Vec::new);
    match captured.iter_mut().find(|c| c.owner == owner && c.unit == kind) {
        Some(existing) => existing.count += count,
        None => captured.push(CapturedUnit { owner, unit: kind, count }),
    }
    let name = player.name.clone();
    log(state, format!("{name} captured {count} {}.", unit_name(kind)), LogExtra::player(captor));
    Ok(())
}

fn owns_ability_id(state: &GameState, id: PlayerId, ability: &str) -> bool {
    let player = &state.players[&id];
    faction_setup_for(player.faction, player.faction_variant).is_some_and(|s| s.abilities.iter().any(|a| a == ability))
}

/// Records an event that an action-phase secret objective asks for.
pub fn achieve(state: &mut GameState, id: PlayerId, objective: &str) -> Result<()> {
    let player = player_of_mut(state, id)?;
    let achievements = player.achievements.get_or_insert_with(Vec::new);
    if !achievements.iter().any(|a| a == objective) {
        achievements.push(objective.to_string());
    }
    Ok(())
}

/// Marks a limited ability as used ("once per combat" and the like).
pub fn mark_used(state: &mut GameState, id: PlayerId, key: &str) -> Result<()> {
    let player = player_of_mut(state, id)?;
    player.used.get_or_insert_with(Vec::new).push(key.to_string());
    Ok(())
}

pub fn was_used(state: &GameState, id: PlayerId, key: &str) -> bool {
    state.players[&id].used.as_ref().is_some_and(|u| u.iter().any(|k| k == key))
}

/// Flags set on the tactical action ("flank:3").
pub fn tactical_flag(state: &GameState, flag: &str, id: PlayerId) -> bool {
    let wanted = format!("{flag}:{id}");
    state.tactical.as_ref().and_then(|t| t.flags.as_ref()).is_some_and(|f| f.contains(&wanted))
}

pub fn set_tactical_flag(state: &mut GameState, flag: &str, id: PlayerId) -> Result<()> {
    let Some(tactical) = state.tactical.as_mut() else {
        return fail("No tactical action is in progress.")
    };
    tactical.flags.get_or_insert_with(Vec::new).push(format!("{flag}:{id}"));
    Ok(())
}
