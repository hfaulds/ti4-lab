/**
 * A position, seen by one player, as a fixed list of numbers for the value
 * network. Like `evaluate`, it reads only what that player could see: the
 * board, public objectives, their own hand, and counts of everyone else's.
 *
 * The hand-written value and its parts are among the features, so the
 * network starts from what the scorer already knows and learns corrections.
 */
import { PlayerId } from "~/types";
import { isShip, technologiesById } from "../../data";
import {
  controlledPlanets,
  isLegendary,
  MECATOL_REX,
  neighborsOf,
  planetInfluence,
  planetResources,
  planetTechSpecialties,
  systemsWithShips,
  systemsWithUnits,
} from "../../engine/board";
import { victoryPoints } from "../../engine/control";
import { countOf, unitTypes } from "../../engine/helpers";
import { strategyKind } from "../../engine/strategic";
import { GameState } from "../../types";
import { CARD_VALUES } from "../plans";
import {
  armyWorths,
  DEFAULT_WEIGHTS,
  evaluate,
  homeThreat,
  objectiveOutlook,
  unitWorth,
} from "../value";

const CARD_KINDS = Object.keys(CARD_VALUES) as (keyof typeof CARD_VALUES)[];
const TECH_COLORS = ["PROPULSION", "BIOTIC", "CYBERNETIC", "WARFARE"];
const PHASES = ["strategy", "action", "status", "agenda"];

/** The features' names, in order: one number each. */
export const FEATURE_NAMES = [
  "round",
  "vp",
  "vpMaxOther",
  "vpMeanOther",
  "vpLead",
  "vpToGo",
  "publicMetPoints",
  "secretMetPoints",
  "publicProgress",
  "secretProgress",
  "publicsOpen",
  "canScorePublics",
  "secretsHeld",
  "secretsScored",
  "planets",
  "resources",
  "influence",
  "readyResources",
  "readyInfluence",
  "specialties",
  "legendary",
  "mecatol",
  "planetsMaxOther",
  "planetsMeanOther",
  "tradeGoods",
  "commodities",
  "commodityLimit",
  "tacticTokens",
  "fleetTokens",
  "strategyTokens",
  "technologies",
  ...TECH_COLORS.map((color) => `tech_${color.toLowerCase()}`),
  "technologiesMaxOther",
  "actionCards",
  "promissoryNotes",
  "army",
  "ships",
  "groundForces",
  "spaceDocks",
  "pds",
  "armyOthers",
  "armyMaxOther",
  "armyNeighbours",
  "neighbours",
  "homeThreat",
  "systemsWithUnits",
  "systemsWithShips",
  ...CARD_KINDS.map((kind) => `card_${kind}`),
  "cardsReady",
  "passed",
  ...PHASES.map((phase) => `phase_${phase}`),
  "evaluate",
] as const;

export const FEATURE_COUNT = FEATURE_NAMES.length;

const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);
const max = (values: number[]) => (values.length ? Math.max(...values) : 0);
const mean = (values: number[]) =>
  values.length ? sum(values) / values.length : 0;

/** The position as the player sees it, `FEATURE_COUNT` numbers long. */
export function features(state: GameState, id: PlayerId): Float32Array {
  const player = state.players[id];
  const others = state.seating.filter(
    (other) => other !== id && !state.players[other].eliminated,
  );
  const out = new Float32Array(FEATURE_COUNT);
  let i = 0;
  const put = (value: number) => {
    out[i++] = value;
  };

  const vp = victoryPoints(state, id);
  const otherVps = others.map((other) => victoryPoints(state, other));
  put(state.round);
  put(vp);
  put(max(otherVps));
  put(mean(otherVps));
  put(vp - max(otherVps));
  put(state.options.victoryPoints - vp);

  const outlook = objectiveOutlook(state, id);
  const secret = (o: { objective: string }) =>
    player.secretObjectives.includes(o.objective);
  const metPoints = (list: typeof outlook) =>
    sum(list.filter((o) => o.met).map((o) => o.points));
  const progress = (list: typeof outlook) =>
    sum(list.filter((o) => !o.met).map((o) => o.points * o.fraction ** 2));
  const publics = outlook.filter((o) => !secret(o));
  const secrets = outlook.filter(secret);
  put(metPoints(publics));
  put(metPoints(secrets));
  put(progress(publics));
  put(progress(secrets));
  put(
    state.publicObjectives.filter(
      (o) => o.revealed && !o.scoredBy.includes(id),
    ).length,
  );
  put(
    state.systems[player.home].planets.every(
      (name) => state.planets[name].controller === id,
    )
      ? 1
      : 0,
  );
  put(player.secretObjectives.length);
  put(player.scoredSecrets.length);

  const planets = controlledPlanets(state, id);
  const resources = (name: string) => planetResources(state, name);
  const influence = (name: string) => planetInfluence(state, name);
  const ready = planets.filter((p) => !p.exhausted);
  put(planets.length);
  put(sum(planets.map((p) => resources(p.name))));
  put(sum(planets.map((p) => influence(p.name))));
  put(sum(ready.map((p) => resources(p.name))));
  put(sum(ready.map((p) => influence(p.name))));
  put(sum(planets.map((p) => planetTechSpecialties(state, p.name).length)));
  put(planets.filter((p) => isLegendary(state, p.name)).length);
  put(state.planets[MECATOL_REX]?.controller === id ? 1 : 0);
  const otherPlanets = others.map(
    (other) => controlledPlanets(state, other).length,
  );
  put(max(otherPlanets));
  put(mean(otherPlanets));

  put(player.tradeGoods);
  put(player.commodities);
  put(player.commodityLimit);
  put(player.pools.tactic);
  put(player.pools.fleet);
  put(player.pools.strategy);
  put(player.technologies.length);
  for (const color of TECH_COLORS) {
    put(
      player.technologies.filter((t) => technologiesById[t]?.color === color)
        .length,
    );
  }
  put(max(others.map((other) => state.players[other].technologies.length)));
  put(player.actionCards.length);
  put(player.promissoryNotes.length);

  const armies = armyWorths(state);
  let ships = 0;
  let groundForces = 0;
  for (const system of Object.values(state.systems)) {
    const group = system.space[id];
    for (const type of unitTypes(group)) {
      if (isShip(type)) ships += unitWorth(state, id, type) * countOf(group, type);
    }
  }
  let docks = 0;
  let pds = 0;
  for (const planet of Object.values(state.planets)) {
    const group = planet.units[id];
    groundForces += countOf(group, "infantry") + countOf(group, "mech");
    docks += countOf(group, "spacedock");
    pds += countOf(group, "pds");
  }
  const otherArmies = others.map((other) => armies.get(other) ?? 0);
  const neighbours = neighborsOf(state, id);
  put(armies.get(id) ?? 0);
  put(ships);
  put(groundForces);
  put(docks);
  put(pds);
  put(sum(otherArmies));
  put(max(otherArmies));
  put(sum(neighbours.map((other) => armies.get(other) ?? 0)));
  put(neighbours.length);
  put(homeThreat(state, id));
  put(systemsWithUnits(state, id).length);
  put(systemsWithShips(state, id).length);

  const held = player.strategyCards.map((card) => strategyKind(card.id));
  for (const kind of CARD_KINDS) put(held.includes(kind) ? 1 : 0);
  put(player.strategyCards.filter((card) => !card.exhausted).length);
  put(player.passed ? 1 : 0);
  for (const phase of PHASES) put(state.phase === phase ? 1 : 0);

  // In victory points, like the target, rather than the weights' units;
  // without the bonus for a finished game, which the bot adds itself.
  const unfinished = { ...state, winner: undefined };
  put(evaluate(unfinished, id, DEFAULT_WEIGHTS) / DEFAULT_WEIGHTS.vp);

  if (i !== FEATURE_COUNT) throw new Error(`Wrote ${i} of ${FEATURE_COUNT} features`);
  return out;
}
