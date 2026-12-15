/**
 * Differential probe for the foundation of the Rust port: the data layer,
 * hexDistance and the engine modules helpers, units, thundersEdge, board,
 * leaders, control, relics, economy, payment and events.
 *
 * For a sample of the recorded mid-game states it computes the results of
 * the modules' read-only functions (for every player, system and planet), and
 * runs the mutating ones that need nothing outside those modules on copies of
 * the state, recording what they return and a digest of the state after.
 * engine/tests/probe_foundation.rs computes the same in Rust.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/probeFoundation.ts [--every 5]
 *
 * Writes engine-rs/traces/probe-foundation.jsonl: a "data" line first, then
 * one line per sampled state: {file, line, results}.
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import {
  actionCards,
  agendas,
  availableTechnologies,
  enabledContent,
  Expansion,
  explorations,
  factionSetupFor,
  factionSetups,
  isShip,
  objectives,
  relics,
  resolveTechnology,
  strategyCardsFor,
  technologies,
  unitFor,
  UnitType,
} from "~/game/data";
import { systemData } from "~/data/systemData";
import { factions } from "~/data/factionData";
import { buildHexGraph, getPositionsWithinDistance } from "~/utils/hexDistance";
import { GameError, GameState } from "~/game/types";
import * as H from "~/game/engine/helpers";
import * as U from "~/game/engine/units";
import * as T from "~/game/engine/thundersEdge";
import * as B from "~/game/engine/board";
import * as L from "~/game/engine/leaders";
import * as C from "~/game/engine/control";
import * as R from "~/game/engine/relics";
import * as E from "~/game/engine/economy";
import * as P from "~/game/engine/payment";
import * as V from "~/game/engine/events";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/states" },
    out: { type: "string", default: "engine-rs/traces/probe-foundation.jsonl" },
    every: { type: "string", default: "5" },
  },
});
const every = Number(values.every);

const UNIT_TYPES: UnitType[] = [
  "carrier",
  "cruiser",
  "destroyer",
  "dreadnought",
  "fighter",
  "flagship",
  "infantry",
  "mech",
  "pds",
  "spacedock",
  "warsun",
];
const ALL_EXPANSIONS: Expansion[] = ["pok", "codex1", "codex2", "codex3", "codex4", "te"];
const EXPANSION_SETS: Expansion[][] = [[], ["pok"], ["pok", "te"], ALL_EXPANSIONS];

/** JSON has no Infinity; the Rust side writes its INFINITY as null too. */
const inf = (n: number) => (n === Infinity ? null : n);

function attempt<T>(fn: () => T): { ok: T | null } | { error: string } {
  try {
    return { ok: fn() ?? null };
  } catch (e) {
    if (e instanceof GameError) return { error: e.message };
    throw e;
  }
}

/** Runs a mutating function on a copy of the state. */
function mutate(state: GameState, fn: (s: GameState) => unknown) {
  const s = structuredClone(state);
  const from = s.nextId;
  const result = attempt(() => fn(s));
  return {
    result,
    digest: digest(s),
    log: s.log.filter((e) => e.id >= from).map((e) => e.text),
  };
}

// --- Data ---------------------------------------------------------------------

function probeData() {
  const setups = factionSetups.map((s) => [s.faction, s.variant ?? null]);
  const unitTechSets = [
    [],
    technologies.filter((t) => t.unitUpgrade).map((t) => t.id),
    ["ws"],
    ["ff2", "cv2", "dd2"],
  ];
  const unitFors: unknown[] = [];
  for (const [faction] of setups) {
    for (const expansions of EXPANSION_SETS) {
      for (const techs of unitTechSets) {
        for (const type of UNIT_TYPES) {
          unitFors.push(unitFor(faction as never, type, techs, expansions)?.id ?? null);
        }
      }
    }
  }
  return {
    unitFor: unitFors,
    availableTechnologies: setups.map(([faction]) =>
      EXPANSION_SETS.map((e) => availableTechnologies(faction as never, e).map((t) => t.id)),
    ),
    strategyCardsFor: EXPANSION_SETS.map((e) => strategyCardsFor(e).map((c) => c.id)),
    resolveTechnology: technologies.map((t) =>
      EXPANSION_SETS.map((e) => resolveTechnology(t.id, e)?.id ?? null),
    ),
    enabled: EXPANSION_SETS.map((e) => [
      enabledContent(actionCards, e).map((c) => c.id),
      enabledContent(agendas, e).map((c) => c.id),
      enabledContent(objectives, e).map((c) => c.id),
      enabledContent(relics, e).map((c) => c.id),
      enabledContent(technologies, e).map((c) => c.id),
      enabledContent(explorations, e).map((c) => c.id),
    ]),
    factionSetupFor: setups.map(([faction, variant]) => {
      const s = factionSetupFor(faction as never, (variant ?? undefined) as never);
      return s ? [s.faction, s.variant ?? null, s.homePlanets] : null;
    }),
    systemIds: Object.keys(systemData),
    factionIds: Object.keys(factions),
  };
}

// --- States -------------------------------------------------------------------

function probeState(state: GameState) {
  const players = state.seating;
  const keys = Object.keys(state.systems).map(Number);
  const planetNames = Object.keys(state.planets);

  const helpers = {
    activePlayers: H.activePlayers(state),
    initiativeOrder: H.initiativeOrder(state),
    openPrompts: H.openPrompts(state).map((p) => p.id),
    mechAbilitiesActive: U.mechAbilitiesActive(state),
    players: players.map((id) => ({
      name: H.playerName(state, id),
      clockwise: H.clockwiseFrom(state, id),
      initiative: H.initiativeOf(state, id),
      totalTokens: H.totalTokens(state.players[id]),
      tokensOnBoard: H.tokensOnBoard(state, id),
      tokensHeldByOthers: H.tokensHeldByOthers(state, id),
      tokensInReinforcements: H.tokensInReinforcements(state, id),
      handLimit: inf(H.handLimit(state, id)),
      secretObjectiveLimit: H.secretObjectiveLimit(state, id),
      hasTech: H.hasTech(state, id, "amd", "lwd", "gd"),
      units: UNIT_TYPES.map((t) => {
        const unit = H.unitOf(state, id, t);
        return {
          unit: unit ?? null,
          movesAsShip: H.movesAsShip(state, id, t),
          onBoard: H.unitsOnBoard(state, id, t),
          captured: H.unitsCaptured(state, id, t),
          available: inf(H.unitsAvailable(state, id, t)),
          unitIs: U.unitIs(state, id, t, unit?.id ?? "none"),
          groundForceFor: U.isGroundForceFor(state, id, t),
        };
      }),
    })),
  };

  const systems = keys.map((key) => {
    const s = state.systems[key];
    return {
      key,
      info: B.infoOf(s)?.id ?? null,
      anomalies: B.anomaliesOf(s),
      wormholesOf: B.wormholesOf(s),
      wormholesIn: [B.wormholesIn(state, s), ...players.map((p) => B.wormholesIn(state, s, p))],
      adjacent: [B.adjacentSystems(state, key), ...players.map((p) => B.adjacentSystems(state, key, p))],
      physical: keys.filter((k) => B.physicallyAdjacent(state, key, k)),
      onEdge: B.isOnEdge(state, key),
      tears: B.tearOwners(state, s),
      rift: B.isGravityRift(state, s),
      home: B.isHomeSystem(s),
      players: players.map((p) => ({
        capacity: B.capacityIn(state, key, p),
        dockAllowance: B.dockFighterAllowance(state, key, p),
        nonFighter: B.nonFighterShips(state, key, p),
        fleetProblem: B.fleetProblem(state, key, p) ?? null,
        retreat: B.retreatOptions(state, key, p),
        others: B.otherShipOwners(s, p),
        freeRiders: B.freeRiders(state, p, s.space[p]),
        groundForces: U.groundForcesIn(state, p, s.space[p]),
        production: [
          E.productionCapacity(state, key, p),
          E.productionCapacity(state, key, p, { docksOnly: true }),
          E.productionCapacity(state, key, p, { excludeDocks: true }),
        ],
        shipsPresent: C.shipsPresent(state, key, p),
      })),
    };
  });

  const planets = planetNames.map((name) => ({
    name,
    info: B.planetInfo(state, name)?.name ?? null,
    resources: B.planetResources(state, name),
    influence: B.planetInfluence(state, name),
    tech: B.planetTechSpecialties(state, name),
    traits: B.planetTraits(state, name),
    legendary: B.isLegendary(state, name),
    demilitarized: B.isDemilitarized(state.planets[name]),
  }));

  const destinations = keys.slice(0, 8);
  const playerResults = players.map((id) => {
    const controlled = B.controlledPlanets(state, id).map((p) => p.name);
    const home = state.players[id].home;
    const routes = B.systemsWithShips(state, id).flatMap((origin) =>
      [...destinations, home].map((to) => {
        const ships = H.unitTypes(origin.space[id]).filter(isShip);
        const rules = B.moveRulesFor(state, id, to, { origin: origin.key, ships });
        const route = B.findRoute(state, origin.key, 2, rules);
        return {
          from: origin.key,
          to,
          route: route ?? null,
          problem: B.routeProblem(state, route?.path ?? [origin.key, to], 1, rules) ?? null,
          riftsExited: route ? B.riftsExited(state, route.path, rules) : null,
          riftRolls: route ? B.riftRolls(state, route.path, rules) : null,
        };
      }),
    );
    return {
      controlled,
      withUnits: B.systemsWithUnits(state, id).map((s) => s.key),
      withShips: B.systemsWithShips(state, id).map((s) => s.key),
      presence: B.presence(state, id),
      neighbors: B.neighborsOf(state, id),
      areNeighbors: players.map((o) => B.areNeighbors(state, id, o)),
      fleetLimit: inf(B.fleetLimit(state, id)),
      victoryPoints: C.victoryPoints(state, id),
      scoredObjectives: C.scoredObjectives(state, id),
      commanderSources: L.commanderSources(state, id),
      commandersFor: L.commandersFor(state, id),
      usableLeaders: L.usableLeaders(state, id),
      hasBreakthrough: T.hasBreakthrough(state, id),
      synergy: T.synergyColors(state, id),
      tradeGoodValue: E.tradeGoodValue(state, id),
      productionOptions: E.productionOptions(state, id),
      productionCost: UNIT_TYPES.map((t) =>
        attempt(() =>
          E.productionCost(state, id, [
            { type: t, count: 1 },
            { type: "fighter", count: 3 },
            { type: t, count: 2 },
          ]),
        ),
      ),
      findPayment: [0, 1, 3, 5, 8, 13].flatMap((amount) =>
        (["resources", "influence"] as const).map((c) => P.findPayment(state, id, amount, c) ?? null),
      ),
      paymentValue: (["resources", "influence", "either"] as const).flatMap((c) => [
        E.paymentValue(state, { planets: controlled, tradeGoods: 2 }, c, true, id),
        E.paymentValue(state, { planets: controlled, tradeGoods: 2 }, c, false),
      ]),
      fragmentSet: [1, 2, 3].map((n) => R.fragmentSet(state, id, n) ?? null),
      moveRules: B.moveRulesFor(state, id, home),
      routes,
    };
  });

  const graph = buildHexGraph(state.map);
  const hex = {
    edges: [...graph.edges].map(([k, m]) => [k, [...m]]),
    within: state.map.map((_, i) => [...getPositionsWithinDistance(graph, i, 2)]),
  };

  // Mutations, each on its own copy.
  const fragments = (["cultural", "hazardous", "industrial", "frontier"] as const).flatMap((deck) =>
    explorations.filter((e) => e.resolution === "fragment" && e.deck === deck).map((e) => e.id).slice(0, 2),
  );
  const mutations = {
    players: players.map((id, index) => {
      const other = players[(index + 1) % players.length];
      return {
        draw: mutate(state, (s) => H.drawActionCards(s, id, 2)),
        secret: mutate(state, (s) => H.drawSecretObjective(s, id)),
        commodities: mutate(state, (s) => [
          R.gainCommodities(s, id, 2),
          R.convertCommodities(s, id, 1),
          R.convertCommodities(s, id),
        ]),
        tokens: mutate(state, (s) => [
          R.gainCommandTokens(s, id, 2, "fleet"),
          R.gainCommandTokens(s, id, 20, R.poolChoice("nonsense")),
        ]),
        pay: mutate(state, (s) =>
          E.pay(s, id, P.findPayment(s, id, 3, "resources"), "resources", 3),
        ),
        payBad: mutate(state, (s) =>
          E.pay(
            s,
            id,
            { planets: B.controlledPlanets(s, id).map((p) => p.name), tradeGoods: 1 },
            "influence",
            99,
          ),
        ),
        relic: mutate(state, (s) => [
          R.gainRelic(s, id, "shard"),
          R.gainRelic(s, id) ?? null,
          R.gainRelic(s, id, "dynamiscore"),
          R.exhaustRelic(s, id, "shard") ?? null,
          R.readyRelic(s, id, "shard"),
          R.transferRelic(s, id, other, "shard") ?? null,
          R.purgeRelic(s, id, "dynamiscore") ?? null,
        ]),
        note: mutate(state, (s) => {
          s.players[id].promissoryNotesInPlay.push({ id: "sftt", owner: other });
          s.players[id].bonusVictoryPoints += 1;
          V.returnNoteInPlay(s, id, "sftt", other);
        }),
        fragments: mutate(state, (s) => {
          s.players[id].relicFragments = [...fragments];
          return [
            R.fragmentSet(s, id, 2) ?? null,
            attempt(() => R.checkFragments(s, id, fragments.slice(0, 2), 2)),
            attempt(() => R.checkFragments(s, id, [fragments[0], fragments[2]], 2)),
            attempt(() => R.checkFragments(s, id, [fragments[0], fragments[0]], 2)),
            attempt(() => R.checkFragments(s, id, undefined, 3, {})),
            R.purgeFragments(s, id, fragments.slice(1, 4)) ?? null,
          ];
        }),
        breakthrough: mutate(state, (s) => {
          const setup = factionSetupFor(s.players[id].faction);
          s.players[id].breakthrough = { id: setup?.breakthrough ?? "none", unlocked: false, exhausted: false };
          T.gainBreakthrough(s, id);
          return [T.synergyColors(s, id), T.readyBreakthrough(s, id, setup?.breakthrough ?? "none")];
        }),
        eliminate: mutate(state, (s) => {
          for (const system of Object.values(s.systems)) delete system.space[id];
          for (const planet of Object.values(s.planets)) {
            delete planet.units[id];
            if (planet.controller === id) planet.controller = undefined;
          }
          C.checkElimination(s, id);
        }),
        unlock: mutate(state, (s) => {
          s.options.expansions = ["pok"];
          for (const p of s.seating) {
            s.players[p].leaders = [
              { id: `${s.players[p].faction}commander`, type: "commander", status: "locked" },
              { id: `${s.players[p].faction}hero`, type: "hero", status: "locked" },
            ];
          }
          L.checkCommanderUnlocks(s);
          C.unlockLeaders(s);
          return [L.commandersFor(s, id), L.usableLeaders(s, id)];
        }),
        removeUnits: mutate(state, (s) => {
          const system = B.systemsWithUnits(s, id)[0];
          if (!system) return null;
          return H.unitTypes(system.space[id]).map((t) =>
            attempt(() => [H.removeUnits(system.space, id, t, 1, false), H.removeUnits(system.space, id, t, 9)]),
          );
        }),
        returnCaptured: mutate(state, (s) => {
          s.players[id].captured = [
            { owner: other, type: "fighter", count: 2 },
            { owner: other, type: "infantry", count: 1 },
          ];
          return [E.returnCaptured(s, id, "fighter", 3), E.returnCaptured(s, id, "infantry", 0)];
        }),
      };
    }),
    victory: mutate(state, (s) => {
      s.options.victoryPoints = 1;
      C.checkVictory(s);
    }),
    statusEnd: mutate(state, (s) => {
      for (const p of s.seating) s.players[p].promissoryNotesInPlay.push({ id: "gift", owner: p });
      V.statusEndEffects(s);
    }),
    nexus: mutate(state, (s) => C.activateNexus(s)),
  };

  return { helpers, systems, planets, players: playerResults, hex, mutations };
}

const lines: string[] = [JSON.stringify({ file: "data", line: 0, results: probeData() })];
let count = 0;
const files = readdirSync(values.in!)
  .filter((f) => f.endsWith(".jsonl"))
  .sort();
for (const file of files) {
  const states = readFileSync(join(values.in!, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    lines.push(JSON.stringify({ file, line: i, results: probeState(state) }));
    count++;
  }
}
writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`Probed ${count} states from ${files.length} files into ${values.out}`);
