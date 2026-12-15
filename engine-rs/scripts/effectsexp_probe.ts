/**
 * Differential probe for the expansion effects (effects/leaders.ts, pok.ts,
 * te.ts) of the Rust port. For a sample of the recorded states, with the
 * expansions turned on and some expansion holdings added, it records every
 * effect's `usable` and `bot` for each player in a few window contexts, and
 * runs `play` then `resolve` with the bot's choices on a copy of the state.
 * engine/src/engine/effects/te_probe.rs computes the same in Rust.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/effectsexp_probe.ts --out <file> [--every 40]
 */
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { explorations } from "~/game/data";
import { GameError, GameState, WindowContext } from "~/game/types";
import { LEADER_EFFECTS } from "~/game/engine/effects/leaders";
import { POK_EFFECTS } from "~/game/engine/effects/pok";
import { TE_EFFECTS } from "~/game/engine/effects/te";
import { KELERES_RIDERS } from "~/game/engine/effects/agenda";
import type { EffectArea } from "~/game/engine/effects/index";
import { Effect } from "~/game/engine/effects/types";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/states" },
    out: { type: "string" },
    every: { type: "string", default: "40" },
  },
});
const every = Number(values.every);

const TABLES = ["actionCards", "abilities", "notes", "leaders", "relics", "explorations", "planets"] as const;
const effects: [string, Effect][] = [];
for (const area of [LEADER_EFFECTS, POK_EFFECTS, TE_EFFECTS] as EffectArea[]) {
  for (const table of TABLES) {
    for (const [id, effect] of Object.entries(area[table] ?? {})) {
      // The Keleres riders belong to effects/agenda.ts.
      if (area === POK_EFFECTS && table === "notes" && id in KELERES_RIDERS) continue;
      effects.push([`${table}:${id}`, effect]);
    }
  }
}

/** Adds expansion holdings so that more effects have something to work on. */
function enrich(state: GameState) {
  state.options.expansions = ["pok", "te"];
  state.turnEnding = state.activePlayer ?? state.seating[0];
  state.expedition = [state.seating[1], null, null, null, null, null];
  for (const system of Object.values(state.systems)) {
    if (system.planets.length === 0 && system.homeOf === undefined) system.frontier = true;
  }
  const fragments = explorations.filter((e) => e.resolution === "fragment").map((e) => e.id);
  state.seating.forEach((p, i) => {
    const player = state.players[p];
    player.relicFragments = fragments.slice(0, 2 + (i % 2));
    player.commodities = player.commodityLimit;
    player.tradeGoods += 3;
  });
  state.players[state.seating[0]].edictTokens = [state.seating[1], state.seating[2], state.seating[1]];
}

function contexts(state: GameState, q: number): WindowContext[] {
  const next = state.seating[(state.seating.indexOf(q) + 1) % state.seating.length];
  const home = state.players[q].home;
  const planet = state.systems[home]?.planets[0];
  const active = state.tactical?.system ?? home;
  return [
    {},
    { player: q },
    {
      player: q,
      system: home,
      planet,
      unit: "infantry",
      amount: 2,
      players: [q, next],
      cards: planet ? [planet] : undefined,
    },
    {
      player: next,
      system: home,
      planet,
      unit: "cruiser",
      card: state.decks.actionCards.discard.at(-1),
      ref: state.prompts[0]?.id,
      noteOwner: next,
    },
    { player: next, system: active, players: [next, q] },
  ];
}

/** A call's result, or "X" when it throws. */
function attempt<T>(fn: () => T): T | "X" {
  try {
    return fn();
  } catch {
    return "X";
  }
}

function probeState(base: GameState) {
  const state = structuredClone(base);
  enrich(state);
  const usable: unknown[] = [];
  const bots: unknown[] = [];
  const runs: unknown[] = [];
  for (const [name, effect] of effects) {
    for (const q of state.seating) {
      contexts(state, q).forEach((context, c) => {
        const ok = effect.usable ? attempt(() => effect.usable!(state, q, context)) : null;
        usable.push(ok);
        const targets = effect.bot ? attempt(() => effect.bot!(state, q, context)) : undefined;
        bots.push(targets === undefined ? null : targets);
        if (c < 2 || ok === false || ok === "X" || targets === "X" || targets === undefined) return;
        const s = structuredClone(state);
        const from = s.nextId;
        let result: unknown;
        try {
          effect.play?.(s, q, targets, context);
          effect.resolve(s, q, targets, context);
          result = "ok";
        } catch (e) {
          result = e instanceof GameError ? { error: e.message } : "X";
        }
        runs.push({
          name,
          q,
          c,
          result,
          digest: result === "X" ? null : digest(s),
          log: result === "X" ? null : s.log.filter((e) => e.id >= from).map((e) => e.text),
        });
      });
    }
  }
  return { usable, bots, runs };
}

const lines: string[] = [JSON.stringify({ effects: effects.map(([name]) => name) })];
let count = 0;
const files = readdirSync(values.in!)
  .filter((f) => f.endsWith(".jsonl"))
  .sort();
for (const file of files) {
  const states = readFileSync(join(values.in!, file), "utf8").trim().split("\n");
  for (let i = 0; i < states.length; i += every) {
    const state = JSON.parse(states[i]) as GameState;
    lines.push(JSON.stringify({ file, line: i, ...probeState(state) }));
    count++;
  }
}
writeFileSync(values.out!, lines.join("\n") + "\n");
console.log(`Probed ${count} states from ${files.length} files into ${values.out}`);
