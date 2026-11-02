/**
 * Plays a batch of agent games, several at a time, and sums them up: where
 * to look for new eval cases and lessons.
 *
 *   tsx scripts/agent-batch.ts [--games 4] [--seed 1] [--concurrency 2]
 *                              [--model haiku|sonnet] [--rounds 4] [--seats all|0,3] [--out games/batch-<time>]
 *                              [--spectate [--server http://localhost:3000] [--pace 0]] [--no-import]
 *                              [-- <more agent-play options>]
 *   tsx scripts/agent-batch.ts summarize <dir or replay logs...>
 *
 * Each game is scripts/agent-play.ts in its own process, on seeds --seed,
 * --seed + 1, ..., with every seat an agent (--policy claude) so table talk
 * has someone to talk to. --seats 0,3 makes only those seats agents and the
 * rest scripted bots, for a cheaper batch when table talk is not what is
 * being tested. Options after `--` go to every game and override
 * these, e.g. `-- --no-briefing`, or `-- --policy first` for a free run of
 * the batch itself. A game's output goes to <out>/seed<N>.out and its
 * replay log and decisions to <out>.
 *
 * --rounds 4 (the default) ends games early: the mistakes found so far are
 * all in rounds 1-4, and a short game costs a fraction of a whole one.
 * --rounds 0 plays games to the end.
 *
 * Every game ends up in the web app's database (TI4_LAB_DATABASE_PATH, read
 * from .env), so it can be stepped through at /games. --spectate saves each
 * game as it starts and plays its moves through the running app, to watch
 * live (start the app first; games pause while it is down); --pace waits
 * that many milliseconds between moves. Without it, each finished game's
 * replay log is imported (scripts/import-game.ts); --no-import skips that.
 *
 * Claude plays through the Claude Agent SDK, signed in as Claude Code is, so
 * a subscription login pays for it; keep --concurrency low to stay inside
 * its rate limits.
 *
 * When the games are done, or with `summarize` on logs already played, it
 * writes <out>/summary.md and summary.json: per game the result, fallbacks,
 * free-form moves (frequent ones mean the menu is missing something),
 * checks fired and moves changed on review, deals kept and broken; and a
 * list of decisions worth reviewing (choices that still trip a check,
 * changed moves, fallbacks, broken deals).
 */
import { spawn } from "node:child_process";
import { createWriteStream, existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Flagged, flaggedIn } from "~/game/agent/batch";
import type { ReplayLog } from "~/game/agent/harness";
import { readLog } from "~/game/agent/evals";

// The batch's own options come before `--`; what follows goes to every game.
const dash = process.argv.indexOf("--");
const own = dash >= 0 ? process.argv.slice(0, dash) : process.argv;
const passThrough = dash >= 0 ? process.argv.slice(dash + 1) : [];

function option(name: string, fallback: string) {
  const index = own.indexOf(`--${name}`);
  return index >= 0 ? own[index + 1] : fallback;
}
const flag = (name: string) => own.includes(`--${name}`);

type GameSummary = {
  file: string;
  seed?: number;
  policy: string;
  factions: string[];
  round: number;
  finished: boolean;
  winner?: number;
  vp: number[];
  decisions: number;
  fallbacks: number;
  /** Moves the agent wrote itself rather than choosing from the menu. */
  custom: number;
  retries: number;
  minutes: number;
  /** Claude's estimate at list prices; a subscription is not billed it. */
  costUsd: number;
  messages: number;
  deals: Record<string, number>;
  /** Decisions whose first choice tripped a check, and how many changed. */
  reviewed: number;
  changed: number;
  /** Choices played that still trip a check, by check. */
  tripped: Record<string, number>;
  look: Flagged[];
  /** The game's page in the web app, when it was saved there. */
  watch?: string;
};

function summarize(file: string, log: ReplayLog): GameSummary {
  const decisions = log.decisions.filter((d) => !d.forced);
  const look = flaggedIn(file, log);
  const tripped: Record<string, number> = {};
  for (const f of look) for (const check of f.tripped) tripped[check] = (tripped[check] ?? 0) + 1;
  const deals = log.talk?.deals ?? [];
  const count: Record<string, number> = {};
  for (const deal of deals) count[deal.status] = (count[deal.status] ?? 0) + 1;
  return {
    file,
    seed: log.seed,
    policy: log.policy,
    factions: log.factions,
    round: log.result.round,
    finished: log.result.phase === "finished",
    winner: log.result.winner,
    vp: log.result.vp,
    decisions: decisions.length,
    fallbacks: decisions.filter((d) => d.fallback).length,
    custom: decisions.filter((d) => d.custom).length,
    retries: decisions.reduce((n, d) => n + (d.usage.retries ?? 0), 0),
    minutes: Math.round(decisions.reduce((n, d) => n + d.ms, 0) / 60000),
    costUsd: decisions.reduce((n, d) => n + (d.usage.costUsd ?? 0), 0),
    messages: log.talk?.messages.length ?? 0,
    deals: count,
    reviewed: decisions.filter((d) => d.review).length,
    changed: decisions.filter((d) => d.review && !d.review.kept).length,
    tripped,
    look,
  };
}

const counts = (record: Record<string, number>) =>
  Object.entries(record)
    .map(([k, n]) => `${k} ${n}`)
    .join(", ") || "-";

function report(dir: string, games: GameSummary[], failed: string[]) {
  const sum = (f: (g: GameSummary) => number) => games.reduce((n, g) => n + f(g), 0);
  const decisions = sum((g) => g.decisions);
  const deals: Record<string, number> = {};
  const tripped: Record<string, number> = {};
  for (const g of games) {
    for (const [k, n] of Object.entries(g.deals)) deals[k] = (deals[k] ?? 0) + n;
    for (const [k, n] of Object.entries(g.tripped)) tripped[k] = (tripped[k] ?? 0) + n;
  }
  const lines = [
    `# Batch ${dir}`,
    "",
    `${games.length} games${failed.length ? ` (${failed.length} failed: ${failed.join(", ")})` : ""}, ` +
      `${decisions} decisions, ${sum((g) => g.fallbacks)} fallbacks, ${sum((g) => g.custom ?? 0)} free-form moves, ${sum((g) => g.minutes)} decision-minutes, ` +
      `about $${sum((g) => g.costUsd).toFixed(2)} at list prices.`,
    `Checks fired on ${sum((g) => g.reviewed)} first choices; ${sum((g) => g.changed)} moves changed after the warning. ` +
      `Choices played that still trip a check: ${counts(tripped)}.`,
    `Table talk: ${sum((g) => g.messages)} messages; deals ${counts(deals)}.`,
    "",
    "| Seed | Round | Winner | VP | Decisions | Fallbacks | Free-form | Changed / warned | Tripped | Deals | Log |",
    "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ...games.map((g) => {
      const winner = g.winner !== undefined ? `P${g.winner} ${g.factions[g.winner]}` : "-";
      return (
        `| ${g.seed ?? "-"} | ${g.round}${g.finished ? " (end)" : ""} | ${winner} | ${g.vp.join("/")} | ${g.decisions} | ` +
        `${g.fallbacks} | ${g.custom ?? 0} | ${g.changed} / ${g.reviewed} | ${counts(g.tripped)} | ${counts(g.deals)} | ${g.file} |`
      );
    }),
    "",
    "## Worth a look",
    "",
    "Review them with `tsx scripts/agent-review.ts run <this dir>`; read one with `tsx scripts/lessons.ts decision <log> <move>`.",
    "",
    ...games.flatMap((g) => [
      `### ${g.file}`,
      "",
      ...(g.watch ? [`Watch: ${g.watch}`, ""] : []),
      ...(g.look.length
        ? g.look.map((l) => `- ${l.id}: move ${l.move}, round ${l.round}, P${l.player} ${l.faction}: ${l.why.join("; ")}`)
        : ["- nothing flagged"]),
      "",
    ]),
  ];
  writeFileSync(join(dir, "summary.md"), lines.join("\n"));
  writeFileSync(join(dir, "summary.json"), JSON.stringify({ games, failed }, null, 2));
  console.log(lines.slice(0, 8 + games.length).join("\n"));
  console.log(`\nWrote ${join(dir, "summary.md")} and summary.json.`);
}

/** Replay logs in a directory, or the files named. */
function logFiles(paths: string[]) {
  return paths.flatMap((p) =>
    statSync(p).isDirectory()
      ? readdirSync(p)
          .filter((f) => f.endsWith(".json") && !f.startsWith("summary"))
          .sort()
          .map((f) => join(p, f))
      : [p],
  );
}

if (process.argv[2] === "summarize") {
  const paths = process.argv.slice(3);
  if (paths.length === 0) {
    console.error("Usage: tsx scripts/agent-batch.ts summarize <dir or replay logs...>");
    process.exit(1);
  }
  const files = logFiles(paths);
  const dir = paths.length === 1 && statSync(paths[0]).isDirectory() ? paths[0] : ".";
  report(dir, files.map((f) => summarize(f, readLog(f))), []);
  process.exit(0);
}

const games = Number(option("games", "4"));
const firstSeed = Number(option("seed", "1"));
const concurrency = Number(option("concurrency", "2"));
const model = option("model", "haiku");
const seats = option("seats", "all");
const rounds = option("rounds", "4");
const out = option("out", `games/batch-${new Date().toISOString().replace(/[:.]/g, "-")}`);
const spectate = flag("spectate");
const server = option("server", "http://localhost:3000").replace(/\/$/, "");
const envFile = existsSync(".env") ? ["--env-file=.env"] : [];
mkdirSync(out, { recursive: true });

if (spectate) {
  try {
    await fetch(server);
  } catch {
    console.error(`--spectate needs the web app running at ${server}: start it with yarn dev.`);
    process.exit(1);
  }
}

/** A finished game in a child process; resolves with its exit code and output, also written to `log`. */
function run(args: string[], log: string, onLine?: (line: string) => void) {
  const output = createWriteStream(log, { flags: "a" });
  return new Promise<{ code: number | null; text: string }>((resolve) => {
    const child = spawn(process.execPath, [...envFile, "--import", "tsx", ...args], { stdio: ["ignore", "pipe", "pipe"] });
    let text = "";
    let partial = "";
    child.stdout.on("data", (chunk: Buffer) => {
      output.write(chunk);
      text = (text + chunk.toString()).slice(-4000);
      const lines = (partial + chunk.toString()).split("\n");
      partial = lines.pop() ?? "";
      if (onLine) lines.forEach(onLine);
    });
    child.stderr.on("data", (chunk: Buffer) => output.write(chunk));
    child.on("close", (code) => {
      output.end();
      resolve({ code, text });
    });
  });
}

/** Where each game can be watched in the web app, by seed. */
const watch = new Map<number, string>();

/** Plays one seed in its own process; resolves with the replay log's path, if it wrote one. */
async function play(seed: number): Promise<string | undefined> {
  const log = join(out, `seed${seed}.out`);
  const { code, text } = await run(
    [
      "scripts/agent-play.ts",
      // First, so they win: agent-play reads the first copy of each option.
      ...passThrough,
      ...["--seed", String(seed), "--seat", seats, "--policy", "claude", "--model", model],
      ...(rounds !== "0" ? ["--rounds", rounds] : []),
      ...["--out-dir", out],
      ...(spectate ? ["--spectate", "--server", server, "--pace", option("pace", "0")] : []),
    ],
    log,
    (line) => {
      const url = line.match(/^Watch: (\S+)/)?.[1];
      if (!url) return;
      watch.set(seed, url);
      console.log(`seed ${seed}: watch at ${url}`);
    },
  );
  const replay = text.match(/Replay log: (\S+)/)?.[1];
  if (code !== 0 || !replay || !existsSync(replay)) {
    console.log(`seed ${seed}: failed (exit ${code}); see ${log}`);
    return undefined;
  }
  console.log(`seed ${seed}: done, ${replay}`);
  if (!spectate && !flag("no-import")) {
    const imported = await run(["scripts/import-game.ts", replay, "--server", server], log);
    const url = imported.text.match(/Watch: (\S+)/)?.[1];
    if (url) watch.set(seed, url);
    console.log(`seed ${seed}: ${url ? `imported, ${url}` : `import failed (exit ${imported.code}); see ${log}`}`);
  }
  return replay;
}

console.log(
  `${games} games from seed ${firstSeed}, ${concurrency} at a time, ${seats === "all" ? "every seat" : `seats ${seats}`} claude:${model}, ` +
    `${rounds === "0" ? "to the end" : `${rounds} rounds`}` +
    `${passThrough.length ? `, overridden by ${passThrough.join(" ")}` : ""}. Output in ${out}.`,
);
const seeds = Array.from({ length: games }, (_, i) => firstSeed + i);
const results = new Map<number, string | undefined>();
const queue = [...seeds];
await Promise.all(
  Array.from({ length: Math.min(concurrency, games) }, async () => {
    for (let seed = queue.shift(); seed !== undefined; seed = queue.shift()) results.set(seed, await play(seed));
  }),
);

const played = seeds.filter((s) => results.get(s));
report(
  out,
  played.map((s) => ({ ...summarize(results.get(s)!, readLog(results.get(s)!)), watch: watch.get(s) })),
  seeds.filter((s) => !results.get(s)).map((s) => `seed ${s}`),
);
