/** Times replaying the recorded games with applyAction alone, for comparison with bin/bench. */
import { readdirSync, readFileSync } from "node:fs";
import { applyAction } from "~/game/engine";
const dir = process.argv[2] ?? "engine-rs/traces/base";
const games = readdirSync(dir).filter((f) => f.endsWith(".jsonl")).map((f) => {
  const lines = readFileSync(`${dir}/${f}`, "utf8").trim().split("\n").map((l) => JSON.parse(l));
  return { initial: lines[0].initial, moves: lines.filter((l) => l.a) };
});
const start = performance.now();
let n = 0;
for (const g of games) {
  let state = g.initial;
  for (const m of g.moves) { const r = applyAction(state, m.p, m.a); if (!r.ok) throw new Error(r.error); state = r.state; n++; }
}
const t = (performance.now() - start) / 1000;
console.log(`${n} moves in ${t.toFixed(2)}s: ${((1e6 * t) / n).toFixed(1)} µs/move`);
