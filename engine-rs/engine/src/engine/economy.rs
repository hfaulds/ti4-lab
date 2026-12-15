//! Port of app/game/engine/economy.ts: paying costs, commodities and production.
use indexmap::{IndexMap, IndexSet};

use crate::actions::ProductionOrder;
use crate::data::{is_ground_force, is_ship, is_structure, technologies_by_id, unit_name, Anomaly, INFINITY};
use crate::engine::board::{
    adjacent_systems, fleet_problem, has_anomaly, is_demilitarized, neighbors_of, other_ship_owners,
    planet_influence, planet_of, planet_resources, system_of, wormholes_of,
};
use crate::engine::events::after_producing;
use crate::engine::helpers::{
    add_units, any_unit, count_of, ensure, fail, has_ships, has_tech, log, player_of, require_unit,
    tokens_in_reinforcements, total_units, unit_of, unit_types, units_available, LogExtra,
};
use crate::engine::leaders::{has_commander, unlock_commander};
use crate::engine::reactions::open_window;
use crate::engine::Result;
use crate::state::{FactionId, GameState, Payment, PlayerId, SystemKey, UnitType, WindowContext, WindowId};

/// A player's breakthrough, once gained.
fn breakthrough_of(state: &GameState, id: PlayerId) -> Option<&str> {
    let own = state.players.get(&id)?.breakthrough.as_ref()?;
    own.unlocked.then_some(own.id.as_str())
}

/// "either" spends each planet for the better of its resources and influence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Currency {
    Resources,
    Influence,
    Either,
}

impl Currency {
    pub fn as_str(self) -> &'static str {
        match self {
            Currency::Resources => "resources",
            Currency::Influence => "influence",
            Currency::Either => "either",
        }
    }
}

fn value_of(state: &GameState, planet: &str, currency: Currency) -> i32 {
    match currency {
        Currency::Resources => planet_resources(state, planet),
        Currency::Influence => planet_influence(state, planet),
        Currency::Either => planet_resources(state, planet).max(planet_influence(state, planet)),
    }
}

/// Worth of a trade good when spent: 2 with Mirror Computing.
pub fn trade_good_value(state: &GameState, id: Option<PlayerId>) -> i32 {
    if id.is_some_and(|id| has_tech(state, id, &["mc"])) {
        2
    } else {
        1
    }
}

/// `paymentValue`; `allow_trade_goods` is true in the usual call.
pub fn payment_value(
    state: &GameState,
    payment: Option<&Payment>,
    currency: Currency,
    allow_trade_goods: bool,
    payer: Option<PlayerId>,
) -> i32 {
    let Some(payment) = payment else { return 0 };
    let planets: i32 = payment.planets.iter().map(|name| value_of(state, name, currency)).sum();
    planets + if allow_trade_goods { payment.trade_goods * trade_good_value(state, payer) } else { 0 }
}

/// Exhausts the planets and spends the trade goods in a payment.
/// `allow_trade_goods` is `options.allowTradeGoods` (true when `None`).
pub fn pay(
    state: &mut GameState,
    id: PlayerId,
    payment: Option<&Payment>,
    requested: Currency,
    cost: i32,
    allow_trade_goods: Option<bool>,
) -> Result<i32> {
    // Archon's Gift: influence and resources are interchangeable.
    let currency = if breakthrough_of(state, id) == Some("xxchabt") { Currency::Either } else { requested };
    let allow_trade_goods = allow_trade_goods.unwrap_or(true);
    let player_trade_goods = player_of(state, id)?.trade_goods;
    let empty = Payment { planets: vec![], trade_goods: 0 };
    let spend = payment.unwrap_or(&empty);
    let distinct: IndexSet<&String> = spend.planets.iter().collect();
    ensure(distinct.len() == spend.planets.len(), "A planet can only be exhausted once.")?;
    for name in &spend.planets {
        let Some(planet) = state.planets.get(name) else { return fail(format!("Unknown planet {name}.")) };
        ensure(planet.controller == Some(id), format!("You do not control {name}."))?;
        ensure(!planet.exhausted, format!("{name} is already exhausted."))?;
    }
    ensure(spend.trade_goods >= 0, "Trade goods cannot be negative.")?;
    ensure(allow_trade_goods || spend.trade_goods == 0, "Trade goods cannot be spent on this.")?;
    ensure(spend.trade_goods <= player_trade_goods, "You do not have that many trade goods.")?;
    let value = payment_value(state, Some(spend), currency, allow_trade_goods, Some(id));
    ensure(
        value >= cost,
        format!(
            "That pays {value} {}, but {cost} {} needed.",
            currency.as_str(),
            if cost == 1 { "is" } else { "are" }
        ),
    )?;
    for name in &spend.planets {
        state.planets.get_mut(name).expect("planet exists").exhausted = true;
    }
    state.players.get_mut(&id).expect("player exists").trade_goods -= spend.trade_goods;
    Ok(value)
}

pub fn replenish_commodities(state: &mut GameState, id: PlayerId) -> Result<()> {
    player_of(state, id)?;
    let player = state.players.get_mut(&id).expect("player exists");
    player.commodities = player.commodity_limit;
    let name = player.name.clone();
    log(state, format!("{name} replenished commodities."), LogExtra::player(id));
    if state.laws.iter().any(|law| law.id == "minister_commerce" && law.owner == Some(id)) {
        let neighbors = neighbors_of(state, id).len() as i32;
        state.players.get_mut(&id).expect("player exists").trade_goods += neighbors;
        log(state, format!("Minister of Commerce: {name} gained {neighbors} trade goods."), LogExtra::player(id));
    }
    open_window(
        state,
        WindowId::AfterReplenish,
        WindowContext { player: Some(id), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

// --- Production -------------------------------------------------------------

/// `productionCapacity`'s options.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CapacityOptions {
    pub docks_only: bool,
    pub exclude_docks: bool,
}

/// Combined PRODUCTION value of a player's units in a system.
pub fn production_capacity(state: &GameState, key: SystemKey, id: PlayerId, options: CapacityOptions) -> Result<i32> {
    let system = system_of(state, key)?;
    let mut capacity = 0;
    // Hegemonic Trade Policy swaps a planet's values for this production.
    let resources_of = |name: &str| {
        let flag = format!("htp@{name}:{id}");
        if state.tactical.as_ref().and_then(|t| t.flags.as_ref()).is_some_and(|f| f.contains(&flag)) {
            planet_influence(state, name)
        } else {
            planet_resources(state, name)
        }
    };
    let value_of_unit = |kind: UnitType, resources: i32| {
        let Some(unit) = unit_of(state, id, kind) else { return 0 };
        if let Some(plus) = unit.production_plus_resources {
            return plus + resources;
        }
        unit.production.unwrap_or(0)
    };
    for name in &system.planets {
        let planet = &state.planets[name];
        if planet.attachments.iter().any(|a| a == "holy_planet_of_ixth") {
            continue;
        }
        for kind in unit_types(planet.units.get(&id)) {
            if options.docks_only && kind != UnitType::Spacedock {
                continue;
            }
            if options.exclude_docks && kind == UnitType::Spacedock {
                continue;
            }
            capacity += value_of_unit(kind, resources_of(name)) * count_of(planet.units.get(&id), kind);
        }
    }
    for kind in unit_types(system.space.get(&id)) {
        if options.docks_only && kind != UnitType::Spacedock {
            continue;
        }
        if options.exclude_docks && kind == UnitType::Spacedock {
            continue;
        }
        capacity += value_of_unit(kind, 0) * count_of(system.space.get(&id), kind);
    }
    // Magmus Reactor: a supernova with the player's units produces 5.
    if !options.docks_only
        && has_tech(state, id, &["mr"])
        && has_anomaly(system, Anomaly::Supernova)
        && total_units(system.space.get(&id), any_unit) > 0
    {
        capacity += 5;
    }
    // Particle Synthesis: each wormhole where the Creuss have ships produces 1.
    if !options.docks_only && breakthrough_of(state, id) == Some("ghostbt") && has_ships(system.space.get(&id)) {
        capacity += wormholes_of(system).len() as i32;
    }
    // Aerie Hololattice: each planet with the Argent's structures produces 1.
    if !options.docks_only && has_tech(state, id, &["ah"]) {
        capacity += system
            .planets
            .iter()
            .filter(|name| total_units(state.planets[*name].units.get(&id), is_structure) > 0)
            .count() as i32;
    }
    Ok(capacity)
}

/// Cost reductions chosen during the production step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProductionOptions {
    pub discount: i32,
    pub free: bool,
}

/// Cost reductions chosen during the production step: Berekar Berekon,
/// Harrugh Gefhara and AI Development Algorithm.
pub fn production_options(state: &GameState, id: PlayerId) -> ProductionOptions {
    let empty = Vec::new();
    let flags = state.tactical.as_ref().and_then(|t| t.flags.as_ref()).unwrap_or(&empty);
    let upgrades = state.players[&id]
        .technologies
        .iter()
        .filter(|tech| technologies_by_id().get(*tech).is_some_and(|t| t.unit_upgrade))
        .count() as i32;
    let berekar = format!("berekar:{id}");
    let aida = format!("aida:{id}");
    ProductionOptions {
        discount: 2 * flags.iter().filter(|f| **f == berekar).count() as i32
            + if flags.contains(&aida) { upgrades } else { 0 },
        free: flags.contains(&format!("gefhara:{id}")),
    }
}

pub fn production_cost(state: &GameState, id: PlayerId, orders: &[ProductionOrder]) -> Result<i32> {
    // Units that come two for one cost are priced by the type's total, so a
    // pair split across planets (two orders) still costs a single unit price.
    let mut counts: IndexMap<UnitType, i32> = IndexMap::new();
    for order in orders {
        *counts.entry(order.unit).or_insert(0) += order.count;
    }
    let mut cost = 0;
    for (kind, count) in counts {
        let unit = require_unit(state, id, kind)?;
        let Some(unit_cost) = unit.cost else { return fail(format!("{} cannot be produced.", unit_name(kind))) };
        // Regulated Conscription: fighters and infantry come one at a time.
        let per_cost = if state.laws.iter().any(|law| law.id == "conscription" && law.outcome.as_deref() != Some("Against"))
        {
            1
        } else {
            unit.produced_per_cost
        };
        cost += (count as f64 / per_cost as f64).ceil() as i32 * unit_cost;
    }
    // Sarween Tools
    if cost > 0 && has_tech(state, id, &["st"]) {
        cost -= 1;
    }
    Ok(0.max(cost))
}

/// `produce`'s options.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProduceOptions {
    pub docks_only: bool,
    pub limit: Option<i32>,
    /// Freelancers: influence may be spent as if it were resources.
    pub currency: Option<Currency>,
    /// Cost already reduced, such as by Berekar Berekon.
    pub discount: Option<i32>,
    /// The units cost nothing (Harrugh Gefhara).
    pub free: bool,
}

fn sum_where(orders: &[ProductionOrder], test: impl Fn(&ProductionOrder) -> bool) -> i32 {
    orders.iter().filter(|o| test(o)).map(|o| o.count).sum()
}

/// Produces units in a system using the PRODUCTION of the player's units
/// there, charging the player for them.
pub fn produce(
    state: &mut GameState,
    id: PlayerId,
    key: SystemKey,
    orders: &[ProductionOrder],
    payment: &Payment,
    options: ProduceOptions,
) -> Result<()> {
    system_of(state, key)?;
    player_of(state, id)?;
    let units: Vec<ProductionOrder> = orders.iter().filter(|o| o.count > 0).cloned().collect();
    ensure(!units.is_empty(), "Choose at least one unit to produce.")?;

    let total: i32 = units.iter().map(|o| o.count).sum();
    // Bellum Gloriosum: cargo for the produced ships does not count.
    let carried = if breakthrough_of(state, id) == Some("solbt") {
        let room: i32 = units
            .iter()
            .filter(|o| is_ship(o.unit))
            .map(|o| unit_of(state, id, o.unit).and_then(|u| u.capacity).unwrap_or(0) * o.count)
            .sum();
        room.min(sum_where(&units, |o| o.unit == UnitType::Fighter || is_ground_force(o.unit)))
    } else {
        0
    };
    // That Which Molds Flesh: 2 fighters or infantry do not count.
    let molded = carried
        + if has_commander(state, id, "cabalcommander") {
            2.min(sum_where(&units, |o| o.unit == UnitType::Fighter || o.unit == UnitType::Infantry))
        } else {
            0
        };
    let capacity = match options.limit {
        Some(limit) => limit,
        None => production_capacity(state, key, id, CapacityOptions { docks_only: options.docks_only, exclude_docks: false })?,
    };
    ensure(
        total - molded <= capacity,
        format!("Your units there can produce {capacity} units, not {}.", total - molded),
    )?;

    let blockaded = !other_ship_owners(&state.systems[&key], id).is_empty();
    // Arborec space docks cannot produce infantry (LRR 68.1d), so their
    // infantry must fit within the PRODUCTION of their other units.
    let infantry_limit = if state.players[&id].faction == FactionId::Arborec {
        production_capacity(state, key, id, CapacityOptions { docks_only: false, exclude_docks: true })?
    } else {
        INFINITY
    };
    let infantry = sum_where(&units, |o| o.unit == UnitType::Infantry);
    ensure(infantry <= infantry_limit, "Arborec space docks cannot produce infantry.")?;

    let mut needed: IndexMap<UnitType, i32> = IndexMap::new();
    for order in &units {
        // Counts are whole numbers by type here (`Number.isInteger` in the TypeScript).
        ensure(!is_structure(order.unit), "Structures are built with Construction, not produced.")?;
        *needed.entry(order.unit).or_insert(0) += order.count;
        if is_ship(order.unit) {
            ensure(order.planet.is_none(), "Ships are produced in the space area.")?;
            ensure(!blockaded, "Ships cannot be produced while another player's ships blockade the system.")?;
        }
        if is_ground_force(order.unit) {
            if let Some(planet_name) = &order.planet {
                let planet = planet_of(state, planet_name)?;
                ensure(!is_demilitarized(planet), format!("{planet_name} is a demilitarized zone."))?;
                let trilossa = state
                    .tactical
                    .as_ref()
                    .and_then(|t| t.flags.as_ref())
                    .is_some_and(|f| f.contains(&format!("trilossa:{id}")));
                ensure(
                    planet.system == key || (trilossa && adjacent_systems(state, key, None).contains(&planet.system)),
                    format!("{planet_name} is not in that system."),
                )?;
                ensure(planet.controller == Some(id), format!("You do not control {planet_name}."))?;
            }
        }
    }
    for (&kind, &count) in &needed {
        let available = units_available(state, id, kind);
        ensure(
            count <= available,
            format!("You only have {available} {} left in your reinforcements.", unit_name(kind)),
        )?;
    }

    // Particle Synthesis: 1 cheaper for each wormhole in the system.
    let wormhole_discount =
        if breakthrough_of(state, id) == Some("ghostbt") { wormholes_of(&state.systems[&key]).len() as i32 } else { 0 };
    let cost = if options.free {
        0
    } else {
        let base = production_cost(state, id, &units)? - options.discount.unwrap_or(0) - wormhole_discount;
        0.max(base - free_units_discount(state, id, &units))
    };
    pay(state, id, Some(payment), options.currency.unwrap_or(Currency::Resources), cost, None)?;
    // Auto-Factories: 3 or more non-fighter ships bring a fleet token.
    let capital_ships = sum_where(&units, |o| is_ship(o.unit) && o.unit != UnitType::Fighter);
    if capital_ships >= 3 && breakthrough_of(state, id) == Some("hacanbt") && tokens_in_reinforcements(state, id) > 0 {
        let player = state.players.get_mut(&id).expect("player exists");
        player.pools.fleet += 1;
        let name = player.name.clone();
        log(state, format!("Auto-Factories: {name} gained a fleet token."), LogExtra::player(id));
    }

    for order in &units {
        match &order.planet {
            Some(planet) => add_units(
                &mut state.planets.get_mut(planet).expect("planet exists").units,
                id,
                order.unit,
                order.count,
                0,
            ),
            None => add_units(&mut state.systems.get_mut(&key).expect("system exists").space, id, order.unit, order.count, 0),
        }
    }
    if let Some(problem) = fleet_problem(state, key, id)? {
        return fail(problem);
    }

    let name = state.players[&id].name.clone();
    let list: Vec<String> = units.iter().map(|o| format!("{} {}", o.count, unit_name(o.unit))).collect();
    log(state, format!("{name} produced {} for {cost} resources.", list.join(", ")), LogExtra::player(id));
    // Prophecy of Ixth is kept only by producing 2 or more fighters.
    let prophecy = state.laws.iter().position(|law| law.id == "prophecy" && law.owner == Some(id));
    let fighters = sum_where(&units, |o| o.unit == UnitType::Fighter);
    if let (Some(index), true) = (prophecy, fighters < 2) {
        let law = state.laws.remove(index);
        state.decks.agendas.discard.push(law.id);
        log(state, format!("{name} discarded Prophecy of Ixth."), LogExtra::player(id));
    }
    // Magmus unlocks when the Muaat produce a war sun.
    if units.iter().any(|o| o.unit == UnitType::Warsun) && state.players[&id].faction == FactionId::Muaat {
        unlock_commander(state, id);
    }
    // Tungstantus
    if has_commander(state, id, "titanscommander") {
        state.players.get_mut(&id).expect("player exists").trade_goods += 1;
        log(state, format!("Tungstantus: {name} gained 1 trade good."), LogExtra::player(id));
    }
    after_producing(state, id, key, &units);
    Ok(())
}

/// Units that cost nothing: the flagship with Navarch Feng, and units the
/// Vuil'raith pay for by returning a captured unit of the type (Amalgamation).
fn free_units_discount(state: &mut GameState, id: PlayerId, orders: &[ProductionOrder]) -> i32 {
    let mut discount = 0;
    let produced = |kind: UnitType| sum_where(orders, |o| o.unit == kind);
    if produced(UnitType::Flagship) > 0 && has_commander(state, id, "nomadcommander") {
        discount += unit_of(state, id, UnitType::Flagship).and_then(|u| u.cost).unwrap_or(0);
    }
    let player = &state.players[&id];
    if player.faction == FactionId::Vulraith && player.captured.as_ref().is_some_and(|c| !c.is_empty()) {
        let kinds: IndexSet<UnitType> = orders.iter().map(|o| o.unit).collect();
        for kind in kinds {
            let Some(unit) = unit_of(state, id, kind) else { continue };
            let Some(cost) = unit.cost.filter(|&c| c != 0) else { continue };
            let returned = return_captured(state, id, kind, produced(kind));
            // Units bought two at a time are worth half their cost each.
            discount += ((returned * cost) as f64 / unit.produced_per_cost as f64).floor() as i32;
        }
    }
    discount
}

/// Gives up to `count` captured units of a type back to their owners.
pub fn return_captured(state: &mut GameState, id: PlayerId, kind: UnitType, count: i32) -> i32 {
    let player = state.players.get_mut(&id).expect("player exists");
    let mut returned = 0;
    let mut captured = player.captured.take().unwrap_or_default();
    for capture in captured.iter_mut() {
        if capture.unit != kind || returned >= count {
            continue;
        }
        let taken = capture.count.min(count - returned);
        capture.count -= taken;
        returned += taken;
    }
    captured.retain(|c| c.count > 0);
    player.captured = Some(captured);
    let name = player.name.clone();
    if returned > 0 {
        log(state, format!("{name} returned {returned} captured {}.", unit_name(kind)), LogExtra::player(id));
    }
    returned
}
