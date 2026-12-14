import { PlayerId, PlanetTrait } from "~/types";
import { isShip, isStructure, objectivesById, technologiesById } from "../data";
import { ObjectivePayment } from "../actions";
import { GameState, SystemState } from "../types";
import {
  adjacentSystems,
  anomaliesOf,
  controlledPlanets,
  isHomeSystem,
  isLegendary,
  isOnEdge,
  MECATOL_REX,
  neighborsOf,
  nonFighterShips,
  planetInfluence,
  planetResources,
  planetTechSpecialties,
  planetTraits,
  systemsWithShips,
  systemsWithUnits,
  WORMHOLE_NEXUS_ID,
  wormholesOf,
} from "./board";
import { checkVictory, unlockLeaders, victoryPoints } from "./control";
import { pay, productionCapacity } from "./economy";
import {
  countOf,
  ensure,
  fail,
  log,
  playerOf,
  totalUnits,
  unitsOnBoard,
} from "./helpers";
import { ownedColors } from "./technology";

type Cost = {
  resources?: number;
  influence?: number;
  tradeGoods?: number;
  tokens?: number;
  actionCards?: number;
  relicFragments?: number;
};

type Requirement =
  | { check: (state: GameState, id: PlayerId) => boolean }
  | { cost: Cost }
  /** Depends on events the engine does not track; the player vouches for it. */
  | { manual: true };

const planetsWithTrait = (state: GameState, id: PlayerId, trait: PlanetTrait) =>
  controlledPlanets(state, id).filter((p) =>
    planetTraits(state, p.name).includes(trait),
  ).length;

const mostOfOneTrait = (state: GameState, id: PlayerId) =>
  Math.max(
    ...(["CULTURAL", "HAZARDOUS", "INDUSTRIAL"] as PlanetTrait[]).map((trait) =>
      planetsWithTrait(state, id, trait),
    ),
  );

const nonHomePlanets = (state: GameState, id: PlayerId) =>
  controlledPlanets(state, id).filter(
    (p) => !isHomeSystem(state.systems[p.system]),
  ).length;

const techSpecialtyPlanets = (state: GameState, id: PlayerId) =>
  controlledPlanets(state, id).filter(
    (p) => planetTechSpecialties(state, p.name).length > 0,
  ).length;

const attachedPlanets = (state: GameState, id: PlayerId) =>
  controlledPlanets(state, id).filter((p) => p.attachments.length > 0).length;

const unitUpgrades = (state: GameState, id: PlayerId) =>
  state.players[id].technologies.filter(
    (tech) => technologiesById[tech]?.unitUpgrade,
  ).length;

const colorsWithAtLeast = (state: GameState, id: PlayerId, count: number) =>
  Object.values(ownedColors(state, id)).filter((owned) => owned >= count).length;

function structures(state: GameState, id: PlayerId) {
  return (
    unitsOnBoard(state, id, "pds") + unitsOnBoard(state, id, "spacedock")
  );
}

const planetsWithStructuresAway = (state: GameState, id: PlayerId) =>
  Object.values(state.planets).filter(
    (p) =>
      state.systems[p.system].homeOf !== id &&
      totalUnits(p.units[id], isStructure) > 0,
  ).length;

const systemsWhere = (
  state: GameState,
  id: PlayerId,
  test: (system: SystemState) => boolean,
) => systemsWithUnits(state, id).filter(test).length;

/** Systems next to Mecatol Rex where the player has ships. */
function besideMecatol(state: GameState, id: PlayerId) {
  const mecatol = mecatolSystem(state);
  if (mecatol === undefined) return 0;
  const adjacent = adjacentSystems(state, mecatol);
  return systemsWithShips(state, id).filter((sys) => adjacent.includes(sys.key))
    .length;
}

/** Systems with the player's units that hold an anomaly, Mecatol Rex or a legendary planet. */
const notableSystems = (state: GameState, id: PlayerId) =>
  systemsWhere(state, id, (sys) => isNotable(state, sys));

/** Systems on the board's edge, other than its home, with the player's units. */
const edgeSystems = (state: GameState, id: PlayerId) =>
  systemsWhere(state, id, (sys) => sys.homeOf !== id && isOnEdge(state, sys.key));

/** Neighbours who control fewer planets than the player. */
function smallerNeighbors(state: GameState, id: PlayerId) {
  const mine = controlledPlanets(state, id).length;
  return neighborsOf(state, id).filter(
    (other) => controlledPlanets(state, other).length < mine,
  ).length;
}

const isNotable = (state: GameState, system: SystemState) =>
  anomaliesOf(system).length > 0 ||
  system.planets.some(
    (p) => p === MECATOL_REX || isLegendary(state, p),
  );

const largestFleet = (state: GameState, id: PlayerId) =>
  Math.max(
    0,
    ...Object.keys(state.systems).map((key) =>
      nonFighterShips(state, Number(key), id),
    ),
  );

const mecatolSystem = (state: GameState) =>
  state.planets[MECATOL_REX]?.system;

const capitalShipsIn = (state: GameState, id: PlayerId, system: SystemState) =>
  countOf(system.space[id], "flagship") + countOf(system.space[id], "warsun");

/** Action-phase secrets ask for events this turn, which combat records. */
const achieved = (state: GameState, id: PlayerId, objective: string) =>
  !!state.players[id].achievements?.includes(objective);

const factionTechnologies = (state: GameState, id: PlayerId) =>
  state.players[id].technologies.filter(
    (tech) =>
      technologiesById[tech]?.faction &&
      !technologiesById[tech].name.startsWith("Valefar Assimilator"),
  ).length;

const mostOfOneColor = (state: GameState, id: PlayerId) =>
  Math.max(0, ...Object.values(ownedColors(state, id)));

const wormholeTypesReached = (state: GameState, id: PlayerId) => {
  const fleets = systemsWithShips(state, id);
  return (["ALPHA", "BETA"] as const).filter((type) =>
    fleets.some((sys) => wormholesOf(sys).includes(type)),
  ).length;
};

const besideAnomaly = (state: GameState, system: SystemState) =>
  adjacentSystems(state, system.key).some(
    (key) => anomaliesOf(state.systems[key]).length > 0,
  );

const hasOthersDock = (state: GameState, id: PlayerId, system: SystemState) =>
  state.seating.some(
    (other) =>
      other !== id &&
      (countOf(system.space[other], "spacedock") > 0 ||
        system.planets.some(
          (p) => countOf(state.planets[p].units[other], "spacedock") > 0,
        )),
  );

const besideOthersHome = (state: GameState, id: PlayerId, system: SystemState) =>
  adjacentSystems(state, system.key).some((key) => {
    const home = state.systems[key].homeOf;
    return home !== undefined && home !== id;
  });

/** Mecatol Rex held, plus up to three ships in its system: four when met. */
const seatOfEmpire = (state: GameState, id: PlayerId) => {
  const mecatol = state.planets[MECATOL_REX];
  if (!mecatol) return 0;
  return (
    (mecatol.controller === id ? 1 : 0) +
    Math.min(3, totalUnits(state.systems[mecatol.system].space[id], isShip))
  );
};

/** How many systems' moves a player's nearest ships are from one passing the test, up to the cap. */
function stepsTo(
  state: GameState,
  id: PlayerId,
  test: (system: SystemState) => boolean,
  cap: number,
) {
  let frontier = systemsWithShips(state, id).map((sys) => sys.key);
  const seen = new Set(frontier);
  for (let steps = 0; steps < cap; steps++) {
    if (frontier.some((key) => test(state.systems[key]))) return steps;
    frontier = frontier
      .flatMap((key) => adjacentSystems(state, key))
      .filter((key) => !seen.has(key) && seen.add(key));
  }
  return cap;
}

/** Progress for "ships in a system passing the test": nearer is further along. */
const NEAR_STEPS = 3;
const nearness = (
  state: GameState,
  id: PlayerId,
  test: (system: SystemState) => boolean,
): [number, number] => [NEAR_STEPS - stepsTo(state, id, test, NEAR_STEPS), NEAR_STEPS];

const REQUIREMENTS: Record<string, Requirement> = {
  // Stage I
  corner: { check: (s, id) => mostOfOneTrait(s, id) >= 4 },
  develop: { check: (s, id) => unitUpgrades(s, id) >= 2 },
  diversify: { check: (s, id) => colorsWithAtLeast(s, id, 2) >= 2 },
  monument: { cost: { resources: 8 } },
  expand_borders: { check: (s, id) => nonHomePlanets(s, id) >= 6 },
  research_outposts: { check: (s, id) => techSpecialtyPlanets(s, id) >= 3 },
  intimidate: { check: (s, id) => besideMecatol(s, id) >= 2 },
  lead: { cost: { tokens: 3 } },
  trade_routes: { cost: { tradeGoods: 5 } },
  sway_council: { cost: { influence: 8 } },
  amass_wealth: { cost: { influence: 3, resources: 3, tradeGoods: 3 } },
  build_defenses: { check: (s, id) => structures(s, id) >= 4 },
  lost_outposts: { check: (s, id) => attachedPlanets(s, id) >= 2 },
  engineer_marvel: {
    check: (s, id) =>
      unitsOnBoard(s, id, "flagship") + unitsOnBoard(s, id, "warsun") > 0,
  },
  deep_space: {
    check: (s, id) => systemsWhere(s, id, (sys) => sys.planets.length === 0) >= 3,
  },
  infrastructure: { check: (s, id) => planetsWithStructuresAway(s, id) >= 3 },
  make_history: { check: (s, id) => notableSystems(s, id) >= 2 },
  outer_rim: { check: (s, id) => edgeSystems(s, id) >= 3 },
  push_boundaries: { check: (s, id) => smallerNeighbors(s, id) >= 2 },
  raise_fleet: { check: (s, id) => largestFleet(s, id) >= 5 },

  // Stage II
  centralize_trade: { cost: { tradeGoods: 10 } },
  conquer: {
    check: (s, id) =>
      controlledPlanets(s, id).some((p) => {
        const home = s.systems[p.system].homeOf;
        return home !== undefined && home !== id;
      }),
  },
  brain_trust: { check: (s, id) => techSpecialtyPlanets(s, id) >= 5 },
  golden_age: { cost: { resources: 16 } },
  galvanize: { cost: { tokens: 6 } },
  manipulate_law: { cost: { influence: 16 } },
  master_science: { check: (s, id) => colorsWithAtLeast(s, id, 2) >= 4 },
  revolutionize: { check: (s, id) => unitUpgrades(s, id) >= 3 },
  subdue: { check: (s, id) => nonHomePlanets(s, id) >= 11 },
  unify_colonies: { check: (s, id) => mostOfOneTrait(s, id) >= 6 },
  supremacy: {
    check: (s, id) =>
      Object.values(s.systems).some(
        (sys) =>
          capitalShipsIn(s, id, sys) > 0 &&
          (sys.key === mecatolSystem(s) ||
            (sys.homeOf !== undefined && sys.homeOf !== id)),
      ),
  },
  become_legend: { check: (s, id) => notableSystems(s, id) >= 4 },
  command_armada: { check: (s, id) => largestFleet(s, id) >= 8 },
  massive_cities: { check: (s, id) => structures(s, id) >= 7 },
  control_borderlands: { check: (s, id) => edgeSystems(s, id) >= 5 },
  vast_reserves: { cost: { influence: 6, resources: 6, tradeGoods: 6 } },
  vast_territories: {
    check: (s, id) => systemsWhere(s, id, (sys) => sys.planets.length === 0) >= 5,
  },
  protect_border: { check: (s, id) => planetsWithStructuresAway(s, id) >= 5 },
  ancient_monuments: { check: (s, id) => attachedPlanets(s, id) >= 3 },
  distant_lands: {
    check: (s, id) => {
      const homes = new Set<PlayerId>();
      for (const planet of controlledPlanets(s, id)) {
        const nearby = [planet.system, ...adjacentSystems(s, planet.system)];
        const owner = nearby
          .map((key) => s.systems[key].homeOf)
          .find((o) => o !== undefined && o !== id && !homes.has(o));
        if (owner !== undefined) homes.add(owner);
      }
      return homes.size >= 2;
    },
  },

  // Secret objectives
  ans: { check: (s, id) => factionTechnologies(s, id) >= 2 },
  btgk: { check: (s, id) => wormholeTypesReached(s, id) >= 2 },
  ctr: { check: (s, id) => systemsWithShips(s, id).length >= 6 },
  csl: {
    check: (s, id) =>
      systemsWithShips(s, id).some((sys) => hasOthersDock(s, id, sys)),
  },
  dtgs: { check: (s, id) => achieved(s, id, "dtgs") },
  eap: { check: (s, id) => unitsOnBoard(s, id, "pds") >= 4 },
  faa: { check: (s, id) => planetsWithTrait(s, id, "CULTURAL") >= 4 },
  fsn: { cost: { actionCards: 5 } },
  fwm: { check: (s, id) => unitsOnBoard(s, id, "spacedock") >= 3 },
  gamf: { check: (s, id) => unitsOnBoard(s, id, "dreadnought") >= 5 },
  lsc: {
    check: (s, id) =>
      systemsWithShips(s, id).filter((sys) => besideAnomaly(s, sys)).length >=
      3,
  },
  mew: { check: (s, id) => achieved(s, id, "mew") },
  mlp: { check: (s, id) => mostOfOneColor(s, id) >= 4 },
  mrm: { check: (s, id) => planetsWithTrait(s, id, "HAZARDOUS") >= 4 },
  mp: { check: (s, id) => planetsWithTrait(s, id, "INDUSTRIAL") >= 4 },
  ose: { check: (s, id) => seatOfEmpire(s, id) >= 4 },
  sar: { check: (s, id) => achieved(s, id, "sar") },
  te: {
    check: (s, id) =>
      systemsWithShips(s, id).some((sys) => besideOthersHome(s, id, sys)),
  },
  ttfd: { check: (s, id) => achieved(s, id, "ttfd") },
  uf: { check: (s, id) => achieved(s, id, "uf") },
  bam: { check: (s, id) => achieved(s, id, "bam") },
  baf: { check: (s, id) => achieved(s, id, "baf") },
  btv: { check: (s, id) => achieved(s, id, "btv") },
  dts: { check: (s, id) => achieved(s, id, "dts") },
  dfat: {
    check: (s, id) =>
      systemsWithUnits(s, id).some((sys) => sys.systemId === WORMHOLE_NEXUS_ID),
  },
  dyp: { check: (s, id) => achieved(s, id, "dyp") },
  dhw: { cost: { relicFragments: 2 } },
  dp: { check: (s) => s.laws.length >= 3 },
  dtd: { manual: true },
  eh: {
    check: (s, id) =>
      controlledPlanets(s, id).reduce(
        (sum, p) => sum + planetInfluence(s, p.name),
        0,
      ) >= 12,
  },
  fwp: { check: (s, id) => achieved(s, id, "fwp") },
  fc: {
    check: (s, id) => {
      const others = s.seating.filter(
        (other) => other !== id && !s.players[other].eliminated,
      );
      const neighbors = neighborsOf(s, id);
      return others.every((other) => neighbors.includes(other));
    },
  },
  hrm: {
    check: (s, id) =>
      controlledPlanets(s, id).reduce(
        (sum, p) => sum + planetResources(s, p.name),
        0,
      ) >= 12,
  },
  mtm: {
    check: (s, id) =>
      Object.values(s.planets).filter((p) => countOf(p.units[id], "mech") > 0)
        .length >= 4,
  },
  otf: {
    check: (s, id) =>
      Object.values(s.planets).some(
        (p) =>
          countOf(p.units[id], "spacedock") === 0 &&
          countOf(p.units[id], "infantry") + countOf(p.units[id], "mech") >= 9,
      ),
  },
  pem: {
    check: (s, id) =>
      Object.keys(s.systems).some(
        (key) => productionCapacity(s, Number(key), id) >= 8,
      ),
  },
  pe: { check: (s, id) => achieved(s, id, "pe") },
  sai: {
    check: (s, id) =>
      controlledPlanets(s, id).some((p) => isLegendary(s, p.name)),
  },
  syc: {
    check: (s, id) =>
      controlledPlanets(s, id).some((p) =>
        s.systems[p.system].planets.some((other) => {
          const controller = s.planets[other].controller;
          return controller !== undefined && controller !== id;
        }),
      ),
  },
  sb: {
    check: (s, id) =>
      s.players[id].promissoryNotesInPlay.some((note) => note.owner !== id),
  },
};

export type ObjectiveStatus = {
  /** "manual" when the engine cannot verify the requirement itself. */
  met: boolean | "manual";
  cost?: Cost;
};

/**
 * Count-based objectives as [what the player has, what is needed], for
 * showing progress. Only objectives checked by a single count are here.
 */
const PROGRESS: Record<string, (s: GameState, id: PlayerId) => [number, number]> = {
  corner: (s, id) => [mostOfOneTrait(s, id), 4],
  develop: (s, id) => [unitUpgrades(s, id), 2],
  diversify: (s, id) => [colorsWithAtLeast(s, id, 2), 2],
  expand_borders: (s, id) => [nonHomePlanets(s, id), 6],
  research_outposts: (s, id) => [techSpecialtyPlanets(s, id), 3],
  build_defenses: (s, id) => [structures(s, id), 4],
  lost_outposts: (s, id) => [attachedPlanets(s, id), 2],
  deep_space: (s, id) => [systemsWhere(s, id, (sys) => sys.planets.length === 0), 3],
  infrastructure: (s, id) => [planetsWithStructuresAway(s, id), 3],
  raise_fleet: (s, id) => [largestFleet(s, id), 5],
  brain_trust: (s, id) => [techSpecialtyPlanets(s, id), 5],
  master_science: (s, id) => [colorsWithAtLeast(s, id, 2), 4],
  revolutionize: (s, id) => [unitUpgrades(s, id), 3],
  subdue: (s, id) => [nonHomePlanets(s, id), 11],
  unify_colonies: (s, id) => [mostOfOneTrait(s, id), 6],
  command_armada: (s, id) => [largestFleet(s, id), 8],
  massive_cities: (s, id) => [structures(s, id), 7],
  vast_territories: (s, id) => [systemsWhere(s, id, (sys) => sys.planets.length === 0), 5],
  protect_border: (s, id) => [planetsWithStructuresAway(s, id), 5],
  ancient_monuments: (s, id) => [attachedPlanets(s, id), 3],
  intimidate: (s, id) => [besideMecatol(s, id), 2],
  make_history: (s, id) => [notableSystems(s, id), 2],
  become_legend: (s, id) => [notableSystems(s, id), 4],
  outer_rim: (s, id) => [edgeSystems(s, id), 3],
  control_borderlands: (s, id) => [edgeSystems(s, id), 5],
  push_boundaries: (s, id) => [smallerNeighbors(s, id), 2],
  ctr: (s, id) => [systemsWithShips(s, id).length, 6],
  eap: (s, id) => [unitsOnBoard(s, id, "pds"), 4],
  faa: (s, id) => [planetsWithTrait(s, id, "CULTURAL"), 4],
  fwm: (s, id) => [unitsOnBoard(s, id, "spacedock"), 3],
  gamf: (s, id) => [unitsOnBoard(s, id, "dreadnought"), 5],
  mrm: (s, id) => [planetsWithTrait(s, id, "HAZARDOUS"), 4],
  mp: (s, id) => [planetsWithTrait(s, id, "INDUSTRIAL"), 4],
  ans: (s, id) => [factionTechnologies(s, id), 2],
  btgk: (s, id) => [wormholeTypesReached(s, id), 2],
  csl: (s, id) => nearness(s, id, (sys) => hasOthersDock(s, id, sys)),
  lsc: (s, id) => [
    systemsWithShips(s, id).filter((sys) => besideAnomaly(s, sys)).length,
    3,
  ],
  mlp: (s, id) => [mostOfOneColor(s, id), 4],
  ose: (s, id) => [seatOfEmpire(s, id), 4],
  te: (s, id) => nearness(s, id, (sys) => besideOthersHome(s, id, sys)),
};

/** How far a player is towards a count-based objective, if it is one. */
export function objectiveProgress(state: GameState, id: PlayerId, objective: string) {
  const progress = PROGRESS[objective];
  if (!progress) return undefined;
  const [have, need] = progress(state, id);
  return { have, need };
}

export function objectiveStatus(
  state: GameState,
  id: PlayerId,
  objective: string,
): ObjectiveStatus {
  const requirement = REQUIREMENTS[objective];
  if (!requirement || "manual" in requirement) return { met: "manual" };
  if ("cost" in requirement) {
    return { met: canAfford(state, id, requirement.cost), cost: requirement.cost };
  }
  return { met: requirement.check(state, id) };
}

function canAfford(state: GameState, id: PlayerId, cost: Cost) {
  const player = state.players[id];
  const ready = controlledPlanets(state, id).filter((p) => !p.exhausted);
  // A planet pays resources or influence, never both, so check the two
  // totals against every planet being put to its better use.
  const resources = ready.reduce(
    (sum, p) => sum + planetResources(state, p.name),
    0,
  );
  const influence = ready.reduce(
    (sum, p) => sum + planetInfluence(state, p.name),
    0,
  );
  const tradeGoods = player.tradeGoods - (cost.tradeGoods ?? 0);
  if (tradeGoods < 0) return false;
  if ((cost.tokens ?? 0) > player.pools.tactic + player.pools.strategy) {
    return false;
  }
  if ((cost.actionCards ?? 0) > player.actionCards.length) return false;
  if ((cost.relicFragments ?? 0) > player.relicFragments.length) return false;
  const needResources = cost.resources ?? 0;
  const needInfluence = cost.influence ?? 0;
  if (needResources > 0 && needInfluence > 0) {
    const best = ready.reduce(
      (sum, p) =>
        sum +
        Math.max(
          planetResources(state, p.name),
          planetInfluence(state, p.name),
        ),
      0,
    );
    return best + tradeGoods >= needResources + needInfluence;
  }
  return (
    resources + tradeGoods >= needResources &&
    influence + tradeGoods >= needInfluence
  );
}

function payCost(
  state: GameState,
  id: PlayerId,
  cost: Cost,
  payment: ObjectivePayment = {},
) {
  const player = playerOf(state, id);
  if (cost.resources) {
    pay(state, id, payment.resources, "resources", cost.resources);
  }
  if (cost.influence) {
    pay(state, id, payment.influence, "influence", cost.influence);
  }
  if (cost.tradeGoods) {
    ensure(
      (payment.tradeGoods ?? 0) === cost.tradeGoods,
      `Spend ${cost.tradeGoods} trade goods.`,
    );
    ensure(
      player.tradeGoods >= cost.tradeGoods,
      "You do not have enough trade goods.",
    );
    player.tradeGoods -= cost.tradeGoods;
  }
  if (cost.tokens) {
    const tokens = payment.tokens ?? { tactic: 0, strategy: 0 };
    ensure(
      tokens.tactic >= 0 &&
        tokens.strategy >= 0 &&
        tokens.tactic + tokens.strategy === cost.tokens,
      `Spend ${cost.tokens} tokens from your tactic and strategy pools.`,
    );
    ensure(
      tokens.tactic <= player.pools.tactic &&
        tokens.strategy <= player.pools.strategy,
      "You do not have those command tokens.",
    );
    player.pools.tactic -= tokens.tactic;
    player.pools.strategy -= tokens.strategy;
  }
  if (cost.actionCards) {
    const cards = payment.actionCards ?? [];
    ensure(
      cards.length === cost.actionCards && new Set(cards).size === cards.length,
      `Discard ${cost.actionCards} action cards.`,
    );
    for (const card of cards) {
      const index = player.actionCards.indexOf(card);
      ensure(index >= 0, "You do not hold that action card.");
      player.actionCards.splice(index, 1);
      state.decks.actionCards.discard.push(card);
    }
  }
  if (cost.relicFragments) {
    const fragments = payment.relicFragments ?? [];
    ensure(
      fragments.length === cost.relicFragments &&
        new Set(fragments).size === fragments.length,
      `Purge ${cost.relicFragments} relic fragments.`,
    );
    for (const fragment of fragments) {
      const index = player.relicFragments.indexOf(fragment);
      ensure(index >= 0, "You do not hold that relic fragment.");
      player.relicFragments.splice(index, 1);
    }
  }
}

export function scoreObjective(
  state: GameState,
  id: PlayerId,
  objective: string,
  payment?: ObjectivePayment,
) {
  const player = playerOf(state, id);
  const data = objectivesById[objective];
  ensure(data, "Unknown objective.");

  const isSecret = data.kind === "secret";
  const revealed = state.publicObjectives.find(
    (o) => o.id === objective && o.revealed,
  );
  if (isSecret && !revealed) {
    ensure(
      player.secretObjectives.includes(objective),
      "That is not one of your secret objectives.",
    );
  } else {
    ensure(revealed, "That objective has not been revealed.");
    ensure(!revealed.scoredBy.includes(id), "You already scored that objective.");
    ensure(!player.noPublicObjectives || isSecret, "You cannot score public objectives.");
    const home = state.systems[player.home];
    ensure(
      player.faction === "saar" ||
        home.planets.every((p) => state.planets[p].controller === id),
      "You cannot score public objectives without every planet in your home system.",
    );
  }

  const requirement = REQUIREMENTS[objective];
  if (requirement && "check" in requirement) {
    ensure(requirement.check(state, id), `You do not meet "${data.name}".`);
  }
  if (requirement && "cost" in requirement) {
    payCost(state, id, requirement.cost, payment);
  }

  if (revealed) {
    revealed.scoredBy.push(id);
  } else {
    player.secretObjectives.splice(
      player.secretObjectives.indexOf(objective),
      1,
    );
    player.scoredSecrets.push(objective);
  }
  log(
    state,
    `${player.name} scored ${isSecret ? "secret objective " : ""}"${data.name}" (${victoryPoints(state, id)} VP).`,
    { player: id },
  );
  unlockLeaders(state);
  checkVictory(state);
}

/**
 * Scores the action-phase secret objectives players have just achieved, for
 * those who hold them. Returns true if anything was scored.
 */
export function scoreAchievements(state: GameState): boolean {
  if (state.phase !== "action") return false;
  for (const id of state.seating) {
    const player = state.players[id];
    if (player.eliminated) continue;
    const scorable = player.secretObjectives.find(
      (objective) =>
        objectivesById[objective]?.phase === "action" &&
        player.achievements?.includes(objective),
    );
    if (!scorable) continue;
    scoreObjective(state, id, scorable);
    return true;
  }
  return false;
}

/** Objectives a player may try to score in the given phase. */
export function scorableObjectives(
  state: GameState,
  id: PlayerId,
  phase: "status" | "action" | "agenda",
) {
  const player = state.players[id];
  const publics = state.publicObjectives
    .filter((o) => o.revealed && !o.scoredBy.includes(id))
    .map((o) => o.id);
  return [...publics, ...player.secretObjectives].filter(
    (objective) => objectivesById[objective]?.phase === phase,
  );
}

export function requireObjectivePhase(
  objective: string,
  phase: "status" | "action" | "agenda",
) {
  const data = objectivesById[objective];
  if (!data) fail("Unknown objective.");
  ensure(
    data.phase === phase,
    `"${data.name}" is scored during the ${data.phase} phase.`,
  );
}
