/**
 * Prints the TypeScript engine's state after move N of a trace, as canonical
 * JSON (sorted keys), to compare with the Rust engine's state at a divergence.
 * N = 0 is the starting state.
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/stateAt.ts engine-rs/traces/base/1-0.jsonl 120 > ts.json
 */
import { readFileSync } from "node:fs";
import { applyAction } from "~/game/engine";
import { canonical } from "./canon";

const [file, at] = process.argv.slice(2);
const lines = readFileSync(file, "utf8").trim().split("\n").map((l) => JSON.parse(l));
let state = lines[0].initial;
const n = Number(at);
for (let i = 0; i < n; i++) {
  const move = lines[1 + i];
  const next = applyAction(state, move.p, move.a);
  if (!next.ok) throw new Error(`move ${i} rejected: ${next.error}`);
  state = next.state;
}
console.log(canonical(state));
