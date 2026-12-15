/**
 * Differential probe for the Rust port of reactions.ts and effects/general.ts
 * (with effects/helpers.ts and the registry in effects/index.ts).
 *
 * The effect registry is narrowed to GENERAL_EFFECTS before anything reads
 * it, so the TypeScript computes what the Rust computes while the other
 * effect areas are still stubs. Pass --full to keep the whole registry. For a sample of recorded states it records:
 *   - reactionsFor for every player, every window and a set of contexts,
 *   - componentActions for every player,
 *   - which general effects are usable for every player and context,
 *   - mutations on copies: pruneWindows, openWindow, playReaction (and
 *     resolvePending) for every open window option, answerEffect for effect
 *     prompts, and play + resolve of every general effect with candidate targets.
 * The contexts and targets are written out, so the Rust test replays them.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/reactions_probe.ts [--every 10] [--out FILE]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { actionCards } from "~/game/data";
import { EffectTargets, GameError, GameState, Reaction, WindowContext, WindowId } from "~/game/types";
import { effects } from "~/game/engine/effects";
import { GENERAL_EFFECTS } from "~/game/engine/effects/general";
import * as R from "~/game/engine/reactions";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/states" },
    out: {
      type: "string",
      default: "/private/tmp/claude-501/s/368086586421/scratchpad/port/reactions/probe/reactions.jsonl",
    },
    every: { type: "string", default: "5" },
    mutateEvery: { type: "string", default: "40" },
    // Keep every effect area in the registry (for the merged Rust engine).
    full: { type: "boolean", default: false },
  },
});
const every = Number(values.every);
const mutateEvery = Number(values.mutateEvery);

// --- Narrow the registry to the general effects ---------------------------------

const TABLES = ["actionCards", "abilities", "notes", "leaders", "relics", "explorations", "planets"] as const;
const all = effects() as unknown as Record<string, Record<string, unknown>>;
const general = GENERAL_EFFECTS as unknown as Record<string, Record<string, unknown> | undefined>;
for (const table of values.full ? [] : TABLES) {
  const mine = general[table] ?? {};
  for (const key of Object.keys(all[table])) {
    if (key in mine) all[table][key] = mine[key];
    else delete all[table][key];
  }
}

const WINDOWS: WindowId[] = [
  "turnStart", "afterActivate", "afterMove", "beforeSpaceCannonHits", "combatStart", "roundStart",
  "afterRolls", "beforeCombatHits", "afterSustain", "afterShipDestroyed", "afterUnitDestroyed", "roundEnd",
  "afterRetreat", "afterCombat", "invasionStart", "afterCommit", "groundCombatStart", "afterGainControl",
  "afterProduce", "afterPlaceDock", "afterTacticalAction", "afterAction", "afterGainTradeGoods",
  "afterReplenish", "afterStrategicAction", "afterResearch", "actionCardPlayed", "turnEnd", "afterExplore",
  "beforeAfb", "announceRetreats", "beforeStrategicAction", "productionStart", "beforeHits",
  "unitDestroyedInCombat", "afterAgentExhausted", "afterActionCardDiscarded", "beforeMove",
  "afterSustainAny", "combatEnd", "afterPillage", "strategyStart", "afterPickStrategyCard", "strategyEnd",
  "statusStart", "returnStrategyCards", "gainStatusTokens", "statusEnd", "agendaStart", "agendaRevealed",
  "afterAgendaRevealed", "afterSpeakerVotes", "afterVote", "beforeVote", "whenElected",
  "whenOutcomeResolved", "afterOutcomeResolved", "publicObjectiveRevealed",
];

const SABOTAGE = actionCards.find((c) => c.name === "Sabotage")!.id;

/** Runs a mutating function on a copy of the state. */
function mutate(state: GameState, fn: (s: GameState) => unknown) {
  const s = structuredClone(state);
  const from = s.nextId;
  let result: unknown;
  try {
    result = { ok: fn(s) ?? null };
  } catch (e) {
    if (e instanceof GameError) result = { error: e.message };
    else return { crash: String(e) };
  }
  return { result, digest: digest(s), log: s.log.filter((e) => e.id >= from).map((e) => e.text) };
}

function contextsFor(state: GameState): WindowContext[] {
  const seen = new Set<string>();
  const out: WindowContext[] = [];
  const add = (c: WindowContext) => {
    const key = JSON.stringify(c);
    if (seen.has(key)) return;
    seen.add(key);
    out.push(c);
  };
  add({});
  for (const p of state.prompts) {
    if (p.kind === "window" || p.kind === "effect") add(p.context);
  }
  const planets = Object.values(state.planets);
  const mecatol = state.planets["Mecatol Rex"]?.system;
  for (const q of state.seating) {
    const system = state.tactical?.system ?? state.players[q].home;
    add({ player: q });
    add({ player: q, system });
    add({ player: q, system, noteOwner: q });
    if (mecatol !== undefined) add({ player: q, system: mecatol });
    const own = planets.find((p) => p.controller === q);
    const other = planets.find((p) => p.controller !== undefined && p.controller !== q);
    if (own) add({ player: q, planet: own.name, units: { pds: 1, spacedock: 1 } });
    if (other) add({ player: q, planet: other.name, units: { pds: 1 } });
    add({ player: q, card: "diplomacy", noteOwner: q });
    add({ player: q, card: "amd", noteOwner: q });
    add({ player: q, card: SABOTAGE, ref: 999 });
  }
  return out;
}

function targetsFor(state: GameState, id: number): EffectTargets[] {
  const next = state.seating[(state.seating.indexOf(id) + 1) % state.seating.length];
  const planets = Object.values(state.planets);
  const own = planets.find((p) => p.controller === id);
  const other = planets.find((p) => p.controller !== undefined && p.controller !== id);
  const home = state.players[id].home;
  const active = state.tactical?.system ?? home;
  const warsun = Object.values(state.systems).find((s) => (s.space[id]?.warsun?.count ?? 0) > 0)?.key;
  const out: EffectTargets[] = [
    {},
    { player: next },
    { player: next, card: state.players[next].actionCards[0], choice: state.players[next].strategyCards[0]?.id },
    { system: active },
    { system: state.players[next].home, player: next, unit: "destroyer" },
    { system: active, choice: "alpha" },
    { system: warsun ?? active, choice: "fighters" },
    { technology: "amd", planets: [] },
    { card: state.players[id].actionCards[0] },
    { pools: { ...state.players[id].pools } },
    { choice: "commodity" },
  ];
  if (own) {
    out.push({ planet: own.name });
    out.push({ planet: own.name, choice: "mech" });
    out.push({ planet: own.name, system: own.system, amount: 1 });
  }
  if (other) out.push({ planet: other.name, planets: own ? [own.name] : [] });
  return out;
}

function probeState(state: GameState, mutations: boolean) {
  const contexts = contextsFor(state);
  const reactions: Record<string, Record<string, Reaction[]>> = {};
  const components: Record<string, Reaction[]> = {};
  const usable: Record<string, string[][]> = {};
  for (const id of state.seating) {
    const mine: Record<string, Reaction[]> = {};
    for (const window of WINDOWS) {
      contexts.forEach((context, i) => {
        const found = R.reactionsFor(state, id, window, context);
        if (found.length > 0) mine[`${window}|${i}`] = found;
      });
    }
    reactions[id] = mine;
    components[id] = R.componentActions(state, id);
    usable[id] = contexts.map((context) => {
      const keys: string[] = [];
      for (const table of TABLES) {
        for (const [key, effect] of Object.entries((values.full ? all : general)[table] ?? {})) {
          const e = effect as { usable?: (s: GameState, i: number, c: WindowContext) => boolean };
          let ok: boolean;
          try {
            ok = e.usable ? e.usable(state, id, context) : true;
          } catch {
            ok = false;
          }
          if (ok) keys.push(`${table}:${key}`);
        }
      }
      return keys;
    });
  }
  const out: Record<string, unknown> = { contexts, reactions, components, usable };
  out.prune = mutate(state, (s) => R.pruneWindows(s));
  const plays: unknown[] = [];
  for (const prompt of state.prompts) {
    if (prompt.kind !== "window") continue;
    for (const reaction of prompt.options) {
      plays.push({
        player: prompt.player,
        reaction,
        promptId: prompt.id,
        play: mutate(state, (s) => R.playReaction(s, prompt.player, reaction, {}, prompt.id)),
        resolve: mutate(state, (s) => {
          R.playReaction(s, prompt.player, reaction, {}, prompt.id);
          let n = 0;
          while (R.resolvePending(s)) n++;
          return n;
        }),
      });
    }
    plays.push({ player: prompt.player, pass: prompt.id, result: mutate(state, (s) => R.passWindow(s, prompt.player, prompt.id)) });
  }
  out.plays = plays;
  out.answers = state.prompts
    .filter((p) => p.kind === "effect")
    .map((p) => mutate(state, (s) => R.answerEffect(s, p.player, p.id, {})));
  if (!mutations) return out;
  out.open = WINDOWS.map((window) => [window, mutate(state, (s) => R.openWindow(s, window, {}))]);
  const direct: unknown[] = [];
  const players = [...new Set([state.activePlayer ?? state.speaker, state.seating[0]])];
  const ctxs = contexts.slice(0, 1).concat(contexts.filter((c) => c.player !== undefined).slice(0, 6));
  for (const id of players) {
    const targets = targetsFor(state, id);
    for (const table of ["actionCards", "abilities", "notes"] as const) {
      for (const [key, effect] of Object.entries((values.full ? all : general)[table] ?? {})) {
        const e = effect as {
          play?: (s: GameState, i: number, t: EffectTargets, c: WindowContext) => void;
          resolve: (s: GameState, i: number, t: EffectTargets, c: WindowContext) => void;
        };
        targets.forEach((t, ti) => {
          ctxs.forEach((c, ci) => {
            if (ci > 0 && ti > 2) return;
            direct.push({
              player: id,
              table,
              key,
              targets: t,
              context: c,
              result: mutate(state, (s) => {
                e.play?.(s, id, t, c);
                e.resolve(s, id, t, c);
              }),
            });
          });
        });
      }
    }
  }
  out.direct = direct;
  return out;
}

const header = {
  file: "registry",
  line: 0,
  windows: WINDOWS,
  keys: Object.fromEntries(TABLES.map((t) => [t, Object.keys(all[t])])),
  meta: Object.fromEntries(
    TABLES.map((t) => [
      t,
      Object.entries(all[t]).map(([k, e]) => {
        const x = e as { windows?: string[]; action?: boolean; targets?: string[]; keep?: boolean };
        return [k, x.windows ?? null, !!x.action, x.targets ?? null, !!x.keep];
      }),
    ]),
  ),
};
const lines: string[] = [JSON.stringify(header)];
let count = 0;
const files = readdirSync(values.in!)
  .filter((f) => f.endsWith(".jsonl"))
  .sort();
for (const file of files) {
  const states = readFileSync(join(values.in!, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    const results = probeState(state, i % mutateEvery === 0);
    lines.push(JSON.stringify({ file, line: i, results }));
    count++;
  }
}
writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`Probed ${count} states from ${files.length} files into ${values.out}`);
