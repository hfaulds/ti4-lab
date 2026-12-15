//! Port of app/game/engine/odds.ts.
//!
//! Exact combat odds, computed as a Markov chain rather than by simulation.
//!
//! Hits are always assigned the way `suggestAssignment` does it: sustain
//! damage wherever possible, then lose the cheapest units first. Because that
//! policy is greedy, a fleet that has taken `k` hits is the same whatever
//! rounds they arrived in, so each side's state is a single number and a
//! combat is a grid of (attacker hits taken, defender hits taken). Every
//! round moves strictly forward through that grid, so one pass in order
//! solves it.
//!
//! Player choices (retreats, action cards, promissory notes, leaders) are
//! ignored, as are abilities that would break the forward-only grid, such as
//! Duranium Armor repairs.
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::data::{is_ground_force, is_ship, unit_for, unit_type_str, UnitCounts, UnitData, EXPANSIONS};
use crate::engine::combat::faction_combat_modifier;
use crate::state::{Expansion, FactionId, UnitType};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OddsSide {
    pub faction: FactionId,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub technologies: Option<Vec<String>>,
    /// Units fighting: ships in space combat, ground forces on the ground.
    pub units: UnitCounts,
    /// How many of `units` have already sustained damage.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub damaged: Option<UnitCounts>,
    /// Units that fire before combat without taking part in it. In space, PDS
    /// and other SPACE CANNON in range of the system. On the ground, the
    /// attacker's ships in orbit (BOMBARDMENT) and the defender's structures on
    /// the planet (SPACE CANNON defense and PLANETARY SHIELD).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub support: Option<UnitCounts>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OddsOptions {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expansions: Option<Vec<Expansion>>,
    /// The defender is in a nebula (+1 to their space combat rolls).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nebula: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetOutcome {
    pub units: UnitCounts,
    pub damaged: UnitCounts,
    pub probability: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CombatOdds {
    pub attacker_wins: f64,
    pub defender_wins: f64,
    /// Both sides destroyed.
    pub draw: f64,
    /// Every way the attacker can end with units left, most likely first.
    pub attacker_survivors: Vec<FleetOutcome>,
    pub defender_survivors: Vec<FleetOutcome>,
}

// --- Units -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Fleet {
    units: UnitCounts,
    damaged: UnitCounts,
}

struct Side {
    faction: FactionId,
    expansions: Vec<Expansion>,
    technologies: Vec<String>,
    /// Faction modifier to combat rolls (Unrelenting, Fragile).
    combat_modifier: i32,
    fleet: Fleet,
    support: UnitCounts,
}

impl Side {
    /// `side.stats(type)`: `unitFor` is already cached.
    fn stats(&self, kind: UnitType) -> Option<&'static UnitData> {
        unit_for(self.faction, kind, &self.technologies, &self.expansions)
    }
}

fn side_of(input: &OddsSide, expansions: &[Expansion]) -> Side {
    let technologies = input.technologies.clone().unwrap_or_default();
    let side = Side {
        faction: input.faction,
        expansions: expansions.to_vec(),
        technologies,
        combat_modifier: faction_combat_modifier(input.faction).unwrap_or(0),
        fleet: Fleet { units: input.units.clone(), damaged: input.damaged.clone().unwrap_or_default() },
        support: input.support.clone().unwrap_or_default(),
    };
    for kind in types_in(&input.units) {
        if side.stats(kind).is_none() {
            let faction = serde_json::to_value(input.faction).ok().and_then(|v| v.as_str().map(String::from));
            panic!("{} cannot field {}.", faction.unwrap_or_default(), unit_type_str(kind));
        }
    }
    side
}

fn types_in(counts: &UnitCounts) -> Vec<UnitType> {
    counts.iter().filter(|(_, &c)| c > 0).map(|(&t, _)| t).collect()
}

fn fleet_key(fleet: &Fleet) -> String {
    let mut types = types_in(&fleet.units);
    types.sort_by(|a, b| unit_type_str(*a).cmp(unit_type_str(*b)));
    types
        .iter()
        .map(|&t| {
            format!(
                "{}{}/{}",
                unit_type_str(t),
                fleet.units[&t],
                fleet.damaged.get(&t).copied().unwrap_or(0)
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn fleet_size(fleet: &Fleet, eligible: fn(UnitType) -> bool) -> i32 {
    types_in(&fleet.units).into_iter().filter(|&t| eligible(t)).map(|t| fleet.units[&t]).sum()
}

// --- Assigning hits --------------------------------------------------------

/// The fleet after taking `hits`, following the same default as
/// `suggestAssignment`: sustain damage first, then lose the cheapest units
/// (weaker ones first among equals).
fn take_hits(side: &Side, fleet: &Fleet, hits: i32, eligible: fn(UnitType) -> bool, allow_sustain: bool) -> Fleet {
    let mut units = fleet.units.clone();
    let mut damaged = fleet.damaged.clone();
    let mut remaining = hits;
    let types: Vec<UnitType> = types_in(&units).into_iter().filter(|&t| eligible(t)).collect();

    if allow_sustain {
        for &kind in &types {
            if side.stats(kind).and_then(|u| u.sustain_damage) != Some(true) {
                continue;
            }
            let fresh = units[&kind] - damaged.get(&kind).copied().unwrap_or(0);
            let used = fresh.min(remaining);
            let before = damaged.get(&kind).copied().unwrap_or(0);
            damaged.insert(kind, before + used);
            remaining -= used;
        }
    }

    let unit_cost = |kind: UnitType| -> f64 {
        let unit = side.stats(kind);
        unit.and_then(|u| u.cost).unwrap_or(0) as f64 / unit.map_or(1, |u| u.produced_per_cost) as f64
    };
    let combat = |kind: UnitType| side.stats(kind).and_then(|u| u.combat).unwrap_or(11);
    let mut by_cost = types.clone();
    by_cost.sort_by(|&a, &b| {
        let diff = unit_cost(a) - unit_cost(b);
        // `diff || ...`: a zero (or NaN) difference falls through.
        let value = if diff != 0.0 && !diff.is_nan() { diff } else { (combat(b) - combat(a)) as f64 };
        value.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    for kind in by_cost {
        let lost = remaining.min(units[&kind]);
        let left = units[&kind] - lost;
        units.insert(kind, left);
        // Damaged units are the ones worth losing; their sustain is spent.
        let d = damaged.get(&kind).copied().unwrap_or(0).min(left).max(0);
        damaged.insert(kind, d);
        remaining -= lost;
    }
    Fleet { units, damaged }
}

/// Hits a fleet can soak up before every eligible unit is gone.
fn absorbable(side: &Side, fleet: &Fleet, eligible: fn(UnitType) -> bool, allow_sustain: bool) -> i32 {
    types_in(&fleet.units).into_iter().filter(|&t| eligible(t)).fold(0, |sum, kind| {
        let count = fleet.units[&kind];
        let sustains = if allow_sustain && side.stats(kind).and_then(|u| u.sustain_damage) == Some(true) {
            count - fleet.damaged.get(&kind).copied().unwrap_or(0)
        } else {
            0
        };
        sum + count + sustains
    })
}

// --- Rolling ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ability {
    Combat,
    Afb,
    Bombardment,
    SpaceCannon,
}

/// `DICE_FIELDS`: the target and dice fields of an ability.
fn dice_fields(unit: &UnitData, ability: Ability) -> (Option<i32>, Option<i32>) {
    match ability {
        Ability::Combat => (unit.combat, unit.combat_dice),
        Ability::Afb => (unit.afb, unit.afb_dice),
        Ability::Bombardment => (unit.bombardment, unit.bombardment_dice),
        Ability::SpaceCannon => (unit.space_cannon, unit.space_cannon_dice),
    }
}

/// Chance one die hits, matching the engine: d10 + modifier >= target.
fn hit_chance(target: i32, modifier: i32) -> f64 {
    (11 - target + modifier).max(0).min(10) as f64 / 10.0
}

/// Distribution of total hits, index = hits.
type Distribution = Vec<f64>;

fn binomial(dice: i32, p: f64) -> Distribution {
    let mut dist = vec![1.0];
    for _ in 0..dice {
        dist = convolve(&dist, &[1.0 - p, p]);
    }
    dist
}

fn convolve(a: &[f64], b: &[f64]) -> Distribution {
    let mut out = vec![0.0; a.len() + b.len() - 1];
    for i in 0..a.len() {
        if a[i] == 0.0 {
            continue;
        }
        for j in 0..b.len() {
            out[i + j] += a[i] * b[j];
        }
    }
    out
}

/// Hit distribution for an ability roll. `bonus_dice` go to the unit most
/// likely to hit (Plasma Scoring).
fn roll_distribution(
    side: &Side,
    units: &UnitCounts,
    ability: Ability,
    filter: impl Fn(UnitType) -> bool,
    modifier: Option<i32>,
    bonus_dice: Option<i32>,
) -> Distribution {
    let mut plans: Vec<(i32, i32)> = types_in(units)
        .into_iter()
        .filter(|&t| filter(t))
        .filter_map(|kind| {
            let unit = side.stats(kind);
            let (target, dice) = unit.map_or((None, None), |u| dice_fields(u, ability));
            let dice = dice.unwrap_or(1) * units[&kind];
            match target {
                Some(target) if dice > 0 => Some((target, dice)),
                _ => None,
            }
        })
        .collect();
    plans.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(first) = plans.first_mut() {
        first.1 += bonus_dice.unwrap_or(0);
    }

    let modifier = modifier.unwrap_or(0);
    plans
        .iter()
        .fold(vec![1.0], |dist, &(target, dice)| convolve(&dist, &binomial(dice, hit_chance(target, modifier))))
}

fn plasma_scoring(side: &Side) -> i32 {
    if side.technologies.iter().any(|t| t == "ps") {
        1
    } else {
        0
    }
}

// --- Fleet distributions ---------------------------------------------------

type FleetDistribution = IndexMap<String, (Fleet, f64)>;

fn certain(fleet: Fleet) -> FleetDistribution {
    let mut out = IndexMap::new();
    out.insert(fleet_key(&fleet), (fleet, 1.0));
    out
}

/// Applies a hit distribution to every fleet in a distribution.
fn apply_distribution(
    side: &Side,
    fleets: &FleetDistribution,
    hits: &[f64],
    eligible: fn(UnitType) -> bool,
    allow_sustain: bool,
) -> FleetDistribution {
    let mut out = FleetDistribution::new();
    for (fleet, p) in fleets.values() {
        for (k, &ph) in hits.iter().enumerate() {
            if ph == 0.0 {
                continue;
            }
            let next = take_hits(side, fleet, k as i32, eligible, allow_sustain);
            let key = fleet_key(&next);
            match out.get_mut(&key) {
                Some(entry) => entry.1 += p * ph,
                None => {
                    out.insert(key, (next, p * ph));
                }
            }
        }
    }
    out
}

// --- The combat grid -------------------------------------------------------

struct Combatant<'a> {
    side: &'a Side,
    eligible: fn(UnitType) -> bool,
    modifier: i32,
}

/// Exact result of rounds of combat between two starting fleets. The state
/// (i, j) is attacker having taken i hits and defender j hits.
fn solve_grid(
    attacker: &Combatant,
    defender: &Combatant,
    start_a: &Fleet,
    start_d: &Fleet,
    mut add: impl FnMut(&Fleet, &Fleet, f64),
) {
    let sequence = |c: &Combatant, start: &Fleet| -> Vec<Fleet> {
        let length = absorbable(c.side, start, c.eligible, true);
        (0..=length).map(|k| take_hits(c.side, start, k, c.eligible, true)).collect()
    };
    let seq_a = sequence(attacker, start_a);
    let seq_d = sequence(defender, start_d);
    let last_a = seq_a.len() - 1;
    let last_d = seq_d.len() - 1;

    let hits_of = |c: &Combatant, fleet: &Fleet| {
        roll_distribution(
            c.side,
            &fleet.units,
            Ability::Combat,
            c.eligible,
            Some(c.modifier + c.side.combat_modifier),
            None,
        )
    };
    let hits_a: Vec<Distribution> = seq_a.iter().map(|f| hits_of(attacker, f)).collect();
    let hits_d: Vec<Distribution> = seq_d.iter().map(|f| hits_of(defender, f)).collect();

    // Hits capped at what the target can still take.
    let capped = |dist: &[f64], room: usize| -> Distribution {
        let mut out = dist[..dist.len().min(room + 1)].to_vec();
        for k in (room + 1)..dist.len() {
            out[room] += dist[k];
        }
        out
    };

    let mut grid = vec![vec![0.0f64; last_d + 1]; last_a + 1];
    grid[0][0] = 1.0;
    for i in 0..=last_a {
        for j in 0..=last_d {
            let p = grid[i][j];
            if p == 0.0 {
                continue;
            }
            if i == last_a || j == last_d {
                add(&seq_a[i], &seq_d[j], p);
                continue;
            }
            // Hits dealt by each side this round.
            let from_a = capped(&hits_a[i], last_d - j);
            let from_d = capped(&hits_d[j], last_a - i);
            let stall = from_a[0] * from_d[0];
            if stall >= 1.0 {
                panic!("Neither side can score a hit.");
            }
            // Rounds where nobody hits change nothing, so divide them out.
            let scale = p / (1.0 - stall);
            for l in 0..from_d.len() {
                for k in 0..from_a.len() {
                    if k == 0 && l == 0 {
                        continue;
                    }
                    grid[i + l][j + k] += scale * from_d[l] * from_a[k];
                }
            }
        }
    }
}

fn resolve(
    attacker: &Combatant,
    defender: &Combatant,
    fleets_a: &FleetDistribution,
    fleets_d: &FleetDistribution,
) -> CombatOdds {
    let mut attacker_wins = 0.0;
    let mut defender_wins = 0.0;
    let mut draw = 0.0;
    let mut survivors_a: IndexMap<String, FleetOutcome> = IndexMap::new();
    let mut survivors_d: IndexMap<String, FleetOutcome> = IndexMap::new();
    let record = |into: &mut IndexMap<String, FleetOutcome>, fleet: &Fleet, p: f64| {
        let key = fleet_key(fleet);
        match into.get_mut(&key) {
            Some(entry) => entry.probability += p,
            None => {
                let Fleet { units, damaged } = trimmed(fleet);
                into.insert(key, FleetOutcome { units, damaged, probability: p });
            }
        }
    };

    for (a_fleet, a_p) in fleets_a.values() {
        for (d_fleet, d_p) in fleets_d.values() {
            solve_grid(attacker, defender, a_fleet, d_fleet, |fa, fd, p| {
                let prob = a_p * d_p * p;
                let alive_a = fleet_size(fa, attacker.eligible) > 0;
                let alive_d = fleet_size(fd, defender.eligible) > 0;
                if alive_a {
                    record(&mut survivors_a, fa, prob);
                }
                if alive_d {
                    record(&mut survivors_d, fd, prob);
                }
                if alive_a {
                    attacker_wins += prob;
                } else if alive_d {
                    defender_wins += prob;
                } else {
                    draw += prob;
                }
            });
        }
    }
    let sorted = |m: IndexMap<String, FleetOutcome>| {
        let mut list: Vec<FleetOutcome> = m.into_values().collect();
        list.sort_by(|x, y| {
            (y.probability - x.probability).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        list
    };
    CombatOdds {
        attacker_wins,
        defender_wins,
        draw,
        attacker_survivors: sorted(survivors_a),
        defender_survivors: sorted(survivors_d),
    }
}

fn trimmed(fleet: &Fleet) -> Fleet {
    let mut units = UnitCounts::new();
    let mut damaged = UnitCounts::new();
    for kind in types_in(&fleet.units) {
        units.insert(kind, fleet.units[&kind]);
        let d = fleet.damaged.get(&kind).copied().unwrap_or(0);
        if d != 0 {
            damaged.insert(kind, d);
        }
    }
    Fleet { units, damaged }
}

// --- Public API ------------------------------------------------------------

fn all_expansions() -> Vec<Expansion> {
    EXPANSIONS.iter().map(|e| e.0).collect()
}

fn is_fighter(kind: UnitType) -> bool {
    kind == UnitType::Fighter
}

/// Odds of a space combat: SPACE CANNON offense, then ANTI-FIGHTER BARRAGE,
/// then rounds of combat until one side has no ships left.
pub fn space_combat_odds(attacker_input: &OddsSide, defender_input: &OddsSide, options: &OddsOptions) -> CombatOdds {
    let expansions = options.expansions.clone().unwrap_or_else(all_expansions);
    let attacker = side_of(attacker_input, &expansions);
    let defender = side_of(defender_input, &expansions);
    let ships = |fleet: &Fleet| -> Fleet {
        let mut units = UnitCounts::new();
        for kind in types_in(&fleet.units).into_iter().filter(|&t| is_ship(t)) {
            units.insert(kind, fleet.units[&kind]);
        }
        Fleet { units, damaged: fleet.damaged.clone() }
    };
    let mut fleets_a = certain(ships(&attacker.fleet));
    let mut fleets_d = certain(ships(&defender.fleet));

    // SPACE CANNON offense. Antimass Deflectors make the target harder to hit.
    let cannon = |shooter: &Side, target: &Side| {
        roll_distribution(
            shooter,
            &shooter.support,
            Ability::SpaceCannon,
            |_| true,
            Some(if target.technologies.iter().any(|t| t == "amd") { -1 } else { 0 }),
            Some(plasma_scoring(shooter)),
        )
    };
    let cannon_at_a = cannon(&defender, &attacker);
    let cannon_at_d = cannon(&attacker, &defender);
    fleets_a = apply_distribution(&attacker, &fleets_a, &cannon_at_a, is_ship, true);
    fleets_d = apply_distribution(&defender, &fleets_d, &cannon_at_d, is_ship, true);

    // ANTI-FIGHTER BARRAGE, rolled by whatever survived the cannons.
    let barrage = |shooter_side: &Side, shooters: &FleetDistribution, target: &Side, targets: &FleetDistribution| {
        let mut out = FleetDistribution::new();
        for (fleet, p) in shooters.values() {
            let hits = roll_distribution(shooter_side, &fleet.units, Ability::Afb, |_| true, None, None);
            for (key, (entry_fleet, entry_p)) in apply_distribution(target, targets, &hits, is_fighter, false) {
                match out.get_mut(&key) {
                    Some(existing) => existing.1 += p * entry_p,
                    None => {
                        out.insert(key, (entry_fleet, p * entry_p));
                    }
                }
            }
        }
        out
    };
    // Both barrages are simultaneous, so each uses the other's pre-barrage fleet.
    let after_a = barrage(&defender, &fleets_d, &attacker, &fleets_a);
    let after_d = barrage(&attacker, &fleets_a, &defender, &fleets_d);

    resolve(
        &Combatant { side: &attacker, eligible: is_ship, modifier: 0 },
        &Combatant { side: &defender, eligible: is_ship, modifier: if options.nebula == Some(true) { 1 } else { 0 } },
        &after_a,
        &after_d,
    )
}

/// Odds of a ground combat on one planet: BOMBARDMENT (unless a PLANETARY
/// SHIELD stops it), SPACE CANNON defense, then rounds of combat. `nebula`
/// is not read.
pub fn ground_combat_odds(attacker_input: &OddsSide, defender_input: &OddsSide, options: &OddsOptions) -> CombatOdds {
    let expansions = options.expansions.clone().unwrap_or_else(all_expansions);
    let attacker = side_of(attacker_input, &expansions);
    let defender = side_of(defender_input, &expansions);
    let ground = |fleet: &Fleet| -> Fleet {
        let mut units = UnitCounts::new();
        for kind in types_in(&fleet.units).into_iter().filter(|&t| is_ground_force(t)) {
            units.insert(kind, fleet.units[&kind]);
        }
        Fleet { units, damaged: fleet.damaged.clone() }
    };
    let mut fleets_a = certain(ground(&attacker.fleet));
    let mut fleets_d = certain(ground(&defender.fleet));

    let shielded = types_in(&defender.support)
        .into_iter()
        .any(|t| defender.stats(t).and_then(|u| u.planetary_shield).unwrap_or(false))
        && !types_in(&attacker.support)
            .into_iter()
            .any(|t| attacker.stats(t).and_then(|u| u.disables_planetary_shield).unwrap_or(false));
    if !shielded {
        let bombardment = roll_distribution(
            &attacker,
            &attacker.support,
            Ability::Bombardment,
            |_| true,
            None,
            Some(plasma_scoring(&attacker)),
        );
        fleets_d = apply_distribution(&defender, &fleets_d, &bombardment, is_ground_force, true);
    }

    let cannon_defense = roll_distribution(
        &defender,
        &defender.support,
        Ability::SpaceCannon,
        |_| true,
        Some(if attacker.technologies.iter().any(|t| t == "amd") { -1 } else { 0 }),
        Some(plasma_scoring(&defender)),
    );
    fleets_a = apply_distribution(&attacker, &fleets_a, &cannon_defense, is_ground_force, true);

    resolve(
        &Combatant { side: &attacker, eligible: is_ground_force, modifier: 0 },
        &Combatant { side: &defender, eligible: is_ground_force, modifier: 0 },
        &fleets_a,
        &fleets_d,
    )
}
