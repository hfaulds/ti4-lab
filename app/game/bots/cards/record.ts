/**
 * Records strategy card picks for the card analysis: plays games with a
 * share of picks made at random, and saves every pick with the position
 * before it and how the picker did afterwards.
 *
 *   yarn cards:record --out arena-results/picks/v1 --seeds 1000
 *
 * Games already in the directory are skipped, so a stopped run continues.
 */
import { fork } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { DEFAULT_OPTIONS, schedule } from "../../arena/arena";
import type { RecordRequest, RecordResponse } from "./record-worker";

const { values } = parseArgs({
  options: {
    out: { type: "string" },
    bot: { type: "string", default: "scorer:net=v4-td-large,netShare=0.5" },
    network: { type: "string", default: "v4-td-large" },
    explore: { type: "string", default: "0.25" },
    seeds: { type: "string", default: "100" },
    "first-seed": { type: "string", default: "20000" },
    factions: { type: "string", default: "all" },
    workers: { type: "string" },
  },
});
if (!values.out) {
  console.error(
    "yarn cards:record --out DIR [--bot scorer:...] [--explore 0.25] [--seeds N] [--first-seed S] [--factions all|test]",
  );
  process.exit(1);
}

const out = values.out;
const explore = Number(values.explore);
const bot = `${values.bot}${values.bot!.includes(":") ? "," : ":"}explorePicks=${explore}`;
const seeds = Array.from(
  { length: Number(values.seeds) },
  (_, i) => Number(values["first-seed"]) + i,
);
const workers = Number(values.workers ?? Math.max(1, cpus().length - 1));
const options = {
  ...DEFAULT_OPTIONS,
  factions: values.factions === "test" ? ("test" as const) : ("all" as const),
};
const fileFor = (job: { seed: number; rotation: number }) =>
  join(out, `${job.seed}-${job.rotation}.json`);

mkdirSync(out, { recursive: true });
writeFileSync(
  join(out, "meta.json"),
  JSON.stringify({ bot, explore, network: values.network, factions: options.factions }, null, 2),
);
const jobs = schedule([bot], seeds).filter((job) => !existsSync(fileFor(job)));
console.log(`Recording picks: ${bot} · ${jobs.length} games on ${workers} workers → ${out}`);

const started = performance.now();
let done = 0;
let picks = 0;
const queue = [...jobs];
const workerPath = fileURLToPath(new URL("./record-worker.ts", import.meta.url));
await Promise.all(
  Array.from({ length: Math.min(workers, jobs.length) }, async () => {
    const child = fork(workerPath, [], { execArgv: ["--import", "tsx"] });
    try {
      for (let job = queue.shift(); job; job = queue.shift()) {
        const request: RecordRequest = { job, options, explore, network: values.network! };
        const response = await new Promise<RecordResponse>((resolve, reject) => {
          child.once("message", (message) => resolve(message as RecordResponse));
          child.once("exit", (code) => reject(new Error(`Worker exited with code ${code}.`)));
          child.send(request);
        });
        child.removeAllListeners("exit");
        if (!response.ok) {
          console.error(`\nSeed ${response.job.seed} failed:\n${response.error}`);
          continue;
        }
        writeFileSync(fileFor(response.job), JSON.stringify(response.picks));
        done++;
        picks += response.picks.length;
        process.stdout.write(
          `\r${done}/${jobs.length} games · ${picks} picks · ${((performance.now() - started) / 60000).toFixed(1)} min`,
        );
      }
    } finally {
      child.kill();
    }
  }),
);
console.log(`\nDone in ${((performance.now() - started) / 60000).toFixed(1)} min.`);
