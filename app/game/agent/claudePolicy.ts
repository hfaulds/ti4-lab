/**
 * A policy backed by Claude through the Claude Agent SDK, which runs Claude
 * Code and so signs in the way it does: with a Claude subscription login,
 * or ANTHROPIC_API_KEY when that is set. The SDK's own tools are switched
 * off; the model sees only lookup, search_guides, search_lessons, the talk tools and
 * choose, served in process, and our system prompt in place of Claude Code's.
 *
 * Subscription login is for the user's own runs. Anthropic does not allow
 * offering claude.ai login in products built on the SDK, so anything shared
 * should use an API key.
 */
import { createSdkMcpServer, query, SDKUserMessage, tool } from "@anthropic-ai/claude-agent-sdk";
import { z } from "zod";
import { SYSTEM_PROMPT } from "./rules";
import {
  Decision,
  DecisionRequest,
  MAX_LOOKUPS,
  noUsage,
  Plan,
  planFrom,
  PLANNING_REQUEST,
  Policy,
  readChoice,
  ToolStep,
  turnMessage,
  Usage,
} from "./policy";
import { LOOKUP_KINDS, runTalkTool, SEARCH_GUIDES_TOOL, SEARCH_LESSONS_TOOL, TALK_TOOLS, TOOLS } from "./tools";

export type ClaudePolicyOptions = {
  /** A model alias such as "haiku", or a full model id. */
  model: string;
  /** Model round trips allowed per decision. */
  maxTurns?: number;
  /** Lookups and searches allowed per decision before only choose works. */
  maxLookups?: number;
  /** How long one call may take before it is abandoned; by default, no limit. */
  timeoutMs?: number;
  /**
   * Plan and decide as one conversation: the decision resumes the planning
   * session, so it sees the planner's lookups and reasoning, not only the
   * plan's text. Off by default, where each call starts fresh.
   */
  continuePlan?: boolean;
};

const SERVER = "game";
const toolName = (name: string) => `mcp__${SERVER}__${name}`;
/** Claude Code's own tools, none of which a game decision needs. */
const BUILT_IN_TOOLS = [
  "Bash", "Read", "Write", "Edit", "Glob", "Grep", "WebFetch", "WebSearch",
  "NotebookEdit", "Task", "TodoWrite",
];

const describe = (name: string) => TOOLS.find((t) => t.name === name)!.description;
const text = (value: string) => ({ content: [{ type: "text" as const, text: value }] });

/** One side of choose's trade argument (see TRADE_SCHEMA in tools.ts). */
const TRADE_SIDE = z
  .object({
    trade_goods: z.number().int().min(0).optional(),
    commodities: z.number().int().min(0).optional(),
    promissory_note: z.string().optional(),
    action_cards: z.array(z.string()).optional(),
    relic_fragments: z.array(z.string()).optional(),
  })
  .optional();
/** Choose's optional trade argument: an offer the agent writes itself. */
const TRADE_ARG = z.object({ to: z.string(), give: TRADE_SIDE, receive: TRADE_SIDE }).describe(
  "Optional, only when your turn shows a Trading section: offer this trade instead of a menu candidate " +
    "(candidate is then ignored). to: a player label like P2. give: what you hand over; receive: what you ask for.",
);

/** Choose's arguments. */
const CHOOSE_ARGS = {
  candidate: z.string().optional(),
  rationale: z.string(),
  plan_note: z.string(),
  citations: z.array(z.string()).optional(),
  trade: TRADE_ARG.optional(),
  action: z.union([z.string(), z.record(z.string(), z.unknown())]).optional(),
};
type ChooseArgs = z.infer<z.ZodObject<typeof CHOOSE_ARGS>>;

/** A tool as the SDK's in-process server takes it, whatever its arguments. */
type GameTool = NonNullable<Parameters<typeof createSdkMcpServer>[0]["tools"]>[number];

type CacheTtl = "1h" | "5m";
/** A prompt, or a game block and the turn after it, cached apart. */
type Prompt = string | { game: string; turn: string };

/**
 * The prompt as one user message whose game block, the same for every
 * call a seat makes in a game, ends at its own cache breakpoint. Joined to
 * the turn, it would be written to the cache with each new turn and never read.
 */
async function* promptMessage(prompt: { game: string; turn: string }, ttl: CacheTtl | undefined): AsyncGenerator<SDKUserMessage> {
  const content = prompt.game.trim()
    ? [
        { type: "text" as const, text: prompt.game, ...(ttl ? { cache_control: { type: "ephemeral" as const, ttl } } : {}) },
        { type: "text" as const, text: prompt.turn },
      ]
    : [{ type: "text" as const, text: prompt.turn }];
  yield { type: "user", message: { role: "user", content }, parent_tool_use_id: null, session_id: "" };
}

/** Choose, as both calls offer it; what it does is the caller's. */
function chooseTool(handle: (args: ChooseArgs) => string): GameTool {
  return tool("choose", describe("choose"), CHOOSE_ARGS, async (args) => text(handle(args)));
}

/** The token counts the API reports for one request. */
type RequestUsage = {
  input_tokens: number;
  output_tokens: number;
  cache_read_input_tokens?: number | null;
  cache_creation_input_tokens?: number | null;
};

/** What one call to Claude did: its usage, final text, any error, and its session when kept. */
type Run = { usage: Usage; result: string; error?: string; session?: string };

export class ClaudePolicy implements Policy {
  readonly name: string;
  /** The game block's cache breakpoint TTL; undefined once the API refuses both. */
  private cacheTtl: CacheTtl | undefined = "1h";

  constructor(private readonly options: ClaudePolicyOptions) {
    this.name = `claude:${options.model}${options.continuePlan ? "+plan-session" : ""}`;
  }

  async decide(request: DecisionRequest): Promise<Decision> {
    const steps: ToolStep[] = [];
    const shown = new Set<string>([...(request.briefing?.ids ?? []), ...(request.pinnedLessons ?? [])]);
    let chosen: Decision | undefined;
    const usage = noUsage();

    const tools = [
      ...this.lookupTools(request, steps, shown, "Call choose now."),
      ...this.talkTools(request, steps),
      chooseTool((args) => {
        const record = (result: string) => {
          steps.push({ tool: "choose", arguments: JSON.stringify(args), result });
          return result;
        };
        if (chosen) return record("Only one choice per decision.");
        const parsed = readChoice(request, JSON.stringify(args));
        if (!parsed.ok) return record(`Error: ${parsed.error}`);
        chosen = {
          ...parsed.value,
          citations: parsed.value.citations.filter((id) => shown.has(id)),
          steps,
          usage,
        };
        return record("Move recorded. The decision is over; reply with nothing more.");
      }),
    ];

    // Resuming the planning conversation, the position and plan are already
    // in it; otherwise the game block leads the prompt so it caches across decisions.
    const prompt: Prompt = request.planSession
      ? [
          "Your plan is written. Now choose your move from the candidates, following the plan unless something on the board makes it wrong now.",
          "",
          "## Candidates",
          ...request.menu.map((entry) => `${entry.label}. ${entry.text}`),
          "",
          this.toolNames(tools),
          `End the decision by calling ${toolName("choose")} once.`,
        ].join("\n")
      : {
          game: request.game,
          turn: [
            turnMessage(request),
            "",
            this.toolNames(tools),
            `End the decision by calling ${toolName("choose")} once.`,
          ].join("\n"),
        };

    // Once a move is recorded the decision is over: stop before Claude is
    // asked again only to reply to choose's result.
    const run = await this.run(prompt, tools, () => chosen !== undefined, {
      resume: request.planSession,
      stopAfter: "choose",
    });
    Object.assign(usage, run.usage);
    if (chosen) return chosen;
    return {
      rationale: "",
      planNote: request.planNote,
      citations: [],
      steps,
      usage,
      error: run.error ?? "Claude did not choose a move.",
    };
  }

  async plan(request: DecisionRequest): Promise<Plan> {
    const steps: ToolStep[] = [];
    const shown = new Set<string>([...(request.briefing?.ids ?? []), ...(request.pinnedLessons ?? [])]);
    const usable = [
      ...this.lookupTools(request, steps, shown, "Write your plan now."),
      ...this.talkTools(request, steps),
    ];
    // Choose is offered but refused: the same tools as the decision keep
    // the system prompt, tools and game block one cached prefix for both.
    const tools = [
      ...usable,
      chooseTool((args) => {
        const result = "Not yet: this step is for planning. Write your plan as your reply; you choose your move next.";
        steps.push({ tool: "choose", arguments: JSON.stringify(args), result });
        return result;
      }),
    ];
    const prompt: Prompt = {
      game: request.game,
      turn: [turnMessage(request), "", PLANNING_REQUEST, "", this.toolNames(usable)].join("\n"),
    };
    const run = await this.run(prompt, tools, () => false, { keep: this.options.continuePlan });
    if (!run.result.trim()) {
      return { text: "", citations: [], steps, usage: run.usage, error: run.error ?? "No plan was written." };
    }
    return { ...planFrom(run.result, shown), steps, usage: run.usage, ...(run.session ? { session: run.session } : {}) };
  }

  /** The lookup and search tools, recording their calls and the passages shown. */
  private lookupTools(
    request: DecisionRequest,
    steps: ToolStep[],
    shown: Set<string>,
    whenSpent: string,
  ): GameTool[] {
    const maxLookups = this.options.maxLookups ?? MAX_LOOKUPS;
    let lookups = 0;
    const record = (name: string, args: unknown, result: string) => {
      steps.push({ tool: name, arguments: JSON.stringify(args), result });
      return text(result);
    };
    const spent = `Lookup limit reached for this decision. ${whenSpent}`;
    return [
      tool("lookup", describe("lookup"), { kind: z.enum(LOOKUP_KINDS), id: z.string() }, async (args) => {
        if (lookups >= maxLookups) return record("lookup", args, spent);
        lookups++;
        return record("lookup", args, request.lookup(args));
      }),
      ...(request.searchGuides
        ? [
            tool(
              "search_guides",
              SEARCH_GUIDES_TOOL.description,
              { query: z.string(), faction: z.string().optional() },
              async (args) => {
                if (lookups >= maxLookups) return record("search_guides", args, spent);
                lookups++;
                const found = request.searchGuides!(args);
                for (const id of found.ids) shown.add(id);
                return record("search_guides", args, found.text);
              },
            ),
          ]
        : []),
      ...(request.searchLessons
        ? [
            tool("search_lessons", SEARCH_LESSONS_TOOL.description, { query: z.string() }, async (args) => {
              if (lookups >= maxLookups) return record("search_lessons", args, spent);
              lookups++;
              const found = request.searchLessons!(args);
              for (const id of found.ids) shown.add(id);
              return record("search_lessons", args, found.text);
            }),
          ]
        : []),
    ];
  }

  /** post_message, propose_deal, accept_deal and drop_deal, when there is a table to talk to. */
  private talkTools(request: DecisionRequest, steps: ToolStep[]): GameTool[] {
    const talk = request.talk;
    if (!talk) return [];
    const description = (name: string) => TALK_TOOLS.find((t) => t.name === name)!.description;
    const run = (name: string) => async (args: unknown) => {
      const result = runTalkTool(talk, name, JSON.stringify(args));
      steps.push({ tool: name, arguments: JSON.stringify(args), result });
      return text(result);
    };
    const who = z.union([z.literal("me"), z.literal("them")]);
    return [
      tool("post_message", description("post_message"), { text: z.string(), to: z.string().optional() }, run("post_message")),
      tool(
        "propose_deal",
        description("propose_deal"),
        {
          to: z.string(),
          text: z.string(),
          refresh: who.optional(),
          payer: who.optional(),
          trade_goods: z.number().int().optional(),
          truce: z.boolean().optional(),
          note: z.string().optional(),
          note_from: who.optional(),
          speaker: who.optional(),
          due_round: z.number().int().optional(),
          until_round: z.number().int().optional(),
        },
        run("propose_deal"),
      ),
      tool("accept_deal", description("accept_deal"), { deal: z.number().int() }, run("accept_deal")),
      tool("drop_deal", description("drop_deal"), { deal: z.number().int(), reason: z.string().optional() }, run("drop_deal")),
    ];
  }

  /** The rules name the tools plainly; the SDK serves them under longer names. */
  private toolNames(tools: GameTool[]) {
    return (
      `The tools the rules call ${tools.map((t) => t.name).join(", ")} are ` +
      `${tools.map((t) => toolName(t.name)).join(", ")} here. Use them as the rules describe.`
    );
  }

  /**
   * One Claude call with only the given tools. A game block gets its own
   * cache breakpoint, with the TTL Claude Code uses for its own (1 hour on
   * a subscription); should the API refuse it, a shorter one, then none.
   */
  private async run(
    prompt: Prompt,
    tools: GameTool[],
    done: () => boolean,
    session: { keep?: boolean; resume?: string; stopAfter?: string } = {},
  ): Promise<Run> {
    for (;;) {
      const run = await this.runOnce(prompt, tools, done, session);
      if (typeof prompt === "string" || !this.cacheTtl || !/cache_control/.test(run.error ?? "")) return run;
      this.cacheTtl = this.cacheTtl === "1h" ? "5m" : undefined;
    }
  }

  /** One Claude call with only the given tools, stopped by the timeout. */
  private async runOnce(
    prompt: Prompt,
    tools: GameTool[],
    done: () => boolean,
    session: { keep?: boolean; resume?: string; stopAfter?: string } = {},
  ): Promise<Run> {
    const usage = noUsage();
    const maxLookups = this.options.maxLookups ?? MAX_LOOKUPS;
    const offered = tools.map((t) => toolName(t.name));
    const abort = new AbortController();
    // No limit unless asked for: the harness waits out sleeps and outages.
    const timer =
      this.options.timeoutMs === undefined
        ? undefined
        : setTimeout(() => abort.abort(), this.options.timeoutMs);
    let result = "";
    let error: string | undefined;
    let sessionId: string | undefined;
    const requests = new Map<string, RequestUsage>();
    try {
      for await (const message of query({
        prompt: typeof prompt === "string" ? prompt : promptMessage(prompt, this.cacheTtl),
        options: {
          model: this.options.model,
          systemPrompt: SYSTEM_PROMPT,
          mcpServers: { [SERVER]: createSdkMcpServer({ name: SERVER, version: "1.0.0", tools }) },
          tools: [],
          allowedTools: offered,
          disallowedTools: BUILT_IN_TOOLS,
          permissionMode: "dontAsk",
          // No local settings, memory files, skills or claude.ai connectors.
          settingSources: [],
          strictMcpConfig: true,
          // Kept only for a plan its decision resumes.
          persistSession: !!session.keep,
          ...(session.resume ? { resume: session.resume } : {}),
          maxTurns: this.options.maxTurns ?? maxLookups + 3,
          ...(session.stopAfter
            ? {
                hooks: {
                  PostToolUse: [
                    {
                      matcher: toolName(session.stopAfter),
                      // Only a call that did its job ends the run; an error goes back to Claude.
                      hooks: [async () => (done() ? { continue: false, stopReason: "Done." } : {})],
                    },
                  ],
                },
              }
            : {}),
          abortController: abort,
          env: {
            ...process.env,
            CLAUDE_CODE_DISABLE_AUTO_MEMORY: "1",
            ENABLE_CLAUDEAI_MCP_SERVERS: "false",
          },
        },
      })) {
        sessionId ??= message.session_id;
        if (message.type === "assistant") {
          // One message per request; it may arrive in several parts.
          requests.set(message.message.id, message.message.usage);
          continue;
        }
        if (message.type !== "result") continue;
        // Input as each request reported it: the result's modelUsage counts
        // cache writes as fresh input as well, about doubling a cold prompt.
        for (const u of requests.values()) {
          const read = u.cache_read_input_tokens ?? 0;
          usage.inputTokens += u.input_tokens + read + (u.cache_creation_input_tokens ?? 0);
          usage.cachedInputTokens += read;
        }
        for (const model of Object.values(message.modelUsage)) usage.outputTokens += model.outputTokens;
        // num_turns counts a tool result as a turn even when no request follows it.
        usage.requests += requests.size || message.num_turns;
        if (process.env.TI4_USAGE_DEBUG) {
          const rows = [...requests.values()].map(
            (u) => `fresh ${u.input_tokens} read ${u.cache_read_input_tokens ?? 0} write ${u.cache_creation_input_tokens ?? 0}`,
          );
          console.error(`[usage] ${session.stopAfter ? "decide" : "plan"}: ${rows.join(" | ")}; out ${usage.outputTokens}`);
        }
        usage.costUsd = (usage.costUsd ?? 0) + message.total_cost_usd;
        if (message.subtype === "success") result = message.result;
        else if (!done()) error = `Claude stopped: ${message.subtype}.`;
      }
    } catch (thrown) {
      if (!done()) error = abort.signal.aborted ? "The decision timed out." : String(thrown);
    } finally {
      clearTimeout(timer);
    }
    return { usage, result, error, ...(session.keep && sessionId ? { session: sessionId } : {}) };
  }
}
