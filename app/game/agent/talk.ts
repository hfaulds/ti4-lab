/**
 * Table talk: messages between players and the deals they strike. None of
 * it is a rule of the game, so it lives beside the game rather than in the
 * engine: a deal is a promise, and the binding part of any trade is still
 * the engine's transaction. The table watches the moves to see promises
 * kept or broken, and everyone remembers who broke one.
 *
 * Deals have plain-text terms, for the players, and structured parts the
 * table can check: a free commodity refresh through Trade's secondary, a
 * payment of trade goods in a later transaction, and a truce (staying out of
 * each other's slice).
 *
 * "X-1" is the current competitive meta, not a rule: the Trade holder lets
 * a neighbour replenish commodities for free, and the neighbour later trades
 * X commodities for X-1 back, a trade good for the favour. The scripted bots
 * follow the meta and offer it with every free refresh they give; an agent
 * offers it, or other terms, or nothing, as it chooses.
 */
import { PlayerId } from "~/types";
import { factions } from "~/data/factionData";
import { GameAction } from "../actions";
import { GameState, Transaction, TransactionSide } from "../types";
import { noteNamed, noteText, noteWorth } from "./trades";
import { strategyKind } from "../engine/strategic";
import { totalUnits } from "../engine/helpers";
import { victoryPoints } from "../engine/control";
import { applyAction } from "../engine/index";
import { neighborsOf } from "../engine/board";
import { sliceOf } from "./reach";
import type { ProposeDealArgs } from "./tools";

export type Message = {
  round: number;
  move: number;
  from: PlayerId;
  /** One player, for a private message; otherwise the whole table. */
  to?: PlayerId;
  text: string;
};

export type DealTerms = {
  /** This player replenishes commodities for free when the other side plays Trade. */
  refresh?: PlayerId;
  /**
   * Trade goods one side pays the other, as the surplus of a later
   * transaction, from `dueRound` on (by default, at once).
   */
  payment?: { from: PlayerId; to: PlayerId; amount: number; dueRound?: number };
  /** Neither side activates a system in the other's slice or holding their units or planets. */
  truce?: boolean;
  /**
   * One side hands the other a promissory note in a transaction (with any
   * payment for it made in the same or a later one).
   */
  note?: { id: string; owner: PlayerId; from: PlayerId; to: PlayerId };
  /**
   * `by` names `to` speaker when it plays Politics' primary: the speaker
   * token sold, with any payment due once it is done.
   */
  speaker?: { by: PlayerId; to: PlayerId };
};

export type DealStatus = "proposed" | "accepted" | "kept" | "broken" | "dropped";

export type Deal = {
  id: number;
  round: number;
  move: number;
  from: PlayerId;
  to: PlayerId;
  text: string;
  terms: DealTerms;
  /** The last round in which the deal can be kept. */
  until: number;
  status: DealStatus;
  /** The refresh was given. */
  refreshed?: boolean;
  /** Commodities the free refresh replenished, when it was given. */
  refreshValue?: number;
  /** The note named in the terms changed hands. */
  noteGiven?: boolean;
  /** The speaker named in the terms was made speaker. */
  speakerGiven?: boolean;
  /** Trade goods paid so far. */
  paid: number;
  /** The payer had a turn, or the payee did, as neighbours with something to pay. */
  couldPay?: boolean;
  /** Who broke or dropped the deal, and why. */
  by?: PlayerId;
  reason?: string;
};

export type TalkEvent = {
  round: number;
  move: number;
  text: string;
  /** Only these players may read it (a private message). */
  visibleTo?: PlayerId[];
};

/** What the replay log keeps of the table talk. */
export type TalkLog = { messages: Message[]; deals: Deal[]; events: TalkEvent[] };

/** A side's worth in trade goods: commodities become trade goods on arrival. */
export const worth = (side: TransactionSide) =>
  (side.tradeGoods ?? 0) + (side.commodities ?? 0);

/** The first round a bot will swap Support for the Throne (see acceptsSwap). */
const FIRST_SWAP_ROUND = 3;
/** Victory points that win the game. */
const GOAL = 10;
/** The round by which the public objectives usually run out. */
const LAST_ROUND = 9;
/** Victory points a leader usually gains in a round. */
const VP_PER_ROUND = 1.5;
/** What a clean record is worth a round, in trade goods, before any deal has paid. */
const BASE_DEAL_VALUE = 1;

// --- Points swaps -----------------------------------------------------------------

/**
 * A points swap: each side gives the other its own Support for the Throne,
 * worth a victory point to whoever holds another player's. The engine takes
 * the point back when the holder activates a system holding the owner's
 * units, so the swap carries its own non-aggression.
 */
const SUPPORT = "sftt";
const holdsOwnSupport = (state: GameState, id: PlayerId) =>
  state.players[id].promissoryNotes.some((n) => n.id === SUPPORT && n.owner === id);

/** Whether an offer is exactly one Support for the Throne for the other's. */
export function isSupportSwap(offer: { from: PlayerId; to: PlayerId; give: TransactionSide; receive: TransactionSide }) {
  const only = (side: TransactionSide, owner: PlayerId) =>
    side.promissoryNotes?.length === 1 &&
    side.promissoryNotes[0].id === SUPPORT &&
    side.promissoryNotes[0].owner === owner &&
    !side.tradeGoods &&
    !side.commodities &&
    !side.actionCards?.length &&
    !side.relicFragments?.length;
  return only(offer.give, offer.from) && only(offer.receive, offer.to);
}

/** Points swaps `id` could offer its neighbours now. */
export function supportSwaps(state: GameState, id: PlayerId): GameAction[] {
  if (!holdsOwnSupport(state, id)) return [];
  return neighborsOf(state, id)
    .filter((other) => !state.tradedWith.includes(other) && holdsOwnSupport(state, other))
    .map((other) => ({
      type: "PROPOSE_TRANSACTION" as const,
      to: other,
      give: { promissoryNotes: [{ id: SUPPORT, owner: id }] },
      receive: { promissoryNotes: [{ id: SUPPORT, owner: other }] },
    }));
}

/**
 * Rounds the game will likely last, this one included: until the leader
 * reaches 10 victory points at their usual pace, or the objectives run out.
 */
export function roundsLeft(state: GameState) {
  const leader = Math.max(...state.seating.map((id) => victoryPoints(state, id)));
  const byPoints = Math.ceil(Math.max(0, GOAL - leader) / VP_PER_ROUND);
  return Math.max(1, Math.min(LAST_ROUND - state.round + 1, byPoints));
}
/** Declined trade offers from one player to another in a round before it may offer no more. */
const MAX_DECLINED_OFFERS = 2;
/** Talk tool calls allowed per decision. */
const MAX_TALK = 6;
/** Messages shown in a turn block. */
const RECENT_MESSAGES = 8;

const label = (state: GameState, id: PlayerId) =>
  `P${id} (${factions[state.players[id]?.faction]?.name ?? state.players[id]?.faction})`;
const goods = (n: number) => `${n} trade good${n === 1 ? "" : "s"}`;
const open = (deal: Deal) => deal.status === "proposed" || deal.status === "accepted";
const partner = (deal: Deal, id: PlayerId) => (deal.from === id ? deal.to : deal.from);
const holdsUnplayed = (state: GameState, id: PlayerId, kind: string) =>
  state.players[id].strategyCards.some((c) => !c.exhausted && strategyKind(c.id) === kind);
const holdsTrade = (state: GameState, id: PlayerId) =>
  state.players[id].strategyCards.some((c) => !c.exhausted && strategyKind(c.id) === "trade");

export class TableTalk {
  readonly messages: Message[] = [];
  readonly deals: Deal[] = [];
  readonly events: TalkEvent[] = [];
  /** The move the game is on, for stamping what is said. */
  move = 0;
  /** Debts the table has asked for in an agenda phase, as "round:deal id". */
  private readonly asked = new Set<string>();
  /** Points swaps declined, as "round:from:to", so they are not offered again that round. */
  private readonly declinedSwaps = new Set<string>();
  /** Trade offers of any kind declined, by "round:from:to", to stop an agent asking forever. */
  private readonly declinedOffers = new Map<string, number>();
  private drained = 0;
  private round?: number;

  /** Agent seats decide for themselves; the rest answer by the bots' rules. */
  constructor(readonly agentSeats: PlayerId[] = []) {}

  private bot = (id: PlayerId) => !this.agentSeats.includes(id);

  private say(state: GameState, text: string, visibleTo?: PlayerId[]) {
    this.events.push({ round: state.round, move: this.move, text, ...(visibleTo ? { visibleTo } : {}) });
  }

  /** What was said since the last call, as lines for the move's note. */
  drain(): string[] {
    const fresh = this.events.slice(this.drained).map((e) => e.text);
    this.drained = this.events.length;
    return fresh;
  }

  log(): TalkLog {
    return { messages: this.messages, deals: this.deals, events: this.events };
  }

  /**
   * The table as it stood before `move` in a logged game: the messages, and
   * each deal proposed before then with the status, payments, refresh and
   * note it had then, read from the logged events. A replay of the moves
   * alone cannot know this: it misses deals struck with the talk tools.
   */
  restoreFrom(logged: TalkLog, move: number) {
    const before = logged.events.filter((e) => e.move < move).map((e) => e.text);
    const last = (pattern: RegExp) => before.filter((t) => pattern.test(t)).at(-1);
    const deals = logged.deals
      .filter((d) => d.move < move)
      .map((d): Deal => {
        const status = (last(new RegExp(`^Deal #${d.id} (accepted|kept|broken|dropped)\\b`))?.match(
          new RegExp(`^Deal #${d.id} (\\w+)`),
        )?.[1] ?? "proposed") as DealStatus;
        const paid = Number(last(new RegExp(`towards deal #${d.id} \\(`))?.match(/\((\d+) of/)?.[1] ?? 0);
        const refreshed = before.some((t) => t.endsWith(`under deal #${d.id}.`));
        const noteGiven = before.some((t) => t.endsWith(`named in deal #${d.id}.`));
        const speakerGiven = before.some((t) => t.endsWith(`speaker under deal #${d.id}.`));
        const closed = status === "kept" || status === "broken" || status === "dropped";
        return {
          ...d,
          status,
          paid,
          refreshed: refreshed || undefined,
          refreshValue: refreshed ? d.refreshValue : undefined,
          noteGiven: noteGiven || undefined,
          speakerGiven: speakerGiven || undefined,
          by: closed && status === d.status ? d.by : undefined,
          reason: closed && status === d.status ? d.reason : undefined,
        };
      });
    this.deals.splice(0, this.deals.length, ...deals);
    this.messages.splice(0, this.messages.length, ...logged.messages.filter((m) => m.move < move));
  }

  // --- Messages and deals -------------------------------------------------------

  post(state: GameState, from: PlayerId, text: string, to?: PlayerId) {
    this.messages.push({ round: state.round, move: this.move, from, ...(to !== undefined ? { to } : {}), text });
    this.say(
      state,
      to === undefined
        ? `${label(state, from)} to everyone: "${text}"`
        : `${label(state, from)} to ${label(state, to)}, privately: "${text}"`,
      to === undefined ? undefined : [from, to],
    );
  }

  /** Proposes a deal; a bot on the other side answers at once. */
  propose(
    state: GameState,
    from: PlayerId,
    to: PlayerId,
    text: string,
    terms: DealTerms,
    until = Math.max(state.round + 1, terms.payment?.dueRound ?? 0),
  ) {
    const deal: Deal = {
      id: this.deals.length + 1,
      round: state.round,
      move: this.move,
      from,
      to,
      text,
      terms,
      until,
      status: "proposed",
      paid: 0,
    };
    this.deals.push(deal);
    this.say(state, `Deal #${deal.id} proposed by ${label(state, from)} to ${label(state, to)}: ${text} (until the end of round ${until}).`);
    return deal;
  }

  accept(state: GameState, id: number, player: PlayerId): string | undefined {
    const deal = this.deals.find((d) => d.id === id);
    if (!deal) return `There is no deal #${id}.`;
    if (deal.to !== player) return `Deal #${id} was not proposed to you.`;
    if (deal.status !== "proposed") return `Deal #${id} is already ${deal.status}.`;
    deal.status = "accepted";
    this.say(state, `Deal #${id} accepted by ${label(state, player)}.`);
    this.checkDone(state, deal);
    return undefined;
  }

  /**
   * Declines or withdraws a proposal; backing out of an accepted deal
   * breaks it.
   */
  drop(state: GameState, id: number, player: PlayerId, reason?: string): string | undefined {
    const deal = this.deals.find((d) => d.id === id);
    if (!deal) return `There is no deal #${id}.`;
    if (deal.from !== player && deal.to !== player) return `Deal #${id} is not yours.`;
    if (!open(deal)) return `Deal #${id} is already ${deal.status}.`;
    if (deal.status === "accepted") {
      this.close(state, deal, "broken", player, reason ?? "backed out");
    } else {
      this.close(state, deal, "dropped", player, reason);
    }
    return undefined;
  }

  private close(state: GameState, deal: Deal, status: "kept" | "broken" | "dropped", by?: PlayerId, reason?: string) {
    deal.status = status;
    if (by !== undefined) deal.by = by;
    if (reason) deal.reason = reason;
    const who = by !== undefined ? ` by ${label(state, by)}` : "";
    this.say(state, `Deal #${deal.id} ${status}${who}${reason ? `: ${reason}` : ""}.`);
  }

  /** An accepted deal with nothing left to do and no truce to hold is kept. */
  private checkDone(state: GameState, deal: Deal) {
    const { refresh, payment, truce, note, speaker } = deal.terms;
    if (deal.status !== "accepted" || truce) return;
    if (speaker && !deal.speakerGiven) return;
    if (refresh !== undefined && !deal.refreshed) return;
    if (note && !deal.noteGiven) return;
    if (payment && deal.paid < payment.amount) return;
    if (refresh === undefined && !payment && !note && !speaker) return;
    this.close(state, deal, "kept");
  }

  // --- Watching the moves ---------------------------------------------------------

  /** Notes what a move means for the deals. Call it before applying the move. */
  observe(state: GameState, player: PlayerId, action: GameAction) {
    if (action.type === "STRATEGIC_ACTION" && action.payload.card === "trade") {
      const allowed = action.payload.allow ?? [];
      for (const deal of this.deals) {
        const { refresh } = deal.terms;
        if (deal.status !== "accepted" || refresh === undefined || deal.refreshed) continue;
        if (partner(deal, refresh) !== player || allowed.includes(refresh)) continue;
        this.close(state, deal, "broken", player, `played Trade without letting P${refresh} replenish for free`);
      }
      // Bots follow the X-1 meta: a free refresh for a trade good, unless
      // another deal was struck. An agent proposes its own terms, or none.
      for (const other of this.bot(player) ? allowed : []) {
        const covered = this.deals.some(
          (d) => open(d) && d.terms.refresh === other && partner(d, other) === player && !d.refreshed,
        );
        if (covered) continue;
        this.propose(
          state,
          player,
          other,
          `${label(state, player)} lets ${label(state, other)} replenish commodities without spending a strategy token, ` +
            "for 1 trade good later (the X-1 deal of the current meta: X commodities traded for X-1)",
          { refresh: other, payment: { from: other, to: player, amount: 1 } },
        );
      }
    }

    if (action.type === "STRATEGIC_ACTION" && action.payload.card === "politics") {
      const named = action.payload.speaker;
      for (const deal of this.deals) {
        const speaker = deal.terms.speaker;
        if (deal.status !== "accepted" || !speaker || speaker.by !== player || deal.speakerGiven) continue;
        if (named === speaker.to) {
          deal.speakerGiven = true;
          this.say(state, `${label(state, player)} made ${label(state, speaker.to)} speaker under deal #${deal.id}.`);
          this.checkDone(state, deal);
        } else {
          this.close(state, deal, "broken", player, `played Politics without making P${speaker.to} speaker`);
        }
      }
    }

    if (action.type === "RESOLVE_SECONDARY") {
      const prompt = state.prompts.find((p) => p.id === action.promptId);
      if (prompt?.kind === "secondary" && prompt.free && strategyKind(prompt.card) === "trade") {
        const deal = this.deals.find(
          (d) => open(d) && d.terms.refresh === player && partner(d, player) === prompt.from && !d.refreshed,
        );
        const { commodities, commodityLimit } = state.players[player];
        if (deal && action.payload && commodities >= commodityLimit) {
          // A refresh that replenishes nothing is not worth paying for.
          this.close(state, deal, "dropped", undefined, `P${player} had nothing to replenish`);
        } else if (deal && action.payload) {
          // Taking the free refresh accepts the deal that came with it.
          if (deal.status === "proposed" && deal.to === player) this.accept(state, deal.id, player);
          if (deal.status === "proposed") deal.status = "accepted";
          deal.refreshed = true;
          deal.refreshValue = commodityLimit - commodities;
          this.say(state, `${label(state, player)} replenished commodities for free under deal #${deal.id}.`);
          this.checkDone(state, deal);
        } else if (deal) {
          this.close(state, deal, "dropped", player, "turned down the free refresh");
        }
      }
    }

    if (action.type === "ANSWER_TRANSACTION" && !action.accept) {
      const offer = state.transactions.find((t) => t.id === action.transaction);
      if (offer) {
        const key = `${state.round}:${offer.from}:${offer.to}`;
        this.declinedOffers.set(key, (this.declinedOffers.get(key) ?? 0) + 1);
      }
      if (offer && isSupportSwap(offer)) {
        this.declinedSwaps.add(`${state.round}:${offer.from}:${offer.to}`);
        this.say(state, `${label(state, offer.to)} declined ${label(state, offer.from)}'s points swap.`);
      }
    }

    if (action.type === "ANSWER_TRANSACTION" && action.accept) {
      const offer = state.transactions.find((t) => t.id === action.transaction);
      if (!offer) return;
      this.notesGiven(state, offer);
      if (isSupportSwap(offer)) {
        this.say(
          state,
          `${label(state, offer.from)} and ${label(state, offer.to)} swapped Support for the Throne: a point each, ` +
            "lost by whichever activates a system holding the other's units.",
        );
        return;
      }
      const surplus = worth(offer.give) - worth(offer.receive);
      if (surplus === 0) return;
      // Whoever gives more than they get pays towards what they owe the other.
      const [payer, payee] = surplus > 0 ? [offer.from, offer.to] : [offer.to, offer.from];
      let left = Math.abs(surplus);
      for (const deal of this.deals) {
        const payment = deal.terms.payment;
        if (left === 0) break;
        if (!payment || payment.from !== payer || payment.to !== payee || !this.due(state, deal)) continue;
        const part = Math.min(left, payment.amount - deal.paid);
        if (part <= 0) continue;
        deal.paid += part;
        left -= part;
        this.say(
          state,
          `${label(state, payer)} paid ${goods(part)} towards deal #${deal.id} (${deal.paid} of ${payment.amount}).`,
        );
        this.checkDone(state, deal);
      }
    }

    if (action.type === "ACTIVATE_SYSTEM") {
      const deal = this.truceAt(state, player, action.system);
      if (deal) this.close(state, deal, "broken", player, `activated ${action.system}, which the truce kept them out of`);
    }
  }

  /** Marks the note terms an accepted transaction meets: the note went from the one side to the other. */
  private notesGiven(state: GameState, offer: Transaction) {
    const moved = [
      ...(offer.give.promissoryNotes ?? []).map((n) => ({ ...n, from: offer.from, to: offer.to })),
      ...(offer.receive.promissoryNotes ?? []).map((n) => ({ ...n, from: offer.to, to: offer.from })),
    ];
    for (const deal of this.deals) {
      const note = deal.terms.note;
      if (deal.status !== "accepted" || !note || deal.noteGiven) continue;
      const met = moved.some((m) => m.id === note.id && m.owner === note.owner && m.from === note.from && m.to === note.to);
      if (!met) continue;
      deal.noteGiven = true;
      this.say(state, `${label(state, note.from)} gave ${label(state, note.to)} the note named in deal #${deal.id}.`);
      this.checkDone(state, deal);
    }
  }

  /**
   * Closes deals whose time is up. Call it after applying each move. A
   * payer who never had the chance to pay (they were never neighbours on
   * either one's turn) has not broken the deal; it lapses.
   */
  settle(state: GameState) {
    const active = state.activePlayer;
    if (state.phase === "action" && active !== undefined) {
      for (const deal of this.deals) {
        const payment = deal.terms.payment;
        if (!payment || deal.couldPay || !this.due(state, deal) || deal.paid >= payment.amount) continue;
        if (active !== payment.from && active !== payment.to) continue;
        const payer = state.players[payment.from];
        if (payer.commodities + payer.tradeGoods === 0) continue;
        if (neighborsOf(state, payment.from).includes(payment.to)) deal.couldPay = true;
      }
    }
    if (this.round === undefined) this.round = state.round;
    if (state.round === this.round) return;
    this.round = state.round;
    for (const deal of this.deals) {
      if (!open(deal) || deal.until >= state.round) continue;
      if (deal.status === "proposed") {
        this.close(state, deal, "dropped", undefined, "never answered");
        continue;
      }
      const { refresh, payment, note } = deal.terms;
      if (refresh !== undefined && !deal.refreshed) {
        this.close(state, deal, "broken", partner(deal, refresh), `P${refresh} was never let replenish for free`);
      } else if (deal.terms.speaker && !deal.speakerGiven) {
        this.close(state, deal, "broken", deal.terms.speaker.by, `P${deal.terms.speaker.to} was never made speaker`);
      } else if (note && !deal.noteGiven) {
        // Only a giver who still holds the note could have handed it over.
        const held = state.players[note.from]?.promissoryNotes.some((n) => n.id === note.id && n.owner === note.owner);
        if (held) this.close(state, deal, "broken", note.from, "the note was never handed over");
        else this.close(state, deal, "dropped", undefined, "the note was no longer theirs to give");
      } else if (payment && deal.paid < payment.amount && !deal.couldPay) {
        this.close(state, deal, "dropped", undefined, "the two were never neighbours with something to pay");
      } else if (payment && deal.paid < payment.amount) {
        this.close(state, deal, "broken", payment.from, `${goods(payment.amount - deal.paid)} never paid`);
      } else {
        this.close(state, deal, "kept");
      }
    }
  }

  // --- What players know ------------------------------------------------------------

  /** Deals kept and broken by a player (a kept deal counts for both sides). */
  record(player: PlayerId) {
    const mine = this.deals.filter((d) => d.from === player || d.to === player);
    return {
      kept: mine.filter((d) => d.status === "kept").length,
      broken: mine.filter((d) => d.status === "broken" && d.by === player).length,
    };
  }

  /** A player who has broken no deal. */
  trusted(player: PlayerId) {
    return this.record(player).broken === 0;
  }

  /**
   * What deals have brought `player` so far, in trade goods: commodities
   * its free refreshes replenished and trade goods paid to it.
   */
  dealIncome(player: PlayerId) {
    return this.deals.reduce((sum, d) => {
      const refresh = d.terms.refresh === player ? (d.refreshValue ?? 0) : 0;
      const paid = d.terms.payment?.to === player ? d.paid : 0;
      return sum + refresh + paid;
    }, 0);
  }

  /**
   * What `player`'s clean record is worth, in trade goods: what deals have
   * brought it a round (or a little, before any has paid), over the rounds
   * after this one, since a broken deal ends the bots' deals with it for
   * good. Nothing once it is a point from winning, and nothing once broken.
   */
  reputationWorth(state: GameState, player: PlayerId) {
    if (!this.trusted(player)) return 0;
    if (victoryPoints(state, player) >= GOAL - 1) return 0;
    const perRound = Math.max(BASE_DEAL_VALUE, this.dealIncome(player) / Math.max(1, state.round - 1));
    return Math.round(perRound * (roundsLeft(state) - 1));
  }

  /** A payment that can be collected now: agreed, any refresh given, and its round come. */
  private due(state: GameState, deal: Deal) {
    return (
      deal.status === "accepted" &&
      (deal.terms.refresh === undefined || !!deal.refreshed) &&
      (deal.terms.note === undefined || !!deal.noteGiven) &&
      (deal.terms.speaker === undefined || !!deal.speakerGiven) &&
      (deal.terms.payment?.dueRound ?? 0) <= state.round
    );
  }

  /**
   * Payments `debtor` owes that are due now and must be made by the end of
   * this round, or the deal breaks.
   */
  debtsDue(state: GameState, debtor: PlayerId) {
    return this.deals.flatMap((deal) => {
      const payment = deal.terms.payment;
      if (!payment || payment.from !== debtor || deal.until > state.round || !this.due(state, deal)) return [];
      const left = payment.amount - deal.paid;
      return left > 0 ? [{ deal, creditor: payment.to, amount: left }] : [];
    });
  }

  /**
   * The next debt to collect in the agenda phase, when every player counts
   * as every other's neighbour for trades: the creditor asks for what is
   * due (asking costs nothing, so the table asks once for each debt), and
   * the debtor decides whether to pay. A debtor asked had its chance to pay,
   * so a debt it declines breaks rather than lapses.
   */
  agendaCollection(state: GameState): { player: PlayerId; action: GameAction } | undefined {
    if (state.phase !== "agenda" || state.transactions.length > 0) return undefined;
    for (const deal of this.deals) {
      const payment = deal.terms.payment;
      if (!payment || !this.due(state, deal) || deal.paid >= payment.amount) continue;
      const key = `${state.round}:${deal.id}`;
      if (this.asked.has(key)) continue;
      this.asked.add(key);
      const debtor = state.players[payment.from];
      const left = payment.amount - deal.paid;
      const tradeGoods = Math.min(left, debtor.tradeGoods);
      const commodities = Math.min(left - tradeGoods, debtor.commodities);
      if (tradeGoods + commodities === 0) continue;
      const action: GameAction = {
        type: "PROPOSE_TRANSACTION",
        to: payment.from,
        give: {},
        receive: { ...(tradeGoods ? { tradeGoods } : {}), ...(commodities ? { commodities } : {}) },
      };
      if (!applyAction(state, payment.to, action).ok) continue;
      deal.couldPay = true;
      this.say(state, `${label(state, payment.to)} asks ${label(state, payment.from)} for the ${goods(left)} owed under deal #${deal.id}.`);
      return { player: payment.to, action };
    }
    return undefined;
  }

  /** Trade goods `debtor` owes `creditor` now. */
  owed(state: GameState, debtor: PlayerId, creditor: PlayerId) {
    return this.deals.reduce((sum, d) => {
      const p = d.terms.payment;
      return p && p.from === debtor && p.to === creditor && this.due(state, d) ? sum + p.amount - d.paid : sum;
    }, 0);
  }

  /**
   * What `debtor` will pay `creditor` now. An agent's menu offers the whole
   * debt; a bot pays while keeping its word costs less than it is worth,
   * and never pays a player who has broken a deal.
   */
  willPay(state: GameState, debtor: PlayerId, creditor: PlayerId) {
    const owed = this.owed(state, debtor, creditor);
    if (!this.bot(debtor)) return owed;
    return owed <= this.reputationWorth(state, debtor) && this.trusted(creditor) ? owed : 0;
  }

  /** Who `id` has promised to make speaker with Politics' primary, if anyone. */
  speakerPromised(id: PlayerId): PlayerId | undefined {
    return this.deals.find((d) => d.status === "accepted" && d.terms.speaker?.by === id && !d.speakerGiven)?.terms.speaker!.to;
  }

  /** Players the Trade holder has promised a free refresh. */
  promisedRefreshes(holder: PlayerId): PlayerId[] {
    return this.deals.flatMap((d) =>
      d.status === "accepted" && d.terms.refresh !== undefined && partner(d, d.terms.refresh) === holder && !d.refreshed
        ? [d.terms.refresh]
        : [],
    );
  }

  /** The truce `player` would break by activating `system`, if any. */
  truceAt(state: GameState, player: PlayerId, system: number): Deal | undefined {
    return this.deals.find((d) => {
      if (d.status !== "accepted" || !d.terms.truce || (d.from !== player && d.to !== player)) return false;
      const other = partner(d, player);
      const s = state.systems[system];
      if (!s) return false;
      const slice = sliceOf(state, other);
      return (
        system === state.players[other].home ||
        slice.own.includes(system) ||
        totalUnits(s.space[other]) > 0 ||
        s.planets.some((p) => state.planets[p].controller === other || totalUnits(state.planets[p].units[other]) > 0)
      );
    });
  }

  /**
   * Whether a bot holds back from activating `system` for a truce: it does
   * unless the activation gains more than its record is worth, or the other
   * side has broken a deal. Agents decide for themselves.
   */
  holdsBack(state: GameState, player: PlayerId, system: number, gain: number) {
    if (!this.bot(player)) return false;
    const deal = this.truceAt(state, player, system);
    return !!deal && gain <= this.reputationWorth(state, player) && this.trusted(partner(deal, player));
  }

  // --- Bots ---------------------------------------------------------------------------

  /**
   * A bot's answer to a deal proposed to it: it accepts deals that pay (a
   * refresh is worth the commodities it replenishes) and that it means to
   * keep, from players who have broken none.
   */
  botAnswer(state: GameState, deal: Deal): { accept: boolean; reason: string } {
    const me = deal.to;
    const { refresh, payment, truce, note, speaker } = deal.terms;
    if (!this.trusted(deal.from)) return { accept: false, reason: `P${deal.from} has broken a deal` };
    // A bot sells the speaker token if it holds Politics unplayed; it does not buy it.
    if (speaker?.to === me) return { accept: false, reason: "the bots do not pay to be speaker" };
    if (speaker && !holdsUnplayed(state, me, "politics")) {
      return { accept: false, reason: "it does not hold an unplayed Politics card" };
    }
    if (refresh === undefined && !payment && !truce && !note && !speaker) {
      return { accept: false, reason: "the bots only take deals with terms they can check" };
    }
    // Bots never propose note trades, so they would never hand one over.
    if (note?.from === me) return { accept: false, reason: "the bots do not promise notes; offer the trade itself" };
    if (refresh !== undefined && refresh !== me && !holdsTrade(state, me)) {
      return { accept: false, reason: "it does not hold an unplayed Trade card" };
    }
    const player = state.players[me];
    const gain = refresh === me ? player.commodityLimit - player.commodities : 0;
    let value = gain + (note?.to === me ? noteWorth(state, note) : 0);
    if (payment?.to === me) value += payment.amount;
    if (payment?.from === me) {
      if (payment.amount > this.reputationWorth(state, me)) {
        return { accept: false, reason: "it would not keep a promise that costly" };
      }
      value -= payment.amount;
    }
    // Breaking even is worth it for a truce or a refresh that gains something.
    if (value > 0 || (value === 0 && (truce || gain > 0 || note))) return { accept: true, reason: "" };
    return { accept: false, reason: "it does not pay" };
  }

  /** Whether `from` may offer `to` a points swap this round: not after one was declined. */
  maySwap(state: GameState, from: PlayerId, to: PlayerId) {
    return !this.declinedSwaps.has(`${state.round}:${from}:${to}`);
  }

  /**
   * Whether `from` may offer `to` another trade this round: not after
   * MAX_DECLINED_OFFERS of its offers to them were declined, so an agent
   * cannot ask the same player round and round.
   */
  mayOffer(state: GameState, from: PlayerId, to: PlayerId) {
    return (this.declinedOffers.get(`${state.round}:${from}:${to}`) ?? 0) < MAX_DECLINED_OFFERS;
  }

  /**
   * A bot's answer to a points swap: it takes the point from a player who
   * has broken no deal, unless the point it gives would bring that player
   * within a point of winning. Not before round 3: a swap rules out
   * attacking that player for the rest of the game, which is worth keeping
   * open while the map is still being settled.
   */
  acceptsSwap(state: GameState, me: PlayerId, from: PlayerId) {
    return (
      state.round >= FIRST_SWAP_ROUND &&
      this.trusted(from) &&
      victoryPoints(state, from) + 1 < GOAL - 1 &&
      holdsOwnSupport(state, me)
    );
  }

  // --- The agent's side -------------------------------------------------------------

  /** The turn block's table talk section for `seat`. */
  describeFor(state: GameState, seat: PlayerId) {
    const lines = ["", "## Table talk"];
    const heard = this.messages.filter((m) => m.to === undefined || m.to === seat || m.from === seat);
    lines.push(
      heard.length ? "Recent messages:" : "No messages yet.",
      ...heard.slice(-RECENT_MESSAGES).map(
        (m) =>
          `- Round ${m.round}, ${label(state, m.from)}${m.to !== undefined ? ` to ${m.to === seat ? "you" : label(state, m.to)}, privately` : " to everyone"}: "${m.text}"`,
      ),
    );
    const mine = this.deals.filter((d) => open(d) && (d.from === seat || d.to === seat));
    const offered = mine.filter((d) => d.status === "proposed" && d.to === seat);
    const rest = mine.filter((d) => !offered.includes(d));
    if (offered.length) {
      lines.push("Deals proposed to you (accept_deal or drop_deal; taking a free Trade refresh accepts the deal that came with it):");
      lines.push(...offered.map((d) => `- ${this.dealLine(state, d, seat)}`));
    }
    lines.push(rest.length ? "Your open deals:" : "You have no open deals.");
    lines.push(...rest.map((d) => `- ${this.dealLine(state, d, seat)}`));
    const records = state.seating
      .map((id) => ({ id, ...this.record(id) }))
      .filter((r) => r.kept + r.broken > 0)
      .map((r) => `${label(state, r.id)} kept ${r.kept}, broke ${r.broken}`);
    lines.push(`Records: ${records.join("; ") || "no deals kept or broken yet"}.`);
    lines.push(this.stakes(state, seat));
    return lines.join("\n");
  }

  /**
   * What the seat's word is worth, the same reckoning the bots use: what
   * deals have brought it, the rounds left, and who stops dealing after a
   * break.
   */
  private stakes(state: GameState, seat: PlayerId) {
    const left = roundsLeft(state);
    const income = this.dealIncome(seat);
    const bots = state.seating.filter((id) => id !== seat && this.bot(id));
    const agents = state.seating.filter((id) => id !== seat && !this.bot(id));
    const whoStops = [
      bots.length ? `the bots (${bots.map((id) => `P${id}`).join(", ")}) never deal with a deal breaker again` : "",
      agents.length ? `the agents (${agents.map((id) => `P${id}`).join(", ")}) see your record and decide for themselves` : "",
    ].filter(Boolean);
    if (!this.trusted(seat)) {
      return `Your word: you have broken a deal, so ${whoStops.join("; ") || "the table knows it"}. Keeping your remaining deals still counts with the agents.`;
    }
    const finalRound = left <= 1;
    return [
      `Your word: deals have brought you ${goods(income)} so far (free refreshes and payments).`,
      `The game likely has ${left === 1 ? "only this round" : `about ${left} rounds`} left, counting this one.`,
      `Breaking a deal now would cost the deals of the rest of the game: ${whoStops.join("; ") || "nobody else is at the table"}.`,
      finalRound
        ? "With no rounds after this one, your record buys little more; what matters is the points."
        : `At your rate that is worth about ${goods(this.reputationWorth(state, seat))}; keep a deal that costs less than that, unless breaking it wins the game.`,
      "In a move that wins the game, your record no longer matters.",
    ].join(" ");
  }

  private dealLine(state: GameState, deal: Deal, seat: PlayerId) {
    const other = partner(deal, seat);
    const { refresh, payment, truce, note, speaker } = deal.terms;
    const parts: string[] = [];
    if (speaker) {
      parts.push(
        `${speaker.by === seat ? `you make ${label(state, other)}` : `${label(state, other)} makes you`} speaker with Politics' primary${deal.speakerGiven ? " (done)" : ""}`,
      );
    }
    if (note) {
      parts.push(
        `${note.from === seat ? `you give ${label(state, other)}` : `${label(state, other)} gives you`} ${noteText(state, note)} in a trade${deal.noteGiven ? " (done)" : ""}`,
      );
    }
    if (refresh !== undefined) {
      parts.push(
        `${refresh === seat ? "you replenish" : `${label(state, refresh)} replenishes`} for free when ${refresh === seat ? label(state, other) : "you"} play Trade${deal.refreshed ? " (done)" : ""}`,
      );
    }
    if (payment) {
      const who = payment.from === seat ? `you pay ${label(state, other)}` : `${label(state, other)} pays you`;
      const when = [
        payment.dueRound !== undefined && payment.dueRound > state.round ? `due from round ${payment.dueRound}` : "",
        refresh !== undefined && !deal.refreshed ? "due once refreshed" : "",
        note && !deal.noteGiven ? "due once the note is handed over" : "",
        speaker && !deal.speakerGiven ? "due once the speaker is named" : "",
      ].filter(Boolean);
      parts.push(`${who} ${goods(payment.amount)} in a trade (${[`${deal.paid} paid`, ...when].join(", ")})`);
    }
    if (truce) parts.push("neither of you activates a system in the other's slice or holding the other's units or planets");
    const cost =
      deal.status !== "accepted"
        ? ""
        : payment?.from === seat && deal.paid < payment.amount
          ? ` Keeping it costs you ${goods(payment.amount - deal.paid)}${this.due(state, deal) ? ", due now" : ""}.`
          : speaker?.by === seat && !deal.speakerGiven
            ? " Keeping it costs you the speaker token: name them when you play Politics' primary."
          : note?.from === seat && !deal.noteGiven
            ? " Keeping it costs you the note, handed over in a trade."
          : refresh !== undefined && refresh !== seat && !deal.refreshed
            ? " Keeping it costs you nothing but letting them replenish when you play Trade."
            : truce
              ? " Keeping it costs you every activation into their slice, units or planets."
              : "";
    return (
      `#${deal.id} with ${label(state, other)}, ${deal.status}, until the end of round ${deal.until}: "${deal.text}"` +
      (parts.length ? `. Checked: ${parts.join("; ")}.` : ". Nothing the table can check.") +
      cost
    );
  }

  /**
   * The talk tools for one decision by `seat`: post_message, propose_deal,
   * accept_deal and drop_deal, run on already parsed arguments.
   */
  toolsFor(state: GameState, seat: PlayerId) {
    let calls = 0;
    const known = (id: PlayerId) => state.players[id] !== undefined && id !== seat;
    return {
      post: (args: { text: string; to?: PlayerId }) => {
        if (++calls > MAX_TALK) return "Enough talk for this decision.";
        if (args.to !== undefined && !known(args.to)) return `There is no other player P${args.to}.`;
        this.post(state, seat, args.text, args.to);
        return args.to === undefined ? "Message posted to the table." : `Message sent to P${args.to}.`;
      },
      propose: (args: ProposeDealArgs) => {
        if (++calls > MAX_TALK) return "Enough talk for this decision.";
        if (!known(args.to)) return `There is no other player P${args.to}.`;
        if (args.until_round !== undefined && args.until_round < Math.max(state.round, args.due_round ?? 0)) {
          return "until_round cannot be in the past, or before due_round.";
        }
        const role = (r: "me" | "them") => (r === "me" ? seat : args.to);
        let note: DealTerms["note"];
        if (args.note && args.note_from) {
          const named = noteNamed(args.note);
          if (!named) return `No promissory note is called "${args.note}".`;
          const from = role(args.note_from);
          // The giver's own note unless the name says whose.
          note = { id: named.id, owner: named.owner ?? from, from, to: from === seat ? args.to : seat };
        }
        const terms: DealTerms = {
          ...(note ? { note } : {}),
          ...(args.speaker ? { speaker: { by: role(args.speaker === "me" ? "them" : "me"), to: role(args.speaker) } } : {}),
          ...(args.refresh ? { refresh: role(args.refresh) } : {}),
          ...(args.payer && args.trade_goods
            ? {
                payment: {
                  from: role(args.payer),
                  to: role(args.payer === "me" ? "them" : "me"),
                  amount: args.trade_goods,
                  ...(args.due_round !== undefined ? { dueRound: args.due_round } : {}),
                },
              }
            : {}),
          ...(args.truce ? { truce: true } : {}),
        };
        const deal = this.propose(state, seat, args.to, args.text, terms, args.until_round);
        if (!this.bot(args.to)) return `Deal #${deal.id} proposed to P${args.to}, who will answer when they next decide.`;
        const answer = this.botAnswer(state, deal);
        if (answer.accept) {
          this.accept(state, deal.id, args.to);
          return `Deal #${deal.id} proposed; P${args.to} accepted it.`;
        }
        this.close(state, deal, "dropped", args.to, `declined, as ${answer.reason}`);
        return `Deal #${deal.id} proposed; P${args.to} declined it: ${answer.reason}.`;
      },
      accept: (id: number) => {
        if (++calls > MAX_TALK) return "Enough talk for this decision.";
        return this.accept(state, id, seat) ?? `Deal #${id} accepted.`;
      },
      drop: (id: number, reason?: string) => {
        if (++calls > MAX_TALK) return "Enough talk for this decision.";
        const wasAccepted = this.deals.find((d) => d.id === id)?.status === "accepted";
        return (
          this.drop(state, id, seat, reason) ??
          (wasAccepted
            ? `Deal #${id} dropped; you had agreed to it, so the table counts it as broken by you.`
            : `Deal #${id} dropped.`)
        );
      },
    };
  }
}

export type TalkTools = ReturnType<TableTalk["toolsFor"]>;
