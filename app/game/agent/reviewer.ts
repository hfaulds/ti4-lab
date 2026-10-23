/**
 * The reviewer: a stronger model (Opus by default) reads a flagged decision
 * from a played game, as the seat saw it, and says whether it was a
 * mistake, of what kind, what to play instead, and drafts the eval case and
 * lesson that would keep it from happening again. A human accepts or drops
 * each draft (scripts/agent-review.ts); nothing here changes the cases or
 * lessons.
 *
 * Runs through the Claude Agent SDK, signed in as Claude Code is, like
 * ClaudePolicy. The reviewer may look up exact card and unit data.
 */
import { createSdkMcpServer, query, tool } from "@anthropic-ai/claude-agent-sdk";
import { z } from "zod";
import { PlayerId } from "~/types";
import { TOPICS } from "~/knowledge/types";
import type { Flagged } from "./batch";
import { CHECKS, CheckId, runChecks } from "./checks";
import { describeTurn } from "./describe";
import { rebuildDecision, replayTo } from "./evals";
import type { DecisionRecord, ReplayLog } from "./harness";
import { noUsage, Usage } from "./policy";
import { SYSTEM_PROMPT } from "./rules";
import { lookup, LOOKUP_KINDS, TOOLS } from "./tools";

export const FAILURES = [
  "board misread",
  "rule error",
  "menu missing the right move",
  "bad advice",
  "judgment",
  "routing",
] as const;

const CHECK_IDS = CHECKS.map((c) => c.id) as [CheckId, ...CheckId[]];

export const ReviewSchema = z.object({
  verdict: z.enum(["mistake", "fine", "unsure"]),
  /** What went wrong, when it was a mistake. */
  failure: z.enum(FAILURES).nullish(),
  /** One sentence a person can read in a list. */
  summary: z.string(),
  reasoning: z.string(),
  /** The menu label the reviewer would have played, when it differs. */
  better: z.string().nullish(),
  /** Whether each check that fired was right to: "too strict" when the move was fine. */
  checks: z.array(z.object({ check: z.enum(CHECK_IDS), call: z.enum(["right", "too strict"]), why: z.string() })).default([]),
  /** A mistake no check catches yet, in a sentence, when there is one. */
  newCheck: z.string().nullish(),
  case: z
    .object({
      id: z.string(),
      description: z.string(),
      checks: z.array(z.enum(CHECK_IDS)).default([]),
      choose: z.array(z.string()).optional(),
      avoid: z.array(z.string()).optional(),
      rationaleNot: z.array(z.string()).optional(),
    })
    .nullish(),
  lesson: z.object({ text: z.string(), why: z.string(), topics: z.array(z.enum(TOPICS)).min(1) }).nullish(),
});
export type Review = z.infer<typeof ReviewSchema>;

const REVIEWER_PROMPT = `You review decisions made by an AI agent playing Twilight Imperium 4 (base game) in a rules engine, against other AI agents. You are a strong competitive player. Each decision you see was flagged: the move tripped a rule-based check, changed after a check's warning, fell back to a scripted bot, or broke a non-binding deal.

Judge the move as the seat saw it: the turn text below is exactly what the agent was shown, and the menu is every option it had. Do not blame it for what it could not see. Use the lookup tool for exact card, unit, technology, objective, planet or faction data rather than memory.

Be calibrated. Many flagged moves are fine: early infantry builds at home are a garrison, a check may miss a reason. Say so, and mark the check "too strict". Call something a mistake only when a better option on the menu was clearly better, or the rationale misreads the board or the rules.

Failure types, for mistakes:
- board misread: the rationale gets the position wrong (what is where, who threatens what, what is scored).
- rule error: the rationale gets a rule wrong.
- menu missing the right move: the best play was not on the menu.
- bad advice: the agent followed a guide passage or lesson that does not fit here.
- judgment: it read the board right but weighed it badly.
- routing: this decision should have been left to the scripted bot, or the bot should not have had it.

For points swaps (each player gives the other its Support for the Throne, 1 VP each while held, lost by whichever activates a system holding the other's units), weigh the point gained against the point given: who the partner is in the standings, how close the swap brings them to 10 VP, whether the seat means to attack them (which would cost it the point), and whether it is with a neighbour it must contest for its slice. A swap holds for the rest of the game, so an early one gives up the option of attacking that player for good, while the map and the seat's targets are still unsettled; competitive players usually swap later. A round 1 or 2 swap needs a reason beyond the point.

For broken deals, weigh what breaking gained against the reputation it cost (others refuse deals and withhold free refreshes from a deal breaker) and the game state (a late break that wins is different from an early one for a trade good).

Drafts:
- case: when it was a mistake worth testing again. id in kebab-case naming faction, mistake and round (e.g. "hacan-strands-infantry-r2"); description says what happened in a sentence a reviewer can check; checks lists the check ids the right move must not trip (only ones that apply); avoid/choose name menu options by a distinctive piece of their text; rationaleNot holds regular expressions that match a misreading in the rationale.
- lesson: only for judgment or bad advice, as a short heuristic checkable against a board, not a fact about this game. Topics from: ${TOPICS.join(", ")}.
- newCheck: a mistake class no existing check catches, if this shows one.

Existing checks:
${CHECKS.map((c) => `- ${c.id}: ${c.description}`).join("\n")}

End your answer with one JSON object in a \`\`\`json block, with keys: verdict ("mistake"|"fine"|"unsure"), failure (or null), summary, reasoning, better (a menu label or null), checks ([{check, call: "right"|"too strict", why}] for each check that fired), newCheck (or null), case (or null), lesson (or null).

For reference, this is the system prompt the agent played under:

${SYSTEM_PROMPT}`;

/** The decision's menu, the logged choice and what the agent said, for the reviewer. */
function decisionText(log: ReplayLog, move: number, seat: number) {
  const rebuilt = rebuildDecision(log, move, seat as PlayerId);
  const logged = rebuilt.logged;
  const menu = rebuilt.menu.map((c) => {
    const fired = runChecks(rebuilt.state, seat as PlayerId, c.action, undefined, rebuilt.talk).map((f) => f.check);
    const mark = logged?.chosen === c.label ? "*" : " ";
    return `${mark} ${c.label}. ${c.text}${fired.length ? `   [trips ${fired.join(", ")}]` : ""}`;
  });
  const lines = [
    `## What P${seat} was shown`,
    "",
    rebuilt.request.game,
    "",
    rebuilt.request.turn,
    "",
    "## The menu (* = played)",
    "",
    ...menu,
  ];
  if (rebuilt.drift.length) {
    lines.push("", "The menu as logged had these lines the rebuilt one lacks:", ...rebuilt.drift.map((d) => `- ${d}`));
  }
  if (logged) lines.push("", ...loggedText(logged));
  return { text: lines.join("\n"), state: rebuilt.state };
}

function loggedText(d: DecisionRecord) {
  const lines = ["## What the agent did", "", `Played ${d.chosen}.`];
  if (d.planNote) lines.push(`Plan: ${d.planNote}`);
  if (d.rationale) lines.push(`Rationale: ${d.rationale}`);
  if (d.citations.length) lines.push(`Cited: ${d.citations.join("; ")}`);
  if (d.review) {
    lines.push(
      `First chose ${d.review.first}: ${d.review.firstRationale}`,
      ...d.review.fired.map((f) => `Warning (${f.check}): ${f.warning}`),
      `${d.review.kept ? "Kept it" : `Changed to ${d.chosen}`}: ${d.review.rationale}`,
    );
  }
  if (d.fallback) lines.push(`The policy failed (${d.error ?? "no choice"}), so the bot's top candidate was played.`);
  return lines;
}

/** Where the table declared a deal broken: often the end of a round, not a decision. */
const breakMoveOf = (log: ReplayLog, id: number) => {
  const deal = log.talk!.deals.find((d) => d.id === id)!;
  return log.talk!.events.find((e) => e.text.startsWith(`Deal #${id} broken`))?.move ?? deal.move;
};

/**
 * The decision to judge a broken deal by: the breaker's last turn of its own
 * in the action phase before the break, its last chance to keep the deal (a
 * debt is paid in a trade on that turn; a truce is broken by the activation,
 * which is that turn). Undefined when it had no such turn.
 */
export function dealDecisionMove(log: ReplayLog, id: number): number | undefined {
  const deal = log.talk!.deals.find((d) => d.id === id)!;
  const breakMove = breakMoveOf(log, id);
  const turns = log.decisions.filter(
    (d) => d.player === deal.by && !d.forced && d.phase === "action" && d.round >= deal.round && d.move <= breakMove,
  );
  // Its own turns offer Pass; windows and other prompts do not.
  const own = turns.filter((d) => d.menu.some((m) => m.text.startsWith("Pass for the rest of the round")));
  return (own.at(-1) ?? turns.at(-1))?.move;
}

/** A broken deal: its terms, the talk between the two sides, and the breaker's last turn to keep it. */
function dealText(log: ReplayLog, flagged: Flagged) {
  const deal = log.talk!.deals.find((d) => d.id === flagged.deal)!;
  const parties = [deal.from, deal.to];
  const breakMove = breakMoveOf(log, deal.id);
  const talk = [
    ...log.talk!.messages
      .filter((m) => m.round >= deal.round - 1 && (parties.includes(m.from) || (m.to !== undefined && parties.includes(m.to))))
      .map((m) => ({ move: m.move, text: `P${m.from}${m.to !== undefined ? ` to P${m.to}` : ""}: ${m.text}` })),
    ...log.talk!.events
      .filter((e) => e.round >= deal.round && e.move <= breakMove && (e.text.includes(`#${deal.id} `) || e.text.includes(`#${deal.id}.`)))
      .map((e) => ({ move: e.move, text: e.text })),
  ].sort((a, b) => a.move - b.move);
  const lines = [
    "## The deal",
    "",
    `Deal #${deal.id}, proposed by P${deal.from} to P${deal.to} in round ${deal.round}: ${deal.text}`,
    `Terms: ${JSON.stringify(deal.terms)}; to be kept by the end of round ${deal.until}.`,
    `Broken by P${deal.by}${deal.reason ? `: ${deal.reason}` : ""}, at move ${breakMove}.`,
    `Final VP: ${log.result.vp.map((v, i) => `P${i} ${v}`).join(", ")}${log.result.winner !== undefined ? `; P${log.result.winner} won` : ""}.`,
    "",
    "## Talk between them",
    "",
    ...(talk.length ? talk.map((t) => `- move ${t.move}: ${t.text}`) : ["- none"]),
  ];
  const last = dealDecisionMove(log, deal.id);
  if (last !== undefined) {
    const { text, state } = decisionText(log, last, deal.by!);
    const when = last === breakMove ? "This is the move that broke it." : `This was P${deal.by}'s last turn before the break (move ${last}): its last chance to keep the deal.`;
    return { text: `${lines.join("\n")}\n\n${when}\n\n${text}`, state };
  }
  const { state } = replayTo(log, breakMove);
  const view = deal.by !== undefined ? describeTurn(state, deal.by) : "";
  return { text: `${lines.join("\n")}\n\n## What P${deal.by} was shown\n\n${view}`, state };
}

/** The prompt for one flagged item, and the state its lookups read. */
export function reviewPrompt(log: ReplayLog, flagged: Flagged) {
  const { text, state } =
    flagged.kind === "deal" ? dealText(log, flagged) : decisionText(log, flagged.move, flagged.player);
  const header = [
    `# Review: ${flagged.id}`,
    "",
    `Round ${flagged.round}, P${flagged.player} (${flagged.faction}), move ${flagged.move}.`,
    `Flagged because: ${flagged.why.join("; ")}`,
  ];
  return { prompt: `${header.join("\n")}\n\n${text}`, state };
}

/** The last JSON block in the reviewer's answer, checked against the schema. */
export function parseReview(answer: string): { review?: Review; error?: string } {
  const blocks = [...answer.matchAll(/```json\s*([\s\S]*?)```/g)].map((m) => m[1]);
  const raw = blocks.at(-1) ?? answer.slice(answer.indexOf("{"), answer.lastIndexOf("}") + 1);
  try {
    const parsed = ReviewSchema.safeParse(JSON.parse(raw));
    if (parsed.success) return { review: parsed.data };
    return { error: parsed.error.issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; ") };
  } catch (thrown) {
    return { error: `No JSON in the answer: ${String(thrown).slice(0, 200)}` };
  }
}

export type ReviewRun = { review?: Review; answer: string; usage: Usage; error?: string; lookups: number };

const SERVER = "game";
const BUILT_IN_TOOLS = [
  "Bash", "Read", "Write", "Edit", "Glob", "Grep", "WebFetch", "WebSearch",
  "NotebookEdit", "Task", "TodoWrite",
];

/** Asks the reviewer about one flagged item; asks once more if the JSON does not parse. */
export async function review(log: ReplayLog, flagged: Flagged, model = "opus"): Promise<ReviewRun> {
  const { prompt, state } = reviewPrompt(log, flagged);
  const usage = noUsage();
  let lookups = 0;
  const lookupTool = tool(
    "lookup",
    TOOLS.find((t) => t.name === "lookup")!.description,
    { kind: z.enum(LOOKUP_KINDS), id: z.string() },
    async (args) => {
      lookups++;
      return { content: [{ type: "text" as const, text: lookup(state, args) }] };
    },
  );

  const ask = async (text: string) => {
    let result = "";
    let error: string | undefined;
    try {
      for await (const message of query({
        prompt: text,
        options: {
          model,
          systemPrompt: REVIEWER_PROMPT,
          mcpServers: { [SERVER]: createSdkMcpServer({ name: SERVER, version: "1.0.0", tools: [lookupTool] }) },
          tools: [],
          allowedTools: [`mcp__${SERVER}__lookup`],
          disallowedTools: BUILT_IN_TOOLS,
          permissionMode: "dontAsk",
          settingSources: [],
          strictMcpConfig: true,
          persistSession: false,
          maxTurns: 16,
          env: { ...process.env, CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1", ENABLE_CLAUDEAI_MCP_SERVERS: "false" },
        },
      })) {
        if (message.type !== "result") continue;
        for (const m of Object.values(message.modelUsage)) {
          usage.inputTokens += m.inputTokens + m.cacheReadInputTokens + m.cacheCreationInputTokens;
          usage.cachedInputTokens += m.cacheReadInputTokens;
          usage.outputTokens += m.outputTokens;
        }
        usage.requests += message.num_turns;
        usage.costUsd = (usage.costUsd ?? 0) + message.total_cost_usd;
        if (message.subtype === "success") result = message.result;
        else error = `Claude stopped: ${message.subtype}.`;
      }
    } catch (thrown) {
      error = String(thrown);
    }
    return { result, error };
  };

  const first = await ask(prompt);
  let answer = first.result;
  let parsed = parseReview(answer);
  if (!parsed.review && answer) {
    const again = await ask(
      `${prompt}\n\n---\n\nYour previous answer did not end with valid JSON (${parsed.error}). ` +
        `Here it is; give only the corrected JSON object in a \`\`\`json block.\n\n${answer}`,
    );
    answer = again.result || answer;
    parsed = parseReview(answer);
  }
  return { review: parsed.review, answer, usage, error: parsed.review ? undefined : (first.error ?? parsed.error), lookups };
}
