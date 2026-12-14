/**
 * How good a position is for one player, as a single number. The scorer bot
 * picks whichever move leads to the highest value, so the weights here are
 * its whole sense of strategy: tune them in the arena.
 *
 * Only reads what the player could see: the board, their own hand and pools.
 */
import { PlayerId } from "~/types";
import { objectivesById, strategyCardsById } from "../data";
import { UnitType } from "../data/types";
import {
  adjacentSystems,
  anomaliesOf,
  controlledPlanets,
  isLegendary,
  isOnEdge,
  MECATOL_REX,
  neighborsOf,
  systemsWithShips,
  systemsWithUnits,
  planetInfluence,
  planetResources,
  planetTechSpecialties,
} from "../engine/board";
import { victoryPoints } from "../engine/control";
import { countOf, unitOf, unitTypes } from "../engine/helpers";
import { strategyKind } from "../engine/strategic";
import { objectiveProgress, objectiveStatus } from "../engine/objectives";
import { GameState, SystemKey } from "../types";

export type Weights = {
  /** Per victory point scored. */
  vp: number;
  /** Per point of an objective the player meets (or can pay for) now. */
  objectiveMet: number;
  /** Per point of an objective, times the progress towards it raised to `progressPower`. */
  objectiveProgress: number;
  /**
   * How convex progress is: 2 values the last steps towards an objective far
   * above the first, 1 values every step alike.
   */
  progressPower: number;
  /** Per resource and influence of controlled planets. */
  planetValue: number;
  /** Per controlled planet, whatever its values. */
  planet: number;
  /** Per technology specialty on controlled planets. */
  specialty: number;
  /** Per resource or influence on ready planets, left to spend. */
  ready: number;
  tradeGood: number;
  commodity: number;
  /** Per resource that the player's units on the board cost. */
  units: number;
  tacticToken: number;
  fleetToken: number;
  strategyToken: number;
  technology: number;
  actionCard: number;
  /** Per unscored secret objective held. */
  secret: number;
  /** Subtracted per resource that other players' units on the board cost. */
  enemyUnits: number;
  /**
   * Subtracted per resource by which enemy ships able to reach the home
   * system next turn outweigh the units defending it.
   */
  homeThreat: number;
  /**
   * Scales the progress credited towards objectives the engine does not
   * measure: costs paid from the economy, and positions on the board.
   */
  extraProgress: number;
};

/**
 * The first, hand-set weights. The value network's features include
 * `evaluate` with these, so they stay as they are: change them and every
 * network must be trained again.
 */
export const HAND_WEIGHTS: Weights = {
  vp: 10,
  objectiveMet: 6,
  objectiveProgress: 3,
  planetValue: 1,
  planet: 0.5,
  specialty: 0.5,
  ready: 0.15,
  tradeGood: 0.9,
  commodity: 0.2,
  units: 1,
  tacticToken: 1,
  fleetToken: 1.2,
  strategyToken: 1.2,
  technology: 2.5,
  actionCard: 0.8,
  secret: 1.5,
  enemyUnits: 0.4,
  homeThreat: 0.3,
  extraProgress: 1,
  progressPower: 2,
};

/**
 * The scorer's weights, tuned automatically from `HAND_WEIGHTS` (see
 * EXPERIMENTS.md, "Automatic tuning").
 */
export const DEFAULT_WEIGHTS: Weights = {
  vp: 19,
  objectiveMet: 7.57,
  objectiveProgress: 2.77,
  planetValue: 1.06,
  planet: 0.309,
  specialty: 0.587,
  ready: 0.154,
  tradeGood: 1.02,
  commodity: 0.267,
  units: 0.705,
  tacticToken: 0.936,
  fleetToken: 1.79,
  strategyToken: 2.71,
  technology: 3.19,
  actionCard: 0.402,
  secret: 1.83,
  enemyUnits: 1.32,
  homeThreat: 0.321,
  extraProgress: 1.07,
  progressPower: 1.42,
};

/** Structures have no cost to produce; value them as if they did. */
const STRUCTURE_COST: Partial<Record<UnitType, number>> = {
  pds: 2,
  spacedock: 4,
};

/** What one unit of a type is worth in resources, for this player. */
export function unitWorth(state: GameState, id: PlayerId, type: UnitType) {
  const structure = STRUCTURE_COST[type];
  if (structure !== undefined) return structure;
  const unit = unitOf(state, id, type);
  if (!unit?.cost) return 0;
  return unit.cost / (unit.producedPerCost || 1);
}

/** Resources' worth of units the player has on the board. */
export const armyWorth = (state: GameState, id: PlayerId) =>
  armyWorths(state).get(id) ?? 0;

/** Resources' worth of every player's units on the board, in one pass. */
export function armyWorths(state: GameState): Map<PlayerId, number> {
  const worths = new Map<PlayerId, number>();
  const prices = new Map<string, number>();
  const add = (forces: Record<PlayerId, Parameters<typeof unitTypes>[0]>) => {
    for (const key in forces) {
      const owner = Number(key) as PlayerId;
      const group = forces[owner];
      for (const type of unitTypes(group)) {
        const priceKey = `${owner}:${type}`;
        let price = prices.get(priceKey);
        if (price === undefined) {
          price = unitWorth(state, owner, type);
          prices.set(priceKey, price);
        }
        worths.set(
          owner,
          (worths.get(owner) ?? 0) + price * countOf(group, type),
        );
      }
    }
  };
  for (const system of Object.values(state.systems)) add(system.space);
  for (const planet of Object.values(state.planets)) add(planet.units);
  return worths;
}

/**
 * Resources' worth by which enemy ships that could move into the player's
 * home system outweigh the ships and ground forces there. Ignores what
 * blocks the way.
 */
export function homeThreat(state: GameState, id: PlayerId) {
  const home = state.players[id].home;
  const distance = new Map<SystemKey, number>([[home, 0]]);
  let frontier = [home];
  for (let step = 1; step <= MAX_THREAT_RANGE; step++) {
    const next: SystemKey[] = [];
    for (const key of frontier) {
      for (const near of adjacentSystems(state, key)) {
        if (distance.has(near)) continue;
        distance.set(near, step);
        next.push(near);
      }
    }
    frontier = next;
  }
  let attackers = 0;
  for (const [key, steps] of distance) {
    if (steps === 0) continue;
    const space = state.systems[key]?.space ?? {};
    for (const owner in space) {
      const enemy = Number(owner) as PlayerId;
      if (enemy === id) continue;
      for (const type of unitTypes(space[enemy])) {
        if (type === "fighter") continue;
        const unit = unitOf(state, enemy, type);
        if (!unit?.move || unit.move < steps) continue;
        attackers +=
          unitWorth(state, enemy, type) * countOf(space[enemy], type);
      }
    }
  }
  if (attackers === 0) return 0;
  const system = state.systems[home];
  let defenders = 0;
  for (const type of unitTypes(system.space[id])) {
    defenders += unitWorth(state, id, type) * countOf(system.space[id], type);
  }
  for (const name of system.planets) {
    const units = state.planets[name].units[id];
    for (const type of unitTypes(units)) {
      defenders += unitWorth(state, id, type) * countOf(units, type);
    }
  }
  return Math.max(0, attackers - defenders);
}

/** Systems away from home that enemy ships are counted from. */
const MAX_THREAT_RANGE = 2;

type Cost = NonNullable<ReturnType<typeof objectiveStatus>["cost"]>;

/**
 * How far the player's whole economy goes towards an objective's cost: all
 * controlled planets count, ready or not, so that spending is not
 * discouraged, only growing towards it rewarded. The scarcest part decides.
 */
function costProgress(state: GameState, id: PlayerId, cost: Cost) {
  const player = state.players[id];
  const planets = controlledPlanets(state, id);
  const resources = planets.reduce(
    (sum, p) => sum + planetResources(state, p.name),
    0,
  );
  const influence = planets.reduce(
    (sum, p) => sum + planetInfluence(state, p.name),
    0,
  );
  const parts: number[] = [];
  if (cost.resources)
    parts.push((resources + player.tradeGoods) / cost.resources);
  if (cost.influence)
    parts.push((influence + player.tradeGoods) / cost.influence);
  if (cost.tradeGoods) parts.push(player.tradeGoods / cost.tradeGoods);
  if (cost.tokens)
    parts.push((player.pools.tactic + player.pools.strategy) / cost.tokens);
  if (cost.actionCards)
    parts.push(player.actionCards.length / cost.actionCards);
  if (cost.relicFragments)
    parts.push(player.relicFragments.length / cost.relicFragments);
  return parts.length ? Math.min(1, ...parts) : 0;
}

/** Systems where the player has units, meeting a test. */
const unitSystems = (
  state: GameState,
  id: PlayerId,
  test: (key: SystemKey) => boolean,
) => systemsWithUnits(state, id).filter((system) => test(system.key)).length;

const isNotable = (state: GameState, key: SystemKey) => {
  const system = state.systems[key];
  return (
    anomaliesOf(system).length > 0 ||
    system.planets.some((p) => p === MECATOL_REX || isLegendary(state, p))
  );
};

const outerRim = (state: GameState, id: PlayerId, key: SystemKey) =>
  state.systems[key].homeOf !== id && isOnEdge(state, key);

/**
 * Progress towards positional objectives the engine checks but does not
 * measure, so that moving towards them is rewarded before they are met.
 */
const POSITIONAL_PROGRESS: Record<
  string,
  (state: GameState, id: PlayerId) => number
> = {
  intimidate: (state, id) => {
    const mecatol = state.planets[MECATOL_REX]?.system;
    if (mecatol === undefined) return 0;
    const adjacent = adjacentSystems(state, mecatol);
    return (
      systemsWithShips(state, id).filter((system) =>
        adjacent.includes(system.key),
      ).length / 2
    );
  },
  make_history: (state, id) =>
    unitSystems(state, id, (key) => isNotable(state, key)) / 2,
  become_legend: (state, id) =>
    unitSystems(state, id, (key) => isNotable(state, key)) / 4,
  outer_rim: (state, id) =>
    unitSystems(state, id, (key) => outerRim(state, id, key)) / 3,
  control_borderlands: (state, id) =>
    unitSystems(state, id, (key) => outerRim(state, id, key)) / 5,
  push_boundaries: (state, id) => {
    const mine = controlledPlanets(state, id).length;
    return (
      neighborsOf(state, id).filter(
        (other) => controlledPlanets(state, other).length < mine,
      ).length / 2
    );
  },
};

/** Objectives the player could score in a status phase, with their progress. */
export function objectiveOutlook(
  state: GameState,
  id: PlayerId,
  extraProgress = 1,
  /** Only these objectives, when given. */
  only?: readonly string[],
) {
  const player = state.players[id];
  // Public objectives need every planet in the home system (LRR 61.16).
  const canScorePublics =
    player.faction === "saar" ||
    state.systems[player.home].planets.every(
      (name) => state.planets[name].controller === id,
    );
  const candidates = [
    ...state.publicObjectives
      .filter((o) => o.revealed && !o.scoredBy.includes(id) && canScorePublics)
      .map((o) => o.id),
    ...player.secretObjectives,
  ].filter(
    (o) => objectivesById[o]?.phase === "status" && (!only || only.includes(o)),
  );
  return candidates.map((objective) => {
    const points = objectivesById[objective]?.points ?? 1;
    const status = objectiveStatus(state, id, objective);
    // Positional objectives keep their own measure, scaled by `extraProgress`,
    // as the value network's features were made with it.
    const progress = POSITIONAL_PROGRESS[objective]
      ? undefined
      : objectiveProgress(state, id, objective);
    const fraction =
      status.met === true
        ? 1
        : progress
          ? Math.min(1, progress.have / progress.need)
          : extraProgress *
            (status.cost
              ? costProgress(state, id, status.cost)
              : Math.min(1, POSITIONAL_PROGRESS[objective]?.(state, id) ?? 0));
    return { objective, points, met: status.met === true, fraction };
  });
}

/**
 * Points the player could score at the next status phase from objectives met
 * now: the best public and the best secret, as only one of each is scored.
 */
export function readyPoints(
  state: GameState,
  id: PlayerId,
  outlooks: ReturnType<typeof objectiveOutlook>,
) {
  const secrets = new Set(state.players[id].secretObjectives);
  let publicPoints = 0;
  let secretPoints = 0;
  for (const outlook of outlooks) {
    if (!outlook.met) continue;
    if (secrets.has(outlook.objective))
      secretPoints = Math.max(secretPoints, outlook.points);
    else publicPoints = Math.max(publicPoints, outlook.points);
  }
  return publicPoints + secretPoints;
}

export function evaluate(
  state: GameState,
  id: PlayerId,
  weights: Weights = DEFAULT_WEIGHTS,
): number {
  const player = state.players[id];
  if (player.eliminated) return -1000;
  let value = weights.vp * victoryPoints(state, id);
  if (state.winner !== undefined) value += state.winner === id ? 1000 : -100;

  for (const outlook of objectiveOutlook(state, id, weights.extraProgress)) {
    value += outlook.met
      ? weights.objectiveMet * outlook.points
      : weights.objectiveProgress *
        outlook.points *
        outlook.fraction ** weights.progressPower;
  }

  for (const planet of controlledPlanets(state, id)) {
    const worth =
      planetResources(state, planet.name) + planetInfluence(state, planet.name);
    value += weights.planet + weights.planetValue * worth;
    value +=
      weights.specialty * planetTechSpecialties(state, planet.name).length;
    if (!planet.exhausted) value += weights.ready * worth;
  }

  value += weights.tradeGood * player.tradeGoods;
  value += weights.commodity * player.commodities;
  const armies = armyWorths(state);
  value += weights.units * (armies.get(id) ?? 0);
  value += weights.tacticToken * player.pools.tactic;
  value += weights.fleetToken * player.pools.fleet;
  value += weights.strategyToken * player.pools.strategy;
  value += weights.technology * player.technologies.length;
  value += weights.actionCard * player.actionCards.length;
  value += weights.secret * player.secretObjectives.length;
  if (weights.homeThreat) value -= weights.homeThreat * homeThreat(state, id);
  if (weights.enemyUnits) {
    for (const other of state.seating) {
      if (other !== id) value -= weights.enemyUnits * (armies.get(other) ?? 0);
    }
  }
  return value;
}

/**
 * How much a strategy card helps a player who could win this round: 1 for
 * Imperial when scoring a public with it (and the point for holding Mecatol
 * Rex) reaches the winning total, which wins in the action phase; otherwise,
 * when the objectives ready to score do, more the earlier the card scores in
 * the status phase. 0 when the player cannot win this round.
 */
export function closingCardBonus(state: GameState, id: PlayerId, card: string) {
  const need = state.options.victoryPoints - victoryPoints(state, id);
  const outlooks = objectiveOutlook(state, id);
  if (strategyKind(card) === "imperial") {
    const secrets = new Set(state.players[id].secretObjectives);
    const publicPoints = Math.max(
      0,
      ...outlooks
        .filter((o) => o.met && !secrets.has(o.objective))
        .map((o) => o.points),
    );
    const mecatol = state.planets[MECATOL_REX]?.controller === id ? 1 : 0;
    if (publicPoints > 0 && publicPoints + mecatol >= need) return 1;
  }
  if (readyPoints(state, id, outlooks) < need) return 0;
  const initiative = strategyCardsById[card]?.initiative ?? 8;
  return (9 - initiative) / 8;
}
