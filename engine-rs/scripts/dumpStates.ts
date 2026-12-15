/**
 * Replays recorded traces and dumps a sample of the intermediate game states,
 * so the Rust state types can be round-trip tested on mid-game shapes
 * (combat, agenda, prompts, pending effects, transactions...).
 *
 *   fnm exec --using=22.12.0 npx tsx engine-rs/scripts/dumpStates.ts \
 *     [--in engine-rs/traces/base] [--out engine-rs/traces/states] [--every 25]
 *
 * Writes every Nth state of each trace, plus every state that shows a shape
 * (a key path, or a kind/type/step/stage value) not seen in any state dumped
 * before. One GameState JSON per line in <out>/<trace>.jsonl.
 */
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { parseArgs } from "node:util";
import { applyAction } from "~/game/engine";

const { values } = parseArgs({
  options: {
    in: { type: "string", default: "engine-rs/traces/base" },
    out: { type: "string", default: "engine-rs/traces/states" },
    every: { type: "string", default: "25" },
  },
});
const every = Number(values.every);
mkdirSync(values.out!, { recursive: true });

const DISCRIMINATORS = new Set(["kind", "type", "step", "stage", "phase", "source", "window", "statusStep", "status"]);
const seen = new Set<string>();

/** Key paths of a value, with numeric record keys and array indexes collapsed. */
function shapes(value: unknown, path: string, out: Set<string>) {
  if (Array.isArray(value)) {
    out.add(`${path}[]`);
    for (const item of value) shapes(item, `${path}[]`, out);
  } else if (value !== null && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      // Planet names and other free-form keys would make every state novel.
      const segment = /^\d+$/.test(key) || path.endsWith(".planets") || path.endsWith(".suggested") ? "*" : key;
      const next = `${path}.${segment}`;
      out.add(next);
      if (DISCRIMINATORS.has(key) && typeof item === "string") out.add(`${next}=${item}`);
      if (item === null) out.add(`${next}=null`);
      shapes(item, next, out);
    }
  }
}

function novel(state: unknown): boolean {
  const found = new Set<string>();
  shapes(state, "", found);
  let fresh = false;
  for (const shape of found) {
    if (!seen.has(shape)) {
      seen.add(shape);
      fresh = true;
    }
  }
  return fresh;
}

const files = readdirSync(values.in!).filter((f) => f.endsWith(".jsonl")).sort();
for (const file of files) {
  const lines = readFileSync(join(values.in!, file), "utf8").trim().split("\n").map((l) => JSON.parse(l));
  const last = lines[lines.length - 1];
  if (!("end" in last)) {
    console.log(`${file}: incomplete, skipped`);
    continue;
  }
  let state = lines[0].initial;
  novel(state);
  const out: string[] = [];
  lines.slice(1, -1).forEach((move, i) => {
    const next = applyAction(state, move.p, move.a);
    if (!next.ok) throw new Error(`${file}: move ${i} rejected: ${next.error}`);
    state = next.state;
    if (novel(state) || (i + 1) % every === 0) out.push(JSON.stringify(state));
  });
  writeFileSync(join(values.out!, basename(file)), out.join("\n") + "\n");
  console.log(`${file}: ${lines.length - 2} moves, ${out.length} states`);
}
