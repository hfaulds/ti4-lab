/**
 * Policies choose a move from a menu. The harness does not care which model
 * (if any) is behind one, so the model and provider are configuration.
 */
import OpenAI from "openai";
import { SYSTEM_PROMPT } from "./rules";
import {
  LessonSearchArgs,
  LookupArgs,
  parseChoose,
  parseLessonSearch,
  parseLookup,
  parseSearch,
  SEARCH_GUIDES_TOOL,
  SEARCH_LESSONS_TOOL,
  runTalkTool,
  SearchArgs,
  TALK_TOOL_NAMES,
  TALK_TOOLS,
  TOOLS,
} from "./tools";
import type { TalkTools } from "./talk";
import type { TradeArgs } from "./trades";
import type { GameAction } from "../actions";

export type MenuEntry = { label: string; text: string };

export type DecisionRequest = {
  /** Facts that hold all game, sent first so they can be cached. */
  game: string;
  /** The position this turn, from the seat's point of view. */
  turn: string;
  /** What the agent wrote for itself at its previous decision. */
  planNote: string;
  menu: MenuEntry[];
  lookup: (args: LookupArgs) => string;
  /**
   * Searches the strategy guides, returning text for the model and the
   * passage ids in it. Absent when there is no knowledge base, in which
   * case the tool is not offered.
   */
  searchGuides?: (args: SearchArgs) => { text: string; ids: string[] };
  /** Searches the active lessons, like searchGuides; absent when there are none. */
  searchLessons?: (args: LessonSearchArgs) => { text: string; ids: string[] };
  /** Guide passages (and lessons) searched before asking, with their ids for citing. */
  briefing?: { text: string; ids: string[] };
  /** Ids of the pinned lessons in the game block, citable without a search. */
  pinnedLessons?: string[];
  /** A planning conversation to resume rather than starting afresh. */
  planSession?: string;
  /**
   * Messages and deals with the other players. Absent when there is no
   * table to talk to, in which case the talk tools are not offered.
   */
  talk?: TalkTools;
  /**
   * Checks a trade the agent composed (choose's trade argument), returning
   * the offer to play or why it cannot be made. Absent when the agent may
   * not propose a trade at this decision.
   */
  trade?: (args: TradeArgs) => { action: GameAction; text: string } | { error: string };
  /**
   * Checks a free-form action given with choose instead of a candidate
   * (see custom.ts), against the real position. Absent where only the
   * menu is accepted.
   */
  custom?: (raw: unknown) => CustomCheck;
};

export type CustomCheck = { ok: true; action: GameAction } | { ok: false; error: string };

/** A free-form action given with choose: the action to play, or the error to send back. */
export function checkCustom(request: DecisionRequest, raw: unknown): CustomCheck {
  if (!request.custom) {
    return { ok: false, error: "A free-form action is not accepted for this decision: choose a candidate." };
  }
  return request.custom(raw);
}

export type ToolStep = { tool: string; arguments: string; result: string };

export type Usage = {
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  requests: number;
  /** Requests sent again after a timeout or a dropped connection. */
  retries: number;
  /** Cost the provider reports, where it does; otherwise worked out from tokens. */
  costUsd?: number;
};

export type Decision = {
  /** The chosen menu label, or undefined if the policy failed to choose or offered a trade. */
  label?: string;
  /** A trade the agent composed and offered instead of a menu candidate, already checked. */
  trade?: { action: GameAction; text: string };
  /** A free-form action chosen instead of a menu label, already checked. */
  custom?: GameAction;
  rationale: string;
  planNote: string;
  /** Guide passage ids the agent cited; only ones it was shown. */
  citations: string[];
  steps: ToolStep[];
  usage: Usage;
  error?: string;
};

/** A planning call's result: the agent's plan, in its own words. */
export type Plan = {
  text: string;
  /** The planning conversation, when the decision is to resume it (see ClaudePolicy's continuePlan). */
  session?: string;
  /** Guide passages the plan cites by id, among those it was shown. */
  citations: string[];
  steps: ToolStep[];
  usage: Usage;
  error?: string;
};

export interface Policy {
  /** Identifies the policy and model in replay logs. */
  readonly name: string;
  decide(request: DecisionRequest): Promise<Decision>;
  /** Writes or revises the agent's plan before its own turn; optional. */
  plan?(request: DecisionRequest): Promise<Plan>;
}

/** What a planning call is asked for, after the position and the menu. */
export const PLANNING_REQUEST = `# Plan before you move

Before you choose your next move, write your plan for the rest of this round and the next. Revise your last plan in light of what has happened since; keep what still holds. Cover:
- which public objective you will score at the end of this round (and, if you hold Imperial, whether you can score a second with its primary), and what you must keep ready to pay for it;
- which of your secret objectives your plan meets along the way, if any, and when;
- where you will expand or attack, in what order, and with which ships and ground forces;
- what you will build, and which other players' strategy cards are worth a strategy token this round;
- your technology path: the technologies you are working towards, in the order you will research them. The strongest targets are carrying capacity (unit upgrades such as Carrier II), mobility (Gravity Drive, Light/Wave Deflector, unit upgrades that add move) and your best faction technologies (such as Hacan's Quantum Datahub Node). The technology-skip planets in your slice and within reach decide which colours come cheap, so set the path in your first round and keep it, changing it only when you gain or lose a skip planet. For the next step, say which prerequisites it still needs, which skips cover them, and when you will research it (Technology's primary or secondary, or a free research);
- threats you will guard against or accept;
- the standings: who leads, what they could score this round, and how you will deny them;
- the planets of your slice you do not yet hold, and when you will take them.
- any deal worth striking or collecting at the table (the talk tools, when offered, work while you plan).

Name moves by what they are (the card, the system, the units), not by their menu letters: the letters change from one decision to the next. Look up and search the guides as you need. Then reply with the plan as plain text, citing guide passages by id like [118-21] (and lessons like [L3]) where they shaped it. Do not choose a move yet: you will choose next, with this plan in front of you.`;

/** The plan a planning reply gives, and the guide and lesson ids it cites among those shown. */
export function planFrom(text: string, shown: Set<string>): Pick<Plan, "text" | "citations"> {
  const cited = [...text.matchAll(/\[(\d+-\d+|L\d+)\]/g)].map((m) => m[1]).filter((id) => shown.has(id));
  return { text: text.trim(), citations: [...new Set(cited)] };
}

export const noUsage = (): Usage => ({
  inputTokens: 0,
  cachedInputTokens: 0,
  outputTokens: 0,
  requests: 0,
  retries: 0,
});

/** Always takes the first candidate: the scripted bot's own top choice. */
export class FirstCandidatePolicy implements Policy {
  readonly name = "first-candidate";

  async decide(request: DecisionRequest): Promise<Decision> {
    return {
      label: request.menu[0]?.label,
      rationale: "The scripted bot's top candidate.",
      planNote: request.planNote,
      citations: [],
      steps: [],
      usage: noUsage(),
    };
  }
}

/**
 * Reads a choose call: the menu label, or the agent's own trade checked by
 * the request. An error goes back to the model, which can try again.
 */
export function readChoice(
  request: DecisionRequest,
  raw: string,
): { ok: true; value: Pick<Decision, "label" | "trade" | "custom" | "rationale" | "planNote" | "citations"> } | { ok: false; error: string } {
  const args = parseChoose(raw, request.menu.map((entry) => entry.label));
  if (!args.ok) return args;
  const { candidate, trade, action, rationale, plan_note, citations } = args.value;
  let offered: Decision["trade"];
  if (trade) {
    const checked = request.trade ? request.trade(trade) : { error: "You cannot offer a trade at this decision." };
    if ("error" in checked) return { ok: false, error: `That trade cannot be offered: ${checked.error}` };
    offered = checked;
  }
  let custom: GameAction | undefined;
  if (!offered && action !== undefined) {
    const checked = checkCustom(request, action);
    if (!checked.ok) return { ok: false, error: checked.error };
    custom = checked.action;
  }
  return {
    ok: true,
    value: {
      ...(offered ? { trade: offered } : custom ? { custom } : { label: candidate }),
      rationale,
      planNote: plan_note,
      citations,
    },
  };
}

/** The user message for a decision: the position, the plan note and the menu. */
export function turnMessage(request: DecisionRequest) {
  return [
    request.turn,
    "",
    "## Your plan",
    request.planNote
      ? `${request.planNote}\n\nFollow this plan unless something on the board makes it wrong now; if you choose otherwise, say in your rationale what changed.`
      : "(none yet)",
    "",
    ...(request.briefing
      ? ["## From the strategy guides, searched for this decision", request.briefing.text, ""]
      : []),
    "## Candidates",
    ...request.menu.map((entry) => `${entry.label}. ${entry.text}`),
  ].join("\n");
}

export type ChatPolicyOptions = {
  model: string;
  apiKey: string;
  baseURL?: string;
  /** Model calls allowed per decision, counting lookups and nudges. */
  maxRequests?: number;
  /** Lookups allowed per decision before the agent is told to choose. */
  maxLookups?: number;
  /** How long one request may take, response included, before it is abandoned. */
  requestTimeoutMs?: number;
  /** Times a timed-out or failed request is sent again. */
  retries?: number;
  /** Provider-specific request fields, such as a thinking switch. */
  extraBody?: Record<string, unknown>;
  /** A client to use instead of creating one, e.g. a fake in tests. */
  client?: Pick<OpenAI, "chat">;
};

type Message = OpenAI.Chat.Completions.ChatCompletionMessageParam;
type CreateParams = OpenAI.Chat.Completions.ChatCompletionCreateParamsNonStreaming;

const REQUEST_TIMEOUT_MS = 180_000;
/**
 * Lookups and guide searches per decision: enough to read up on every
 * faction at the table in round one as well as the board.
 */
export const MAX_LOOKUPS = 50;

/**
 * Whether a failed request is worth sending again: timeouts, dropped
 * connections and server errors are; a request the API rejected is not. The
 * SDK already retries rate limits and server errors that fail before a
 * response starts, but not a response cut off partway through.
 */
function worthRetrying(error: unknown) {
  if (!(error instanceof OpenAI.APIError) || error.status === undefined) return true;
  return error.status >= 500 || [408, 409, 429].includes(error.status);
}

/**
 * A policy backed by any OpenAI-compatible chat completions API, such as
 * DeepSeek's. Each decision is a fresh conversation: the system prompt, the
 * game block, then the turn, so the first two form a prefix the provider
 * can cache across decisions.
 */
export class ChatPolicy implements Policy {
  readonly name: string;
  private readonly client: Pick<OpenAI, "chat">;

  constructor(private readonly options: ChatPolicyOptions) {
    this.name = `chat:${options.model}`;
    this.client =
      options.client ?? new OpenAI({ apiKey: options.apiKey, baseURL: options.baseURL });
  }

  async decide(request: DecisionRequest): Promise<Decision> {
    const messages: Message[] = [
      { role: "system", content: SYSTEM_PROMPT },
      { role: "user", content: request.game },
      { role: "user", content: turnMessage(request) },
    ];
    // Searching is offered only with a knowledge base, before choose.
    // Talk tools come before choose too: talking does not end the decision.
    const offered = [
      TOOLS[0],
      ...(request.searchGuides ? [SEARCH_GUIDES_TOOL] : []),
      ...(request.searchLessons ? [SEARCH_LESSONS_TOOL] : []),
      ...(request.talk ? TALK_TOOLS : []),
      ...TOOLS.slice(1),
    ];
    const allTools = offered.map((tool) => ({ type: "function" as const, function: tool }));
    const shown = new Set<string>([...(request.briefing?.ids ?? []), ...(request.pinnedLessons ?? [])]);
    const chooseOnly = allTools.filter((tool) => tool.function.name === "choose");
    const usage = noUsage();
    const steps: ToolStep[] = [];
    const maxLookups = this.options.maxLookups ?? MAX_LOOKUPS;
    // Room for one lookup per request, then choose, and a nudge if needed.
    const maxRequests = this.options.maxRequests ?? maxLookups + 3;
    let lookups = 0;
    let nudged = false;
    let warned = false;

    for (let i = 0; i < maxRequests; i++) {
      // The last request, or once lookups are spent, can only choose.
      const last = i === maxRequests - 1 || lookups >= maxLookups;
      if (last && i > 0 && !warned) {
        warned = true;
        messages.push({
          role: "user",
          content: "No more lookups for this decision. Call choose now with the label of your move.",
        });
      }
      const response = await this.complete(
        {
          model: this.options.model,
          messages,
          tools: last ? chooseOnly : allTools,
          ...this.options.extraBody,
        },
        usage,
      );
      usage.requests++;
      usage.inputTokens += response.usage?.prompt_tokens ?? 0;
      usage.outputTokens += response.usage?.completion_tokens ?? 0;
      // DeepSeek reports cache hits under its own field name.
      const extra = response.usage as { prompt_cache_hit_tokens?: number } | undefined;
      usage.cachedInputTokens +=
        extra?.prompt_cache_hit_tokens ??
        response.usage?.prompt_tokens_details?.cached_tokens ??
        0;

      const message = response.choices[0]?.message;
      if (!message) break;
      // Kept whole, so provider fields such as reasoning_content go back too.
      messages.push(message as Message);

      const calls = message.tool_calls ?? [];
      if (calls.length === 0) {
        if (nudged) break;
        nudged = true;
        messages.push({ role: "user", content: "Call choose with the label of your move." });
        continue;
      }

      let chosen: Decision | undefined;
      for (const call of calls) {
        let result: string;
        if (call.type !== "function") {
          result = "Unknown tool.";
        } else if (call.function.name === "lookup") {
          const args = parseLookup(call.function.arguments);
          if (lookups >= maxLookups) {
            result = "Lookup limit reached for this decision. Call choose now.";
          } else {
            lookups++;
            result = args.ok ? request.lookup(args.value) : `Error: ${args.error}`;
          }
        } else if (call.function.name === "search_guides" && request.searchGuides) {
          const args = parseSearch(call.function.arguments);
          if (lookups >= maxLookups) {
            result = "Lookup limit reached for this decision. Call choose now.";
          } else if (!args.ok) {
            result = `Error: ${args.error}`;
          } else {
            lookups++;
            const found = request.searchGuides(args.value);
            for (const id of found.ids) shown.add(id);
            result = found.text;
          }
        } else if (call.function.name === "search_lessons" && request.searchLessons) {
          const args = parseLessonSearch(call.function.arguments);
          if (lookups >= maxLookups) {
            result = "Lookup limit reached for this decision. Call choose now.";
          } else if (!args.ok) {
            result = `Error: ${args.error}`;
          } else {
            lookups++;
            const found = request.searchLessons(args.value);
            for (const id of found.ids) shown.add(id);
            result = found.text;
          }
        } else if (TALK_TOOL_NAMES.has(call.function.name) && request.talk) {
          result = runTalkTool(request.talk, call.function.name, call.function.arguments);
        } else if (call.function.name === "choose") {
          const args = readChoice(request, call.function.arguments);
          if (args.ok && !chosen) {
            chosen = {
              ...args.value,
              citations: args.value.citations.filter((id) => shown.has(id)),
              steps,
              usage,
            };
            result = "Move recorded.";
          } else {
            result = args.ok ? "Only one choice per decision." : `Error: ${args.error}`;
          }
        } else {
          result = `Unknown tool ${call.function.name}.`;
        }
        const name = call.type === "function" ? call.function.name : call.type;
        const argsText = call.type === "function" ? call.function.arguments : "";
        steps.push({ tool: name, arguments: argsText, result });
        messages.push({ role: "tool", tool_call_id: call.id, content: result });
      }
      if (chosen) return chosen;
    }
    return {
      rationale: "",
      planNote: request.planNote,
      citations: [],
      steps,
      usage,
      error: `No valid choice after ${usage.requests} requests.`,
    };
  }

  async plan(request: DecisionRequest): Promise<Plan> {
    const messages: Message[] = [
      { role: "system", content: SYSTEM_PROMPT },
      { role: "user", content: request.game },
      { role: "user", content: `${turnMessage(request)}\n\n${PLANNING_REQUEST}` },
    ];
    const tools = [
      TOOLS[0],
      ...(request.searchGuides ? [SEARCH_GUIDES_TOOL] : []),
      ...(request.searchLessons ? [SEARCH_LESSONS_TOOL] : []),
      ...(request.talk ? TALK_TOOLS : []),
    ].map((tool) => ({
      type: "function" as const,
      function: tool,
    }));
    const shown = new Set<string>([...(request.briefing?.ids ?? []), ...(request.pinnedLessons ?? [])]);
    const usage = noUsage();
    const steps: ToolStep[] = [];
    const maxLookups = this.options.maxLookups ?? MAX_LOOKUPS;
    let lookups = 0;

    for (let i = 0; i < maxLookups + 2; i++) {
      // Once lookups are spent, ask for the plan with no tools.
      const done = lookups >= maxLookups;
      const response = await this.complete(
        { model: this.options.model, messages, ...(done ? {} : { tools }), ...this.options.extraBody },
        usage,
      );
      usage.requests++;
      usage.inputTokens += response.usage?.prompt_tokens ?? 0;
      usage.outputTokens += response.usage?.completion_tokens ?? 0;
      const extra = response.usage as { prompt_cache_hit_tokens?: number } | undefined;
      usage.cachedInputTokens +=
        extra?.prompt_cache_hit_tokens ?? response.usage?.prompt_tokens_details?.cached_tokens ?? 0;
      const message = response.choices[0]?.message;
      if (!message) break;
      messages.push(message as Message);
      const calls = message.tool_calls ?? [];
      if (calls.length === 0) {
        if (message.content?.trim()) return { ...planFrom(message.content, shown), steps, usage };
        break;
      }
      for (const call of calls) {
        let result: string;
        if (call.type !== "function") {
          result = "Unknown tool.";
        } else if (TALK_TOOL_NAMES.has(call.function.name) && request.talk) {
          result = runTalkTool(request.talk, call.function.name, call.function.arguments);
        } else if (lookups >= maxLookups) {
          result = "Lookup limit reached. Write your plan now.";
        } else if (call.function.name === "lookup") {
          const args = parseLookup(call.function.arguments);
          lookups++;
          result = args.ok ? request.lookup(args.value) : `Error: ${args.error}`;
        } else if (call.function.name === "search_guides" && request.searchGuides) {
          const args = parseSearch(call.function.arguments);
          lookups++;
          if (args.ok) {
            const found = request.searchGuides(args.value);
            for (const id of found.ids) shown.add(id);
            result = found.text;
          } else {
            result = `Error: ${args.error}`;
          }
        } else if (call.function.name === "search_lessons" && request.searchLessons) {
          const args = parseLessonSearch(call.function.arguments);
          lookups++;
          if (args.ok) {
            const found = request.searchLessons(args.value);
            for (const id of found.ids) shown.add(id);
            result = found.text;
          } else {
            result = `Error: ${args.error}`;
          }
        } else {
          result = `Unknown tool ${call.function.name}.`;
        }
        const name = call.type === "function" ? call.function.name : call.type;
        steps.push({ tool: name, arguments: call.type === "function" ? call.function.arguments : "", result });
        messages.push({ role: "tool", tool_call_id: call.id, content: result });
      }
    }
    return { text: "", citations: [], steps, usage, error: "No plan was written." };
  }

  /** One request, abandoned after the timeout and sent again if worth it. */
  private async complete(body: CreateParams, usage: Usage) {
    const timeout = this.options.requestTimeoutMs ?? REQUEST_TIMEOUT_MS;
    const retries = this.options.retries ?? 1;
    for (let attempt = 0; ; attempt++) {
      try {
        return await this.client.chat.completions.create(body, {
          signal: AbortSignal.timeout(timeout),
        });
      } catch (error) {
        if (attempt >= retries || !worthRetrying(error)) throw error;
        usage.retries++;
      }
    }
  }
}
