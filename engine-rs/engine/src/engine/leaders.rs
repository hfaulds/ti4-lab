//! Port of app/game/engine/leaders.ts. Leaders (Prophecy of Kings): who may
//! use which agent, commander and hero, spending them, and unlocking
//! commanders when their conditions are met.
use indexmap::IndexSet;

use crate::data::{leaders_by_id, Anomaly};
use crate::engine::board::{
    adjacent_systems, anomalies_of, controlled_planets, is_home_system, neighbors_of, non_fighter_ships,
    planet_influence, planet_resources, systems_with_units, wormholes_of, MECATOL_REX,
};
use crate::engine::helpers::{
    count_of, ensure, has_ground_forces, log, player_name, total_units, unit_of, units_on_board, LogExtra,
};
use crate::engine::reactions::open_window;
use crate::engine::Result;
use crate::state::{
    Expansion, FactionId, GameState, LeaderState, LeaderStatus, LeaderType, PlayerId, UnitGroup, UnitType,
    WindowContext, WindowId, Wormhole,
};

pub fn leader_name(id: &str) -> String {
    leaders_by_id().get(id).map_or_else(|| id.to_string(), |l| l.name.clone())
}

/// The player who owns a leader card, if it is in the game.
pub fn leader_owner(state: &GameState, leader: &str) -> Option<PlayerId> {
    state.seating.iter().copied().find(|id| state.players[id].leaders.iter().any(|l| l.id == leader))
}

pub fn leader_of<'a>(state: &'a GameState, id: PlayerId, leader: &str) -> Option<&'a LeaderState> {
    state.players.get(&id)?.leaders.iter().find(|l| l.id == leader)
}

fn leader_of_mut<'a>(state: &'a mut GameState, id: PlayerId, leader: &str) -> Option<&'a mut LeaderState> {
    state.players.get_mut(&id)?.leaders.iter_mut().find(|l| l.id == leader)
}

fn is_unlocked(leader: Option<&LeaderState>) -> bool {
    leader.is_some_and(|l| l.status != LeaderStatus::Locked && l.status != LeaderStatus::Purged)
}

/// Players whose unlocked commander this player may use: their own, those
/// whose Alliance note is in their play area, and, for the Mahact, those whose
/// command tokens are in their fleet pool (Imperia).
pub fn commander_sources(state: &GameState, id: PlayerId) -> Vec<PlayerId> {
    let player = &state.players[&id];
    let mut sources: IndexSet<PlayerId> = IndexSet::from([id]);
    for note in &player.promissory_notes_in_play {
        if note.id == "an" && note.owner != id {
            sources.insert(note.owner);
        }
    }
    if player.faction == FactionId::Mahact {
        for &other in player.edict_tokens.iter().flatten() {
            sources.insert(other);
        }
    }
    sources.into_iter().filter(|source| !state.players[source].eliminated).collect()
}

/// Commanders a player may use, by leader id.
pub fn commanders_for(state: &GameState, id: PlayerId) -> Vec<String> {
    commander_sources(state, id)
        .into_iter()
        .flat_map(|source| {
            state.players[&source]
                .leaders
                .iter()
                .filter(|l| l.kind == LeaderType::Commander && is_unlocked(Some(l)))
                .map(|l| l.id.clone())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Whether a player can use a commander's ability right now.
pub fn has_commander(state: &GameState, id: PlayerId, commander: &str) -> bool {
    commanders_for(state, id).iter().any(|c| c == commander)
}

/// Agents of other players the Yssaril can copy with Ssruu.
fn ssruu_agents(state: &GameState, id: PlayerId) -> Vec<String> {
    let ssruu = leader_of(state, id, "yssarilagent");
    if ssruu.map(|l| l.status) != Some(LeaderStatus::Ready) {
        return Vec::new();
    }
    state
        .seating
        .iter()
        .filter(|&&other| other != id)
        .flat_map(|other| {
            state.players[other].leaders.iter().filter(|l| l.kind == LeaderType::Agent).map(|l| l.id.clone())
        })
        .collect()
}

/// Leaders whose abilities a player may use, by leader id.
pub fn usable_leaders(state: &GameState, id: PlayerId) -> Vec<String> {
    let own = state.players[&id]
        .leaders
        .iter()
        .filter(|l| l.kind != LeaderType::Commander && l.status == LeaderStatus::Ready)
        .map(|l| l.id.clone());
    let all: IndexSet<String> = own.chain(commanders_for(state, id)).chain(ssruu_agents(state, id)).collect();
    all.into_iter().collect()
}

/// Pays for using a leader: agents are exhausted (Ssruu in place of a copied
/// agent) and heroes purged. Commanders cost nothing.
pub fn spend_leader(state: &mut GameState, id: PlayerId, leader: &str) -> Result<()> {
    let Some(data) = leaders_by_id().get(leader).copied() else { return Ok(()) };
    if data.kind == LeaderType::Commander {
        return Ok(());
    }
    let own_status = leader_of(state, id, leader).map(|l| l.status);
    if data.kind == LeaderType::Hero {
        ensure(own_status == Some(LeaderStatus::Ready), format!("{} cannot be used.", data.name))?;
        leader_of_mut(state, id, leader).expect("hero is ready").status = LeaderStatus::Purged;
        log(state, format!("{} purged {}.", player_name(state, id), data.name), LogExtra::player(id));
        return Ok(());
    }
    let card_id = if own_status.is_some() { leader.to_string() } else { "yssarilagent".to_string() };
    let card_status = leader_of(state, id, &card_id).map(|l| l.status);
    ensure(card_status == Some(LeaderStatus::Ready), format!("{} is exhausted.", data.name))?;
    leader_of_mut(state, id, &card_id).expect("agent is ready").status = LeaderStatus::Exhausted;
    // Temporal Command Suite
    open_window(
        state,
        WindowId::AfterAgentExhausted,
        WindowContext { player: Some(id), card: Some(card_id), ..Default::default() },
        None,
        None,
    );
    Ok(())
}

/// Readies an exhausted agent, paying out what Artuno holds.
pub fn ready_leader(state: &mut GameState, owner: PlayerId, leader: &str) {
    let Some(card) = leader_of_mut(state, owner, leader) else { return };
    if card.status != LeaderStatus::Exhausted {
        return;
    }
    card.status = LeaderStatus::Ready;
    let trade_goods = card.trade_goods.unwrap_or(0);
    if trade_goods != 0 {
        state.players.get_mut(&owner).expect("owner exists").trade_goods += trade_goods;
        log(
            state,
            format!("{} gained {trade_goods} trade goods from {}.", player_name(state, owner), leader_name(leader)),
            LogExtra::player(owner),
        );
        leader_of_mut(state, owner, leader).expect("leader exists").trade_goods = Some(0);
    }
}

pub fn unlock_commander(state: &mut GameState, id: PlayerId) {
    let Some(commander) = state
        .players
        .get_mut(&id)
        .and_then(|p| p.leaders.iter_mut().find(|l| l.kind == LeaderType::Commander))
    else {
        return;
    };
    if commander.status != LeaderStatus::Locked {
        return;
    }
    commander.status = LeaderStatus::Ready;
    let commander_id = commander.id.clone();
    log(
        state,
        format!("{} unlocked their commander, {}.", player_name(state, id), leader_name(&commander_id)),
        LogExtra::player(id),
    );
}

fn ground_forces_on_own_planets(state: &GameState, id: PlayerId) -> i32 {
    controlled_planets(state, id)
        .iter()
        .map(|p| count_of(p.units.get(&id), UnitType::Infantry) + count_of(p.units.get(&id), UnitType::Mech))
        .sum()
}

fn units_with_abilities(state: &GameState, id: PlayerId) -> i32 {
    let count = |group: Option<&UnitGroup>| {
        total_units(group, |kind| {
            unit_of(state, id, kind)
                .is_some_and(|u| u.afb.is_some() || u.space_cannon.is_some() || u.bombardment.is_some())
        })
    };
    let mut total = 0;
    for system in state.systems.values() {
        total += count(system.space.get(&id));
    }
    for planet in state.planets.values() {
        total += count(planet.units.get(&id));
    }
    total
}

fn mech_systems(state: &GameState, id: PlayerId) -> usize {
    state
        .systems
        .values()
        .filter(|s| {
            count_of(s.space.get(&id), UnitType::Mech) > 0
                || s.planets.iter().any(|p| count_of(state.planets[p].units.get(&id), UnitType::Mech) > 0)
        })
        .count()
}

/// Commander unlock conditions that depend only on the board, by faction
/// (`UNLOCKS`); `None` for factions without one.
pub fn unlock_condition(state: &GameState, faction: FactionId, id: PlayerId) -> Option<bool> {
    let s = state;
    let met = match faction {
        FactionId::Arborec => ground_forces_on_own_planets(s, id) >= 12,
        FactionId::Argent => units_with_abilities(s, id) >= 6,
        FactionId::Vulraith => {
            systems_with_units(s, id).iter().filter(|sys| anomalies_of(sys).contains(&Anomaly::GravityRift)).count()
                >= 3
        }
        FactionId::Creuss => {
            systems_with_units(s, id)
                .iter()
                .filter(|sys| wormholes_of(sys).iter().any(|&w| w == Wormhole::Alpha || w == Wormhole::Beta))
                .count()
                >= 3
        }
        FactionId::Empyrean => s.seating.iter().all(|&other| {
            other == id || s.players[&other].eliminated || neighbors_of(s, id).contains(&other)
        }),
        FactionId::Hacan => s.players[&id].trade_goods >= 10,
        FactionId::Jolnar => s.players[&id].technologies.len() >= 8,
        FactionId::L1z1x => units_on_board(s, id, UnitType::Dreadnought) >= 4,
        FactionId::Barony => {
            s.systems.keys().any(|&key| non_fighter_ships(s, key, id).expect("system exists") >= 5)
        }
        FactionId::Mahact => {
            let distinct: IndexSet<PlayerId> = s.players[&id].edict_tokens.iter().flatten().copied().collect();
            distinct.len() >= 2
        }
        FactionId::Mentak => units_on_board(s, id, UnitType::Cruiser) >= 4,
        FactionId::Naalu => {
            let Some(mecatol) = s.planets.get(MECATOL_REX).map(|p| p.system) else { return Some(false) };
            std::iter::once(mecatol).chain(adjacent_systems(s, mecatol, None)).any(|key| {
                let system = &s.systems[&key];
                has_ground_forces(system.space.get(&id))
                    || system.planets.iter().any(|p| has_ground_forces(s.planets[p].units.get(&id)))
            })
        }
        FactionId::Naazrokha => mech_systems(s, id) >= 3,
        FactionId::Nekro => s.players[&id].technologies.iter().filter(|t| *t != "vax" && *t != "vay").count() >= 3,
        FactionId::Nomad => !s.players[&id].scored_secrets.is_empty(),
        FactionId::Saar => units_on_board(s, id, UnitType::Spacedock) >= 3,
        FactionId::Sardakk => {
            controlled_planets(s, id).iter().filter(|p| !is_home_system(&s.systems[&p.system])).count() >= 5
        }
        FactionId::Sol => controlled_planets(s, id).iter().map(|p| planet_resources(s, &p.name)).sum::<i32>() >= 12,
        FactionId::Titans => {
            units_on_board(s, id, UnitType::Pds) + units_on_board(s, id, UnitType::Spacedock) >= 5
        }
        FactionId::Winnu => s.planets.get(MECATOL_REX).and_then(|p| p.controller) == Some(id),
        FactionId::Xxcha => controlled_planets(s, id).iter().map(|p| planet_influence(s, &p.name)).sum::<i32>() >= 12,
        FactionId::Yssaril => s.players[&id].action_cards.len() >= 7,
        FactionId::Bastion => {
            let mut galvanized = 0;
            let forces = s.systems.values().map(|x| &x.space).chain(s.planets.values().map(|p| &p.units));
            for f in forces {
                for stack in f.get(&id).into_iter().flat_map(|g| g.values()) {
                    galvanized += stack.galvanized.unwrap_or(0);
                }
            }
            galvanized >= 3
        }
        _ => return None,
    };
    Some(met)
}

/// Unlocks every commander whose condition is now met.
pub fn check_commander_unlocks(state: &mut GameState) {
    if !state.options.expansions.contains(&Expansion::Pok) {
        return;
    }
    for id in state.seating.clone() {
        let player = &state.players[&id];
        if player.eliminated {
            continue;
        }
        let commander = player.leaders.iter().find(|l| l.kind == LeaderType::Commander);
        if commander.map(|c| c.status) != Some(LeaderStatus::Locked) {
            continue;
        }
        if unlock_condition(state, player.faction, id) == Some(true) {
            unlock_commander(state, id);
        }
    }
}
