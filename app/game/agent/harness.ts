/**
 * Plays games with agent seats: routes each decision to the agent's policy
 * or the scripted bot, builds the agent's menu, and records a replay log.
 */
import { createHash } from "node:crypto";
import { PlayerId } from "~/types";
import { GameAction, GameActionType } from "../actions";
import { MoveNote } from "../history";
import { GameState, Prompt, SystemKey } from "../types";
import { victoryPoints } from "../engine/control";
import { openPrompts, totalUnits } from "../engine/helpers";
import { applyAction } from "../engine/index";
import { objectiveStatus } from "../engine/objectives";
import { strategyKind } from "../engine/strategic";
import {
  describeAction,
  describeGame,
  describeTurn,
  isStall,
  repositionChoice,
  repositionLabel,
  stallChoice,
  stallLabel,
} from "./describe";
import {
  actionKey,
  keepsEverything,
  MAX_REPOSITIONS,
  movementVariants,
  MoveShips,
  describeStep,
  repositions,
} from "./moves";
import { MAX_CUSTOM_FAILURES, readCustomAction } from "./custom";
import { CustomCheck, Decision, DecisionRequest, MenuEntry, noUsage, Plan, Policy, Usage } from "./policy";
import { SYSTEM_PROMPT } from "./rules";
import {
  SCRIPTED_BOT_VERSION,
  scriptedCandidates,
  scriptedMove,
  withWiderChoices,
  secondaryChoices,
  secondarySkipReason,
  productionChoices,
  primaryChoices,
} from "./scriptedBot";
import { lookup, SEARCH_GUIDES_TOOL, SEARCH_LESSONS_TOOL, TALK_TOOLS, TOOLS } from "./tools";
import {
  CHOICE_PROMPTS,
  choiceStep,
  componentChoice,
  componentChoices,
  describeChoice,
  describeComponent,
  describeMoment,
  withPromptChoices,
  withStepChoices,
} from "./choices";
import { formatPinnedLessons, guideSearch, lessonLabel } from "./guides";
import { supportSwaps, TableTalk, TalkLog } from "./talk";
import { composeTrade, offerText, tradePartnersNow, tradeSection, TradeArgs } from "./trades";
import type { KnowledgeBase } from "~/knowledge/search";
import { Lesson, pinnedLessons } from "~/knowledge/lessons";
import { CHECKS_VERSION } from "./checks";
import { reviewChoice, ReviewRecord } from "./review";

/** Actions an agent may never take: they bypass the rules. */
export const BLOCKED: ReadonlySet<GameActionType> = new Set<GameActionType>([
  "ADJUST",
  "SET_EXHAUSTED",
  "SET_LEADER",
  "SET_BREAKTHROUGH",
  "COMPONENT_ACTION",
  "RETURN_PROMISSORY_NOTE",
]);

/** Why an agent's action is not allowed, beyond the engine's own rules. */
export function agentBoundaryProblem(
  state: GameState,
  player: PlayerId,
  action: GameAction,
): string | undefined {
  if (BLOCKED.has(action.type)) return `${action.type} is not available to agents.`;
  // The engine takes extra votes on trust; agents vote with planets only.
  if (action.type === "CAST_VOTES" && action.extraVotes) return "Agents vote with planets only.";
  const claims =
    action.type === "SCORE_OBJECTIVES"
      ? [action.publicObjective, action.secretObjective]
      : action.type === "SCORE_OBJECTIVE"
        ? [action.objective]
        : [];
  for (const objective of claims) {
    if (objective && objectiveStatus(state, player, objective).met === "manual") {
      return "Objectives the engine cannot check may not be claimed.";
    }
  }
  // Any note may change hands (the engine allows one from each side), but
  // another player's action cards are hidden, so an agent cannot name them.
  if (action.type === "PROPOSE_TRANSACTION" && action.receive.actionCards?.length) {
    return "Agents cannot ask for action cards: the other player's hand is hidden.";
  }
  return undefined;
}

/**
 * A free-form action from the agent (see custom.ts), checked as a menu
 * move would be: within the agents' boundary, legal for the engine, and,
 * for a move, leaving nothing behind to be lost.
 */
export function checkCustomAction(state: GameState, seat: PlayerId, raw: unknown): CustomCheck {
  const read = readCustomAction(state, raw);
  if (!read.ok) return read;
  const { action } = read;
  const boundary = agentBoundaryProblem(state, seat, action);
  if (boundary) return { ok: false, error: boundary };
  const result = applyAction(state, seat, action);
  if (!result.ok) return { ok: false, error: result.error };
  if (action.type === "MOVE_SHIPS" && !keepsEverything(state, seat, action)) {
    return {
      ok: false,
      error: "That move leaves fighters or ground forces behind with no ship to carry them, so they would be lost.",
    };
  }
  return { ok: true, action };
}

// --- Routing --------------------------------------------------------------------

/** Prompts with real choices in them; the rest go to the scripted bot. */
const AGENT_PROMPTS: ReadonlySet<Prompt["kind"]> = new Set<Prompt["kind"]>([
  "chooseSecret",
  "secondary",
  "scoreObjectives",
  "announceRetreat",
]);

export const ROUTING_VERSION = 10;

/** The agent seat that must decide now, or undefined if the bot plays. */
export function agentToMove(state: GameState, seats: PlayerId[]): PlayerId | undefined {
  if (state.phase === "finished") return undefined;
  const [prompt] = openPrompts(state);
  // In the agenda phase, a debt asked for is answered before anything else.
  const [asked] = state.transactions;
  if (asked && state.phase === "agenda") return seats.includes(asked.to) ? asked.to : undefined;
  if (prompt) {
    if (!seats.includes(prompt.player)) return undefined;
    if (AGENT_PROMPTS.has(prompt.kind)) return prompt.player;
    // Windows, votes, tie-breaks, hits and upkeep only when there is more than one thing to do.
    if (CHOICE_PROMPTS.has(prompt.kind) && buildMenu(state, prompt.player).length > 1) {
      return prompt.player;
    }
    return undefined;
  }
  // Agents answer every trade offered to them.
  const [offer] = state.transactions;
  if (offer) return seats.includes(offer.to) ? offer.to : undefined;
  const active = state.activePlayer;
  if (active === undefined || !seats.includes(active)) return undefined;
  if (state.phase === "strategy") return active;
  // Bombardment and landings only when there is more than one way to go.
  if (choiceStep(state, active)) return buildMenu(state, active).length > 1 ? active : undefined;
  // The agent decides its own builds once its ships have moved.
  if (state.phase === "action" && state.tactical?.player === active && state.tactical.step === "production") {
    return active;
  }
  // And which ships move once it has activated a system (landings are a choice step, above).
  if (state.phase === "action" && state.tactical?.player === active && state.tactical.step === "movement") {
    return active;
  }
  if (state.phase === "action" && !state.tactical && state.actionsThisTurn === 0) {
    return active;
  }
  return undefined;
}

// --- Menu -----------------------------------------------------------------------

const MAX_ACTIVATIONS = 6;
const MAX_CANDIDATES = 12;
const LABELS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
/** The logged label of a trade the agent wrote itself rather than picked from the menu. */
export const OWN_TRADE = "Trade";

export type Candidate = MenuEntry & {
  action: GameAction;
  /** For the one "Stall" option: every stall on offer, the first played by default. */
  stalls?: GameAction[];
  /**
   * For the one "Reposition" option: each move on offer, as the follow-up
   * menu shows it, with its activation as `action` and the move to play
   * once its ships move.
   */
  repositions?: (Candidate & { move: MoveShips })[];
  /** For the one component action option: every play on offer, chosen in a second menu. */
  components?: GameAction[];
};

/**
 * On the seat's own turn, systems it could activate to stall, which the
 * planner never proposes: empty ones first, so nothing gets locked down.
 */
function stallsFor(state: GameState, seat: PlayerId, offered: GameAction[]): GameAction[] {
  const player = state.players[seat];
  if (
    state.phase !== "action" ||
    state.tactical ||
    state.activePlayer !== seat ||
    openPrompts(state).length > 0 ||
    player.pools.tactic === 0
  ) {
    return [];
  }
  const taken = new Set(
    offered.flatMap((a) => (a.type === "ACTIVATE_SYSTEM" ? [a.system] : [])),
  );
  // Nobody's units first: activating those costs nothing beyond the token.
  const anyone = (s: GameState["systems"][number]) =>
    state.seating.reduce(
      (sum, id) => sum + totalUnits(s.space[id]) + s.planets.reduce((n, p) => n + totalUnits(state.planets[p].units[id]), 0),
      0,
    );
  const systems = Object.values(state.systems)
    .filter((s) => s.onBoard && !s.commandTokens.includes(seat) && !taken.has(s.key))
    .sort(
      (a, b) =>
        totalUnits(a.space[seat]) - totalUnits(b.space[seat]) || anyone(a) - anyone(b) || a.key - b.key,
    );
  const stalls: GameAction[] = [];
  for (const system of systems) {
    if (stalls.length >= MAX_STALLS) break;
    const action: GameAction = { type: "ACTIVATE_SYSTEM", system: system.key };
    if (agentBoundaryProblem(state, seat, action)) continue;
    if (!applyAction(state, seat, action).ok || !isStall(state, seat, system.key)) continue;
    stalls.push(action);
  }
  return stalls;
}

/** Times a model may answer without a usable choice before the bot plays. */
const MODEL_ATTEMPTS = 3;
const FIRST_WAIT_MS = 5_000;
const LONGEST_WAIT_MS = 300_000;

const errorText = (thrown: unknown) => (thrown instanceof Error ? thrown.message : String(thrown));

/**
 * Whether a failure is the world rather than the model: the laptop slept,
 * the network dropped, the provider is overloaded, a subscription's usage
 * limit was reached until it resets. Those are waited out.
 * An API that rejected the request (a 4xx other than timeouts and limits)
 * would only reject it again.
 */
function outage(failure: unknown) {
  const status = (failure as { status?: unknown } | undefined)?.status;
  if (typeof status === "number") return status >= 500 || [408, 409, 429].includes(status);
  if (failure instanceof Error) return true;
  return /timed out|stopped: error|fetch failed|ECONN|socket|terminated|network|overloaded|(session|usage|rate) limit/i.test(
    String(failure),
  );
}

/**
 * Asks the policy until it answers. Outages are waited out however long
 * they last, with growing pauses, so a game resumes after the laptop
 * wakes or a usage limit resets. A model that answers without a usable
 * choice gets a few quick tries; then, with `persist`, it is asked again
 * after growing pauses for as long as it takes, since the agent's moves
 * are never handed to the scripted bot. Without it (planning), the last
 * answer is returned with its error.
 */
export async function untilAnswered<T extends { error?: string }>(
  ask: () => Promise<T>,
  usable: (answer: T) => boolean,
  options: { onWait?: (ms: number, why: string) => void; firstWait?: number; persist?: boolean } = {},
): Promise<{ answer?: T; error?: string }> {
  let wait = options.firstWait ?? FIRST_WAIT_MS;
  let tries = 0;
  for (;;) {
    let answer: T | undefined;
    let why: string;
    let failure: unknown;
    try {
      answer = await ask();
      if (usable(answer)) return { answer };
      why = answer.error ?? "No usable answer.";
      failure = why;
    } catch (thrown) {
      why = errorText(thrown);
      failure = thrown;
    }
    if (!outage(failure)) {
      if (++tries < MODEL_ATTEMPTS) continue;
      if (!options.persist) return { answer, error: why };
    }
    options.onWait?.(wait, why);
    await new Promise((resolve) => setTimeout(resolve, wait));
    wait = Math.min(wait * 2, LONGEST_WAIT_MS);
  }
}

/** Shorter planning replies are not plans, so the previous plan stands. */
const MIN_PLAN_LENGTH = 200;

/** Places offered when the agent chooses to stall. */
const MAX_STALLS = 4;

/**
 * Where to stall, the first stall on the menu first (so taking the first
 * option plays the bot's game), then systems holding nothing of the
 * seat's, whose activation locks nothing down.
 */
function stallMenu(state: GameState, seat: PlayerId, stalls: GameAction[]): Candidate[] {
  const system = (a: GameAction) => (a.type === "ACTIVATE_SYSTEM" ? a.system : 0);
  const [first, ...rest] = stalls;
  const empty = (a: GameAction) => totalUnits(state.systems[system(a)].space[seat]) === 0;
  const ordered = [first, ...rest.filter(empty), ...rest.filter((a) => !empty(a))];
  return ordered.slice(0, MAX_STALLS).map((action, i) => ({
    label: LABELS[i],
    text: stallLabel(state, seat, system(action)),
    action,
  }));
}

/**
 * The legal moves on offer, in the scripted bot's order (its favourite
 * first), without duplicates or blocked actions.
 */
export function buildMenu(
  state: GameState,
  player: PlayerId,
  talk?: TableTalk,
): Candidate[] {
  const ranked = scriptedCandidates(state, talk);
  if (!ranked || ranked.player !== player) return [];
  const seen = new Set<string>();
  const legal: GameAction[] = [];
  let activations = 0;
  /** Whether a move is new to the menu and allowed, marking it seen. */
  const fits = (action: GameAction) => {
    const key = actionKey(action);
    if (seen.has(key)) return false;
    seen.add(key);
    if (agentBoundaryProblem(state, player, action)) return false;
    // Not another offer to a player who has declined enough of them this round.
    if (action.type === "PROPOSE_TRANSACTION" && talk && !talk.mayOffer(state, player, action.to)) return false;
    if (action.type === "ACTIVATE_SYSTEM" && activations >= MAX_ACTIVATIONS) return false;
    if (!applyAction(state, player, action).ok) return false;
    // Past the planner's own move, no move that loses what it leaves behind.
    return !(action.type === "MOVE_SHIPS" && legal.length > 0 && !keepsEverything(state, player, action));
  };
  const offer = (candidates: GameAction[]) => {
    for (const action of candidates) {
      if (legal.length >= MAX_CANDIDATES) return;
      if (!fits(action)) continue;
      if (action.type === "ACTIVATE_SYSTEM") activations++;
      legal.push(action);
    }
  };
  // A debt asked for in the agenda phase is answered before the open prompt.
  const [open] = openPrompts(state);
  const prompt = open && !(state.phase === "agenda" && state.transactions.length > 0) ? open : undefined;
  const step = prompt ? undefined : choiceStep(state, player);
  offer(
    prompt && CHOICE_PROMPTS.has(prompt.kind)
      ? withPromptChoices(state, prompt, ranked.actions)
      : step
        ? withStepChoices(state, player, step, ranked.actions)
        : withEverySecondary(state, player, ranked.actions),
  );
  // Bombardment and landings: the step's choices are the whole menu.
  if (step) {
    return legal.map((action, i) => ({
      label: LABELS[i],
      text: describeChoice(state, player, action) ?? describeAction(state, player, action),
      action,
    }));
  }
  // A trade offered to the agent: both answers are its to choose, the bot's first.
  const [pending] = state.transactions;
  if (pending?.to === player) {
    offer([true, false].map((accept) => ({ type: "ANSWER_TRANSACTION" as const, transaction: pending.id, accept })));
  }
  // With nothing of its own legal, the bot's fallback plays the move.
  if (legal.length === 0) return [];
  if (!prompt && !pending && state.phase === "action" && state.activePlayer === player && !state.tactical) {
    offer(
      supportSwaps(state, player).filter(
        (swap) => swap.type !== "PROPOSE_TRANSACTION" || (talk?.maySwap(state, player, swap.to) ?? true),
      ),
    );
  }
  // What the bot's reservations and threshold hide comes after its own picks.
  const wider = withWiderChoices(() => scriptedCandidates(state, talk));
  offer(wider?.actions ?? []);
  // Once a system is activated: other ways to move in.
  if (!prompt && state.tactical?.player === player && state.tactical.step === "movement") {
    offer(movementVariants(state, player));
  }
  if (state.tactical?.step === "production" && state.tactical.player === player) {
    offer(
      productionChoices(state, player, state.tactical.system).map(
        (build): GameAction => ({ type: "PRODUCE", ...build }),
      ),
    );
  }
  const ownTurn =
    !prompt &&
    !pending &&
    state.phase === "action" &&
    state.activePlayer === player &&
    !state.tactical &&
    state.actionsThisTurn === 0;
  if (ownTurn) offerPrimaryVariants(state, player, legal, fits);
  legal.push(...stallsFor(state, player, legal));
  // Card and ability plays the planner did not put on the menu.
  const plays = ownTurn ? componentChoices(state, player).filter(fits) : [];
  const grouped = plays.length > MAX_DIRECT_COMPONENTS;
  if (!grouped) legal.push(...plays);
  // Activations that do nothing are one "Stall" option, where the first was.
  const stalls = legal.filter(
    (a) => a.type === "ACTIVATE_SYSTEM" && isStall(state, player, a.system),
  );
  const entries = legal.filter((a) => !stalls.includes(a) || a === stalls[0]);
  const menu: Candidate[] = entries.map((action, i) => ({
    label: LABELS[i],
    ...(action === stalls[0]
      ? { text: stallChoice(stalls.length), stalls }
      : { text: menuText(state, player, action) }),
    action,
  }));
  // Several more plays are one option, chosen from in a second menu.
  if (grouped) {
    menu.push({ label: LABELS[menu.length], text: componentChoice(plays), action: plays[0], components: plays });
  }
  // Moves the planner sees no gain in are one "Reposition" option, last.
  const moves = repositionMenu(state, player, legal);
  if (moves.length > 0) {
    menu.push({ label: LABELS[menu.length], text: repositionChoice(moves.length), action: moves[0].action, repositions: moves });
  }
  return menu;
}

/** Component actions put straight on the menu; more become one option leading to a second menu. */
const MAX_DIRECT_COMPONENTS = 2;
/** Other ways to play a strategy card's primary, beyond the planner's own. */
const MAX_PRIMARY_VARIANTS = 6;

const menuText = (state: GameState, seat: PlayerId, action: GameAction) =>
  describeChoice(state, seat, action) ??
  describeComponent(state, seat, action) ??
  describeAction(state, seat, action);

/**
 * Other ways to play each ready strategy card's primary (see
 * `primaryChoices`). Every play of a card sits together, where the
 * planner's first play of it was, so the first option stays the bot's.
 */
function offerPrimaryVariants(
  state: GameState,
  seat: PlayerId,
  legal: GameAction[],
  fits: (action: GameAction) => boolean,
) {
  for (const card of state.players[seat].strategyCards) {
    if (card.exhausted) continue;
    const kind = strategyKind(card.id);
    const ofCard = (a: GameAction) => a.type === "STRATEGIC_ACTION" && a.payload.card === kind;
    const variants: GameAction[] = [];
    for (const payload of primaryChoices(state, seat, card.id)) {
      if (variants.length >= MAX_PRIMARY_VARIANTS) break;
      const action: GameAction = { type: "STRATEGIC_ACTION", payload };
      if (fits(action)) variants.push(action);
    }
    const first = legal.findIndex(ofCard);
    if (first < 0) {
      legal.push(...variants);
      continue;
    }
    const later = legal.filter((a, i) => i > first && ofCard(a));
    const rest = legal.filter((a, i) => i <= first || !ofCard(a));
    legal.splice(0, legal.length, ...rest);
    legal.splice(first + 1, 0, ...later, ...variants);
  }
}

/** The plays behind the component action option, as a second menu. */
function componentMenu(state: GameState, seat: PlayerId, plays: GameAction[]): Candidate[] {
  return plays.map((action, i) => ({
    label: LABELS[i],
    text: describeComponent(state, seat, action) ?? describeAction(state, seat, action),
    action,
  }));
}

/**
 * Where to reposition: moves into systems the menu does not already
 * activate (see moves.ts), each with the activation that starts it.
 */
function repositionMenu(state: GameState, seat: PlayerId, offered: GameAction[]) {
  const activated = new Set(offered.flatMap((a) => (a.type === "ACTIVATE_SYSTEM" ? [a.system] : [])));
  return repositions(state, seat, activated)
    .map((r) => ({ ...r, action: { type: "ACTIVATE_SYSTEM", system: r.system } as GameAction }))
    .filter((r) => !agentBoundaryProblem(state, seat, r.action))
    .map((r, i) => ({
      label: LABELS[i],
      text: repositionLabel(state, seat, r.purpose, r.system, r.move),
      action: r.action,
      move: r.move,
    }));
}

/**
 * The trades the agent may write itself at this decision: at the start of
 * its own action-phase turn (where the menu offers points swaps), with the
 * players the engine lets it trade with now and who have not declined
 * too many of its offers this round. `check` turns a trade argument into
 * the move, held to the same rules as any menu option: the agent's
 * boundary and the engine's.
 */
export function ownTrades(state: GameState, seat: PlayerId, talk?: TableTalk) {
  const ownTurn =
    openPrompts(state).length === 0 &&
    state.transactions.length === 0 &&
    state.phase === "action" &&
    state.activePlayer === seat &&
    !state.tactical;
  if (!ownTurn) return undefined;
  const partners = tradePartnersNow(state, seat).filter((id) => talk?.mayOffer(state, seat, id) ?? true);
  if (partners.length === 0) return undefined;
  const check = (args: TradeArgs): { action: GameAction; text: string } | { error: string } => {
    if (talk && !talk.mayOffer(state, seat, args.to)) {
      return { error: `P${args.to} has declined enough of your offers this round.` };
    }
    const composed = composeTrade(state, seat, args);
    if ("error" in composed) return composed;
    const action = composed.action;
    if (action.type !== "PROPOSE_TRANSACTION") return { error: "Not a trade." };
    if (JSON.stringify(action.give) === "{}" && JSON.stringify(action.receive) === "{}") {
      return { error: "That trade has nothing in it." };
    }
    const problem = agentBoundaryProblem(state, seat, action);
    if (problem) return { error: problem };
    const result = applyAction(state, seat, action);
    if (!result.ok) return { error: result.error };
    return { action, text: offerText(state, action.to, action.give, action.receive, seat) };
  };
  return { partners, check };
}

/**
 * For a secondary, every use the player can pay for, not only the bot's
 * picks. The bot's choices come first, so the first option is still what
 * the bot would do (skipping, if it would skip), then the rest.
 */
function withEverySecondary(state: GameState, player: PlayerId, actions: GameAction[]) {
  const [prompt] = openPrompts(state);
  if (prompt?.kind !== "secondary" || prompt.player !== player) return actions;
  const isSkip = (a: GameAction) => a.type === "RESOLVE_SECONDARY" && !a.payload;
  const payloads = secondaryChoices(state, player, prompt);
  // Warfare's secondary builds at home: offer the same builds as a tactical action.
  if (strategyKind(prompt.card) === "warfare" && payloads.length > 0) {
    const home = state.players[player].home;
    for (const production of productionChoices(state, player, home, { docksOnly: true })) {
      payloads.push({ card: "warfare", production });
    }
  }
  const others = payloads.map(
    (payload): GameAction => ({ type: "RESOLVE_SECONDARY", promptId: prompt.id, payload }),
  );
  const picks = actions.filter((a) => !isSkip(a));
  const skip = actions.filter(isSkip);
  // Duplicates of the bot's picks are dropped when the menu is built.
  return picks.length > 0 ? [...picks, ...others, ...skip] : [...skip, ...others];
}

// --- Replay log ---------------------------------------------------------------

export type DecisionRecord = {
  move: number;
  round: number;
  phase: GameState["phase"];
  player: PlayerId;
  menu: MenuEntry[];
  chosen: string;
  /**
   * The bot's top candidate was played because the policy failed. Older
   * logs only: the agent is now asked until it answers.
   */
  fallback: boolean;
  /** Only one move was legal, so the policy was not asked. */
  forced: boolean;
  rationale: string;
  planNote: string;
  /** Guide passages and lessons the agent cited, as readable labels. */
  citations: string[];
  /** Where the agent stalled, when it chose the Stall option. */
  stall?: { menu: MenuEntry[]; chosen: string; rationale: string };
  /** The move the agent chose, when it chose the Reposition option. */
  reposition?: { menu: MenuEntry[]; chosen: string; rationale: string };
  /**
   * The agent wrote its own action instead of choosing from the menu
   * (`chosen` is then "custom"). Frequent use means the menu misses moves.
   */
  custom?: true;
  /** The free-form action in words. */
  customText?: string;
  /** Which card or ability the agent used, when it chose the component action option. */
  component?: { menu: MenuEntry[]; chosen: string; rationale: string };
  /** What the checks found in the agent's first choice, and what it did then. */
  review?: ReviewRecord;
  /** Answered while another seat answered a prompt open at the same time. */
  askedAhead?: boolean;
  steps: Decision["steps"];
  usage: Usage;
  error?: string;
  ms: number;
};

/**
 * What a decision tells a spectator about its move. Moves with only one
 * legal option have nothing to explain.
 */
export function moveNote(record: DecisionRecord): MoveNote | undefined {
  // A move with one option has nothing to explain, unless the harness said
  // why there was only one.
  if (record.forced && !record.rationale) return undefined;
  const option = (label: string) =>
    `${label}. ${record.menu.find((m) => m.label === label)?.text ?? ""}`;
  const follow = record.stall ?? record.reposition ?? record.component;
  const where = follow?.menu.find((m) => m.label === follow?.chosen);
  return {
    chosen: record.custom
      ? `Own move: ${record.customText ?? ""}`
      : option(record.chosen) + (where ? ` Chose: ${where.text}.` : ""),
    rationale: [record.rationale, follow?.rationale].filter(Boolean).join(" "),
    plan: record.planNote || undefined,
    options: record.menu.map((m) => option(m.label)),
    fallback: record.fallback ? (record.error ?? "No choice was made.") : undefined,
    forced: record.forced || undefined,
    citations: record.citations.length > 0 ? record.citations : undefined,
  };
}

/**
 * Why a decision had only one option, where that is worth saying: skipping
 * a secondary the player could not, or the planner would not, use.
 */
function forcedReason(state: GameState, seat: PlayerId, menu: Candidate[]) {
  const [prompt] = openPrompts(state);
  const onlySkip =
    menu.length === 1 &&
    menu[0].action.type === "RESOLVE_SECONDARY" &&
    !menu[0].action.payload;
  if (!onlySkip || prompt?.kind !== "secondary" || prompt.player !== seat) return "";
  return secondarySkipReason(state, seat, prompt);
}

/** Player ids in order, so per-player arrays index by id (seating may differ). */
const playerIds = (state: GameState) =>
  Object.keys(state.players).map(Number).sort((a, b) => a - b);

export type ReplayLog = {
  agentVersion: string;
  policy: string;
  botVersion: number;
  seed?: number;
  /** By player id. */
  factions: string[];
  agentSeats: PlayerId[];
  startedAt: string;
  /** The state the actions are played from; missing in older logs. */
  initialState?: GameState;
  actions: { player: PlayerId; action: GameAction }[];
  decisions: DecisionRecord[];
  /** What was said at the table and the deals struck; missing in older logs. */
  talk?: TalkLog;
  result: {
    phase: GameState["phase"];
    round: number;
    winner?: PlayerId;
    /** By player id. */
    vp: number[];
    moves: number;
  };
};

/** A hash of everything that changes how the agent plays. */
export function agentVersion(
  policy: Policy,
  knowledge?: KnowledgeBase,
  briefing = false,
  planning = false,
  review = false,
  /** The pinned lessons' text in the game block, if any. */
  pinned = "",
) {
  const hash = createHash("sha256");
  hash.update(
    JSON.stringify({
      policy: policy.name,
      prompt: SYSTEM_PROMPT,
      tools: [
        ...TOOLS,
        ...(knowledge ? [SEARCH_GUIDES_TOOL] : []),
        ...(knowledge?.activeLessons ? [SEARCH_LESSONS_TOOL] : []),
        ...TALK_TOOLS,
      ],
      knowledge: knowledge?.version ?? null,
      briefing,
      planning,
      ...(pinned ? { pinned } : {}),
      ...(review ? { checks: CHECKS_VERSION } : {}),
      routing: ROUTING_VERSION,
      bot: SCRIPTED_BOT_VERSION,
      menu: [MAX_ACTIVATIONS, MAX_CANDIDATES, MAX_REPOSITIONS, MAX_CUSTOM_FAILURES, MAX_DIRECT_COMPONENTS, MAX_PRIMARY_VARIANTS],
    }),
  );
  return hash.digest("hex").slice(0, 12);
}

export type PlayOptions = {
  state: GameState;
  agentSeats: PlayerId[];
  policy: Policy;
  /** The strategy guides, searchable by the agent; without it, no search tool. */
  knowledge?: KnowledgeBase;
  /**
   * The lessons file's lessons: the active, pinned ones that hold for this
   * game are shown in every game block (see lessons.ts). Without it, none are.
   */
  lessons?: Lesson[];
  /**
   * Search the guides before the agent's strategy pick and its first
   * action-phase decision each round, and put the passages in its prompt,
   * for models that seldom search for themselves.
   */
  briefing?: boolean;
  /**
   * Before each of its own turns (the strategy pick and each action-phase
   * turn), the agent plans in a separate call, then chooses its move with
   * that plan in front of it. Needs a policy that can plan.
   */
  planning?: boolean;
  /**
   * After the agent chooses, run the checks on its choice and, if any
   * fire, ask it once more with the warnings (see review.ts). On unless
   * false.
   */
  review?: boolean;
  /**
   * When several agents have a prompt open at once, ask them all at once
   * rather than one after another. On unless false.
   */
  parallel?: boolean;
  /** Told when a policy call failed for reasons outside the model and is retried. */
  onWait?: (ms: number, why: string) => void;
  /** The first pause before asking again after an outage, doubling after. */
  firstWaitMs?: number;
  seed?: number;
  maxMoves?: number;
  /** Stops the game early, before the first move made once this holds. */
  until?: (state: GameState) => boolean;
  /** Called after each agent decision, e.g. to print progress. */
  onDecision?: (record: DecisionRecord, state: GameState) => void;
  /**
   * Called after every move with the state it produced, and awaited before
   * the next move, e.g. to mirror the game into the web app.
   */
  onMove?: (
    move: { player: PlayerId; action: GameAction; note?: MoveNote },
    state: GameState,
  ) => Promise<void>;
};

/** Plays a game to the end (or the move budget) and returns its replay log. */
export async function playAgentGame(options: PlayOptions): Promise<ReplayLog> {
  const { agentSeats, policy } = options;
  let state = options.state;
  const planNotes = new Map<PlayerId, string>();
  // Messages and deals, kept beside the game; agents talk, bots answer.
  const talk = new TableTalk(agentSeats);
  const games = new Map<PlayerId, string>();
  const pinned = pinnedLessons(options.lessons ?? [], state.options.expansions);
  // Every move the agent makes is its own: it is asked until it answers.
  const persist = { onWait: options.onWait, firstWait: options.firstWaitMs, persist: true };
  const pinnedBlock = formatPinnedLessons(pinned);
  const pinnedLabels = new Map(pinned.map((l) => [l.id, lessonLabel(l)]));
  /**
   * Moves the agent chose with an activation (the Reposition option), by
   * seat, played once that activation reaches its movement step.
   */
  const pending = new Map<PlayerId, { system: SystemKey; move: MoveShips }>();
  const pendingMove = (current: GameState, seat: PlayerId): GameAction | undefined => {
    const planned = pending.get(seat);
    if (!planned) return undefined;
    const tactical = current.tactical;
    // Answers to the activation come first; the move waits for them.
    if (tactical?.player === seat && tactical.system === planned.system && tactical.step === "movement" && openPrompts(current).length > 0) {
      return undefined;
    }
    pending.delete(seat);
    if (tactical?.player !== seat || tactical.system !== planned.system || tactical.step !== "movement") return undefined;
    // Should the board have changed, the agent chooses from the movement menu.
    return keepsEverything(current, seat, planned.move) ? planned.move : undefined;
  };
  // Seat, round and phase of each briefing given, so each is given once.
  const briefed = new Set<string>();
  const log: ReplayLog = {
    agentVersion: agentVersion(
      policy,
      options.knowledge,
      !!options.briefing,
      !!options.planning && !!policy.plan,
      options.review !== false,
      pinnedBlock,
    ),
    policy: policy.name,
    botVersion: SCRIPTED_BOT_VERSION,
    seed: options.seed,
    factions: playerIds(state).map((id) => state.players[id].faction),
    agentSeats,
    startedAt: new Date().toISOString(),
    initialState: state,
    actions: [],
    decisions: [],
    result: { phase: state.phase, round: state.round, vp: [], moves: 0 },
  };

  /**
   * Counts turns: a new one starts whenever the phase, the round or the
   * active player changes. A seat plans once a turn, not again after each
   * trade it offers or card it plays before its action.
   */
  let turn = 0;
  let turnOf = "";
  const plannedTurn = new Map<PlayerId, number>();

  /**
   * The request for one decision of `seat` on `view`, and what its answer
   * must be to count. Marks the seat briefed when it brings a briefing.
   */
  const prepare = (view: GameState, seat: PlayerId, menu: Candidate[], guides: ReturnType<typeof guideSearch> | undefined) => {
    if (!games.has(seat)) {
      games.set(seat, [describeGame(view, seat, agentSeats), pinnedBlock].filter(Boolean).join("\n\n"));
    }
    const step = view.phase === "strategy" || view.phase === "action" ? view.phase : undefined;
    const key = `${seat}:${view.round}:${step}`;
    const briefing = options.briefing && guides && step && !briefed.has(key) ? guides.briefing(seat, step) : undefined;
    if (briefing) briefed.add(key);
    const position = [describeTurn(view, seat), describeMoment(view, seat), describeStep(view, seat)]
      .filter(Boolean)
      .join("\n\n");
    const trades = ownTrades(view, seat, talk);
    const trading = trades ? tradeSection(view, seat, trades.partners) : "";
    // Free-form actions are checked on the real position; after a few
    // that fail, only the menu is accepted, and the agent is asked again.
    let customFailures = 0;
    const custom = (raw: unknown): CustomCheck => {
      if (customFailures >= MAX_CUSTOM_FAILURES) {
        return {
          ok: false,
          error: "Free-form actions are no longer accepted for this decision: choose a menu candidate.",
        };
      }
      const checked = checkCustomAction(view, seat, raw);
      if (!checked.ok) customFailures++;
      return checked;
    };
    const usable = (answer: Decision) =>
      !!answer.trade ||
      menu.some((c) => c.label === answer.label) ||
      (answer.custom !== undefined &&
        customFailures < MAX_CUSTOM_FAILURES &&
        checkCustomAction(view, seat, answer.custom).ok);
    const request: DecisionRequest = {
      game: games.get(seat)!,
      turn: position + talk.describeFor(view, seat) + trading,
      ...(trades ? { trade: trades.check } : {}),
      planNote: planNotes.get(seat) ?? "",
      menu: menu.map(({ label, text }) => ({ label, text })),
      lookup: (args: Parameters<typeof lookup>[1]) => lookup(view, args),
      searchGuides: guides?.search,
      searchLessons: guides?.searchLessons,
      briefing,
      pinnedLessons: pinned.map((l) => l.id),
      talk: talk.toolsFor(view, seat),
      custom,
    };
    return { request, usable, position, trading };
  };

  /**
   * Answers asked ahead, by prompt id. When several agents have a prompt
   * open at once (strategy card secondaries, say), the others are asked
   * while the first is, on the position with their own prompt first. Each
   * answer is used when its prompt comes up if the menu then reads the
   * same, and asked again otherwise.
   */
  const ahead = new Map<number, { menu: string; answer: Promise<{ answer?: Decision; error?: string }> }>();
  const menuKey = (menu: Candidate[]) => menu.map((c) => `${c.label}. ${c.text}`).join("\n");
  const askAhead = (current: GameState, seat: PlayerId) => {
    const group = openPrompts(current);
    if (options.parallel === false || group[0]?.player !== seat) return;
    const asked = new Set<PlayerId>([seat]);
    for (const prompt of group.slice(1)) {
      if (asked.has(prompt.player) || !agentSeats.includes(prompt.player) || ahead.has(prompt.id)) continue;
      asked.add(prompt.player);
      const view: GameState = { ...current, prompts: [prompt, ...current.prompts.filter((p) => p.id !== prompt.id)] };
      // A seat with a move waiting for its ships (the Reposition option) is not asked ahead.
      if (agentToMove(view, agentSeats) !== prompt.player || pending.has(prompt.player)) continue;
      const menu = buildMenu(view, prompt.player, talk);
      if (menu.length < 2) continue;
      const guides = options.knowledge && guideSearch(options.knowledge, view);
      const { request, usable } = prepare(view, prompt.player, menu, guides);
      const answer = untilAnswered(() => policy.decide(request), usable, persist);
      // Never an unhandled rejection, should the answer go unused.
      answer.catch(() => undefined);
      ahead.set(prompt.id, { menu: menuKey(menu), answer });
    }
  };

  const maxMoves = options.maxMoves ?? 20000;
  for (let move = 0; move < maxMoves; move++) {
    if (options.until?.(state)) break;
    const turnNow = `${state.round}:${state.phase}:${state.activePlayer}`;
    if (turnNow !== turnOf) {
      turn++;
      turnOf = turnNow;
    }
    talk.move = move;
    for (const id of ahead.keys()) if (!state.prompts.some((p) => p.id === id)) ahead.delete(id);
    let player: PlayerId;
    let action: GameAction;
    let note: MoveNote | undefined;

    // In the agenda phase the table asks for the debts that are due (see talk.ts).
    const collect = talk.agendaCollection(state);
    const seat = collect ? undefined : agentToMove(state, agentSeats);
    // A move chosen with its activation is played when the ships move.
    const repositioned = seat !== undefined ? pendingMove(state, seat) : undefined;
    const menu: Candidate[] = repositioned
      ? [{ label: "A", text: describeAction(state, seat!, repositioned), action: repositioned }]
      : seat !== undefined
        ? buildMenu(state, seat, talk)
        : [];
    if (seat !== undefined && menu.length > 0) {
      player = seat;
      const started = Date.now();
      let decision: Decision | undefined;
      let planning: Plan | undefined;
      let error: string | undefined;
      let review: ReviewRecord | undefined;
      let askedAhead = false;
      const guides = options.knowledge && guideSearch(options.knowledge, state);
      if (menu.length > 1) {
        const { request, usable, position, trading } = prepare(state, seat, menu, guides);
        // The agent plans once at the start of each of its own turns, then moves.
        // Not when answering a trade offered to it: that is not a turn of its own.
        const ownTurn =
          openPrompts(state).length === 0 &&
          state.transactions.length === 0 &&
          (state.phase === "strategy" || (state.phase === "action" && !state.tactical));
        if (options.planning && policy.plan && ownTurn && plannedTurn.get(seat) !== turn) {
          plannedTurn.set(seat, turn);
          const planned = await untilAnswered(
            () => policy.plan!(request),
            (plan) => plan.text.length >= MIN_PLAN_LENGTH,
            { onWait: options.onWait, firstWait: options.firstWaitMs },
          );
          planning = planned.answer;
          // Planning is not a move: only choose takes a free-form action.
          if (planned.error) error = `Planning failed: ${planned.error}`;
          // A reply too short to be a plan ("see above") keeps the last one.
          if (planning?.text && planning.text.length < MIN_PLAN_LENGTH) {
            planning = { ...planning, text: "", error: `Plan too short to use: "${planning.text}"` };
          }
          if (planning?.text) {
            planNotes.set(seat, planning.text);
            request.planNote = planning.text;
            request.planSession = planning.session;
            // The planner had the briefing; the plan carries what mattered.
            request.briefing = undefined;
          }
          // Whatever was said or agreed while planning shows when deciding.
          request.turn = position + talk.describeFor(state, seat) + trading;
        }
        // A prompt asked ahead keeps its answer if the menu still reads the same.
        const [mine] = openPrompts(state);
        const early = mine?.player === seat ? ahead.get(mine.id) : undefined;
        if (mine) ahead.delete(mine.id);
        askAhead(state, seat);
        let decided = early && early.menu === menuKey(menu) ? await early.answer : undefined;
        if (decided?.answer && usable(decided.answer)) {
          askedAhead = true;
        } else {
          decided = await untilAnswered(() => policy.decide(request), usable, persist);
        }
        decision = decided.answer;
        error = decided.error ?? decision?.error ?? error;
        // A free-form action that is a menu move is that menu move.
        if (decision?.custom) {
          const key = actionKey(decision.custom);
          const same = menu.find((c) => !c.stalls && !c.repositions && actionKey(c.action) === key);
          if (same) decision = { ...decision, label: same.label, custom: undefined };
        }
        // The checks look at the choice; a warned agent may keep it or change it.
        if (decision && !decision.custom && options.review !== false) {
          const reviewed = await reviewChoice(state, seat, menu, request, decision, async (again) =>
            (
              await untilAnswered(
                () => policy.decide({ ...again, custom: undefined, planSession: undefined }),
                (answer) => !!answer.trade || menu.some((c) => c.label === answer.label),
                persist,
              )
            ).answer,
            talk,
          );
          decision = reviewed.decision;
          review = reviewed.review;
        }
      }
      // A trade the agent wrote itself joins the logged menu as the option it chose.
      const traded: Candidate | undefined = decision?.trade && {
        label: OWN_TRADE,
        text: decision.trade.text,
        action: decision.trade.action,
      };
      const custom = decision?.custom;
      const picked = custom ? undefined : (traded ?? menu.find((c) => c.label === decision?.label));
      const chosen = picked ?? menu[0];
      action = custom ?? chosen.action;
      /**
       * Asks where, after a choice that stands for several moves; the
       * first spot (the planner's) is played if the agent cannot answer.
       */
      const askWhere = async <C extends Candidate>(spots: C[], why: string, then = "Now choose where.") => {
        const where = (
          await untilAnswered(
            () =>
              policy.decide({
                game: games.get(seat)!,
                turn: `${describeTurn(state, seat)}\n\n${why}: ${decision!.rationale}\n${then}`,
                planNote: decision!.planNote || (planNotes.get(seat) ?? ""),
                menu: spots.map(({ label, text }) => ({ label, text })),
                lookup: (args) => lookup(state, args),
              }),
            (answer) => spots.some((o) => o.label === answer.label),
            persist,
          )
        ).answer;
        const spot = spots.find((o) => o.label === where?.label) ?? spots[0];
        if (where) {
          decision!.steps.push(...where.steps);
          for (const k of ["inputTokens", "cachedInputTokens", "outputTokens", "requests", "retries"] as const) {
            decision!.usage[k] += where.usage[k];
          }
          if (where.usage.costUsd) decision!.usage.costUsd = (decision!.usage.costUsd ?? 0) + where.usage.costUsd;
        }
        const record = {
          menu: spots.map(({ label, text }) => ({ label, text })),
          chosen: spot.label,
          rationale: where?.rationale ?? "",
        };
        return { spot, record };
      };
      // Choosing to stall leads to choosing where.
      let stall: DecisionRecord["stall"];
      if (decision && picked?.stalls && picked.stalls.length > 1) {
        const { spot, record } = await askWhere(stallMenu(state, seat, picked.stalls), "You chose to stall");
        action = spot.action;
        stall = record;
      }
      // Choosing to use a card or ability leads to choosing which.
      let component: DecisionRecord["component"];
      if (decision && picked?.components && picked.components.length > 1) {
        const { spot, record } = await askWhere(
          componentMenu(state, seat, picked.components),
          "You chose to use a card or ability as your action",
          "Now choose which.",
        );
        action = spot.action;
        component = record;
      }
      // Choosing to reposition leads to choosing the move, played when the ships move.
      let reposition: DecisionRecord["reposition"];
      if (picked?.repositions) {
        const moves = picked.repositions;
        const { spot, record } =
          decision && moves.length > 1
            ? await askWhere(moves, "You chose to reposition")
            : { spot: moves[0], record: undefined };
        action = spot.action;
        reposition = record ?? { menu: [{ label: spot.label, text: spot.text }], chosen: spot.label, rationale: "" };
        if (spot.action.type === "ACTIVATE_SYSTEM") pending.set(seat, { system: spot.action.system, move: spot.move });
      }
      // A plan written this turn stands; otherwise the move's note updates it.
      if (decision?.planNote && !planning?.text) planNotes.set(seat, decision.planNote);
      const steps = [
        ...(planning?.steps ?? []),
        ...(planning?.text ? [{ tool: "plan", arguments: "", result: planning.text }] : []),
        ...(decision?.steps ?? []),
      ];
      const usage = decision?.usage ?? noUsage();
      if (planning) {
        for (const k of ["inputTokens", "cachedInputTokens", "outputTokens", "requests", "retries"] as const) {
          usage[k] += planning.usage[k];
        }
        if (planning.usage.costUsd) usage.costUsd = (usage.costUsd ?? 0) + planning.usage.costUsd;
      }
      const cited = [...new Set([...(planning?.citations ?? []), ...(decision?.citations ?? [])])];
      const record: DecisionRecord = {
        move,
        round: state.round,
        phase: state.phase,
        player: seat,
        menu: [...menu, ...(traded ? [traded] : [])].map(({ label, text }) => ({ label, text })),
        chosen: custom ? "custom" : chosen.label,
        fallback: menu.length > 1 && !picked && !custom,
        forced: menu.length === 1,
        rationale:
          decision?.rationale ??
          (repositioned ? "Carries out the reposition chosen with the activation." : forcedReason(state, seat, menu)),
        planNote: planNotes.get(seat) ?? "",
        citations: cited.map((id) => pinnedLabels.get(id) ?? guides?.label(id) ?? id),
        stall,
        reposition,
        ...(custom ? { custom: true as const, customText: describeAction(state, seat, custom) } : {}),
        component,
        review,
        ...(askedAhead ? { askedAhead } : {}),
        steps,
        usage,
        error,
        ms: Date.now() - started,
      };
      log.decisions.push(record);
      note = moveNote(record);
      options.onDecision?.(record, state);
    } else {
      const scripted = collect ?? scriptedMove(state, talk);
      if (!scripted) break;
      player = scripted.player;
      action = scripted.action;
    }

    talk.observe(state, player, action);
    const result = applyAction(state, player, action);
    if (!result.ok) {
      throw new Error(`${action.type} by P${player} was rejected: ${result.error}`);
    }
    state = result.state;
    talk.settle(state);
    // What was said and agreed goes with the move, for spectators.
    const said = talk.drain();
    if (said.length > 0) note = { ...(note ?? { chosen: "", rationale: "", options: [] }), talk: said };
    log.actions.push({ player, action });
    await options.onMove?.({ player, action, note }, state);
  }

  log.talk = talk.log();
  log.result = {
    phase: state.phase,
    round: state.round,
    winner: state.winner,
    vp: playerIds(state).map((id) => victoryPoints(state, id)),
    moves: log.actions.length,
  };
  return log;
}
