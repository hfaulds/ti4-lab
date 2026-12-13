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
import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { parseArgs } from "node:util";
import {
  compare,
  ArenaOptions,
  FactionPool,
  MapPool,
  DEFAULT_OPTIONS,
  GameJob,
  GameResult,
  playGame,
  PointSources,
  schedule,
  summarize,
  Summary,
} from "./arena";
import { botNamed, bots } from "./bots";
import { playInWorkers } from "./workers";

const { values: args } = parseArgs({
  options: {
    bots: { type: "string", default: "baseline,passive" },
    seeds: { type: "string", default: "10" },
    "first-seed": { type: "string", default: "1" },
    workers: { type: "string" },
    vp: { type: "string", default: String(DEFAULT_OPTIONS.victoryPoints) },
    "max-moves": { type: "string", default: String(DEFAULT_OPTIONS.maxMoves) },
    "save-moves": { type: "boolean", default: false },
    "until-significant": { type: "boolean", default: false },
    factions: { type: "string", default: "test" },
    maps: { type: "string", default: "drafted" },
    "min-seeds": { type: "string", default: "10" },
    out: { type: "string", default: "arena-results" },
    list: { type: "boolean", default: false },
    help: { type: "boolean", short: "h", default: false },
  },
});

/**
 * Standard errors from zero at which --until-significant stops. Checking
 * after every seed means many looks; 3.2 keeps the chance of declaring two
 * equal bots different to 4% over 10–150 seeds (simulated), about what one
 * 2 se test at a fixed size gives.
 */
const STOP_Z = 3.2;

function factionPool(value: string): FactionPool {
  if (value !== "test" && value !== "all") {
    throw new Error('--factions must be "test" or "all".');
  }
  return value;
}

function mapPool(value: string): MapPool {
  if (value !== "drafted" && value !== "fixed") {
    throw new Error('--maps must be "drafted" or "fixed".');
  }
  return value;
}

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
  /** Checked before each game is started: true leaves the rest unplayed. */
  stop: () => boolean = () => false,
) {
  const queue = [...jobs];
  await playInWorkers(
    () => (stop() ? undefined : queue.shift()),
    options,
    Math.min(workers, jobs.length),
    onResult,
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

  // How fast games are won: good human games end late in round 5 or early in 6.
  const { leaderByRound, wonByRound, winnerSources } = summary.pace;
  const rounds = [4, 5, 6, 7].filter((r) => r <= leaderByRound.length);
  console.log(
    `\npace: leader's VP after round ${rounds.join("/")}: ` +
      rounds.map((r) => num(leaderByRound[r - 1], 1)).join(" / ") +
      ` · games won by then: ` +
      rounds.map((r) => pct(wonByRound[r - 1])).join(" / "),
  );
  const sourceRow = (label: string, s: PointSources, extra: string[]) => [
    label,
    num(s.publics),
    num(s.secrets),
    num(s.support),
    num(s.other),
    ...extra,
  ];
  console.log(
    "\n" +
      table([
        [
          "points per seat",
          "publics",
          "secrets",
          "support",
          "other",
          "support held",
          "from round",
        ],
        ...summary.bots.map((b) =>
          sourceRow(b.bot, b.meanSources, [
            pct(b.supportShare),
            b.supportShare > 0 ? num(b.meanSupportRound, 1) : "-",
          ]),
        ),
        sourceRow("(winners)", winnerSources, ["", ""]),
      ]),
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
      c.seeds < 2
        ? "too few seeds to tell"
        : z >= 2
          ? "significant (≥2 se)"
          : "not significant";
    console.log(
      `${c.a} − ${c.b}: ${c.vpDiff >= 0 ? "+" : ""}${num(c.vpDiff)} VP per seat ` +
        `± ${num(c.stdErr)} over ${c.games} games (${c.seeds} seeds) · ${verdict}`,
    );
  }
}

async function main() {
  if (args.help) {
    console.log(
      "yarn arena [--bots a,b] [--seeds N] [--first-seed S] [--workers W]\n" +
        "           [--vp 10] [--max-moves 20000] [--save-moves] [--out dir] [--list]\n" +
        "           [--until-significant [--min-seeds 10]] [--factions test|all]\n" +
        "           [--maps drafted|fixed]\n\n" +
        "--until-significant stops once every comparison with the first bot is\n" +
        `${STOP_Z} standard errors from zero (checked after each seed, from --min-seeds\n` +
        "on), or else after --seeds seeds.",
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
    factions: factionPool(args.factions!),
    maps: mapPool(args.maps!),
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
  let results: GameResult[] = [];
  const rotations = new Map<number, number>();
  const complete = new Set<number>();
  const minSeeds = int("min-seeds", args["min-seeds"], 2);
  let decided = false;
  const checkDecided = () => {
    if (!args["until-significant"] || complete.size < minSeeds) return;
    const finished = results.filter((r) => complete.has(r.seed));
    decided = botNames
      .slice(1)
      .map((other) => compare(finished, botNames[0], other))
      .every((c) => c.stdErr > 0 && Math.abs(c.vpDiff) / c.stdErr >= STOP_Z);
  };
  await runInWorkers(
    jobs,
    options,
    workers,
    (result) => {
      results.push(result);
      const done = (rotations.get(result.seed) ?? 0) + 1;
      rotations.set(result.seed, done);
      if (done === botNames.length) {
        complete.add(result.seed);
        checkDecided();
      }
      process.stdout.write(
        `\r${results.length}/${jobs.length} games` +
          (args["until-significant"]
            ? ` · ${complete.size} seeds complete`
            : ""),
      );
    },
    () => decided,
  );
  process.stdout.write(` in ${num((Date.now() - started) / 1000, 1)}s\n`);
  if (decided) {
    // Only whole seeds count: a seed's rotations are what pair the bots.
    results = results.filter((r) => complete.has(r.seed));
    console.log(
      `Stopped early: decided after ${complete.size} seeds (${results.length} games).`,
    );
  }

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
  const fullLabel = botNames.join("-vs-").replace(/[^\w.=-]+/g, "_");
  // Long bot specs (tuned settings) exceed the file name limit: shorten with a hash.
  const label =
    fullLabel.length <= 120
      ? fullLabel
      : `${fullLabel.slice(0, 80)}-${createHash("sha1").update(fullLabel).digest("hex").slice(0, 10)}`;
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
