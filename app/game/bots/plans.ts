/**
 * Candidate moves for the scorer bot: plain code that proposes a handful of
 * sensible options for each decision, which the bot then compares by
 * simulating them and scoring the results.
 */
import { produce as immer } from "immer";
import { PlayerId } from "~/types";
import { isGroundForce, isShip, objectivesById } from "../data";
import { UnitCounts, UnitType } from "../data/types";
import {
  GameAction,
  ObjectivePayment,
  ProductionOrder,
  Research,
  StrategicPayload,
  StructurePlacement,
} from "../actions";
import {
  adjacentSystems,
  controlledPlanets,
  findRoute,
  isHomeSystem,
  MECATOL_REX,
  moveRulesFor,
  nonFighterShips,
  otherShipOwners,
  planetInfluence,
  planetResources,
  systemsWithShips,
} from "../engine/board";
import {
  paymentValue,
  productionCapacity,
  productionCost,
} from "../engine/economy";
import {
  COMMAND_TOKEN_LIMIT,
  countOf,
  tokensOnBoard,
  totalTokens,
  unitOf,
  unitsAvailable,
  unitTypes,
} from "../engine/helpers";
import {
  objectiveProgress,
  ObjectiveStatus,
  objectiveStatus,
  scorableObjectives,
} from "../engine/objectives";
import { OddsSide, spaceCombatOdds } from "../engine/odds";
import { findPayment } from "../engine/payment";
import { fleetPoolLimit, strategyKind } from "../engine/strategic";
import {
  missingPrerequisites,
  researchableTechnologies,
} from "../engine/technology";
import {
  CommandPools,
  GameState,
  Payment,
  Prompt,
  SystemKey,
  SystemState,
  UnitGroup,
} from "../types";

type Cost = NonNullable<ObjectiveStatus["cost"]>;

const NO_PAYMENT: Payment = { planets: [], tradeGoods: 0 };
const CUSTODIANS_COST = 6;
/** How many tokens the bot fills its fleet and strategy pools to; the rest go to tactics. */
export type TokenTargets = { fleet: number; strategy: number };
export const DEFAULT_TOKEN_TARGETS: TokenTargets = { fleet: 4, strategy: 1 };

const groundForces = (group: Parameters<typeof countOf>[0]) =>
  countOf(group, "infantry") + countOf(group, "mech");

const worthOf = (state: GameState, planet: string) =>
  planetResources(state, planet) + planetInfluence(state, planet);

// --- Payments ---------------------------------------------------------------

/** The state as it would be once a payment is spent, for chaining payments. */
function afterSpending(state: GameState, id: PlayerId, payment: Payment) {
  return immer(state, (draft) => {
    for (const name of payment.planets) draft.planets[name].exhausted = true;
    draft.players[id].tradeGoods -= payment.tradeGoods;
  });
}

/** How to pay an objective's cost, if the player can. */
export function objectivePayment(
  state: GameState,
  id: PlayerId,
  cost: Cost,
): ObjectivePayment | undefined {
  const player = state.players[id];
  const payment: ObjectivePayment = {};
  let current = state;
  if (cost.tradeGoods) {
    if (player.tradeGoods < cost.tradeGoods) return undefined;
    payment.tradeGoods = cost.tradeGoods;
    current = afterSpending(current, id, {
      planets: [],
      tradeGoods: cost.tradeGoods,
    });
  }
  for (const currency of ["resources", "influence"] as const) {
    const amount = cost[currency];
    if (!amount) continue;
    const paid = findPayment(current, id, amount, currency);
    if (!paid) return undefined;
    payment[currency] = paid;
    current = afterSpending(current, id, paid);
  }
  if (cost.tokens) {
    const strategy = Math.min(cost.tokens, player.pools.strategy);
    const tactic = cost.tokens - strategy;
    if (tactic > player.pools.tactic) return undefined;
    payment.tokens = { tactic, strategy };
  }
  if (cost.actionCards) {
    if (player.actionCards.length < cost.actionCards) return undefined;
    payment.actionCards = player.actionCards.slice(0, cost.actionCards);
  }
  if (cost.relicFragments) {
    if (player.relicFragments.length < cost.relicFragments) return undefined;
    payment.relicFragments = player.relicFragments.slice(
      0,
      cost.relicFragments,
    );
  }
  return payment;
}

type ScoringOption = {
  objective: string;
  points: number;
  payment?: ObjectivePayment;
};

/** Objectives the player can score in this phase, most points first. */
export function scoringOptions(
  state: GameState,
  id: PlayerId,
  phase: "status" | "action",
): ScoringOption[] {
  const options: ScoringOption[] = [];
  for (const objective of scorableObjectives(state, id, phase)) {
    const status = objectiveStatus(state, id, objective);
    if (status.met !== true) continue;
    const points = objectivesById[objective]?.points ?? 1;
    if (!status.cost) {
      options.push({ objective, points });
      continue;
    }
    const payment = objectivePayment(state, id, status.cost);
    if (payment) options.push({ objective, points, payment });
  }
  return options.sort((a, b) => b.points - a.points);
}

/** Every way to answer the status phase's scoring prompt, best first. */
export function scoringActions(state: GameState, id: PlayerId): GameAction[] {
  const secrets = new Set(state.players[id].secretObjectives);
  const options = scoringOptions(state, id, "status");
  const publics = [
    ...options.filter((o) => !secrets.has(o.objective)),
    undefined,
  ];
  const secretOptions = [
    ...options.filter((o) => secrets.has(o.objective)),
    undefined,
  ];
  // Two payments can draw on the same planets or goods: an unaffordable pair
  // is rejected by the engine and the next option is tried.
  const pairs = publics.flatMap((pub) =>
    secretOptions.map((secret) => ({ pub, secret })),
  );
  pairs.sort(
    (a, b) =>
      (b.pub?.points ?? 0) +
      (b.secret?.points ?? 0) -
      ((a.pub?.points ?? 0) + (a.secret?.points ?? 0)),
  );
  return pairs.map(({ pub, secret }) => ({
    type: "SCORE_OBJECTIVES",
    publicObjective: pub?.objective,
    secretObjective: secret?.objective,
    payment: pub ? pub.payment : secret?.payment,
    secretPayment: pub ? secret?.payment : undefined,
  }));
}

// --- Command tokens ---------------------------------------------------------

/** Pools after gaining tokens: strategy, then fleet, up to targets; the rest to tactics. */
export function poolsAfterGaining(
  state: GameState,
  id: PlayerId,
  gained: number,
  targets: TokenTargets = DEFAULT_TOKEN_TARGETS,
): CommandPools {
  const player = state.players[id];
  const room =
    COMMAND_TOKEN_LIMIT - totalTokens(player) - tokensOnBoard(state, id);
  const received = Math.max(0, Math.min(gained, room));
  const pools = { ...player.pools };
  const fleetTarget = Math.min(targets.fleet, fleetPoolLimit(state));
  for (let i = 0; i < received; i++) {
    if (pools.strategy < targets.strategy) pools.strategy++;
    else if (pools.fleet < fleetTarget) pools.fleet++;
    else pools.tactic++;
  }
  const limit = fleetPoolLimit(state);
  if (pools.fleet > limit) {
    pools.tactic += pools.fleet - limit;
    pools.fleet = limit;
  }
  return pools;
}

// --- Objectives aimed for ---------------------------------------------------

/**
 * How strongly technology and tactical target choices lean towards objectives
 * the player could score: 1 as tested, 0 ignores them.
 */
export const DEFAULT_AIM = 1;
/** Score per point of objective progress a researched technology adds. */
const TECH_OBJECTIVE_BONUS = 4;
/** Target score per point of objective progress a ship in a system adds. */
const SYSTEM_OBJECTIVE_BONUS = 6;

/** Status-phase objectives the player could still score that measure progress. */
function measuredObjectives(state: GameState, id: PlayerId) {
  return scorableObjectives(state, id, "status").filter(
    (objective) => objectiveProgress(state, id, objective) !== undefined,
  );
}

/** Points of objective progress `after` has over `before`, counting only the objectives given. */
function progressGain(
  before: GameState,
  after: GameState,
  id: PlayerId,
  objectives: string[],
) {
  let gain = 0;
  for (const objective of objectives) {
    const fraction = (state: GameState) => {
      const progress = objectiveProgress(state, id, objective)!;
      return Math.min(1, progress.have / progress.need);
    };
    const points = objectivesById[objective]?.points ?? 1;
    gain += points * (fraction(after) - fraction(before));
  }
  return gain;
}

/** The state with one more of the player's destroyers in a system's space: cheap, untouched elsewhere. */
function withShipIn(state: GameState, id: PlayerId, key: SystemKey): GameState {
  const system = state.systems[key];
  const group = system.space[id] ?? {};
  const stack = group.destroyer ?? { count: 0, damaged: 0 };
  return {
    ...state,
    systems: {
      ...state.systems,
      [key]: {
        ...system,
        space: {
          ...system.space,
          [id]: { ...group, destroyer: { ...stack, count: stack.count + 1 } },
        },
      },
    },
  };
}

/** The state with a technology added to the player's: cheap, untouched elsewhere. */
function withTechnology(
  state: GameState,
  id: PlayerId,
  tech: string,
): GameState {
  const player = state.players[id];
  return {
    ...state,
    players: {
      ...state.players,
      [id]: { ...player, technologies: [...player.technologies, tech] },
    },
  };
}

// --- Technology -------------------------------------------------------------

/** Technologies the player can research now without skips, best guess first. */
export function technologyChoices(
  state: GameState,
  id: PlayerId,
  aim = DEFAULT_AIM,
): string[] {
  const aimed = aim ? measuredObjectives(state, id) : [];
  return researchableTechnologies(state, id)
    .filter((tech) => missingPrerequisites(state, id, tech.id).length === 0)
    .map((tech) => ({
      id: tech.id,
      // Technologies with more prerequisites are generally stronger; those
      // that advance an objective, such as a second faction technology, more so.
      score:
        tech.prerequisites.length -
        (tech.unitUpgrade ? 0.5 : 0) +
        aim *
          TECH_OBJECTIVE_BONUS *
          progressGain(state, withTechnology(state, id, tech.id), id, aimed),
    }))
    .sort((a, b) => b.score - a.score || a.id.localeCompare(b.id))
    .map((tech) => tech.id);
}

// --- Tactical actions -------------------------------------------------------

type LandingTarget = {
  planet: string;
  /** Ground forces to commit there. */
  required: number;
  custodians?: Payment;
};

/** Planets in a system the player could take, most valuable first. */
export function landingTargets(
  state: GameState,
  id: PlayerId,
  key: SystemKey,
): LandingTarget[] {
  const targets: LandingTarget[] = [];
  for (const name of state.systems[key].planets) {
    const planet = state.planets[name];
    if (planet.controller === id) continue;
    let custodians: Payment | undefined;
    if (name === MECATOL_REX && state.custodians) {
      custodians = findPayment(state, id, CUSTODIANS_COST, "influence");
      if (!custodians) continue;
    }
    const defenders = state.seating
      .filter((other) => other !== id)
      .reduce((sum, other) => sum + groundForces(planet.units[other]), 0);
    const structures = state.seating
      .filter((other) => other !== id)
      .some((other) => countOf(planet.units[other], "pds") > 0);
    // Outnumber defenders two to one, and allow for space cannon defense.
    const required = 1 + defenders * 2 + (structures ? 1 : 0);
    targets.push({ planet: name, required, custodians });
  }
  return targets.sort(
    (a, b) =>
      (b.custodians ? 20 : 0) +
      worthOf(state, b.planet) -
      ((a.custodians ? 20 : 0) + worthOf(state, a.planet)),
  );
}

/** Systems worth activating, best guess first, before simulating them. */
export function tacticalTargets(
  state: GameState,
  id: PlayerId,
  limit: number,
  attackLimit = ATTACK_TARGETS,
  minOdds = MIN_ATTACK_ODDS,
  aim = DEFAULT_AIM,
): SystemKey[] {
  const candidates = new Set<SystemKey>();
  for (const planet of Object.values(state.planets)) {
    if (countOf(planet.units[id], "spacedock") > 0)
      candidates.add(planet.system);
  }
  for (const system of systemsWithShips(state, id)) {
    candidates.add(system.key);
    for (const near of adjacentSystems(state, system.key)) {
      candidates.add(near);
      for (const far of adjacentSystems(state, near)) candidates.add(far);
    }
  }
  const peaceful: { key: SystemKey; score: number }[] = [];
  const attacks: { key: SystemKey; score: number }[] = [];
  const aimed = aim ? measuredObjectives(state, id) : [];
  for (const key of candidates) {
    const system = state.systems[key];
    if (!system?.onBoard || system.commandTokens.includes(id)) continue;
    // Systems where a ship advances an objective, such as a wormhole or
    // Mecatol Rex for a secret, are worth simulating though they hold no planet.
    let score =
      0.1 +
      aim *
        SYSTEM_OBJECTIVE_BONUS *
        Math.max(0, progressGain(state, withShipIn(state, id, key), id, aimed));
    for (const target of landingTargets(state, id, key)) {
      score += 1 + worthOf(state, target.planet) + (target.custodians ? 20 : 0);
    }
    if (otherShipOwners(system, id).length === 0) {
      // Systems the player can produce in are always worth simulating.
      if (productionCapacity(state, key, id) > 0) score += 1000;
      peaceful.push({ key, score });
      continue;
    }
    if (attackLimit === 0) continue;
    const plan = attackPlan(state, id, key, minOdds);
    if (!plan) continue;
    const enemy = otherShipOwners(system, id)[0];
    attacks.push({
      key,
      score: score + plan.odds * fleetWorth(state, enemy, system.space[enemy]),
    });
  }
  const best = (list: { key: SystemKey; score: number }[], count: number) =>
    list
      .sort((a, b) => b.score - a.score || a.key - b.key)
      .slice(0, count)
      .map((s) => s.key);
  return [...best(peaceful, limit), ...best(attacks, attackLimit)];
}

/** Whether another player has ships in or next to a system. */
function threatenedBy(state: GameState, id: PlayerId, key: SystemKey) {
  return [key, ...adjacentSystems(state, key)].some(
    (near) => otherShipOwners(state.systems[near], id).length > 0,
  );
}

const ESCORT_ORDER: UnitType[] = [
  "destroyer",
  "cruiser",
  "carrier",
  "dreadnought",
];
/** Systems with enemy fleets simulated each turn, besides the peaceful ones. */
const ATTACK_TARGETS = 3;
/** Attack only at these odds or better, unless told otherwise... */
export const MIN_ATTACK_ODDS = 0.6;
/** ...and stop adding ships once the odds reach this. */
const COMFORTABLE_ODDS = 0.9;

type ShipMoves = Extract<GameAction, { type: "MOVE_SHIPS" }>["moves"];
type Cargo = Extract<GameAction, { type: "MOVE_SHIPS" }>["cargo"];

/** Resources' worth of a group of units. */
function fleetWorth(
  state: GameState,
  owner: PlayerId,
  group: UnitGroup | undefined,
) {
  return unitTypes(group).reduce((sum, type) => {
    const unit = unitOf(state, owner, type);
    return (
      sum +
      ((unit?.cost ?? 0) / (unit?.producedPerCost || 1)) * countOf(group, type)
    );
  }, 0);
}

/** Systems the player's ships could move to `target` from, nearest first, with the ship types that reach. */
function originsFor(state: GameState, id: PlayerId, target: SystemKey) {
  return systemsWithShips(state, id)
    .filter((o) => o.key !== target && !o.commandTokens.includes(id))
    .map((origin) => {
      const rules = moveRulesFor(state, id, target, { origin: origin.key });
      const routes = unitTypes(origin.space[id])
        .filter((type) => isShip(type) && type !== "fighter")
        .map((type) => {
          const move = unitOf(state, id, type)?.move;
          return {
            type,
            route: move ? findRoute(state, origin.key, move, rules) : undefined,
          };
        })
        .filter((r) => r.route);
      const movers = routes.map((r) => r.type);
      const distance = Math.min(...routes.map((r) => r.route!.path.length));
      return { origin, movers, distance };
    })
    .filter((o) => o.movers.length > 0)
    .sort((a, b) => a.distance - b.distance || a.origin.key - b.origin.key);
}

/**
 * Ground forces lifted from an origin into `room` capacity, up to `needed`:
 * those already in space first, then from planets, keeping one on planets
 * with structures when enemy ships are near enough to land.
 */
function loadCargo(
  state: GameState,
  id: PlayerId,
  origin: SystemState,
  room: number,
  needed: number,
): { cargo: Cargo; loaded: number } {
  const cargo: Cargo = [];
  let loaded = 0;
  const take = (
    units: UnitGroup | undefined,
    limit: number,
    planet?: string,
  ) => {
    const amount = Math.min(limit, room - loaded, needed - loaded);
    if (amount <= 0) return;
    const infantry = Math.min(amount, countOf(units, "infantry"));
    const lifted: UnitCounts = {};
    if (infantry) lifted.infantry = infantry;
    if (amount - infantry) lifted.mech = amount - infantry;
    cargo.push({ system: origin.key, planet, units: lifted });
    loaded += amount;
  };
  take(origin.space[id], groundForces(origin.space[id]));
  const threatened = threatenedBy(state, id, origin.key);
  for (const name of origin.planets) {
    const units = state.planets[name].units[id];
    const keep =
      threatened && countOf(units, "spacedock") + countOf(units, "pds") > 0
        ? 1
        : 0;
    take(units, Math.max(0, groundForces(units) - keep), name);
  }
  return { cargo, loaded };
}

const shipsOnly = (group: UnitGroup | undefined): UnitCounts =>
  Object.fromEntries(
    unitTypes(group)
      .filter(isShip)
      .map((type) => [type, countOf(group, type)]),
  );

const damagedOf = (group: UnitGroup | undefined): UnitCounts =>
  Object.fromEntries(
    unitTypes(group)
      .filter((type) => (group?.[type]?.damaged ?? 0) > 0)
      .map((type) => [type, group![type]!.damaged]),
  );

/** A rough fighting strength, to send the best ships first. */
function strength(state: GameState, id: PlayerId, type: UnitType) {
  const unit = unitOf(state, id, type);
  if (!unit?.combat) return 0;
  return (
    (11 - unit.combat) * (unit.combatDice ?? 1) + (unit.sustainDamage ? 4 : 0)
  );
}

export type AttackPlan = {
  moves: ShipMoves;
  /** Fighters riding along. */
  cargo: Cargo;
  odds: number;
  /** Room left at each origin for ground forces. */
  capacity: Map<SystemKey, number>;
};

/**
 * The ships to send against the fleet in `target`: the strongest first, until
 * the space combat odds are comfortable, with fighters riding along where
 * there is room. Undefined when the odds never reach MIN_ATTACK_ODDS.
 */
export function attackPlan(
  state: GameState,
  id: PlayerId,
  target: SystemKey,
  minOdds = MIN_ATTACK_ODDS,
): AttackPlan | undefined {
  const destination = state.systems[target];
  const enemies = otherShipOwners(destination, id);
  if (enemies.length !== 1) return undefined;
  const enemy = state.players[enemies[0]];
  const player = state.players[id];
  const defender: OddsSide = {
    faction: enemy.faction,
    technologies: enemy.technologies,
    units: shipsOnly(destination.space[enemy.id]),
    damaged: damagedOf(destination.space[enemy.id]),
    support: {
      pds: destination.planets.reduce(
        (sum, name) =>
          sum + countOf(state.planets[name].units[enemy.id], "pds"),
        0,
      ),
    },
  };

  const pool = originsFor(state, id, target)
    .flatMap(({ origin, movers }) =>
      movers.flatMap((type) =>
        Array.from({ length: countOf(origin.space[id], type) }, () => ({
          origin,
          type,
          strength: strength(state, id, type),
        })),
      ),
    )
    .filter((unit) => unit.strength > 0)
    .sort((a, b) => b.strength - a.strength || a.origin.key - b.origin.key);

  const chosen = new Map<
    SystemKey,
    { origin: SystemState; ships: UnitCounts }
  >();
  let fleetRoom = player.pools.fleet;
  let odds = 0;
  let plan: AttackPlan | undefined;
  for (const unit of pool) {
    if (fleetRoom <= 0) break;
    fleetRoom--;
    const entry = chosen.get(unit.origin.key) ?? {
      origin: unit.origin,
      ships: {},
    };
    entry.ships[unit.type] = (entry.ships[unit.type] ?? 0) + 1;
    chosen.set(unit.origin.key, entry);

    // Fighters fill the room the chosen ships have; what is left carries ground forces.
    const moves: ShipMoves = [];
    const cargo: Cargo = [];
    const capacity = new Map<SystemKey, number>();
    const attacker: UnitCounts = {};
    for (const { origin, ships } of chosen.values()) {
      const room = Object.entries(ships).reduce(
        (sum, [type, count]) =>
          sum +
          (unitOf(state, id, type as UnitType)?.capacity ?? 0) * (count ?? 0),
        0,
      );
      // Fighters cannot move on their own: they travel as cargo.
      const fighters = Math.min(room, countOf(origin.space[id], "fighter"));
      moves.push({ from: origin.key, ships: { ...ships } });
      if (fighters > 0)
        cargo.push({ system: origin.key, units: { fighter: fighters } });
      capacity.set(origin.key, room - fighters);
      for (const [type, count] of Object.entries({
        ...ships,
        fighter: fighters,
      })) {
        attacker[type as UnitType] =
          (attacker[type as UnitType] ?? 0) + (count ?? 0);
      }
    }
    odds = spaceCombatOdds(
      {
        faction: player.faction,
        technologies: player.technologies,
        units: attacker,
      },
      defender,
      { expansions: state.options.expansions },
    ).attackerWins;
    plan = { moves, cargo, odds, capacity };
    if (odds >= COMFORTABLE_ODDS) break;
  }
  return plan && odds >= minOdds ? plan : undefined;
}

/**
 * Ships to move into the active system. Against an enemy fleet, the attack
 * plan with ground forces in any room left; otherwise carriers with enough
 * ground forces to take its planets, or a single ship to occupy it when
 * there is nothing to take.
 */
export function movementFor(
  state: GameState,
  id: PlayerId,
  minOdds = MIN_ATTACK_ODDS,
): GameAction {
  const none: GameAction = { type: "MOVE_SHIPS", moves: [], cargo: [] };
  const target = state.tactical!.system;
  const destination = state.systems[target];
  const player = state.players[id];
  const wanted = landingTargets(state, id, target).reduce(
    (sum, t) => sum + t.required,
    0,
  );
  let needed = Math.max(0, wanted - groundForces(destination.space[id]));
  const moves: ShipMoves = [];
  const cargo: Cargo = [];

  if (otherShipOwners(destination, id).length > 0) {
    const plan = attackPlan(state, id, target, minOdds);
    if (!plan) return none;
    cargo.push(...plan.cargo);
    for (const move of plan.moves) {
      const origin = state.systems[move.from];
      const load = loadCargo(
        state,
        id,
        origin,
        plan.capacity.get(move.from) ?? 0,
        needed,
      );
      cargo.push(...load.cargo);
      needed -= load.loaded;
    }
    return { type: "MOVE_SHIPS", moves: plan.moves, cargo };
  }

  let fleetRoom = player.pools.fleet - nonFighterShips(state, target, id);
  const origins = originsFor(state, id, target);
  if (wanted === 0) {
    // Nothing to take: occupy the system with the cheapest ship that can.
    const [nearest] = origins;
    if (nearest && fleetRoom > 0) {
      const type =
        ESCORT_ORDER.find((t) => nearest.movers.includes(t)) ??
        nearest.movers[0];
      moves.push({ from: nearest.origin.key, ships: { [type]: 1 } });
    }
    return { type: "MOVE_SHIPS", moves, cargo };
  }

  for (const { origin, movers } of origins) {
    if (needed <= 0 || fleetRoom <= 0) break;
    const available = loadCargo(state, id, origin, Infinity, Infinity).loaded;
    if (available === 0) continue;
    const inSpace = groundForces(origin.space[id]);
    const carriers = movers
      .map((type) => ({
        type,
        capacity: unitOf(state, id, type)?.capacity ?? 0,
      }))
      .filter((c) => c.capacity > 0)
      .sort((a, b) => b.capacity - a.capacity);
    const ships: UnitCounts = {};
    let capacity = 0;
    const goal = Math.max(Math.min(needed, available), inSpace);
    for (const { type, capacity: each } of carriers) {
      let count = countOf(origin.space[id], type);
      while (count > 0 && capacity < goal && fleetRoom > 0) {
        ships[type] = (ships[type] ?? 0) + 1;
        capacity += each;
        count--;
        fleetRoom--;
      }
    }
    if (capacity === 0) continue;
    moves.push({ from: origin.key, ships });
    // Units already in space must ride along, or they are lost.
    const load = loadCargo(
      state,
      id,
      origin,
      capacity,
      Math.max(needed, inSpace),
    );
    cargo.push(...load.cargo);
    needed -= load.loaded;
  }
  return { type: "MOVE_SHIPS", moves, cargo };
}

/** Lands ground forces in the active system on the planets worth taking. */
export function landingFor(state: GameState, id: PlayerId): GameAction {
  const key = state.tactical!.system;
  const space = state.systems[key].space[id];
  let infantry = countOf(space, "infantry");
  let mechs = countOf(space, "mech");
  const landings: {
    planet: string;
    units: Partial<Record<UnitType, number>>;
  }[] = [];
  let custodians: Payment | undefined;
  for (const target of landingTargets(state, id, key)) {
    if (infantry + mechs < target.required) continue;
    const fromInfantry = Math.min(infantry, target.required);
    const fromMechs = target.required - fromInfantry;
    infantry -= fromInfantry;
    mechs -= fromMechs;
    const units: Partial<Record<UnitType, number>> = {};
    if (fromInfantry) units.infantry = fromInfantry;
    if (fromMechs) units.mech = fromMechs;
    landings.push({ planet: target.planet, units });
    if (target.custodians) custodians = target.custodians;
  }
  return { type: "COMMIT_GROUND_FORCES", landings, custodians };
}

// --- Production -------------------------------------------------------------

/** Unit mixes, in order of preference, that bundles are filled from. */
const PRODUCTION_PLANS: UnitType[][] = [
  ["carrier", "infantry"],
  ["infantry"],
  ["dreadnought", "infantry"],
  ["carrier", "dreadnought", "cruiser", "destroyer", "infantry"],
  ["cruiser", "destroyer"],
];

type ProductionBundle = { units: ProductionOrder[]; payment: Payment };

/** A few ways to spend production in a system, including building nothing. */
export function productionBundles(
  state: GameState,
  id: PlayerId,
  key: SystemKey,
  options: { docksOnly?: boolean } = {},
): ProductionBundle[] {
  const bundles: ProductionBundle[] = [{ units: [], payment: NO_PAYMENT }];
  const capacity = productionCapacity(state, key, id, options);
  if (capacity === 0) return bundles;
  const player = state.players[id];
  const budget =
    controlledPlanets(state, id)
      .filter((p) => !p.exhausted)
      .reduce((sum, p) => sum + planetResources(state, p.name), 0) +
    player.tradeGoods;
  const shipRoom = player.pools.fleet - nonFighterShips(state, key, id);
  const landing = state.systems[key].planets.find(
    (name) => state.planets[name].controller === id,
  );

  const seen = new Set<string>();
  for (const plan of PRODUCTION_PLANS) {
    for (const share of [0.5, 1]) {
      const counts = new Map<UnitType, number>();
      let built = 0;
      let ships = 0;
      let progress = true;
      while (progress) {
        progress = false;
        for (const type of plan) {
          const unit = unitOf(state, id, type);
          if (!unit?.cost) continue;
          const step =
            isGroundForce(type) || type === "fighter"
              ? unit.producedPerCost
              : 1;
          const count = (counts.get(type) ?? 0) + step;
          if (built + step > capacity) continue;
          if (isGroundForce(type) && !landing) continue;
          if (isShip(type) && ships + 1 > shipRoom) continue;
          if (count > unitsAvailable(state, id, type)) continue;
          const orders = toOrders(new Map(counts).set(type, count), landing);
          let cost;
          try {
            cost = productionCost(state, id, orders);
          } catch {
            continue;
          }
          if (cost > budget * share) continue;
          counts.set(type, count);
          built += step;
          if (isShip(type)) ships++;
          progress = true;
        }
      }
      if (counts.size === 0) continue;
      const units = toOrders(counts, landing);
      const signature = JSON.stringify(units);
      if (seen.has(signature)) continue;
      seen.add(signature);
      const payment = findPayment(
        state,
        id,
        productionCost(state, id, units),
        "resources",
      );
      if (payment) bundles.push({ units, payment });
    }
  }
  return bundles;
}

function toOrders(
  counts: Map<UnitType, number>,
  landing: string | undefined,
): ProductionOrder[] {
  return [...counts].map(([type, count]) => ({
    type,
    count,
    planet: isGroundForce(type) ? landing : undefined,
  }));
}

export const productionActions = (
  state: GameState,
  id: PlayerId,
): GameAction[] =>
  productionBundles(state, id, state.tactical!.system).map((bundle) => ({
    type: "PRODUCE",
    ...bundle,
  }));

// --- Strategy cards ---------------------------------------------------------

export type CardValues = Record<StrategicPayload["card"], number>;

export const CARD_VALUES: CardValues = {
  leadership: 6,
  technology: 5.5,
  imperial: 5,
  trade: 5,
  construction: 4,
  politics: 4,
  warfare: 3,
  diplomacy: 2.5,
};

/** How much the player wants a strategy card, by rule of thumb. */
export function cardPreference(
  state: GameState,
  id: PlayerId,
  card: string,
  values: CardValues = CARD_VALUES,
) {
  const kind = strategyKind(card);
  let value = values[kind] + (state.strategyCardBonus[card] ?? 0);
  if (kind === "imperial") {
    const publics = scoringOptions(state, id, "status").filter(
      (o) => !state.players[id].secretObjectives.includes(o.objective),
    );
    if (publics.length > 0) value += 4;
    if (state.planets[MECATOL_REX]?.controller === id) value += 4;
  }
  if (kind === "technology" && technologyChoices(state, id).length === 0)
    value -= 3;
  return value;
}

function exhaustedPlanetsToReady(state: GameState, id: PlayerId) {
  return controlledPlanets(state, id)
    .filter((p) => p.exhausted)
    .sort((a, b) => worthOf(state, b.name) - worthOf(state, a.name))
    .slice(0, 2)
    .map((p) => p.name);
}

/** Planets a structure could go on, best first. */
function structureSites(
  state: GameState,
  id: PlayerId,
  type: StructurePlacement["type"],
): StructurePlacement[] {
  if (unitsAvailable(state, id, type) <= 0) return [];
  return controlledPlanets(state, id)
    .filter((p) => countOf(p.units[id], type) === 0)
    .filter((p) => type === "pds" || !isHomeSystem(state.systems[p.system]))
    .sort(
      (a, b) =>
        planetResources(state, b.name) - planetResources(state, a.name) ||
        a.name.localeCompare(b.name),
    )
    .slice(0, 2)
    .map((p) => ({ type, planet: p.name }));
}

/** Influence payments for extra command tokens: none, 3 and 6 influence. */
function leadershipSpends(state: GameState, id: PlayerId) {
  const spends: { influence?: Payment; tokens: number }[] = [];
  for (const amount of [3, 6]) {
    const influence = findPayment(state, id, amount, "influence");
    if (!influence) continue;
    const tokens = Math.floor(paymentValue(state, influence, "influence") / 3);
    spends.push({ influence, tokens });
  }
  return spends;
}

/** Technologies offered as separate candidates, for the simulation to choose between. */
const TECHNOLOGY_CANDIDATES = 4;

function researchWithSecond(
  state: GameState,
  id: PlayerId,
  aim: number,
): StrategicPayload[] {
  const choices = technologyChoices(state, id, aim).slice(
    0,
    TECHNOLOGY_CANDIDATES,
  );
  if (choices.length === 0) return [{ card: "technology" }];
  const options: StrategicPayload[] = choices.map((technology) => ({
    card: "technology",
    research: { technology },
  }));
  // A second technology costs 6 resources; only one whose prerequisites are
  // already met, so the first's colour is not relied on.
  const [first, second] = choices;
  const payment = second && findPayment(state, id, 6, "resources");
  if (second && payment) {
    options.push({
      card: "technology",
      research: { technology: first },
      second: { technology: second, payment } as Research & {
        payment: Payment;
      },
    });
  }
  return options;
}

/** Ways to resolve the primary ability of the player's ready strategy cards. */
export function strategicActions(
  state: GameState,
  id: PlayerId,
  tokens: TokenTargets = DEFAULT_TOKEN_TARGETS,
  aim = DEFAULT_AIM,
): GameAction[] {
  const player = state.players[id];
  const payloads: StrategicPayload[] = [];
  for (const held of player.strategyCards.filter((c) => !c.exhausted)) {
    const kind = strategyKind(held.id);
    switch (kind) {
      case "leadership":
        payloads.push({
          card: kind,
          pools: poolsAfterGaining(state, id, 3, tokens),
        });
        for (const spend of leadershipSpends(state, id)) {
          payloads.push({
            card: kind,
            influence: spend.influence,
            pools: poolsAfterGaining(state, id, 3 + spend.tokens, tokens),
          });
        }
        break;
      case "diplomacy":
        payloads.push({
          card: kind,
          system: player.home,
          ready: exhaustedPlanetsToReady(state, id),
        });
        break;
      case "politics": {
        const speaker =
          state.speaker !== id
            ? id
            : state.seating.find((other) => other !== id)!;
        payloads.push({ card: kind, speaker });
        break;
      }
      case "construction": {
        const [dock] = structureSites(state, id, "spacedock");
        const pds = structureSites(state, id, "pds");
        if (dock && pds[0])
          payloads.push({ card: kind, structures: [dock, pds[0]] });
        if (dock) payloads.push({ card: kind, structures: [dock] });
        if (pds[0] && pds[1])
          payloads.push({ card: kind, structures: [pds[0], pds[1]] });
        if (pds[0]) payloads.push({ card: kind, structures: [pds[0]] });
        payloads.push({ card: kind, structures: [] });
        break;
      }
      case "trade":
        payloads.push({ card: kind });
        break;
      case "warfare": {
        const tokens = Object.values(state.systems)
          .filter((s) => s.commandTokens.includes(id))
          .sort(
            (a, b) =>
              nonFighterShips(state, b.key, id) -
              nonFighterShips(state, a.key, id),
          )
          .slice(0, 3);
        for (const system of tokens)
          payloads.push({ card: kind, removeFrom: system.key });
        payloads.push({ card: kind });
        break;
      }
      case "technology":
        payloads.push(...researchWithSecond(state, id, aim));
        break;
      case "imperial": {
        const publics = scoringOptions(state, id, "status").filter(
          (o) => !player.secretObjectives.includes(o.objective),
        );
        for (const option of publics) {
          payloads.push({
            card: kind,
            objective: option.objective,
            payment: option.payment,
          });
        }
        payloads.push({ card: kind });
        break;
      }
    }
  }
  return payloads.map((payload) => ({ type: "STRATEGIC_ACTION", payload }));
}

/** Ways to answer another player's strategy card: always including declining. */
export function secondaryActions(
  state: GameState,
  id: PlayerId,
  prompt: Extract<Prompt, { kind: "secondary" }>,
  tokens: TokenTargets = DEFAULT_TOKEN_TARGETS,
  aim = DEFAULT_AIM,
): GameAction[] {
  const decline: GameAction = {
    type: "RESOLVE_SECONDARY",
    promptId: prompt.id,
  };
  const kind = strategyKind(prompt.card);
  const payloads: StrategicPayload[] = [];
  switch (kind) {
    case "leadership":
      for (const spend of leadershipSpends(state, id)) {
        if (spend.tokens === 0) continue;
        payloads.push({
          card: kind,
          influence: spend.influence,
          pools: poolsAfterGaining(state, id, spend.tokens, tokens),
        });
      }
      break;
    case "diplomacy":
      payloads.push({ card: kind, ready: exhaustedPlanetsToReady(state, id) });
      break;
    case "politics":
    case "trade":
    case "imperial":
      payloads.push({ card: kind } as StrategicPayload);
      break;
    case "construction":
      for (const site of [
        ...structureSites(state, id, "spacedock").slice(0, 1),
        ...structureSites(state, id, "pds").slice(0, 1),
      ]) {
        payloads.push({ card: kind, structures: [site] });
      }
      break;
    case "warfare":
      for (const bundle of productionBundles(
        state,
        id,
        state.players[id].home,
        {
          docksOnly: true,
        },
      )) {
        if (bundle.units.length > 0)
          payloads.push({ card: kind, production: bundle });
      }
      break;
    case "technology": {
      const payment = findPayment(state, id, 4, "resources");
      if (!payment) break;
      for (const technology of technologyChoices(state, id, aim).slice(
        0,
        TECHNOLOGY_CANDIDATES,
      )) {
        payloads.push({ card: kind, research: { technology }, payment });
      }
      break;
    }
  }
  return [
    decline,
    ...payloads.map(
      (payload): GameAction => ({
        type: "RESOLVE_SECONDARY",
        promptId: prompt.id,
        payload,
      }),
    ),
  ];
}
