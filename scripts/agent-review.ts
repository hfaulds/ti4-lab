/**
 * Reviews a batch's flagged decisions with a stronger model, and turns the
 * reviews a human agrees with into eval cases and draft lessons.
 *
 *   tsx scripts/agent-review.ts run <batch dir> [--model opus] [--concurrency 2]
 *                                   [--only <id,id>] [--limit 10] [--again]
 *   tsx scripts/agent-review.ts show <batch dir> [<id>]
 *   tsx scripts/agent-review.ts accept <batch dir> <id> [--no-case] [--no-lesson] [--case-id <id>]
 *                                     [--tags trades,deals]
 *
 * `run` reads every replay log in the directory (games/batch-*, from
 * scripts/agent-batch.ts), finds what is worth a look there (choices that
 * trip a check, moves changed after a warning, fallbacks, broken deals; see
 * app/game/agent/batch.ts) and asks the reviewer about each. Reviews are
 * appended to <dir>/reviews.jsonl as they finish, so a stopped run picks up
 * where it left off (--again reviews everything anew); <dir>/reviews.md
 * sums them up: mistakes by failure type, checks found too strict, ideas
 * for new checks, and each review with its drafts.
 *
 * The reviewer plays through the Claude Agent SDK, signed in as Claude Code
 * is, so a subscription login pays for it.
 *
 * `accept` takes one review's drafts:
 * - the case is appended to evals/cases.json, with its log cut down into
 *   evals/fixtures/ (one fixture per game, long enough for all its cases),
 *   after checking that the move the agent played fails it;
 * - the lesson is added to knowledge/lessons.jsonl as a draft, linked to the
 *   case. Only a human makes it active: `tsx scripts/lessons.ts activate`.
 */
import { appendFileSync, existsSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { basename, join, relative } from "node:path";
import { gzipSync } from "node:zlib";
import { Flagged, flaggedIn } from "~/game/agent/batch";
import { EvalCase, grade, loadCases, loggedChoice, readLog, rebuildDecision, trimLog } from "~/game/agent/evals";
import type { ReplayLog } from "~/game/agent/harness";
import { dealDecisionMove, Review, review, ReviewRun } from "~/game/agent/reviewer";
import { addDraft, readLessons, writeLessons } from "~/knowledge/lessons";

function option(name: string, fallback: string) {
  const index = process.argv.indexOf(`--${name}`);
  return index >= 0 ? process.argv[index + 1] : fallback;
}
const flag = (name: string) => process.argv.includes(`--${name}`);
function fail(message: string): never {
  console.error(message);
  process.exit(1);
}

type Stored = { id: string; flagged: Flagged; model: string; at: string } & Omit<ReviewRun, "answer"> & {
    answer: string;
  };

const CASES = "evals/cases.json";
const FIXTURES = "evals/fixtures";

const [command, dir, id] = process.argv.slice(2);
if (!command || !dir || !existsSync(dir) || !statSync(dir).isDirectory()) {
  fail("Usage: tsx scripts/agent-review.ts run|show|accept <batch dir> ...");
}
const reviewsFile = join(dir, "reviews.jsonl");

function logsIn(directory: string) {
  return readdirSync(directory)
    .filter((f) => f.endsWith(".json") && !f.startsWith("summary"))
    .sort()
    .map((f) => join(directory, f));
}

/** The latest review of each item. */
function readReviews(): Map<string, Stored> {
  const reviews = new Map<string, Stored>();
  if (!existsSync(reviewsFile)) return reviews;
  for (const line of readFileSync(reviewsFile, "utf8").split("\n")) {
    if (!line.trim()) continue;
    const stored = JSON.parse(line) as Stored;
    reviews.set(stored.id, stored);
  }
  return reviews;
}

function reviewLines(r: Stored) {
  const f = r.flagged;
  const lines = [`### ${r.id}: ${r.review ? r.review.verdict : "no review"}${r.review?.failure ? `, ${r.review.failure}` : ""}`, ""];
  lines.push(`Round ${f.round}, P${f.player} ${f.faction}, move ${f.move} of \`${f.file}\`. Flagged: ${f.why.join("; ")}`, "");
  if (!r.review) return [...lines, `Error: ${r.error}`, ""];
  const v: Review = r.review;
  lines.push(`**${v.summary}**`, "", v.reasoning, "");
  if (v.better) lines.push(`Better: ${v.better}.`);
  for (const c of v.checks) lines.push(`- ${c.check} was ${c.call}: ${c.why}`);
  if (v.newCheck) lines.push(`- New check: ${v.newCheck}`);
  if (v.case) lines.push(`- Case \`${v.case.id}\`: ${v.case.description} (checks ${v.case.checks.join(", ") || "none"}${v.case.avoid ? `; avoid ${v.case.avoid.join(", ")}` : ""}${v.case.choose ? `; choose ${v.case.choose.join(", ")}` : ""})`);
  if (v.lesson) lines.push(`- Lesson (${v.lesson.topics.join(", ")}): ${v.lesson.text} Why: ${v.lesson.why}`);
  if (v.case || v.lesson) lines.push("", `Accept: \`tsx scripts/agent-review.ts accept ${dir} ${r.id}\``);
  return [...lines, ""];
}

function writeReport(reviews: Map<string, Stored>) {
  const all = [...reviews.values()].sort((a, b) => a.flagged.file.localeCompare(b.flagged.file) || a.flagged.move - b.flagged.move);
  const done = all.filter((r) => r.review);
  const count = (values: string[]) => {
    const m = new Map<string, number>();
    for (const v of values) m.set(v, (m.get(v) ?? 0) + 1);
    return [...m].map(([k, n]) => `${k} ${n}`).join(", ") || "none";
  };
  const calls = done.flatMap((r) => r.review!.checks);
  const lines = [
    `# Reviews of ${dir}`,
    "",
    `${all.length} reviewed (${all.length - done.length} failed): ${count(done.map((r) => r.review!.verdict))}.`,
    `Mistakes by failure: ${count(done.filter((r) => r.review!.verdict === "mistake").map((r) => r.review!.failure ?? "unspecified"))}.`,
    `Checks called right: ${count(calls.filter((c) => c.call === "right").map((c) => c.check))}; too strict: ${count(calls.filter((c) => c.call === "too strict").map((c) => c.check))}.`,
    `Drafts: ${done.filter((r) => r.review!.case).length} cases, ${done.filter((r) => r.review!.lesson).length} lessons. ` +
      `About $${all.reduce((n, r) => n + (r.usage.costUsd ?? 0), 0).toFixed(2)} at list prices.`,
    "",
  ];
  const ideas = done.filter((r) => r.review!.newCheck);
  if (ideas.length) lines.push("## Ideas for new checks", "", ...ideas.map((r) => `- ${r.id}: ${r.review!.newCheck}`), "");
  for (const verdict of ["mistake", "unsure", "fine"] as const) {
    const these = done.filter((r) => r.review!.verdict === verdict);
    if (these.length) lines.push(`## ${verdict[0].toUpperCase()}${verdict.slice(1)}`, "", ...these.flatMap(reviewLines));
  }
  const failed = all.filter((r) => !r.review);
  if (failed.length) lines.push("## Failed", "", ...failed.flatMap(reviewLines));
  writeFileSync(join(dir, "reviews.md"), lines.join("\n"));
  return lines.slice(0, 6).join("\n");
}

if (command === "run") {
  const model = option("model", "opus");
  const concurrency = Number(option("concurrency", "2"));
  const only = new Set(option("only", "").split(",").filter(Boolean));
  const limit = Number(option("limit", "0"));
  const logs = new Map<string, ReplayLog>();
  const items: Flagged[] = [];
  for (const file of logsIn(dir)) {
    const log = readLog(file);
    logs.set(file, log);
    items.push(...flaggedIn(file, log));
  }
  const reviews = flag("again") ? new Map<string, Stored>() : readReviews();
  let todo = items.filter((f) => (only.size === 0 || only.has(f.id)) && !reviews.get(f.id)?.review);
  if (limit > 0) todo = todo.slice(0, limit);
  console.log(`${items.length} flagged in ${logs.size} games; reviewing ${todo.length} with ${model}, ${concurrency} at a time.`);

  const queue = [...todo];
  await Promise.all(
    Array.from({ length: Math.min(concurrency, queue.length) }, async () => {
      for (let item = queue.shift(); item; item = queue.shift()) {
        let run: ReviewRun;
        try {
          run = await review(logs.get(item.file)!, item, model);
        } catch (thrown) {
          run = { answer: "", usage: { inputTokens: 0, cachedInputTokens: 0, outputTokens: 0, requests: 0, retries: 0 }, error: String(thrown), lookups: 0 };
        }
        const stored: Stored = { id: item.id, flagged: item, model, at: new Date().toISOString(), ...run };
        appendFileSync(reviewsFile, `${JSON.stringify(stored)}\n`);
        reviews.set(item.id, stored);
        const v = run.review;
        console.log(
          `${item.id} (P${item.player} ${item.faction}, r${item.round}): ` +
            (v ? `${v.verdict}${v.failure ? `, ${v.failure}` : ""}. ${v.summary}` : `failed: ${run.error}`),
        );
      }
    }),
  );
  console.log(`\n${writeReport(reviews)}\n\nWrote ${join(dir, "reviews.md")}.`);
} else if (command === "show") {
  const reviews = readReviews();
  if (id) {
    const r = reviews.get(id) ?? fail(`No review ${id} in ${reviewsFile}.`);
    console.log(reviewLines(r).join("\n"));
    console.log("--- full answer ---\n" + r.answer);
  } else {
    console.log(writeReport(reviews));
  }
} else if (command === "accept") {
  const r = readReviews().get(id ?? "") ?? fail(`No review ${id} in ${reviewsFile}.`);
  const v = r.review ?? fail(`${id} has no review: ${r.error}`);
  const f = r.flagged;
  const log = readLog(f.file);
  const wantCase = v.case && !flag("no-case");
  const wantLesson = v.lesson && !flag("no-lesson");
  if (!wantCase && !wantLesson) fail(`${id} has nothing to accept.`);

  let lessonId: string | undefined;
  if (wantLesson) {
    const lessons = readLessons();
    const added = addDraft(
      lessons,
      {
        ...v.lesson!,
        source: `${r.model} review of ${basename(dir)}`,
        learnedWith: log.initialState?.options?.expansions ?? [],
        // Relative to games/, where lessons look for their logs.
        game: relative("games", f.file),
        move: f.move,
      },
      new Date().toISOString().slice(0, 10),
    );
    writeLessons(added.lessons);
    lessonId = added.lesson.id;
    console.log(`Added draft ${lessonId}: ${added.lesson.text}`);
  }

  if (wantCase) {
    const seat = f.player;
    // A deal's case is the breaker's last turn to keep it (see dealDecisionMove).
    const move =
      f.kind === "deal"
        ? (dealDecisionMove(log, f.deal!) ?? fail("The breaker had no turn of its own before the break."))
        : f.move;
    const fixture = `${basename(f.file, ".json")}.json.gz`;
    const raw = JSON.parse(readFileSync(CASES, "utf8")) as EvalCase[];
    const caseId = option("case-id", v.case!.id);
    if (raw.some((c) => c.id === caseId)) fail(`Case ${caseId} already exists; pass --case-id.`);
    // Patterns are matched case-insensitively already; inline flags such as
    // (?i) are not JavaScript, and a pattern that still does not compile is dropped.
    const rationaleNot = (v.case!.rationaleNot ?? []).flatMap((pattern) => {
      const cleaned = pattern.replace(/^\(\?[a-z]+\)/, "");
      try {
        new RegExp(cleaned, "i");
        return [cleaned];
      } catch {
        console.log(`Dropped the rationale pattern ${pattern}: it is not a valid regular expression.`);
        return [];
      }
    });
    const evalCase: EvalCase = {
      id: caseId,
      description: v.case!.description,
      log: `fixtures/${fixture}`,
      move,
      seat,
      checks: v.case!.checks,
      ...(v.case!.choose?.length ? { choose: v.case!.choose } : {}),
      ...(v.case!.avoid?.length ? { avoid: v.case!.avoid } : {}),
      ...(rationaleNot.length ? { rationaleNot } : {}),
      ...(lessonId ? { lesson: lessonId } : {}),
      ...(option("tags", "") ? { tags: option("tags", "").split(",").map((t) => t.trim()).filter(Boolean) } : {}),
    };
    // The logged choice should fail the case, or the case tests nothing.
    const rebuilt = rebuildDecision(log, move, seat);
    const played = loggedChoice(log, rebuilt);
    if (played) {
      const g = grade(evalCase, rebuilt, played, rebuilt.logged?.rationale);
      if (g.pass) console.log(`Warning: the move played (${played.label}) passes this case, so it may not test the mistake.`);
      else console.log(`The move played fails the case: ${g.reasons.join("; ")}`);
    }
    const through = Math.max(move, ...raw.filter((c) => c.log === evalCase.log).map((c) => c.move));
    writeFileSync(join(FIXTURES, fixture), gzipSync(JSON.stringify(trimLog(log, through))));
    writeFileSync(CASES, formatCases([...raw, evalCase]));
    loadCases(CASES);
    console.log(`Added case ${caseId} (fixture ${FIXTURES}/${fixture}, actions 0-${through}).`);
    console.log(`Run it: tsx scripts/eval.ts --policy claude --case ${caseId} --repeat 3`);
  }
  if (lessonId) console.log(`Activate it when you agree: tsx scripts/lessons.ts activate ${lessonId}; then tsx scripts/kb.ts lessons`);
} else {
  fail(`Unknown command ${command}.`);
}

/** Cases as the file keeps them: two-space JSON, with lists of strings on one line. */
function formatCases(cases: EvalCase[]) {
  return `${JSON.stringify(cases, null, 2).replace(/\[\n\s+((?:"(?:[^"\\]|\\.)*",\n\s+)*"(?:[^"\\]|\\.)*")\n\s+\]/g, (_, inner: string) => `[${inner.replace(/,\n\s+/g, ", ")}]`)}\n`;
}
