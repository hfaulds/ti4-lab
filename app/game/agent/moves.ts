/**
 * Movement the agent chooses for itself, beyond the planner's one plan:
 * repositioning moves the planner sees no gain in (defending a system,
 * staging next to Mecatol Rex, working towards a positional objective,
 * becoming neighbours), and, once a system is activated, variants of the
 * planner's movement and landings. Every move here is played against the
 * engine before it is offered, and none leaves units behind to be lost.
 */
import { PlayerId } from "~/types";
import { isGroundForce, isShip, objectivesById } from "../data";
import { CargoPickup, GameAction, ShipMove } from "../actions";
import { GameState, SystemKey, UnitCounts, UnitType } from "../types";
import {
  adjacentSystems,
  capacityIn,
  dockFighterAllowance,
  findRoute,
  fleetLimit,
  MECATOL_REX,
  moveRulesFor,
  neighborsOf,
  nonFighterShips,
  otherShipOwners,
  presence,
  systemsWithShips,
} from "../engine/board";
import { countOf, openPrompts, totalUnits, unitOf, unitTypes } from "../engine/helpers";
import { applyAction } from "../engine/index";
import { chasesPosition, goalsOf, POSITION_GOALS } from "./goals";
import { findPayment, NO_RESERVATION } from "./payment";
import { systemLabel } from "./describe";
import { shipsReaching } from "./reach";
import { bestPlan, oneShipMove, reachBy, scriptedMove } from "./scriptedBot";

export type MoveShips = Extract<GameAction, { type: "MOVE_SHIPS" }>;
type Landing = Extract<GameAction, { type: "COMMIT_GROUND_FORCES" }>;

/** A move into a system the planner would not activate, and what it is for. */
export type Reposition = {
  system: SystemKey;
  move: MoveShips;
  /** Why the move is worth making, in words, e.g. "Stage next to Mecatol Rex". */
  purpose: string;
};

/** Repositions offered on one turn, and of each purpose. */
export const MAX_REPOSITIONS = 6;
const PER_PURPOSE = 2;
/** Movement or landing variants offered besides the planner's own. */
const MAX_VARIANTS = 5;
const CUSTODIANS_COST = 6;

const moveShips = (moves: ShipMove[], cargo: CargoPickup[]): MoveShips => ({
  type: "MOVE_SHIPS",
  moves: moves.filter((m) => Object.values(m.ships).some((n) => n)),
  cargo: cargo.filter((c) => Object.values(c.units).some((n) => n)),
});

const capacityOf = (state: GameState, seat: PlayerId, ships: UnitCounts) =>
  Object.entries(ships).reduce(
    (sum, [type, count]) => sum + (unitOf(state, seat, type as UnitType)?.capacity ?? 0) * (count ?? 0),
    0,
  );

const count = (units: UnitCounts) => Object.values(units).reduce<number>((sum, n) => sum + (n ?? 0), 0);

/**
 * A key for what a move does, whatever order its parts are listed in, so
 * that moves which differ only in how they are written count as one.
 */
export function actionKey(action: GameAction) {
  if (action.type === "MOVE_SHIPS") {
    const parts = new Map<string, number>();
    const add = (key: string, n = 0) => n && parts.set(key, (parts.get(key) ?? 0) + n);
    for (const m of action.moves) {
      for (const [type, n] of Object.entries(m.ships)) add(`ship ${m.from} ${type}${m.gravityDrive ? " gd" : ""}`, n);
    }
    for (const c of action.cargo) {
      for (const [type, n] of Object.entries(c.units)) add(`cargo ${c.system} ${c.planet ?? ""} ${type}`, n);
    }
    return JSON.stringify([...parts].sort());
  }
  if (action.type === "COMMIT_GROUND_FORCES") {
    const parts = action.landings.flatMap((l) =>
      Object.entries(l.units).filter(([, n]) => n).map(([type, n]) => `${l.planet} ${type} ${n}`),
    );
    return JSON.stringify(parts.sort());
  }
  return JSON.stringify(action);
}

/**
 * Whether a move is legal now and keeps everything it leaves behind: the
 * engine returns fighters and ground forces left without capacity to
 * reinforcements, which a move the agent chose should never do unseen.
 */
export function keepsEverything(state: GameState, seat: PlayerId, move: MoveShips) {
  const result = applyAction(state, seat, move);
  if (!result.ok) return false;
  for (const from of new Set(move.moves.map((m) => m.from))) {
    const ships = move.moves.filter((m) => m.from === from).reduce((n, m) => n + count(m.ships), 0);
    const lifted = move.cargo.filter((c) => c.system === from && !c.planet).reduce((n, c) => n + count(c.units), 0);
    const expected = totalUnits(state.systems[from].space[seat]) - ships - lifted;
    if (totalUnits(result.state.systems[from].space[seat]) < expected) return false;
  }
  return true;
}

/**
 * Every ship that can reach `target` on its own move, up to the fleet
 * pool, with the fighters and ground forces in space it can carry; with
 * `planets`, also ground forces from the seat's planets, leaving one on
 * each so none is left open to anyone who lands.
 */
function fleetInto(
  state: GameState,
  seat: PlayerId,
  target: SystemKey,
  options: { planets: boolean; warshipsOnly?: boolean },
): MoveShips | undefined {
  const rules = moveRulesFor(state, seat, target);
  let room = Math.max(0, fleetLimit(state, seat) - nonFighterShips(state, target, seat));
  const distance = (key: SystemKey) => findRoute(state, key, 4, rules)?.path.length ?? Infinity;
  const origins = systemsWithShips(state, seat)
    .filter((s) => s.key !== target && !s.commandTokens.includes(seat))
    .sort((a, b) => distance(a.key) - distance(b.key) || a.key - b.key);
  const moves: ShipMove[] = [];
  const cargo: CargoPickup[] = [];
  for (const origin of origins) {
    if (room <= 0) break;
    const group = origin.space[seat];
    const ships: UnitCounts = {};
    for (const type of unitTypes(group)) {
      if (!isShip(type) || type === "fighter") continue;
      if (options.warshipsOnly && type === "carrier") continue;
      if (reachBy(state, seat, origin.key, type, rules) !== "move") continue;
      const n = Math.min(countOf(group, type), room);
      if (n <= 0) continue;
      ships[type] = n;
      room -= n;
    }
    if (count(ships) === 0) continue;
    let lift = capacityOf(state, seat, ships);
    const pickups: CargoPickup[] = [];
    for (const type of ["fighter", "infantry", "mech"] as UnitType[]) {
      const n = Math.min(lift, countOf(group, type));
      if (n <= 0) continue;
      pickups.push({ system: origin.key, units: { [type]: n } });
      lift -= n;
    }
    // What stays in space must still fit what stays behind.
    const leftInSpace =
      totalUnits(group, (t) => t === "fighter" || isGroundForce(t)) - pickups.reduce((n, p) => n + count(p.units), 0);
    const roomLeft = capacityIn(state, origin.key, seat) - capacityOf(state, seat, ships) + dockFighterAllowance(state, origin.key, seat);
    if (leftInSpace > roomLeft) {
      room += count(ships);
      continue;
    }
    if (options.planets) {
      for (const name of origin.planets.filter((p) => state.planets[p].controller === seat)) {
        const units = state.planets[name].units[seat];
        let spare = totalUnits(units, isGroundForce) - 1;
        for (const type of ["infantry", "mech"] as UnitType[]) {
          const n = Math.min(lift, spare, countOf(units, type));
          if (n <= 0) continue;
          pickups.push({ system: origin.key, planet: name, units: { [type]: n } });
          lift -= n;
          spare -= n;
        }
      }
    }
    moves.push({ from: origin.key, ships });
    cargo.push(...pickups);
  }
  return moves.length ? moveShips(moves, cargo) : undefined;
}

/** The cheapest single ship that can move into `target`, as a move. */
function loneShip(state: GameState, seat: PlayerId, target: SystemKey): MoveShips | undefined {
  const plan = oneShipMove(state, seat, target, () => 1);
  return plan ? moveShips(plan.moves, []) : undefined;
}

/**
 * Plays the activation of `system` forward to its movement step (others'
 * answers to the activation as the planner would give them) and checks
 * the move there.
 */
export function movesAfterActivating(state: GameState, seat: PlayerId, system: SystemKey, move: MoveShips) {
  const activated = applyAction(state, seat, { type: "ACTIVATE_SYSTEM", system });
  if (!activated.ok) return false;
  let current = activated.state;
  for (let i = 0; i < 20 && openPrompts(current).length > 0; i++) {
    const next = scriptedMove(current);
    if (!next) return false;
    const result = applyAction(current, next.player, next.action);
    if (!result.ok) return false;
    current = result.state;
  }
  const tactical = current.tactical;
  if (tactical?.step !== "movement" || tactical.system !== system || openPrompts(current).length > 0) return false;
  return keepsEverything(current, seat, move);
}

/** Systems the seat may move into without a fight: none of anyone else's ships, no token of its own. */
const open = (state: GameState, seat: PlayerId, key: SystemKey) =>
  !state.systems[key].commandTokens.includes(seat) && otherShipOwners(state.systems[key], seat).length === 0;

/** Planets in `key` that are not the seat's: moving ground forces there could take them. */
const takeable = (state: GameState, seat: PlayerId, key: SystemKey) =>
  state.systems[key].planets.some((p) => state.planets[p].controller !== seat);

const shipList = (ships: Partial<Record<string, number>>) =>
  Object.entries(ships)
    .filter(([, n]) => n)
    .map(([t, n]) => `${n} ${t}`)
    .join(", ");

/** Own systems other players' ships could reach, with whose ships, home first. */
function defenceTargets(state: GameState, seat: PlayerId) {
  const home = state.players[seat].home;
  return Object.values(state.systems)
    .filter((s) => s.key === home || s.planets.some((p) => state.planets[p].controller === seat))
    .filter((s) => open(state, seat, s.key))
    .map((s) => {
      const threats = state.seating
        .filter((o) => o !== seat && !state.players[o].eliminated)
        .map((o) => ({ player: o, ships: shipsReaching(state, o, s.key) }))
        .filter((t) => count(t.ships as UnitCounts) > 0);
      return { key: s.key, threats, size: threats.reduce((n, t) => n + count(t.ships as UnitCounts), 0) };
    })
    .filter((t) => t.threats.length > 0)
    .sort((a, b) => Number(b.key === home) - Number(a.key === home) || b.size - a.size || a.key - b.key);
}

function defend(state: GameState, seat: PlayerId): Reposition[] {
  return defenceTargets(state, seat).flatMap((target) => {
    const move = fleetInto(state, seat, target.key, { planets: false });
    if (!move) return [];
    const who = target.threats.map((t) => `P${t.player}'s ${shipList(t.ships)}`).join(" and ");
    return [{ system: target.key, move, purpose: `Defend a system of yours that ${who} could reach` }];
  });
}

function mecatol(state: GameState, seat: PlayerId): Reposition[] {
  const center = state.planets[MECATOL_REX]?.system;
  if (center === undefined) return [];
  const holder = state.planets[MECATOL_REX].controller;
  const status = state.custodians
    ? "custodians token still on it"
    : holder === seat
      ? "yours"
      : holder !== undefined
        ? `held by P${holder}`
        : "nobody holds it";
  return adjacentSystems(state, center)
    .filter((key) => open(state, seat, key) && totalUnits(state.systems[key].space[seat]) === 0)
    .flatMap((key) => {
      const move = fleetInto(state, seat, key, { planets: !takeable(state, seat, key) });
      return move ? [{ key, move }] : [];
    })
    .sort((a, b) => moveSize(b.move) - moveSize(a.move) || a.key - b.key)
    .map(({ key, move }) => ({
      system: key,
      move,
      purpose: `Stage next to Mecatol Rex (${status})`,
    }));
}

const moveSize = (move: MoveShips) => move.moves.reduce((n, m) => n + count(m.ships), 0);

function objectives(state: GameState, seat: PlayerId): Reposition[] {
  if (!chasesPosition(state, seat)) return [];
  const fleets = systemsWithShips(state, seat).map((s) => s.key);
  const goals = goalsOf(state, seat).filter((g) => g in POSITION_GOALS);
  return Object.values(state.systems)
    .filter((s) => s.onBoard && open(state, seat, s.key) && totalUnits(s.space[seat]) === 0)
    .map((s) => {
      const after = [...fleets, s.key];
      const helped = goals.filter(
        (g) => POSITION_GOALS[g](state, seat, after) > POSITION_GOALS[g](state, seat, fleets),
      );
      return { key: s.key, helped };
    })
    .filter((t) => t.helped.length > 0)
    .sort((a, b) => b.helped.length - a.helped.length || a.key - b.key)
    .flatMap(({ key, helped }) => {
      const move = loneShip(state, seat, key);
      if (!move) return [];
      const names = helped.map((g) => objectivesById[g]?.name ?? g).join(" and ");
      return [{ system: key, move, purpose: `Work towards ${names}` }];
    });
}

function neighbours(state: GameState, seat: PlayerId): Reposition[] {
  const already = neighborsOf(state, seat);
  const occupied = new Set(state.seating.filter((o) => o !== seat).flatMap((o) => presence(state, o)));
  const mine = new Set(presence(state, seat));
  return state.seating
    .filter((o) => o !== seat && !already.includes(o) && !state.players[o].eliminated)
    .flatMap((other) => {
      const targets = [...new Set(presence(state, other).flatMap((k) => adjacentSystems(state, k)))]
        .filter((k) => !occupied.has(k) && !mine.has(k) && open(state, seat, k))
        .sort((a, b) => a - b);
      for (const key of targets) {
        const move = loneShip(state, seat, key);
        if (move) return [{ system: key, move, purpose: `Become neighbours with P${other}, so you can trade` }];
      }
      return [];
    });
}

/**
 * Repositioning moves on the seat's own turn, by purpose: defending its
 * systems, staging next to Mecatol Rex, positional objectives, then new
 * neighbours. Systems in `skip` (already on the menu) are left out.
 */
export function repositions(state: GameState, seat: PlayerId, skip: Set<SystemKey> = new Set()): Reposition[] {
  const player = state.players[seat];
  if (state.phase !== "action" || state.tactical || state.activePlayer !== seat || player.pools.tactic === 0) return [];
  if (openPrompts(state).length > 0) return [];
  const chosen: Reposition[] = [];
  const used = new Set(skip);
  for (const purpose of [defend, mecatol, objectives, neighbours]) {
    let taken = 0;
    for (const r of purpose(state, seat)) {
      if (taken >= PER_PURPOSE || chosen.length >= MAX_REPOSITIONS) break;
      if (used.has(r.system)) continue;
      if (!movesAfterActivating(state, seat, r.system, r.move)) continue;
      used.add(r.system);
      chosen.push(r);
      taken++;
    }
  }
  return chosen;
}

// --- After activating ------------------------------------------------------------

/** The move with each origin's cargo cut to what its moving ships can carry. */
function fitted(state: GameState, seat: PlayerId, moves: ShipMove[], cargo: CargoPickup[]): MoveShips {
  const room = new Map<SystemKey, number>();
  for (const m of moves) room.set(m.from, (room.get(m.from) ?? 0) + capacityOf(state, seat, m.ships));
  const target = state.tactical!.system;
  const kept = cargo.flatMap((c) => {
    if (c.system === target) return [c];
    let left = room.get(c.system) ?? 0;
    const units: UnitCounts = {};
    for (const [type, n] of Object.entries(c.units) as [UnitType, number][]) {
      const taken = Math.min(left, n);
      if (taken > 0) units[type] = taken;
      left -= taken;
    }
    room.set(c.system, left);
    return count(units) ? [{ ...c, units }] : [];
  });
  return moveShips(moves, kept);
}

/** The most expensive ship among `ships`: the one worth keeping back. */
function strongest(state: GameState, seat: PlayerId, ships: UnitCounts) {
  return (Object.keys(ships) as UnitType[])
    .filter((t) => t !== "fighter" && ships[t])
    .sort((a, b) => (unitOf(state, seat, b)?.cost ?? 0) - (unitOf(state, seat, a)?.cost ?? 0) || a.localeCompare(b))[0];
}

/**
 * Other ways to move into the active system than the planner's plan: each
 * fleet in it left where it is, one ship kept back where a whole fleet
 * would leave, attacking without the carriers, everything that can reach,
 * and a single ship. Legal and losing nothing; the caller removes repeats.
 */
export function movementVariants(state: GameState, seat: PlayerId): MoveShips[] {
  const tactical = state.tactical;
  if (!tactical || tactical.player !== seat || tactical.step !== "movement" || openPrompts(state).length > 0) return [];
  const key = tactical.system;
  const plan = bestPlan(state, seat, key);
  const attack = otherShipOwners(state.systems[key], seat).length > 0;
  const variants: MoveShips[] = [];
  if (plan) {
    const origins = [...new Set(plan.moves.map((m) => m.from))];
    if (origins.length > 1) {
      for (const origin of origins) {
        variants.push(fitted(state, seat, plan.moves.filter((m) => m.from !== origin), plan.cargo));
      }
    }
    for (const origin of origins) {
      const leaving = plan.moves.filter((m) => m.from === origin).reduce((n, m) => n + count(m.ships) - (m.ships.fighter ?? 0), 0);
      if (leaving < 2 || leaving < nonFighterShips(state, origin, seat)) continue;
      const all = plan.moves.filter((m) => m.from === origin).reduce<UnitCounts>((sum, m) => {
        for (const [t, n] of Object.entries(m.ships)) sum[t as UnitType] = (sum[t as UnitType] ?? 0) + (n ?? 0);
        return sum;
      }, {});
      const keep = strongest(state, seat, all);
      if (!keep) continue;
      let done = false;
      const moves = plan.moves.map((m) => {
        if (done || m.from !== origin || !m.ships[keep]) return m;
        done = true;
        return { ...m, ships: { ...m.ships, [keep]: m.ships[keep]! - 1 } };
      });
      variants.push(fitted(state, seat, moves, plan.cargo));
    }
  }
  if (attack) {
    const warships = fleetInto(state, seat, key, { planets: false, warshipsOnly: true });
    if (warships) variants.push(warships);
  }
  const all = fleetInto(state, seat, key, { planets: takeable(state, seat, key) });
  if (all) variants.push(all);
  if (!attack) {
    const lone = loneShip(state, seat, key);
    if (lone) variants.push(lone);
  }
  const seen = new Set<string>();
  return variants
    .filter((v) => {
      const k = actionKey(v);
      if (seen.has(k) || v.moves.length === 0) return false;
      seen.add(k);
      return keepsEverything(state, seat, v);
    })
    .slice(0, MAX_VARIANTS);
}

/**
 * Other places to land than the planner's: everything on each planet
 * that is not the seat's, and keeping everything aboard. Mecatol Rex is
 * offered only when the custodians token can be paid for.
 */
export function landingVariants(state: GameState, seat: PlayerId): Landing[] {
  const tactical = state.tactical;
  if (!tactical || tactical.player !== seat || tactical.step !== "commit" || openPrompts(state).length > 0) return [];
  const space = state.systems[tactical.system].space[seat];
  const units: UnitCounts = {};
  for (const type of ["infantry", "mech"] as UnitType[]) if (countOf(space, type)) units[type] = countOf(space, type);
  if (count(units) === 0) return [];
  const variants: Landing[] = [];
  for (const planet of state.systems[tactical.system].planets) {
    if (state.planets[planet].controller === seat) continue;
    let custodians;
    if (planet === MECATOL_REX && state.custodians) {
      custodians = findPayment(state, seat, CUSTODIANS_COST, "influence", NO_RESERVATION);
      if (!custodians) continue;
    }
    variants.push({ type: "COMMIT_GROUND_FORCES", landings: [{ planet, units }], ...(custodians ? { custodians } : {}) });
  }
  if (variants.length === 0) return [];
  variants.push({ type: "COMMIT_GROUND_FORCES", landings: [] });
  return variants.filter((v) => applyAction(state, seat, v).ok).slice(0, MAX_VARIANTS);
}

/**
 * What the agent is deciding at a tactical step it chooses for itself:
 * the ships to move, or where ground forces land. Empty at other times.
 */
export function describeStep(state: GameState, seat: PlayerId): string {
  const tactical = state.tactical;
  if (!tactical || tactical.player !== seat || openPrompts(state).length > 0) return "";
  const where = systemLabel(state, tactical.system);
  if (tactical.step === "movement") {
    return `## This decision\nYou activated ${where}. Choose which ships move in and what they carry. ` +
      "The first option is the planner's own plan; the others are its variants.";
  }
  if (tactical.step === "commit") {
    return `## This decision\nChoose where the ground forces in space at ${where} land, or keep them aboard. ` +
      "The first option is the planner's own landing.";
  }
  return "";
}
