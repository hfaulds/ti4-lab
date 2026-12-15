//! Port of app/game/engine/relics.ts. Relics and relic fragments (Prophecy of
//! Kings): gaining and losing relics, with the victory points and limits some
//! of them bring.
use std::collections::HashSet;

use crate::data::{explorations_by_id, relics_by_id, ExplorationDeck};
use crate::engine::control::{check_victory, victory_points};
use crate::engine::helpers::{
    add_units, draw, draw_secret_objective, ensure, log, player_name, player_of, plural, tokens_in_reinforcements,
    units_available, LogExtra,
};
use crate::engine::thunders_edge::gain_breakthrough;
use crate::engine::units::unit_is;
use crate::engine::Result;
use crate::state::{CommandPools, GameState, PlayerId, UnitType};

pub fn relic_name(id: &str) -> String {
    relics_by_id().get(id).map_or_else(|| id.to_string(), |r| r.name.clone())
}

pub fn owns_relic(state: &GameState, id: PlayerId, relic: &str) -> bool {
    state.players.get(&id).is_some_and(|p| p.relics.iter().any(|r| r == relic))
}

pub fn ready_relic(state: &GameState, id: PlayerId, relic: &str) -> bool {
    owns_relic(state, id, relic) && !state.players[&id].exhausted_relics.iter().any(|r| r == relic)
}

pub fn exhaust_relic(state: &mut GameState, id: PlayerId, relic: &str) -> Result<()> {
    ensure(ready_relic(state, id, relic), format!("{} is exhausted.", relic_name(relic)))?;
    state.players.get_mut(&id).expect("relic owner").exhausted_relics.push(relic.to_string());
    Ok(())
}

/// Gives a player a relic, drawing the top of the relic deck when none is
/// named. Returns the relic gained, if any.
pub fn gain_relic(state: &mut GameState, id: PlayerId, relic: Option<&str>) -> Result<Option<String>> {
    player_of(state, id)?;
    let card = match relic {
        Some(r) => Some(r.to_string()),
        None => draw(&mut state.rng, &mut state.decks.relics),
    };
    let Some(card) = card else {
        log(state, "The relic deck is empty.", LogExtra::default());
        return Ok(None);
    };
    state.decks.relics.draw.retain(|r| *r != card);
    let player = state.players.get_mut(&id).expect("player exists");
    player.relics.push(card.clone());
    let name = player.name.clone();
    log(state, format!("{name} gained {}.", relic_name(&card)), LogExtra::player(id));
    if card == "shard" {
        state.players.get_mut(&id).expect("player exists").bonus_victory_points += 1;
        log(
            state,
            format!("{name} gained 1 victory point ({} VP).", victory_points(state, id)),
            LogExtra::player(id),
        );
        check_victory(state);
    }
    if card == "obsidian" {
        draw_secret_objective(state, id)?;
    }
    if card == "dynamiscore" {
        state.players.get_mut(&id).expect("player exists").commodity_limit += 2;
    }
    if card == "quantumcore" {
        gain_breakthrough(state, id);
    }
    for other in state.seating.clone() {
        if other == id || !unit_is(state, other, UnitType::Mech, &["naalu_mech_te"]) {
            continue;
        }
        let home = state.systems[&state.players[&other].home]
            .planets
            .iter()
            .find(|p| state.planets[*p].controller == Some(other))
            .cloned();
        if let Some(home) = home {
            if units_available(state, other, UnitType::Mech) > 0 {
                add_units(&mut state.planets.get_mut(&home).expect("home planet").units, other, UnitType::Mech, 1, 0);
                log(state, format!("{} deployed an Iconoclast.", player_name(state, other)), LogExtra::player(other));
            }
        }
    }
    Ok(Some(card))
}

/// Removes a relic from a player, purged or passed on.
pub fn lose_relic(state: &mut GameState, id: PlayerId, relic: &str) -> Result<()> {
    player_of(state, id)?;
    let player = state.players.get_mut(&id).expect("player exists");
    let Some(index) = player.relics.iter().position(|r| r == relic) else { return Ok(()) };
    player.relics.remove(index);
    player.exhausted_relics.retain(|r| r != relic);
    if relic == "shard" {
        player.bonus_victory_points -= 1;
    }
    if relic == "dynamiscore" {
        player.commodity_limit -= 2;
        player.commodities = player.commodities.min(player.commodity_limit);
    }
    Ok(())
}

pub fn purge_relic(state: &mut GameState, id: PlayerId, relic: &str) -> Result<()> {
    lose_relic(state, id, relic)?;
    log(state, format!("{} purged {}.", player_name(state, id), relic_name(relic)), LogExtra::player(id));
    Ok(())
}

/// Moves a relic from one player to another (Shard of the Throne).
pub fn transfer_relic(state: &mut GameState, from: PlayerId, to: PlayerId, relic: &str) -> Result<()> {
    if !owns_relic(state, from, relic) {
        return Ok(());
    }
    lose_relic(state, from, relic)?;
    gain_relic(state, to, Some(relic))?;
    Ok(())
}

// --- Relic fragments -------------------------------------------------------------

/// The type of a relic fragment; "frontier" fragments count as any type.
pub fn fragment_type(fragment: &str) -> ExplorationDeck {
    explorations_by_id().get(fragment).map_or(ExplorationDeck::Frontier, |e| e.deck)
}

/// Checks a set of fragments a player wants to purge: all theirs, and all of
/// one type (unknown fragments fill in for any type). `same_type` is true in
/// the usual call (the TypeScript default options).
pub fn check_fragments(
    state: &GameState,
    id: PlayerId,
    fragments: Option<&[String]>,
    count: i32,
    same_type: bool,
) -> Result<Vec<String>> {
    let chosen: Vec<String> = fragments.map(|f| f.to_vec()).unwrap_or_default();
    ensure(chosen.len() as i32 == count, format!("Choose {}.", plural(count, "relic fragment")))?;
    let distinct: HashSet<&String> = chosen.iter().collect();
    ensure(distinct.len() == chosen.len(), "Choose different relic fragments.")?;
    let held = &state.players[&id].relic_fragments;
    for fragment in &chosen {
        ensure(held.contains(fragment), "You do not hold that relic fragment.")?;
    }
    if same_type {
        let types: HashSet<ExplorationDeck> =
            chosen.iter().map(|f| fragment_type(f)).filter(|&t| t != ExplorationDeck::Frontier).collect();
        ensure(types.len() <= 1, "Choose relic fragments of the same type.")?;
    }
    Ok(chosen)
}

pub fn purge_fragments(state: &mut GameState, id: PlayerId, fragments: &[String]) -> Result<()> {
    player_of(state, id)?;
    let player = state.players.get_mut(&id).expect("player exists");
    player.relic_fragments.retain(|f| !fragments.contains(f));
    let name = player.name.clone();
    log(
        state,
        format!("{name} purged {}.", plural(fragments.len() as i32, "relic fragment")),
        LogExtra::player(id),
    );
    Ok(())
}

/// Picks fragments a player could purge together: `count` of one type, using
/// unknown fragments to make up the numbers. Returns `None` if there are none.
pub fn fragment_set(state: &GameState, id: PlayerId, count: i32) -> Option<Vec<String>> {
    let held = &state.players[&id].relic_fragments;
    let count = count.max(0) as usize;
    let unknown: Vec<String> =
        held.iter().filter(|f| fragment_type(f) == ExplorationDeck::Frontier).cloned().collect();
    for kind in [ExplorationDeck::Cultural, ExplorationDeck::Hazardous, ExplorationDeck::Industrial] {
        let of_type: Vec<String> = held.iter().filter(|f| fragment_type(f) == kind).cloned().collect();
        if of_type.len() + unknown.len() >= count {
            return Some(of_type.into_iter().chain(unknown).take(count).collect());
        }
    }
    if unknown.len() >= count {
        Some(unknown.into_iter().take(count).collect())
    } else {
        None
    }
}

// --- Command tokens and commodities ------------------------------------------------

/// A command pool: `keyof CommandPools`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pool {
    Tactic,
    Fleet,
    Strategy,
}

impl Pool {
    pub fn as_str(self) -> &'static str {
        match self {
            Pool::Tactic => "tactic",
            Pool::Fleet => "fleet",
            Pool::Strategy => "strategy",
        }
    }

    /// The pool's count in a player's pools.
    pub fn of(self, pools: &mut CommandPools) -> &mut i32 {
        match self {
            Pool::Tactic => &mut pools.tactic,
            Pool::Fleet => &mut pools.fleet,
            Pool::Strategy => &mut pools.strategy,
        }
    }
}

/// Gains command tokens from reinforcements into a pool (`Pool::Tactic` in
/// the usual call).
pub fn gain_command_tokens(state: &mut GameState, id: PlayerId, count: i32, pool: Pool) -> i32 {
    let gained = 0.max(count.min(tokens_in_reinforcements(state, id)));
    if gained <= 0 {
        return 0;
    }
    *pool.of(&mut state.players.get_mut(&id).expect("player exists").pools) += gained;
    log(
        state,
        format!("{} gained {}.", player_name(state, id), plural(gained, "command token")),
        LogExtra::player(id),
    );
    gained
}

pub const POOLS: [Pool; 3] = [Pool::Tactic, Pool::Fleet, Pool::Strategy];

/// The pool named in a choice, or the tactic pool.
pub fn pool_choice(choice: Option<&str>) -> Pool {
    POOLS.iter().copied().find(|p| Some(p.as_str()) == choice).unwrap_or(Pool::Tactic)
}

pub fn gain_commodities(state: &mut GameState, id: PlayerId, count: i32) -> Result<i32> {
    player_of(state, id)?;
    let player = state.players.get_mut(&id).expect("player exists");
    let gained = 0.max(count.min(player.commodity_limit - player.commodities));
    player.commodities += gained;
    let name = player.name.clone();
    if gained > 0 {
        log(state, format!("{name} gained {}.", plural(gained, "commodity")), LogExtra::player(id));
    }
    Ok(gained)
}

/// Converts commodities to trade goods; all of them when no count is given.
pub fn convert_commodities(state: &mut GameState, id: PlayerId, count: Option<i32>) -> Result<i32> {
    player_of(state, id)?;
    let player = state.players.get_mut(&id).expect("player exists");
    let converted = count.unwrap_or(player.commodities).min(player.commodities);
    if converted <= 0 {
        return Ok(0);
    }
    player.commodities -= converted;
    player.trade_goods += converted;
    let name = player.name.clone();
    log(
        state,
        format!("{name} converted {} to trade goods.", plural(converted, "commodity")),
        LogExtra::player(id),
    );
    Ok(converted)
}
