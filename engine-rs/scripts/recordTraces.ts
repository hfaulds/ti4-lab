/**
 * Records arena games as traces for the Rust engine's parity tests: the
 * starting state, then every action played with a digest of the state after
 * it. Each trace is replayed here from the JSON starting state first, so a
 * trace only exists if the TypeScript engine reproduces it.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/recordTraces.ts \
 *     --out engine-rs/traces/base --seeds 20 [--first-seed 1] [--bots scorer]
 *
 * Each game is one JSON-lines file: a header with the starting state, then one
 * line per action ({ p, a, d }), then { end: digest }.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { DEFAULT_OPTIONS, factionsFor, playGame, schedule } from "~/game/arena/arena";
import { draftedMap } from "~/game/arena/maps";
import { applyAction } from "~/game/engine";
import { testGame } from "~/game/engine/testing";
import { digest } from "./canon";

const { values } = parseArgs({
  options: {
    out: { type: "string" },
    seeds: { type: "string", default: "10" },
    "first-seed": { type: "string", default: "1" },
    bots: { type: "string", default: "scorer" },
    fixed: { type: "boolean", default: false },
  },
});
if (!values.out) throw new Error("--out DIR is required");
mkdirSync(values.out, { recursive: true });
const bots = values.bots!.split(/,(?![^,:]*=)/);
const first = Number(values["first-seed"]);
const options = { ...DEFAULT_OPTIONS, factions: "all" as const, maps: values.fixed ? ("fixed" as const) : undefined };

for (const job of schedule(bots, Array.from({ length: Number(values.seeds) }, (_, i) => first + i))) {
  const initial = testGame({
    seed: job.seed,
    factions: factionsFor(job.seed, options.factions),
    victoryPoints: options.victoryPoints,
    map: options.maps === "fixed" ? undefined : draftedMap(job.seed),
  });
  const lines: string[] = [];
  const moves: { p: number; a: unknown; d: string }[] = [];
  const result = await playGame(job, options, (state, _n, { player, action }) => {
    moves.push({ p: player, a: action, d: digest(state) });
  });

  // Replay from the JSON starting state: the trace must reproduce exactly.
  let state = JSON.parse(JSON.stringify(initial));
  moves.forEach((move, i) => {
    const next = applyAction(state, move.p, move.a as never);
    if (!next.ok) throw new Error(`seed ${job.seed}: move ${i} rejected on replay: ${next.error}`);
    state = next.state;
    if (digest(state) !== move.d) throw new Error(`seed ${job.seed}: move ${i} differs on replay`);
  });

  lines.push(JSON.stringify({ seed: job.seed, rotation: job.rotation, lineup: job.lineup, start: digest(initial), initial }));
  for (const move of moves) lines.push(JSON.stringify(move));
  lines.push(JSON.stringify({ end: digest(state), winner: result.winner ?? null, moves: moves.length }));
  const file = join(values.out, `${job.seed}-${job.rotation}.jsonl`);
  writeFileSync(file, lines.join("\n") + "\n");
  console.log(`${file}: ${moves.length} moves, ended ${result.endReason}`);
}
