/**
 * Differential probe for the wave-2 "flow" port (index, phases, strategic,
 * technology, objectives): for recorded states it computes the read-only
 * functions of those modules for every player (and every objective and
 * technology), and runs the mutating ones that need nothing outside the
 * foundation on copies of the state, recording what they return, a digest of
 * the state after and the log text. engine/tests/flow_probe.rs computes the
 * same in Rust.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/flow_probe.ts --out <file> [--every 2]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { objectives, strategyCards, technologies } from "~/game/data";
import { GameError, GameState } from "~/game/types";
import { ObjectivePayment, Research } from "~/game/actions";
import * as P from "~/game/engine/phases";
import * as S from "~/game/engine/strategic";
import * as T from "~/game/engine/technology";
import * as O from "~/game/engine/objectives";
import { findPayment } from "~/game/engine/payment";
import { controlledPlanets, planetTechSpecialties } from "~/game/engine/board";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/states" },
    out: { type: "string" },
    every: { type: "string", default: "3" },
  },
});
if (!values.out) throw new Error("--out FILE is required");
const every = Number(values.every);

const inf = (n: number) => (n === Infinity ? null : n);

function attempt<T>(fn: () => T): { ok: T | null } | { error: string } {
  try {
    return { ok: fn() ?? null };
  } catch (e) {
    if (e instanceof GameError) return { error: e.message };
    throw e;
  }
}

function mutate(state: GameState, fn: (s: GameState) => unknown) {
  const s = structuredClone(state);
  const from = s.nextId;
  const result = attempt(() => fn(s));
  return { result, digest: digest(s), log: s.log.filter((e) => e.id >= from).map((e) => e.text) };
}

const PHASES = ["status", "action", "agenda"] as const;

/** A payment for a cost-based objective, as a player might make it. */
function paymentFor(state: GameState, id: number, objective: string): ObjectivePayment | undefined {
  const cost = O.objectiveStatus(state, id, objective).cost;
  if (!cost) return undefined;
  const payment: ObjectivePayment = {};
  if (cost.resources) payment.resources = findPayment(state, id, cost.resources, "resources") ?? undefined;
  if (cost.influence) payment.influence = findPayment(state, id, cost.influence, "influence") ?? undefined;
  if (cost.tradeGoods) payment.tradeGoods = cost.tradeGoods;
  if (cost.tokens) {
    const tactic = Math.min(cost.tokens, state.players[id].pools.tactic);
    payment.tokens = { tactic, strategy: cost.tokens - tactic };
  }
  if (cost.actionCards) payment.actionCards = state.players[id].actionCards.slice(0, cost.actionCards);
  if (cost.relicFragments) payment.relicFragments = state.players[id].relicFragments.slice(0, cost.relicFragments);
  return payment;
}

function probeState(state: GameState) {
  const players = state.seating;
  const objectiveIds = objectives.map((o) => o.id);
  const read = {
    cardsPerPlayer: P.cardsPerPlayer(state),
    availableStrategyCards: P.availableStrategyCards(state),
    fleetPoolLimit: inf(S.fleetPoolLimit(state)),
    strategyKinds: strategyCards.map((c) => S.strategyKind(c.id)),
    requireObjectivePhase: objectiveIds.map((o) => PHASES.map((p) => attempt(() => O.requireObjectivePhase(o, p)))),
    players: players.map((id) => ({
      actionsAllowed: P.actionsAllowed(state, id),
      requireTurn: attempt(() => P.requireTurn(state, id)),
      requireAction: attempt(() => P.requireAction(state, id)),
      ownedColors: Object.entries(T.ownedColors(state, id)),
      researchable: T.researchableTechnologies(state, id).map((t) => t.id),
      missing: technologies.map((t) => T.missingPrerequisites(state, id, t.id)),
      status: objectiveIds.map((o) => O.objectiveStatus(state, id, o)),
      progress: objectiveIds.map((o) => O.objectiveProgress(state, id, o) ?? null),
      scorable: PHASES.map((p) => O.scorableObjectives(state, id, p)),
    })),
  };

  const mutations = {
    players: players.map((id) => {
      const scorable = [...new Set(PHASES.flatMap((p) => O.scorableObjectives(state, id, p)))];
      const score = scorable.map((o) => ({
        objective: o,
        bare: mutate(state, (s) => O.scoreObjective(s, id, o)),
        paid: mutate(state, (s) => O.scoreObjective(s, id, o, paymentFor(state, id, o))),
      }));
      const publics = state.publicObjectives.filter((o) => o.revealed).map((o) => o.id);
      const secrets = state.players[id].secretObjectives;
      const status = mutate(state, (s) =>
        P.scoreStatusObjectives(s, id, publics[0], secrets[0], paymentFor(state, id, publics[0] ?? ""), undefined),
      );
      const statusNone = mutate(state, (s) => P.scoreStatusObjectives(s, id));
      const pools = state.players[id].pools;
      const redistribute = [
        mutate(state, (s) => P.redistribute(s, id, 2, { ...pools, tactic: pools.tactic + 2 })),
        mutate(state, (s) => P.redistribute(s, id, 3, { ...pools, strategy: pools.strategy + 3 })),
        mutate(state, (s) => P.redistribute(s, id, 2, { ...pools, tactic: pools.tactic + 5 })),
        mutate(state, (s) => P.redistribute(s, id, 1, { ...pools, fleet: pools.fleet + 1, tactic: -1 })),
      ];
      // Research only where it fails before a window would open (or the Nekro).
      const research: unknown[] = [];
      const ready = controlledPlanets(state, id)
        .filter((p) => !p.exhausted && planetTechSpecialties(state, p.name).length > 0)
        .map((p) => p.name);
      const owned = state.players[id].technologies.slice(0, 1);
      const candidates = [...owned, ...T.researchableTechnologies(state, id).map((t) => t.id)];
      candidates.forEach((tech, i) => {
        const requests: Research[] = [{ technology: tech }, { technology: tech, skips: ready }];
        if (i < 6) requests.push({ technology: tech, skips: ready.slice(0, 1), useAida: true, prophetsTears: true });
        for (const request of requests) {
          // A dry run first: successes open windows, which are not ported yet.
          const fails = "error" in attempt(() => T.research(structuredClone(state), id, request));
          if (fails || state.players[id].faction === "nekro") {
            research.push({ request, ...mutate(state, (s) => T.research(s, id, request)) });
          }
        }
      });
      const duress = mutate(state, (s) => {
        const other = s.seating.find((p) => p !== id)!;
        s.duress = { player: id, by: other };
        P.breakDuress(s, id);
      });
      return { score, status, statusNone, redistribute, research, duress };
    }),
    achievements: mutate(state, (s) => {
      for (const id of s.seating) s.players[id].achievements = [...s.players[id].secretObjectives];
      const scored: boolean[] = [];
      for (let i = 0; i < 3; i++) scored.push(O.scoreAchievements(s));
      return scored;
    }),
    orderAgendas: mutate(state, (s) => {
      const cards = s.decks.agendas.draw.slice(0, 2);
      S.orderAgendas(s, cards, cards.slice(1), cards.slice(0, 1));
    }),
    orderAgendasBad: mutate(state, (s) => {
      const cards = s.decks.agendas.draw.slice(0, 2);
      S.orderAgendas(s, cards, cards.slice(1), []);
    }),
    undoLastPick: mutate(state, (s) => {
      const id = s.seating[0];
      const card = s.players[id].strategyCards[0]?.id ?? s.strategyCards[0];
      s.lastPick = { player: id, card, bonus: 2 };
      P.undoLastPick(s);
    }),
  };
  return { read, mutations };
}

const lines: string[] = [];
const files = readdirSync(values.in!)
  .filter((f) => f.endsWith(".jsonl"))
  .sort();
for (const file of files) {
  const states = readFileSync(join(values.in!, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    lines.push(JSON.stringify({ file, line: i, results: probeState(state) }));
  }
}
writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`Probed ${lines.length} states from ${files.length} files into ${values.out}`);
