/**
 * Plays bots against each other and prints how they did.
 *
 *   yarn arena --bots baseline,passive --seeds 20
 *   yarn arena --bots scorer,scorer:units=1,tacticToken=1 --seeds 20
 *   yarn arena --list
 *
 * Every seed is played once per rotation of the bots around the table, in
 * parallel child processes. Results are written to arena-results/ as JSON.
 */
import { fork } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import {
  ArenaOptions,
  DEFAULT_OPTIONS,
  GameJob,
  GameResult,
  playGame,
  schedule,
  summarize,
  Summary,
} from "./arena";
import { botNamed, bots } from "./bots";
import type { WorkerRequest, WorkerResponse } from "./worker";

const { values: args } = parseArgs({
  options: {
    bots: { type: "string", default: "baseline,passive" },
    seeds: { type: "string", default: "10" },
    "first-seed": { type: "string", default: "1" },
    workers: { type: "string" },
    vp: { type: "string", default: String(DEFAULT_OPTIONS.victoryPoints) },
    "max-moves": { type: "string", default: String(DEFAULT_OPTIONS.maxMoves) },
    "save-moves": { type: "boolean", default: false },
    out: { type: "string", default: "arena-results" },
    list: { type: "boolean", default: false },
    help: { type: "boolean", short: "h", default: false },
  },
});

function int(name: string, value: string | undefined, min: number) {
  const n = Number(value);
  if (!Number.isInteger(n) || n < min) {
    throw new Error(`--${name} must be a whole number of at least ${min}.`);
  }
  return n;
}

async function runInWorkers(
  jobs: GameJob[],
  options: ArenaOptions,
  workers: number,
  onResult: (result: GameResult) => void,
) {
  if (workers <= 1) {
    for (const job of jobs) onResult(await playGame(job, options));
    return;
  }
  const queue = [...jobs];
  const workerPath = fileURLToPath(new URL("./worker.ts", import.meta.url));
  await Promise.all(
    Array.from({ length: Math.min(workers, jobs.length) }, async () => {
      const child = fork(workerPath, [], { execArgv: ["--import", "tsx"] });
      try {
        for (let job = queue.shift(); job; job = queue.shift()) {
          const request: WorkerRequest = { job, options };
          const response = await new Promise<WorkerResponse>(
            (resolve, reject) => {
              child.once("message", (message) =>
                resolve(message as WorkerResponse),
              );
              child.once("exit", (code) =>
                reject(new Error(`Arena worker exited with code ${code}.`)),
              );
              child.send(request);
            },
          );
          child.removeAllListeners("exit");
          if (!response.ok) {
            throw new Error(
              `Seed ${response.job.seed} rotation ${response.job.rotation} failed:\n${response.error}`,
            );
          }
          onResult(response.result);
        }
      } finally {
        child.kill();
      }
    }),
  );
}

const pct = (n: number) => `${(n * 100).toFixed(1)}%`;
const num = (n: number, digits = 2) => n.toFixed(digits);

function table(rows: string[][]) {
  const widths = rows[0].map((_, col) =>
    Math.max(...rows.map((row) => row[col].length)),
  );
  return rows
    .map((row) =>
      row
        .map((cell, col) =>
          col === 0 ? cell.padEnd(widths[col]) : cell.padStart(widths[col]),
        )
        .join("  "),
    )
    .join("\n");
}

function report(summary: Summary) {
  const reasons = Object.entries(summary.endReasons)
    .filter(([, n]) => n > 0)
    .map(([reason, n]) => `${reason} ${n}`)
    .join(", ");
  console.log(
    `\n${summary.games} games · ended by ${reasons} · ` +
      `${num(summary.meanRounds, 1)} rounds, ${Math.round(summary.meanMoves)} moves, ` +
      `${num(summary.meanGameMs / 1000, 1)}s per game\n`,
  );

  const checkpoints = [3, 6].filter(
    (r) => r <= (summary.bots[0]?.meanVpByRound.length ?? 0),
  );
  console.log(
    table([
      [
        "bot",
        "seats",
        "wins",
        "win rate",
        "VP",
        "±se",
        ...checkpoints.map((r) => `VP r${r}`),
        "objectives",
        "planets",
        "fallbacks",
        "ms/decision",
      ],
      ...summary.bots.map((b) => [
        b.bot,
        String(b.seats),
        String(b.wins),
        pct(b.winRate),
        num(b.meanVp),
        num(b.vpStdErr),
        ...checkpoints.map((r) => num(b.meanVpByRound[r - 1])),
        num(b.meanObjectives),
        num(b.meanPlanets, 1),
        pct(b.fallbackRate),
        num(b.msPerDecision, 3),
      ]),
    ]),
  );
  console.log(
    `\n(a bot no better than the table wins ${pct(1 / 6)} of its seats)`,
  );

  // What each bot spends its game doing, per seat.
  const shown: [string, string][] = [
    ["ACTIVATE_SYSTEM", "activate"],
    ["PRODUCE", "produce"],
    ["COMMIT_GROUND_FORCES", "land"],
    ["STRATEGIC_ACTION", "strategic"],
    ["ANNOUNCE_RETREAT", "retreat"],
    ["PROPOSE_TRANSACTION", "offer"],
    ["ANSWER_TRANSACTION", "accept"],
    ["PASS", "pass"],
  ];
  console.log(
    "\n" +
      table([
        ["moves per seat", ...shown.map(([, label]) => label)],
        ...summary.bots.map((b) => [
          b.bot,
          ...shown.map(([type]) =>
            num(b.meanActions[type as keyof typeof b.meanActions] ?? 0, 1),
          ),
        ]),
      ]),
  );

  for (const c of summary.comparisons) {
    const z = c.stdErr > 0 ? Math.abs(c.vpDiff) / c.stdErr : 0;
    const verdict =
      c.games < 2
        ? "too few games to tell"
        : z >= 2
          ? "significant (≥2 se)"
          : "not significant";
    console.log(
      `${c.a} − ${c.b}: ${c.vpDiff >= 0 ? "+" : ""}${num(c.vpDiff)} VP per seat ` +
        `± ${num(c.stdErr)} over ${c.games} games · ${verdict}`,
    );
  }
}

async function main() {
  if (args.help) {
    console.log(
      "yarn arena [--bots a,b] [--seeds N] [--first-seed S] [--workers W]\n" +
        "           [--vp 10] [--max-moves 20000] [--save-moves] [--out dir] [--list]",
    );
    return;
  }
  if (args.list) {
    for (const bot of Object.values(bots)) {
      console.log(`${bot.name.padEnd(12)} ${bot.description}`);
    }
    return;
  }

  // Commas separate bots, except inside a scorer's weights ("scorer:units=1,ready=0.3").
  const botNames = args
    .bots!.split(/,(?![^,:]*=)/)
    .map((s) => s.trim())
    .filter(Boolean);
  botNames.forEach(botNamed);
  const seedCount = int("seeds", args.seeds, 1);
  const firstSeed = int("first-seed", args["first-seed"], 0);
  const seeds = Array.from({ length: seedCount }, (_, i) => firstSeed + i);
  const options: ArenaOptions = {
    victoryPoints: int("vp", args.vp, 1),
    maxMoves: int("max-moves", args["max-moves"], 1),
    saveMoves: args["save-moves"]!,
  };
  const jobs = schedule(botNames, seeds);
  const workers = args.workers
    ? int("workers", args.workers, 1)
    : Math.max(1, Math.min(availableParallelism() - 1, jobs.length));

  console.log(
    `Arena: ${botNames.join(" vs ")} · ${seeds.length} seeds × ${botNames.length} rotations = ` +
      `${jobs.length} games on ${workers} worker${workers === 1 ? "" : "s"}`,
  );
  const started = Date.now();
  const results: GameResult[] = [];
  await runInWorkers(jobs, options, workers, (result) => {
    results.push(result);
    process.stdout.write(`\r${results.length}/${jobs.length} games`);
  });
  process.stdout.write(` in ${num((Date.now() - started) / 1000, 1)}s\n`);

  // Keep results in schedule order, whatever order the workers finished in.
  results.sort((a, b) => a.seed - b.seed || a.rotation - b.rotation);
  const summary = summarize(results);
  report(summary);

  const errors = results.flatMap((r) =>
    r.errors.map((e) => `seed ${r.seed}/${r.rotation}: ${e}`),
  );
  if (errors.length) {
    console.log(`\nFirst fallbacks:\n  ${errors.slice(0, 5).join("\n  ")}`);
  }

  mkdirSync(args.out!, { recursive: true });
  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  const label = botNames.join("-vs-").replace(/[^\w.=-]+/g, "_");
  const file = join(args.out!, `${stamp}-${label}.json`);
  writeFileSync(
    file,
    JSON.stringify(
      { bots: botNames, seeds, options, summary, games: results },
      null,
      1,
    ),
  );
  console.log(`\nResults: ${file}`);
}

main().catch((error) => {
  console.error(error instanceof Error ? error.message : error);
  process.exit(1);
});
