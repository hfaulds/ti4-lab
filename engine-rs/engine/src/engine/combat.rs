//! Port of app/game/engine/combat.ts.
use std::collections::BTreeMap;

use crate::actions::HitAssignment;
use crate::data::{is_ground_force, is_ship, unit_name, UnitData};
use crate::engine::board::{
    capacity_in, dock_fighter_allowance, fleet_limit, fleet_problem, free_riders, non_fighter_ships, system_of,
    system_of_mut,
};
use crate::engine::effects::helpers::{achieve, destroy_units, Where};
use crate::engine::helpers::{
    ask, count_of, ensure, entries, has_ground_forces, has_tech, log, player_name, plural, remove_units, roll_die,
    sum_counts, total_units, unit_of, unit_types, LogExtra, NewPrompt,
};
use crate::engine::leaders::has_commander;
use crate::engine::reactions::open_window;
use crate::engine::units::{holds_unit, is_ground_force_for, unit_is};
use crate::engine::Result;
use crate::state::{
    CombatRoll, FactionId, Forces, GameState, GroundCombat, HitSource, PlayerId, Prompt, PromptBody, SpaceCombat,
    SystemKey, UnitCounts, UnitGroup, UnitType, WindowContext, WindowId,
};

/// `"combat" | "afb" | "bombardment" | "spaceCannon"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ability {
    Combat,
    Afb,
    Bombardment,
    SpaceCannon,
}

/// The target and dice per unit of an ability (`abilityOf`).
fn ability_of(unit: &UnitData, ability: Ability) -> (Option<i32>, i32) {
    match ability {
        Ability::Combat => (unit.combat, unit.combat_dice.unwrap_or(1)),
        Ability::Afb => (unit.afb, unit.afb_dice.unwrap_or(1)),
        Ability::Bombardment => (unit.bombardment, unit.bombardment_dice.unwrap_or(1)),
        Ability::SpaceCannon => (unit.space_cannon, unit.space_cannon_dice.unwrap_or(1)),
    }
}

/// One entry of `Shooters`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shooter {
    pub kind: UnitType,
    pub count: i32,
}

pub type Shooters = Vec<Shooter>;

/// `shootersIn`; `filter` is `() => true` in the usual call (pass
/// `helpers::any_unit`).
pub fn shooters_in(
    state: &GameState,
    id: PlayerId,
    group: Option<&UnitGroup>,
    ability: Ability,
    filter: impl Fn(UnitType) -> bool,
) -> Shooters {
    unit_types(group)
        .into_iter()
        .filter(|&t| filter(t))
        .filter(|&t| unit_of(state, id, t).is_some_and(|unit| ability_of(&unit, ability).0.is_some()))
        .map(|kind| Shooter { kind, count: count_of(group, kind) })
        .collect()
}

/// Faction modifiers to every combat roll (Unrelenting, Fragile).
pub const FACTION_COMBAT_MODIFIERS: [(FactionId, i32); 2] = [(FactionId::Sardakk, 1), (FactionId::Jolnar, -1)];

/// `FACTION_COMBAT_MODIFIERS[faction]`.
pub fn faction_combat_modifier(faction: FactionId) -> Option<i32> {
    FACTION_COMBAT_MODIFIERS.iter().find(|(f, _)| *f == faction).map(|&(_, m)| m)
}

/// `RollOptions`. The callbacks also receive the state, as the TypeScript
/// closures read it.
#[derive(Clone, Copy, Default)]
pub struct RollOptions<'a> {
    /// Added to every die.
    pub modifier: Option<i32>,
    /// Extra dice for the unit most likely to hit (Plasma Scoring).
    pub bonus_dice: Option<i32>,
    /// Added to the dice of one unit type.
    pub unit_modifier: Option<&'a dyn Fn(&GameState, UnitType) -> i32>,
    /// Replaces the number of dice a unit type rolls per unit.
    pub dice_for: Option<&'a dyn Fn(&GameState, UnitType) -> Option<i32>>,
    /// Dice added to a unit type's roll as a whole (Viscount Unlenn).
    pub extra_dice: Option<&'a dyn Fn(&GameState, UnitType) -> i32>,
}

/// `{ rolls, hits }`.
#[derive(Debug, Clone, PartialEq)]
pub struct RollResult {
    pub rolls: Vec<CombatRoll>,
    pub hits: i32,
}

/// Rolls an ability for a set of units. `modifier` is added to each die, along
/// with the faction's modifier on combat rolls; `bonusDice` extra dice go to
/// the unit most likely to hit (Plasma Scoring).
pub fn roll_ability(
    state: &mut GameState,
    id: PlayerId,
    shooters: &[Shooter],
    ability: Ability,
    options: &RollOptions,
) -> RollResult {
    let faction = if ability == Ability::Combat {
        faction_combat_modifier(state.players[&id].faction).unwrap_or(0)
    } else {
        0
    };
    let modifier = options.modifier.unwrap_or(0) + faction;
    struct Plan {
        kind: UnitType,
        target: i32,
        dice: i32,
    }
    let mut plans: Vec<Plan> = shooters
        .iter()
        .map(|&Shooter { kind, count }| {
            let unit = unit_of(state, id, kind).expect("rollAbility: unit not fielded");
            let (target, dice) = ability_of(&unit, ability);
            let per_unit = options.dice_for.and_then(|f| f(state, kind)).unwrap_or(dice);
            Plan {
                kind,
                target: target.expect("rollAbility: unit lacks the ability"),
                dice: per_unit * count + options.extra_dice.map_or(0, |f| f(state, kind)),
            }
        })
        .filter(|plan| plan.dice > 0)
        .collect();
    plans.sort_by(|a, b| a.target.cmp(&b.target));

    if let Some(first) = plans.first_mut() {
        first.dice += options.bonus_dice.unwrap_or(0);
    }

    let mut rolls = Vec::with_capacity(plans.len());
    for plan in &plans {
        let dice: Vec<i32> = (0..plan.dice.max(0)).map(|_| roll_die(state)).collect();
        let mut roll = CombatRoll {
            player: id,
            unit: plan.kind,
            target: plan.target,
            dice,
            hits: 0,
            modifier: Some(modifier + options.unit_modifier.map_or(0, |f| f(state, plan.kind))),
        };
        roll.hits = roll_hits(state, &roll);
        rolls.push(roll);
    }
    let hits = rolls.iter().map(|r| r.hits).sum();
    RollResult { rolls, hits }
}

/// Extra dice for a roll for a unit ability (SPACE CANNON, ANTI-FIGHTER
/// BARRAGE, BOMBARDMENT): Trrakan Aun Zulok, and Strike Wing Ambuscade, which
/// goes back to the Argent once used.
fn unit_ability_bonus_dice(state: &mut GameState, id: PlayerId) -> i32 {
    let mut dice = if has_commander(state, id, "argentcommander") { 1 } else { 0 };
    let player = state.players.get_mut(&id).expect("player");
    let index = player.promissory_notes.iter().position(|n| n.id == "ambuscade" && n.owner != id);
    if let Some(index) = index {
        let note = player.promissory_notes.remove(index);
        let name = player.name.clone();
        let owner = note.owner;
        state.players.get_mut(&owner).expect("note owner").promissory_notes.push(note);
        log(state, format!("{name} used Strike Wing Ambuscade for an extra die."), LogExtra::player(id));
        dice += 1;
    }
    dice
}

/// Rolls a unit ability, with the bonuses and rerolls that apply to them.
/// `ability` is never `Ability::Combat`.
pub fn roll_unit_ability(
    state: &mut GameState,
    id: PlayerId,
    shooters: &[Shooter],
    ability: Ability,
    options: &RollOptions,
) -> RollResult {
    let bonus = unit_ability_bonus_dice(state, id);
    let mut result = roll_ability(
        state,
        id,
        shooters,
        ability,
        &RollOptions { bonus_dice: Some(options.bonus_dice.unwrap_or(0) + bonus), ..*options },
    );
    // Agnlan Oln rerolls the misses.
    if has_commander(state, id, "jolnarcommander") {
        reroll_misses(state, &mut result.rolls, |_| true, None);
        result.hits = result.rolls.iter().map(|r| r.hits).sum();
    }
    result
}

/// Hits from one roll: each die plus its modifier against the target, and
/// two more for each natural 9 or 10 the Jol-Nar flagship rolls.
pub fn roll_hits(state: &GameState, roll: &CombatRoll) -> i32 {
    let modifier = roll.modifier.unwrap_or(0);
    let mut hits = roll.dice.iter().filter(|&&d| d + modifier >= roll.target).count() as i32;
    if roll.unit == UnitType::Flagship
        && unit_of(state, roll.player, UnitType::Flagship).is_some_and(|u| u.id == "jolnar_flagship")
    {
        hits += 2 * roll.dice.iter().filter(|&&d| d >= 9).count() as i32;
    }
    hits
}

/// Rerolls dice that missed; `filter` limits which rolls are rerolled.
/// The rolls must not live in `state` while this runs: take them out first.
pub fn reroll_misses(
    state: &mut GameState,
    rolls: &mut [CombatRoll],
    filter: impl Fn(&CombatRoll) -> bool,
    mut on_miss: Option<&mut dyn FnMut(&CombatRoll)>,
) {
    for roll in rolls.iter_mut() {
        if !filter(roll) {
            continue;
        }
        let modifier = roll.modifier.unwrap_or(0);
        let mut dice = Vec::with_capacity(roll.dice.len());
        for &d in &roll.dice {
            if d + modifier >= roll.target {
                dice.push(d);
                continue;
            }
            let again = roll_die(state);
            if again + modifier < roll.target {
                if let Some(f) = on_miss.as_mut() {
                    f(roll);
                }
            }
            dice.push(again);
        }
        roll.dice = dice;
        roll.hits = roll_hits(state, roll);
    }
}

/// Rerolls every die in the rolls (War Funding against an opponent).
pub fn reroll_all(state: &mut GameState, rolls: &mut [CombatRoll]) {
    for roll in rolls.iter_mut() {
        roll.dice = roll.dice.iter().map(|_| roll_die(state)).collect();
        roll.hits = roll_hits(state, roll);
    }
}

pub fn plasma_scoring(state: &GameState, id: PlayerId) -> i32 {
    if has_tech(state, id, &["ps"]) {
        1
    } else {
        0
    }
}

/// `CombatEffects`: the fields `SpaceCombat` and `GroundCombat` share.
pub trait CombatEffects {
    fn round_modifiers(&self) -> &Option<BTreeMap<PlayerId, i32>>;
    fn round_modifiers_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, i32>>;
    fn modifiers(&self) -> &Option<BTreeMap<PlayerId, i32>>;
    fn modifiers_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, i32>>;
    fn flags(&self) -> &Option<Vec<String>>;
    fn flags_mut(&mut self) -> &mut Option<Vec<String>>;
    fn rolls(&self) -> &Option<Vec<CombatRoll>>;
    fn rolls_mut(&mut self) -> &mut Option<Vec<CombatRoll>>;
    fn destroyed(&self) -> &Option<Vec<UnitType>>;
    fn destroyed_mut(&mut self) -> &mut Option<Vec<UnitType>>;
    fn damaged_at_start(&self) -> &Option<BTreeMap<PlayerId, Vec<UnitType>>>;
    fn damaged_at_start_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, Vec<UnitType>>>;
}

macro_rules! combat_effects {
    ($t:ty) => {
        impl CombatEffects for $t {
            fn round_modifiers(&self) -> &Option<BTreeMap<PlayerId, i32>> {
                &self.round_modifiers
            }
            fn round_modifiers_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, i32>> {
                &mut self.round_modifiers
            }
            fn modifiers(&self) -> &Option<BTreeMap<PlayerId, i32>> {
                &self.modifiers
            }
            fn modifiers_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, i32>> {
                &mut self.modifiers
            }
            fn flags(&self) -> &Option<Vec<String>> {
                &self.flags
            }
            fn flags_mut(&mut self) -> &mut Option<Vec<String>> {
                &mut self.flags
            }
            fn rolls(&self) -> &Option<Vec<CombatRoll>> {
                &self.rolls
            }
            fn rolls_mut(&mut self) -> &mut Option<Vec<CombatRoll>> {
                &mut self.rolls
            }
            fn destroyed(&self) -> &Option<Vec<UnitType>> {
                &self.destroyed
            }
            fn destroyed_mut(&mut self) -> &mut Option<Vec<UnitType>> {
                &mut self.destroyed
            }
            fn damaged_at_start(&self) -> &Option<BTreeMap<PlayerId, Vec<UnitType>>> {
                &self.damaged_at_start
            }
            fn damaged_at_start_mut(&mut self) -> &mut Option<BTreeMap<PlayerId, Vec<UnitType>>> {
                &mut self.damaged_at_start
            }
        }
    };
}
combat_effects!(SpaceCombat);
combat_effects!(GroundCombat);

pub fn combat_flag<C: CombatEffects + ?Sized>(combat: Option<&C>, flag: &str, id: PlayerId) -> bool {
    let key = format!("{flag}:{id}");
    combat.and_then(|c| c.flags().as_ref()).is_some_and(|flags| flags.contains(&key))
}

pub fn set_combat_flag<C: CombatEffects + ?Sized>(combat: &mut C, flag: &str, id: PlayerId) {
    combat.flags_mut().get_or_insert_with(Vec::new).push(format!("{flag}:{id}"));
}

/// The combat in progress, ground before space.
pub fn current_combat(state: &GameState) -> Option<&dyn CombatEffects> {
    let tactical = state.tactical.as_ref()?;
    if let Some(ground) = tactical.ground_combat.as_ref() {
        return Some(ground);
    }
    tactical.space_combat.as_ref().map(|c| c as &dyn CombatEffects)
}

/// `currentCombat`, for changing it.
pub fn current_combat_mut(state: &mut GameState) -> Option<&mut dyn CombatEffects> {
    let tactical = state.tactical.as_mut()?;
    if let Some(ground) = tactical.ground_combat.as_mut() {
        return Some(ground);
    }
    tactical.space_combat.as_mut().map(|c| c as &mut dyn CombatEffects)
}

fn space_combat_of(state: &GameState) -> Option<&SpaceCombat> {
    state.tactical.as_ref().and_then(|t| t.space_combat.as_ref())
}

// --- Assigning hits ---------------------------------------------------------

pub const SPACE_SOURCES: [HitSource; 6] = [
    HitSource::SpaceCannonOffense,
    HitSource::AntiFighterBarrage,
    HitSource::BarrageAllShips,
    HitSource::SpaceCombat,
    HitSource::DestroyShips,
    HitSource::DestroyNonFighterShips,
];

fn is_space_source(source: HitSource) -> bool {
    SPACE_SOURCES.contains(&source)
}

/// Units the Nekro flagship lets fight as ships (ground forces in space).
fn alastor_fights(state: &GameState, id: PlayerId) -> bool {
    combat_flag(space_combat_of(state), "alastor", id)
}

/// Z-Grav Eidolon: Naaz-Rokha mechs in the active system's space area are ships.
pub fn zgrav_fights(state: &GameState, id: PlayerId) -> bool {
    combat_flag(space_combat_of(state), "zgrav", id)
}

/// Quantum Manipulator: Nomad mechs in space may sustain hits meant for ships.
fn shielding_mechs(state: &GameState, id: PlayerId, source: HitSource) -> bool {
    is_space_source(source)
        && source != HitSource::AntiFighterBarrage
        && space_combat_of(state).is_some()
        && unit_is(state, id, UnitType::Mech, &["nomad_mech"])
}

/// Fighters the Naalu flagship lets fight on a planet.
pub fn naalu_fighters_land(state: &GameState, id: PlayerId, system: SystemKey) -> Result<bool> {
    Ok(count_of(system_of(state, system)?.space.get(&id), UnitType::Flagship) > 0
        && unit_of(state, id, UnitType::Flagship).is_some_and(|u| u.id == "naalu_flagship"))
}

/// The fields of an `assignHits` prompt.
#[derive(Debug, Clone, PartialEq)]
pub struct AssignHitsPrompt {
    pub player: PlayerId,
    pub hits: i32,
    pub source: HitSource,
    pub system: SystemKey,
    pub planet: Option<String>,
    pub from: Option<PlayerId>,
    pub non_fighter: Option<i32>,
}

impl AssignHitsPrompt {
    /// The `assignHits` fields of a prompt; panics on another kind.
    pub fn of(prompt: &Prompt) -> Self {
        match &prompt.body {
            PromptBody::AssignHits { hits, source, system, planet, from, non_fighter } => AssignHitsPrompt {
                player: prompt.player,
                hits: *hits,
                source: *source,
                system: *system,
                planet: planet.clone(),
                from: *from,
                non_fighter: *non_fighter,
            },
            _ => panic!("not an assignHits prompt"),
        }
    }
}

/// The `eligible` test of `hitTargets`, as a value that does not borrow the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitEligibility {
    Fighters,
    NonFighterShips,
    Ships,
    /// Ships and ground forces (the Nekro flagship).
    ShipsOrGroundForces,
    /// Ships and mechs (Z-Grav Eidolon).
    ShipsOrMechs,
    /// Ground forces (`titans`: PDS count), and fighters when `fighters`.
    Ground { titans: bool, fighters: bool },
}

impl HitEligibility {
    pub fn test(self, kind: UnitType) -> bool {
        match self {
            HitEligibility::Fighters => kind == UnitType::Fighter,
            HitEligibility::NonFighterShips => is_ship(kind) && kind != UnitType::Fighter,
            HitEligibility::Ships => is_ship(kind),
            HitEligibility::ShipsOrGroundForces => is_ship(kind) || is_ground_force(kind),
            HitEligibility::ShipsOrMechs => is_ship(kind) || kind == UnitType::Mech,
            HitEligibility::Ground { titans, fighters } => {
                let ground = is_ground_force(kind) || (kind == UnitType::Pds && titans);
                if fighters {
                    ground || kind == UnitType::Fighter
                } else {
                    ground
                }
            }
        }
    }
}

/// Where the units a set of hits can land on are.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ForcesAt {
    Space(SystemKey),
    Planet(String),
}

fn forces_at<'a>(state: &'a GameState, at: &ForcesAt) -> Result<&'a Forces> {
    match at {
        ForcesAt::Space(key) => Ok(&system_of(state, *key)?.space),
        ForcesAt::Planet(name) => Ok(&state.planets[name.as_str()].units),
    }
}

fn forces_at_mut<'a>(state: &'a mut GameState, at: &ForcesAt) -> Result<&'a mut Forces> {
    match at {
        ForcesAt::Space(key) => Ok(&mut system_of_mut(state, *key)?.space),
        ForcesAt::Planet(name) => Ok(&mut state.planets.get_mut(name.as_str()).expect("planet").units),
    }
}

fn hit_targets_at(state: &GameState, prompt: &AssignHitsPrompt) -> Result<(ForcesAt, HitEligibility)> {
    if is_space_source(prompt.source) {
        let ships = if prompt.source == HitSource::SpaceCombat && alastor_fights(state, prompt.player) {
            HitEligibility::ShipsOrGroundForces
        } else if zgrav_fights(state, prompt.player) {
            HitEligibility::ShipsOrMechs
        } else {
            HitEligibility::Ships
        };
        system_of(state, prompt.system)?;
        let eligible = match prompt.source {
            HitSource::AntiFighterBarrage => HitEligibility::Fighters,
            HitSource::DestroyNonFighterShips => HitEligibility::NonFighterShips,
            _ => ships,
        };
        return Ok((ForcesAt::Space(prompt.system), eligible));
    }
    let planet = prompt.planet.clone().expect("hitTargets: planet");
    let forces = &state.planets[planet.as_str()].units;
    // Naalu fighters committed to a planet fight there as ground forces.
    let fighters = count_of(forces.get(&prompt.player), UnitType::Fighter) > 0;
    let titans = is_ground_force_for(state, prompt.player, UnitType::Pds);
    Ok((ForcesAt::Planet(planet), HitEligibility::Ground { titans, fighters }))
}

/// The units a set of hits can land on.
pub fn hit_targets<'a>(state: &'a GameState, prompt: &AssignHitsPrompt) -> Result<(&'a Forces, HitEligibility)> {
    let (at, eligible) = hit_targets_at(state, prompt)?;
    Ok((forces_at(state, &at)?, eligible))
}

/// Whether a source's hits can be cancelled with SUSTAIN DAMAGE at all (Waylay's can).
pub fn sustain_allowed(source: HitSource) -> bool {
    source != HitSource::AntiFighterBarrage
        && source != HitSource::DestroyShips
        && source != HitSource::DestroyNonFighterShips
}

/// Whether a unit can use SUSTAIN DAMAGE where it is: not war suns under
/// Publicize Weapon Schematics, not ships facing the Mentak flagship.
pub fn can_sustain(state: &GameState, id: PlayerId, kind: UnitType, system: Option<SystemKey>) -> Result<bool> {
    // The Cavalry lends a ship the Nomad flagship's SUSTAIN DAMAGE.
    let cavalry = combat_flag(space_combat_of(state), &format!("cavalry@{}", crate::data::unit_type_str(kind)), id);
    if !unit_of(state, id, kind).is_some_and(|u| u.sustain_damage == Some(true)) && !cavalry {
        return Ok(false);
    }
    if kind == UnitType::Warsun
        && state.laws.iter().any(|law| law.id == "schematics" && law.outcome.as_deref() != Some("Against"))
    {
        return Ok(false);
    }
    // Moll Terminus: other players' ground forces on its planet cannot sustain.
    let ground = state.tactical.as_ref().and_then(|t| t.ground_combat.as_ref());
    if let (None, Some(ground)) = (system, ground) {
        if is_ground_force(kind) {
            let units = &state.planets[ground.planet.as_str()].units;
            let terminus = units.iter().any(|(&other, group)| {
                other != id && holds_unit(state, other, Some(group), UnitType::Mech, &["mentak_mech"])
            });
            if terminus {
                return Ok(false);
            }
        }
    }
    if let Some(system) = system {
        if is_ship(kind) {
            let space = &system_of(state, system)?.space;
            let mentak = space.iter().any(|(&other, group)| {
                other != id
                    && count_of(Some(group), UnitType::Flagship) > 0
                    && unit_of(state, other, UnitType::Flagship).is_some_and(|u| u.id == "mentak_flagship")
            });
            if mentak {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Hits one use of SUSTAIN DAMAGE cancels: 2 with Non-Euclidean Shielding.
pub fn hits_per_sustain(state: &GameState, id: PlayerId) -> i32 {
    if has_tech(state, id, &["nes"]) {
        2
    } else {
        1
    }
}

/// Most hits a group can soak up, by sustaining damage and then dying.
pub fn absorbable(
    state: &GameState,
    id: PlayerId,
    group: Option<&UnitGroup>,
    eligible: impl Fn(UnitType) -> bool,
    allow_sustain: bool,
    system: Option<SystemKey>,
) -> Result<i32> {
    let mut sum = 0;
    for kind in unit_types(group).into_iter().filter(|&t| eligible(t)) {
        let stack = &group.expect("group")[&kind];
        let sustains = if allow_sustain && can_sustain(state, id, kind, system)? {
            (stack.count - stack.damaged) * hits_per_sustain(state, id)
        } else {
            0
        };
        sum += stack.count + sustains;
    }
    Ok(sum)
}

/// A reasonable default: sustain damage wherever possible, then lose the
/// cheapest units first, sending the hits that must go to non-fighter ships
/// there.
pub fn suggest_assignment(state: &GameState, prompt: &Prompt) -> Result<HitAssignment> {
    let prompt = AssignHitsPrompt::of(prompt);
    let (forces, eligible) = hit_targets(state, &prompt)?;
    let group = forces.get(&prompt.player);
    let allow_sustain = sustain_allowed(prompt.source);
    let space = if is_space_source(prompt.source) { Some(prompt.system) } else { None };
    let mut assignment = HitAssignment { sustain: Vec::new(), destroy: UnitCounts::new() };
    let per_sustain = hits_per_sustain(state, prompt.player);
    let mut remaining = prompt.hits;

    let types: Vec<UnitType> = unit_types(group).into_iter().filter(|&t| eligible.test(t)).collect();
    if allow_sustain {
        for &kind in &types {
            if !can_sustain(state, prompt.player, kind, space)? {
                continue;
            }
            let stack = &group.expect("group")[&kind];
            let mut i = stack.damaged;
            while i < stack.count && remaining > 0 {
                assignment.sustain.push(kind);
                remaining -= per_sustain;
                i += 1;
            }
        }
    }
    remaining = remaining.max(0);
    let cost = |kind: UnitType| unit_of(state, prompt.player, kind).and_then(|u| u.cost).unwrap_or(0);
    // Hits that must find a non-fighter ship skip the fighters.
    let mut non_fighter = (prompt.non_fighter.unwrap_or(0) - assignment.sustain.len() as i32).max(0);
    let mut by_cost = types.clone();
    by_cost.sort_by(|&a, &b| cost(a).cmp(&cost(b)));
    let destroy = |assignment: &mut HitAssignment, remaining: &mut i32, kind: UnitType, count: i32| -> i32 {
        let lost = count.min(count_of(group, kind) - assignment.destroy.get(&kind).copied().unwrap_or(0));
        if lost <= 0 {
            return 0;
        }
        let before = assignment.destroy.get(&kind).copied().unwrap_or(0);
        assignment.destroy.insert(kind, before + lost);
        *remaining -= lost;
        lost
    };
    for &kind in &by_cost {
        if non_fighter <= 0 || remaining <= 0 {
            break;
        }
        if !is_ship(kind) || kind == UnitType::Fighter {
            continue;
        }
        let count = non_fighter.min(remaining);
        non_fighter -= destroy(&mut assignment, &mut remaining, kind, count);
    }
    for &kind in &by_cost {
        if remaining <= 0 {
            break;
        }
        let count = remaining;
        destroy(&mut assignment, &mut remaining, kind, count);
    }
    Ok(assignment)
}

/// `Partial<Record<UnitType, number>>` counts in insertion order.
fn add_count(counts: &mut UnitCounts, kind: UnitType, n: i32) {
    let before = counts.get(&kind).copied().unwrap_or(0);
    counts.insert(kind, before + n);
}

pub fn apply_hits(state: &mut GameState, prompt: &Prompt, assignment: &HitAssignment) -> Result<()> {
    let prompt = AssignHitsPrompt::of(prompt);
    let id = prompt.player;
    let (at, eligible) = hit_targets_at(state, &prompt)?;
    let allow_sustain = sustain_allowed(prompt.source);
    let space = if is_space_source(prompt.source) { Some(prompt.system) } else { None };
    let non_fighter_before = total_units(system_of(state, prompt.system)?.space.get(&id), |t| {
        is_ship(t) && t != UnitType::Fighter
    });

    let mut sustained = UnitCounts::new();
    for &kind in &assignment.sustain {
        add_count(&mut sustained, kind, 1);
    }
    ensure(assignment.sustain.is_empty() || allow_sustain, "SUSTAIN DAMAGE cannot cancel these hits.")?;
    let mech_shield = shielding_mechs(state, id, prompt.source);
    {
        let group = forces_at(state, &at)?.get(&id);
        for (kind, count) in entries(Some(&sustained)) {
            ensure(
                eligible.test(kind) || (mech_shield && kind == UnitType::Mech),
                format!("{} cannot take these hits.", unit_name(kind)),
            )?;
            ensure(
                can_sustain(state, id, kind, if mech_shield && kind == UnitType::Mech { None } else { space })?,
                format!("{} cannot sustain damage.", unit_name(kind)),
            )?;
            let stack = group.and_then(|g| g.get(&kind));
            ensure(
                stack.is_some_and(|s| s.count - s.damaged >= count),
                format!("You do not have {count} undamaged {}.", unit_name(kind)),
            )?;
        }
        for (kind, count) in entries(Some(&assignment.destroy)) {
            ensure(eligible.test(kind), format!("{} cannot take these hits.", unit_name(kind)))?;
            ensure(count_of(group, kind) >= count, format!("You do not have {count} {} there.", unit_name(kind)))?;
        }

        let destroyed = sum_counts(Some(&assignment.destroy));
        let per_sustain = hits_per_sustain(state, id);
        let cancelled = assignment.sustain.len() as i32 * per_sustain;
        let total = destroyed + cancelled;
        let everything: i32 = unit_types(group)
            .into_iter()
            .filter(|&t| eligible.test(t))
            .map(|t| count_of(group, t))
            .sum();
        ensure(
            destroyed + assignment.sustain.len() as i32 <= prompt.hits,
            format!("Only {} to assign.", plural(prompt.hits, "hit")),
        )?;
        ensure(
            total >= prompt.hits || destroyed == everything,
            format!("Assign all {}, or lose every unit there.", plural(prompt.hits, "hit")),
        )?;
        if let Some(non_fighter) = prompt.non_fighter.filter(|&n| n != 0) {
            let on_capital_ships = assignment.sustain.iter().filter(|&&t| is_ship(t) && t != UnitType::Fighter).count()
                as i32
                + entries(Some(&assignment.destroy))
                    .into_iter()
                    .filter(|&(t, _)| is_ship(t) && t != UnitType::Fighter)
                    .map(|(_, n)| n)
                    .sum::<i32>();
            let possible = non_fighter.min(non_fighter_before);
            ensure(
                on_capital_ships >= possible,
                format!("{} must be assigned to non-fighter ships.", plural(possible, "hit")),
            )?;
        }
    }

    for (kind, count) in entries(Some(&sustained)) {
        let group = forces_at_mut(state, &at)?.get_mut(&id).expect("group");
        group.get_mut(&kind).expect("stack").damaged += count;
    }
    let where_planet = if space.is_none() { prompt.planet.clone() } else { None };
    for (kind, count) in entries(Some(&assignment.destroy)) {
        destroy_units(state, id, &Where { system: prompt.system, planet: where_planet.as_deref().map(str::to_string) }, kind, count, prompt.from)?;
    }

    let parts: Vec<String> = entries(Some(&sustained))
        .into_iter()
        .map(|(kind, count)| format!("{count} {} sustained damage", unit_name(kind)))
        .chain(
            entries(Some(&assignment.destroy))
                .into_iter()
                .map(|(kind, count)| format!("{count} {} destroyed", unit_name(kind))),
        )
        .collect();
    let text = format!(
        "{}: {}.",
        player_name(state, id),
        if !parts.is_empty() { parts.join(", ") } else { "no losses".to_string() }
    );
    log(state, text, LogExtra::player(id));
    after_hits(state, &prompt, &sustained, assignment, non_fighter_before)
}

/// Objectives and windows that follow units being damaged or destroyed.
fn after_hits(
    state: &mut GameState,
    prompt: &AssignHitsPrompt,
    sustained: &UnitCounts,
    assignment: &HitAssignment,
    non_fighter_before: i32,
) -> Result<()> {
    let id = prompt.player;
    let from = prompt.from;
    system_of(state, prompt.system)?;
    let has_combat = current_combat(state).is_some();
    let destroy_entries = entries(Some(&assignment.destroy));

    if has_combat && !destroy_entries.is_empty() {
        let combat = current_combat_mut(state).expect("combat");
        let destroyed = combat.destroyed_mut().get_or_insert_with(Vec::new);
        destroyed.extend(destroy_entries.iter().map(|&(t, _)| t));
    }
    let Some(from) = from else { return Ok(()) };

    // Turn Their Fleets to Dust
    let non_fighter_after =
        total_units(system_of(state, prompt.system)?.space.get(&id), |t| is_ship(t) && t != UnitType::Fighter);
    if prompt.source == HitSource::SpaceCannonOffense && non_fighter_before > 0 && non_fighter_after == 0 {
        achieve(state, from, "ttfd")?;
    }
    // Make an Example of Their World
    if let Some(planet) = prompt.planet.as_deref().filter(|p| !p.is_empty()) {
        if prompt.source == HitSource::Bombardment && !has_ground_forces(state.planets[planet].units.get(&id)) {
            achieve(state, from, "mew")?;
        }
    }

    // Direct Hit: a ship that just sustained damage can be finished off.
    for (kind, count) in entries(Some(sustained)) {
        if !is_ship(kind) || !is_space_source(prompt.source) {
            continue;
        }
        open_window(
            state,
            WindowId::AfterSustain,
            WindowContext {
                player: Some(id),
                unit: Some(kind),
                system: Some(prompt.system),
                amount: Some(count),
                ..Default::default()
            },
            Some(vec![from]),
            None,
        );
    }
    if !entries(Some(sustained)).is_empty() {
        // Rear Admiral Farran
        if has_commander(state, id, "letnevcommander") {
            let units = assignment.sustain.len() as i32;
            state.players.get_mut(&id).expect("player").trade_goods += units;
            let text =
                format!("Rear Admiral Farran: {} gained {}.", player_name(state, id), plural(units, "trade good"));
            log(state, text, LogExtra::player(id));
        }
        // Valkyrie Exoskeleton: Sardakk mechs strike back as they sustain damage.
        let valkyries = sustained.get(&UnitType::Mech).copied().unwrap_or(0);
        if let Some(planet) = prompt.planet.as_deref().filter(|p| !p.is_empty()) {
            if prompt.source == HitSource::GroundCombat
                && valkyries > 0
                && unit_is(state, id, UnitType::Mech, &["sardakk_mech"])
            {
                ask(
                    state,
                    vec![NewPrompt::new(
                        from,
                        PromptBody::AssignHits {
                            hits: valkyries,
                            source: HitSource::GroundCombat,
                            system: prompt.system,
                            planet: Some(planet.to_string()),
                            from: Some(id),
                            non_fighter: None,
                        },
                    )],
                );
            }
        }
        // Dynamo
        for (kind, _) in entries(Some(sustained)) {
            let others: Vec<PlayerId> = state.seating.iter().copied().filter(|&other| other != id).collect();
            open_window(
                state,
                WindowId::AfterSustainAny,
                WindowContext { player: Some(id), unit: Some(kind), system: Some(prompt.system), ..Default::default() },
                Some(others),
                None,
            );
        }
    }
    if has_combat && !destroy_entries.is_empty() {
        // Brother Milor
        let (kind, _) = destroy_entries[0];
        let seating = state.seating.clone();
        open_window(
            state,
            WindowId::UnitDestroyedInCombat,
            WindowContext {
                player: Some(id),
                unit: Some(kind),
                system: Some(prompt.system),
                planet: if is_space_source(prompt.source) { None } else { prompt.planet.clone() },
                ..Default::default()
            },
            Some(seating),
            None,
        );
    }

    let mut destroyed_ships: Vec<UnitType> =
        destroy_entries.iter().map(|&(t, _)| t).filter(|&t| is_ship(t)).collect();
    if prompt.source == HitSource::SpaceCombat && !destroyed_ships.is_empty() {
        // Courageous to the End uses the best combat value among the losses.
        let combat_of = |t: UnitType| unit_of(state, id, t).and_then(|u| u.combat).unwrap_or(10);
        destroyed_ships.sort_by(|&a, &b| combat_of(a).cmp(&combat_of(b)));
        let best = destroyed_ships[0];
        open_window(
            state,
            WindowId::AfterShipDestroyed,
            WindowContext { player: Some(from), unit: Some(best), system: Some(prompt.system), ..Default::default() },
            Some(vec![id]),
            None,
        );
    }
    if has_combat && !destroy_entries.is_empty() {
        // Technological Singularity
        open_window(
            state,
            WindowId::AfterUnitDestroyed,
            WindowContext { player: Some(id), system: Some(prompt.system), ..Default::default() },
            Some(vec![from]),
            None,
        );
    }
    Ok(())
}

/// Brings every fleet of a player back within supply after their fleet pool shrinks.
pub fn enforce_fleet_supply(state: &mut GameState, id: PlayerId) -> Result<()> {
    let keys: Vec<SystemKey> = state.systems.keys().copied().collect();
    for key in keys {
        if fleet_problem(state, key, id)?.is_some() {
            remove_excess_ships(state, key, id)?;
        }
    }
    Ok(())
}

/// Removes fighters and ground forces a fleet can no longer carry, fighters
/// first (LRR 78.10a).
pub fn remove_excess_cargo(state: &mut GameState, key: SystemKey, id: PlayerId) -> Result<()> {
    let system = system_of(state, key)?;
    let Some(group) = system.space.get(&id) else { return Ok(()) };
    let capacity = capacity_in(state, key, id)?;
    // Fighters covered by a space dock, or able to fly on their own, are safe.
    let independent = unit_of(state, id, UnitType::Fighter).is_some_and(|u| u.movement.is_some_and(|m| m != 0));
    let carried_fighters = if independent {
        0
    } else {
        0.max(count_of(Some(group), UnitType::Fighter) - dock_fighter_allowance(state, key, id)?)
    };
    let riders = if capacity > 0 { free_riders(state, id, Some(group)) } else { 0 };
    let limits: [(UnitType, i32); 3] = [
        (UnitType::Fighter, carried_fighters),
        (UnitType::Infantry, count_of(Some(group), UnitType::Infantry)),
        (UnitType::Mech, count_of(Some(group), UnitType::Mech) - riders),
    ];
    let mut excess = limits.iter().map(|&(_, c)| c).sum::<i32>() - capacity;
    if excess <= 0 {
        return Ok(());
    }

    let mut removed: Vec<String> = Vec::new();
    for (kind, removable) in limits {
        let lost = excess.min(removable);
        if lost <= 0 {
            continue;
        }
        remove_units(&mut system_of_mut(state, key)?.space, id, kind, lost, true)?;
        removed.push(format!("{lost} {}", unit_name(kind)));
        excess -= lost;
    }
    if !removed.is_empty() {
        let text = format!(
            "{} lost {} with nothing left to carry them.",
            player_name(state, id),
            removed.join(", ")
        );
        log(state, text, LogExtra::player(id));
    }
    Ok(())
}

/// Removes ships beyond what the fleet pool supports, cheapest first, then the
/// cargo the remaining ships can no longer carry (LRR 37.3). Players would
/// choose which ships to lose; the engine picks the cheapest for them.
pub fn remove_excess_ships(state: &mut GameState, key: SystemKey, id: PlayerId) -> Result<()> {
    system_of(state, key)?;
    let mut removed: Vec<String> = Vec::new();

    let mut excess = non_fighter_ships(state, key, id)? - fleet_limit(state, id);
    if excess > 0 {
        let cost = |t: UnitType| unit_of(state, id, t).and_then(|u| u.cost).unwrap_or(0);
        let mut by_cost: Vec<UnitType> = unit_types(system_of(state, key)?.space.get(&id))
            .into_iter()
            .filter(|&t| is_ship(t) && t != UnitType::Fighter)
            .collect();
        by_cost.sort_by(|&a, &b| cost(a).cmp(&cost(b)));
        for kind in by_cost {
            let lost = excess.min(count_of(system_of(state, key)?.space.get(&id), kind));
            // lose(type, lost)
            if lost > 0 {
                remove_units(&mut system_of_mut(state, key)?.space, id, kind, lost, true)?;
                removed.push(format!("{lost} {}", unit_name(kind)));
            }
            excess -= lost;
        }
    }
    if !removed.is_empty() {
        let text = format!("{} removed {} over their fleet pool.", player_name(state, id), removed.join(", "));
        log(state, text, LogExtra::player(id));
    }
    remove_excess_cargo(state, key, id)?;
    // Fighters that fly on their own count against the fleet pool too.
    let mut fighters = 0;
    while fleet_problem(state, key, id)?.is_some()
        && count_of(system_of(state, key)?.space.get(&id), UnitType::Fighter) > 0
    {
        remove_units(&mut system_of_mut(state, key)?.space, id, UnitType::Fighter, 1, true)?;
        fighters += 1;
    }
    if fighters > 0 {
        let text = format!(
            "{} removed {fighters} {} over their fleet pool.",
            player_name(state, id),
            unit_name(UnitType::Fighter)
        );
        log(state, text, LogExtra::player(id));
    }
    Ok(())
}
