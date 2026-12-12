/**
 * Records training data for the value network: plays arena games in worker
 * processes and saves sampled positions with each seat's final score.
 *
 *   yarn net:selfplay --out arena-results/selfplay/scorer --seeds 300
 *
 * Bots rotate through the seats as in the arena. Games already in the run
 * directory are skipped, so a stopped run can be continued.
 */
import { fork } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { DEFAULT_OPTIONS, schedule } from "../../arena/arena";
import { gameFileName, ROW_WIDTH, RunMeta, SelfPlayGame } from "./dataset";
import { FEATURE_NAMES } from "./features";
import type { SelfPlayRequest, SelfPlayResponse } from "./selfplay-worker";

const { values } = parseArgs({
  options: {
    out: { type: "string" },
    bots: { type: "string", default: "scorer" },
    seeds: { type: "string", default: "100" },
    "first-seed": { type: "string", default: "1000" },
    "sample-every": { type: "string", default: "6" },
    workers: { type: "string" },
    vp: { type: "string", default: String(DEFAULT_OPTIONS.victoryPoints) },
  },
});
if (!values.out) {
  console.error(
    "yarn net:selfplay --out DIR [--bots a,b] [--seeds N] [--first-seed S] [--sample-every K] [--workers W]",
  );
  process.exit(1);
}

const out = values.out;
const bots = values.bots!.split(/,(?![^,:]*=)/);
const firstSeed = Number(values["first-seed"]);
const seeds = Array.from({ length: Number(values.seeds) }, (_, i) => firstSeed + i);
const sampleEvery = Number(values["sample-every"]);
const workers = Number(values.workers ?? Math.max(1, cpus().length - 1));
const options = { ...DEFAULT_OPTIONS, victoryPoints: Number(values.vp) };

mkdirSync(out, { recursive: true });
const meta: RunMeta = {
  featureNames: [...FEATURE_NAMES],
  bots,
  sampleEvery,
  victoryPoints: options.victoryPoints,
};
writeFileSync(join(out, "meta.json"), JSON.stringify(meta, null, 2));

const jobs = schedule(bots, seeds).filter(
  (job) => !existsSync(join(out, gameFileName(job))),
);
console.log(
  `Self-play: ${bots.join(" vs ")} · ${jobs.length} games to play on ${workers} workers → ${out}`,
);

const started = performance.now();
let done = 0;
let rows = 0;
function save(game: SelfPlayGame) {
  const bytes = Buffer.from(game.rows.buffer, game.rows.byteOffset, game.rows.byteLength);
  writeFileSync(join(out, gameFileName(game.job)), bytes);
  done++;
  rows += game.rows.length / ROW_WIDTH;
  const minutes = (performance.now() - started) / 60000;
  process.stdout.write(
    `\r${done}/${jobs.length} games · ~${Math.round(rows)} positions · ${minutes.toFixed(1)} min`,
  );
}

const queue = [...jobs];
const workerPath = fileURLToPath(new URL("./selfplay-worker.ts", import.meta.url));
await Promise.all(
  Array.from({ length: Math.min(workers, jobs.length) }, async () => {
    const child = fork(workerPath, [], {
      execArgv: ["--import", "tsx"],
      serialization: "advanced",
    });
    try {
      for (let job = queue.shift(); job; job = queue.shift()) {
        const request: SelfPlayRequest = { job, options, sampleEvery };
        const response = await new Promise<SelfPlayResponse>((resolve, reject) => {
          child.once("message", (message) => resolve(message as SelfPlayResponse));
          child.once("exit", (code) => reject(new Error(`Worker exited with code ${code}.`)));
          child.send(request);
        });
        child.removeAllListeners("exit");
        if (!response.ok) {
          console.error(`\nSeed ${response.job.seed} failed:\n${response.error}`);
          continue;
        }
        save(response.game);
      }
    } finally {
      child.kill();
    }
  }),
);
console.log(`\nDone in ${((performance.now() - started) / 60000).toFixed(1)} min.`);
