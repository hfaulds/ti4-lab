/**
 * Tunes the scorer's settings against itself by SPSA (simultaneous
 * perturbation stochastic approximation), the usual way game engines are
 * tuned from noisy match results.
 *
 * Each step perturbs every setting at once, by +c or -c at random, and seats
 * the two opposite versions against each other: three seats each, both
 * rotations of one seed. Every setting then moves towards whichever side won,
 * in proportion to the margin. One step's result is mostly noise; thousands
 * of them average out to the settings that win.
 *
 *   yarn tune --out arena-results/tune/run1 --hours 2.5
 *   yarn tune --out arena-results/tune/run1 --hours 2.5   # resumes
 *   yarn tune --out arena-results/tune/run1 --print       # the current bot
 *   yarn tune --out arena-results/tune/obj --only secret,objectiveProgress
 *     # moves only the named settings; the rest stay at their defaults
 *   yarn tune --out arena-results/tune/wins --win 3
 *     # counts each game won as 3 VP of margin, on top of the points
 *
 * Settings multiply their defaults on a log scale ("log"), or move directly
 * ("linear"). State is saved as it goes, so a run can be stopped and resumed.
 */
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { DEFAULT_OPTIONS, GameResult, schedule } from "../../arena/arena";
import { playInWorkers } from "../../arena/workers";
import { clamp, initialTheta, PARAMS, settingValue, specFor } from "./params";

type State = { theta: number[]; k: number; nextSeed: number; games: number };

const { values: args } = parseArgs({
  options: {
    out: { type: "string" },
    hours: { type: "string", default: "1" },
    workers: { type: "string", default: String(Math.max(1, availableParallelism() - 1)) },
    "first-seed": { type: "string", default: "100000" },
    /** Step size, in units of each setting's perturbation, per VP of margin. */
    rate: { type: "string", default: "0.02" },
    /** Steps over which the step size halves, roughly (SPSA's stability constant). */
    stability: { type: "string", default: "1000" },
    print: { type: "boolean", default: false },
    /** Comma-separated settings to tune; the others are held still. */
    only: { type: "string" },
    /**
     * VP of margin a game won is worth, on top of the points: with 0 the
     * tuner chases points alone, and finishing second is nearly as good as winning.
     */
    win: { type: "string", default: "0" },
  },
});
if (!args.out) {
  console.error("yarn tune --out DIR [--hours H] [--workers W] [--print]");
  process.exit(1);
}
const out = args.out;
mkdirSync(out, { recursive: true });
const statePath = join(out, "state.json");
const state: State = existsSync(statePath)
  ? JSON.parse(readFileSync(statePath, "utf8"))
  : { theta: initialTheta(), k: 0, nextSeed: Number(args["first-seed"]), games: 0 };
if (state.theta.length !== PARAMS.length) throw new Error("Saved settings do not match PARAMS.");

function describe(theta: number[]) {
  return PARAMS.map((p, i) => {
    const value = settingValue(p, theta[i]);
    const change = p.scale === "log" ? `×${Math.exp(theta[i]).toFixed(2)}` : `${value >= p.base ? "+" : ""}${(value - p.base).toFixed(2)}`;
    return `  ${p.key.padEnd(18)} ${String(value).padStart(8)}  (default ${p.base}, ${change})`;
  }).join("\n");
}

if (args.print) {
  console.log(`After ${state.k} steps (${state.games} games):\n${describe(state.theta)}\n\n${specFor(state.theta)}`);
  process.exit(0);
}

const only = args.only?.split(",");
const unknown = only?.filter((key) => !PARAMS.some((p) => p.key === key));
if (unknown?.length) throw new Error(`Unknown settings: ${unknown.join(", ")}`);
const tuned = PARAMS.map((p) => !only || only.includes(p.key));

const rate = Number(args.rate);
const stability = Number(args.stability);
const deadline = Date.now() + Number(args.hours) * 3_600_000;
const started = Date.now();
const startK = state.k;

/** A seeded ±1 for each setting, so a step can be replayed from its number. */
function signs(step: number) {
  let s = (step * 2654435761 + 12345) | 0 || 1;
  return PARAMS.map(() => {
    s ^= s << 13;
    s ^= s >>> 17;
    s ^= s << 5;
    return s & 1 ? 1 : -1;
  }).map((sign, i) => (tuned[i] ? sign : 0));
}

type Step = { step: number; delta: number[]; plus: string; minus: string; results: GameResult[] };
const open = new Map<number, Step>();
const queue: ReturnType<typeof schedule> = [];
let issued = state.k;

function next() {
  if (queue.length === 0) {
    if (Date.now() > deadline) return undefined;
    const step = issued++;
    const delta = signs(step);
    const plus = specFor(state.theta.map((t, i) => clamp(PARAMS[i], t + PARAMS[i].c * delta[i])));
    const minus = specFor(state.theta.map((t, i) => clamp(PARAMS[i], t - PARAMS[i].c * delta[i])));
    const seed = state.nextSeed++;
    open.set(seed, { step, delta, plus, minus, results: [] });
    queue.push(...schedule([plus, minus], [seed]));
  }
  return queue.shift();
}

const winWorth = Number(args.win);

/**
 * Mean victory points per seat of `plus` less those of `minus`, over the
 * step's games, plus `--win` for each game `plus` won less each `minus` won.
 */
function margin(step: Step) {
  let total = 0;
  for (const game of step.results) {
    const mean = (bot: string) => {
      const seats = game.seats.filter((s) => s.bot === bot);
      return seats.reduce((sum, s) => sum + s.vp, 0) / seats.length;
    };
    const winner = game.seats.find((s) => s.won)?.bot;
    const won = winner === step.plus ? 1 : winner === step.minus ? -1 : 0;
    total += mean(step.plus) - mean(step.minus) + winWorth * won;
  }
  return total / step.results.length;
}

let recent: number[] = [];
function onResult(result: GameResult) {
  state.games++;
  const step = open.get(result.seed);
  if (!step) return;
  step.results.push(result);
  if (step.results.length < 2) return;
  open.delete(result.seed);
  const y = margin(step);
  // The step size decays slowly, as SPSA's convergence proof asks.
  const size = rate * ((stability + 1) / (state.k + stability + 1)) ** 0.602;
  state.theta = state.theta.map((t, i) => clamp(PARAMS[i], t + size * PARAMS[i].c * step.delta[i] * y));
  state.k++;
  recent.push(Math.abs(y));
  appendFileSync(join(out, "steps.jsonl"), `${JSON.stringify({ k: state.k, step: step.step, seed: result.seed, y, size })}\n`);
  if (state.k % 25 === 0) {
    writeFileSync(statePath, JSON.stringify(state));
    const minutes = (Date.now() - started) / 60_000;
    const rateNow = (state.k - startK) / minutes;
    const meanAbs = recent.reduce((a, b) => a + b, 0) / recent.length;
    recent = [];
    console.log(
      `step ${state.k} · ${state.games} games · ${rateNow.toFixed(1)} steps/min · mean |margin| ${meanAbs.toFixed(2)} · ${minutes.toFixed(0)} min`,
    );
  }
  if (state.k % 200 === 0) {
    appendFileSync(join(out, "snapshots.jsonl"), `${JSON.stringify({ k: state.k, games: state.games, theta: state.theta, spec: specFor(state.theta) })}\n`);
  }
}

console.log(`Tuning ${only ? only.join(", ") : `${PARAMS.length} settings`} from step ${state.k} for ${args.hours} h with ${args.workers} workers${winWorth ? `, a win worth ${winWorth} VP` : ""}.`);
await playInWorkers(next, { ...DEFAULT_OPTIONS, factions: "all" }, Number(args.workers), onResult);
writeFileSync(statePath, JSON.stringify(state));
console.log(`\nDone: ${state.k} steps, ${state.games} games.\n${describe(state.theta)}\n\n${specFor(state.theta)}`);
