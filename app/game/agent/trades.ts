/**
 * Trades the agent composes itself, and what trades are worth to a bot.
 *
 * A trade is one engine transaction: trade goods, commodities, at most one
 * promissory note from each side, action cards (only with the Emirates of
 * Hacan) and relic fragments (Prophecy of Kings). The agent writes its offer
 * as a `trade` argument on choose; this module turns that into a
 * PROPOSE_TRANSACTION, and the harness checks it with the engine before it
 * becomes the move.
 *
 * Bots never propose note trades, but they answer them, so they need a
 * price for each note: see NOTE_WORTH.
 */
import { PlayerId } from "~/types";
import { factions } from "~/data/factionData";
import { actionCardsById, explorationsById, promissoryNotesById } from "../data";
import { GameAction } from "../actions";
import { GameState, PromissoryNote, Transaction, TransactionSide } from "../types";
import { victoryPoints } from "../engine/control";
import { applyAction } from "../engine/index";

const label = (state: GameState, id: PlayerId) =>
  `P${id} (${factions[state.players[id]?.faction]?.name ?? state.players[id]?.faction})`;
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
const commodities = (n: number) => `${n} ${n === 1 ? "commodity" : "commodities"}`;
const normalise = (text: string) => text.toLowerCase().replace(/[^a-z0-9]/g, "");

// --- What a note is worth to a bot -------------------------------------------------

/**
 * What holding another player's note is worth to a bot, in trade goods, and
 * so what giving one away costs it. Deliberately rough:
 * - Support for the Throne is a victory point, priced at 6 trade goods: what
 *   the bot pays the custodians on Mecatol Rex for a point.
 * - Trade Agreement brings the owner's commodities when they next replenish;
 *   owners often trade them away first, so it counts half their commodity
 *   limit (rounded up). See tradeAgreementWorth.
 * - Ceasefire and Political Secret each stop one move at the right moment: 1.
 * - Alliance lends a commander, if unlocked: 1.
 * - Every faction note, by the same simple rule: 1.
 */
export const NOTE_WORTH: Record<string, number> = { sftt: 6, cf: 1, ps: 1, an: 1 };
/** Worth of a faction note, or any note not in NOTE_WORTH. */
export const FACTION_NOTE_WORTH = 1;
/** Worth of a relic fragment or an action card, in trade goods. */
const CARD_WORTH = 1;

const tradeAgreementWorth = (state: GameState, owner: PlayerId) =>
  Math.max(1, Math.ceil((state.players[owner]?.commodityLimit ?? 2) / 2));

export function noteWorth(state: GameState, note: PromissoryNote) {
  if (note.id === "ta") return tradeAgreementWorth(state, note.owner);
  return NOTE_WORTH[note.id] ?? FACTION_NOTE_WORTH;
}

/** A side's worth in trade goods, notes and cards included. */
export function sideValue(state: GameState, side: TransactionSide) {
  return (
    (side.tradeGoods ?? 0) +
    (side.commodities ?? 0) +
    (side.promissoryNotes ?? []).reduce((sum, note) => sum + noteWorth(state, note), 0) +
    CARD_WORTH * ((side.relicFragments?.length ?? 0) + (side.actionCards?.length ?? 0))
  );
}

/** A trade with more than trade goods and commodities in it. */
export const hasCards = (offer: { give: TransactionSide; receive: TransactionSide }) =>
  [offer.give, offer.receive].some(
    (s) => s.promissoryNotes?.length || s.actionCards?.length || s.relicFragments?.length,
  );

/**
 * Whether a bot, offered a trade with notes or cards in it, takes it: what
 * comes in is worth at least what goes out, or up to `owes` short when it
 * means to pay the proposer what a deal says (as for plain trades). It
 * never hands its own Support for the Throne to a player that point would
 * bring within a point of winning. Whether it trusts the proposer is the
 * caller's to check (TableTalk.trusted).
 */
export function botTakesTrade(state: GameState, offer: Transaction, owes = 0) {
  const me = offer.to;
  const goal = state.options.victoryPoints ?? 10;
  const givesPoint = (offer.receive.promissoryNotes ?? []).some((n) => n.id === "sftt" && n.owner === me);
  if (givesPoint && victoryPoints(state, offer.from) + 1 >= goal - 1) return false;
  return sideValue(state, offer.give) - sideValue(state, offer.receive) + owes >= 0;
}

// --- Describing trades ---------------------------------------------------------------

/** A note's name, whose it is, and what it does for whoever holds it. */
export function noteText(state: GameState, note: PromissoryNote) {
  const data = promissoryNotesById[note.id];
  const owner = label(state, note.owner);
  const text = (data?.text ?? "").replace(/<color> player/g, owner);
  return `${data?.name ?? note.id} (${owner}'s note${text ? `; for whoever holds it: ${text}` : ""})`;
}

const fragmentKind = (id: string) =>
  (explorationsById[id]?.name ?? id).replace(/ Relic Fragment$/, "").toLowerCase();

/** One side of a trade in plain words, every note with what it does. */
export function sideText(state: GameState, side: TransactionSide) {
  const fragments = side.relicFragments ?? [];
  const parts = [
    side.tradeGoods ? plural(side.tradeGoods, "trade good") : "",
    side.commodities ? `${commodities(side.commodities)} (trade goods on arrival)` : "",
    ...(side.promissoryNotes ?? []).map((note) => noteText(state, note)),
    ...(side.actionCards ?? []).map((card) => {
      const data = actionCardsById[card];
      return `the action card ${data?.name ?? card}${data?.text ? ` (${data.text})` : ""}`;
    }),
    fragments.length ? `relic fragments: ${fragments.map(fragmentKind).join(", ")}` : "",
  ].filter(Boolean);
  return parts.join(", ") || "nothing";
}

/**
 * What a trade does to one side's goods: commodities received arrive as
 * trade goods, and commodities given away were worth nothing to their
 * holder, so an even swap of commodities is a gain for both sides.
 */
function netText(state: GameState, seat: PlayerId, gets: TransactionSide, gives: TransactionSide) {
  const tradeGoods = (gets.tradeGoods ?? 0) + (gets.commodities ?? 0) - (gives.tradeGoods ?? 0);
  const before = state.players[seat].commodities;
  const after = before - (gives.commodities ?? 0);
  if (tradeGoods === 0 && before === after) return "";
  const parts = [
    `${tradeGoods >= 0 ? "+" : ""}${plural(tradeGoods, "trade good")}`,
    ...(before !== after ? [`your commodities ${before} → ${after} (worth nothing to you until traded)`] : []),
  ];
  return `. Net for you: ${parts.join("; ")}`;
}

/** An offer from `proposer`'s side: what it gives and what it asks for. */
export function offerText(state: GameState, to: PlayerId, give: TransactionSide, receive: TransactionSide, from?: PlayerId) {
  const net = from === undefined ? "" : netText(state, from, receive, give);
  return `Offer ${label(state, to)} a trade: you give ${sideText(state, give)}; you receive ${sideText(state, receive)}${net}`;
}

/** An offer as its recipient sees it, with its net effect when accepting it. */
export function receivedOfferText(state: GameState, offer: Transaction, accepting = true) {
  return (
    `${label(state, offer.from)}'s trade: you receive ${sideText(state, offer.give)}; you give ${sideText(state, offer.receive)}` +
    (accepting ? netText(state, offer.to, offer.give, offer.receive) : ". You keep what you have")
  );
}

/**
 * Players `seat` could offer a trade to now: the engine takes an empty offer
 * from it to them (neighbours, not yet traded with this turn).
 */
export function tradePartnersNow(state: GameState, seat: PlayerId): PlayerId[] {
  return state.seating.filter(
    (other) =>
      other !== seat &&
      !state.players[other].eliminated &&
      applyAction(state, seat, { type: "PROPOSE_TRANSACTION", to: other, give: {}, receive: {} }).ok,
  );
}

/**
 * The turn text that tells the agent it may compose a trade, what it holds
 * to give, and what each partner holds that it may ask for. It says only
 * what the seat can see: its own hand, and of others their trade goods,
 * commodities, relic fragments (face up) and which of their own notes they
 * still hold. Where a player's own notes are is public: notes change hands
 * only in transactions and plays, which the whole table sees.
 */
export function tradeSection(state: GameState, seat: PlayerId, partners: PlayerId[]) {
  if (partners.length === 0) return "";
  const me = state.players[seat];
  const pok = state.options.expansions.includes("pok");
  const fragments = (list: string[]) => (list.length ? list.map(fragmentKind).join(", ") : "none");
  const lines = [
    "",
    "## Trading",
    "You may offer a trade of your own instead of choosing a menu option: call choose with a trade argument " +
      "(see the choose tool). The offer is your move for this decision; your turn goes on after it is answered.",
    `You hold: ${plural(me.tradeGoods, "trade good")}, ${commodities(me.commodities)}` +
      (pok ? `, relic fragments: ${fragments(me.relicFragments)}` : "") +
      ".",
    `Your promissory notes in hand: ${me.promissoryNotes.map((n) => noteText(state, n)).join(" | ") || "none"}.`,
  ];
  if (me.faction === "hacan" && me.actionCards.length) {
    lines.push(
      `Your action cards (tradeable, as you are the Hacan): ${me.actionCards.map((c) => actionCardsById[c]?.name ?? c).join(", ")}.`,
    );
  }
  lines.push("You may trade with:");
  for (const id of partners) {
    const p = state.players[id];
    const own = p.promissoryNotes.filter((n) => n.owner === id).map((n) => promissoryNotesById[n.id]?.name ?? n.id);
    lines.push(
      `- ${label(state, id)}: ${plural(p.tradeGoods, "trade good")}, ${commodities(p.commodities)}` +
        (pok ? `, relic fragments: ${fragments(p.relicFragments)}` : "") +
        `; their own notes still in hand: ${own.join(", ") || "none"}` +
        (p.promissoryNotes.length > own.length ? ` (and ${p.promissoryNotes.length - own.length} of other players')` : "") +
        "." +
        (p.faction === "hacan" || me.faction === "hacan" ? " Action cards may change hands with them." : ""),
    );
  }
  return lines.join("\n");
}

// --- Composing a trade -----------------------------------------------------------------

export type TradeSideArgs = {
  trade_goods?: number;
  commodities?: number;
  /** A note's name or id, with its owner as "P3" if it is not the giver's own. */
  promissory_note?: string;
  /** Names or ids of action cards (giving only). */
  action_cards?: string[];
  /** Kinds of relic fragment: cultural, hazardous, industrial or unknown. */
  relic_fragments?: string[];
};
export type TradeArgs = { to: PlayerId; give: TradeSideArgs; receive: TradeSideArgs };

type Parsed<T> = { ok: true; value: T } | { ok: false; error: string };

const strings = (value: unknown) =>
  Array.isArray(value) && value.every((v) => typeof v === "string" && v.trim()) ? (value as string[]) : undefined;

function parseSide(value: unknown, which: string): Parsed<TradeSideArgs> {
  if (value === undefined || value === null) return { ok: true, value: {} };
  if (typeof value !== "object" || Array.isArray(value)) return { ok: false, error: `trade.${which} must be an object.` };
  const v = value as Record<string, unknown>;
  const side: TradeSideArgs = {};
  for (const key of ["trade_goods", "commodities"] as const) {
    if (v[key] === undefined || v[key] === null) continue;
    const n = Number(v[key]);
    if (!Number.isInteger(n) || n < 0) return { ok: false, error: `trade.${which}.${key} must be a whole number.` };
    if (n > 0) side[key] = n;
  }
  if (v.promissory_note !== undefined && v.promissory_note !== null && v.promissory_note !== "") {
    if (typeof v.promissory_note !== "string") return { ok: false, error: `trade.${which}.promissory_note must be one note's name.` };
    side.promissory_note = v.promissory_note.trim();
  }
  for (const key of ["action_cards", "relic_fragments"] as const) {
    if (v[key] === undefined || v[key] === null) continue;
    const list = strings(v[key]);
    if (!list) return { ok: false, error: `trade.${which}.${key} must be a list of names.` };
    if (list.length) side[key] = list.map((s) => s.trim());
  }
  return { ok: true, value: side };
}

/** Parses the choose tool's trade argument. */
export function parseTrade(value: unknown): Parsed<TradeArgs> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return { ok: false, error: "trade must be an object with to, give and receive." };
  }
  const v = value as Record<string, unknown>;
  const match = /^\s*p?(\d+)\s*$/i.exec(String(v.to ?? ""));
  if (!match) return { ok: false, error: "trade.to must be a player label like P2." };
  const give = parseSide(v.give, "give");
  if (!give.ok) return give;
  const receive = parseSide(v.receive, "receive");
  if (!receive.ok) return receive;
  return { ok: true, value: { to: Number(match[1]), give: give.value, receive: receive.value } };
}

/**
 * The note a name like "Ceasefire", "Ceasefire P3" or "P3's Ceasefire"
 * means: its id, and its owner if the text names one.
 */
export function noteNamed(text: string): { id: string; owner?: PlayerId } | undefined {
  const ownerMatch = /\bp(\d+)\b/i.exec(text);
  const name = normalise(text.replace(/\(?\bp\d+\b\)?('s)?/gi, ""));
  const id = Object.values(promissoryNotesById).find((n) => normalise(n.name) === name || normalise(n.id) === name)?.id;
  if (!id) return undefined;
  return { id, ...(ownerMatch ? { owner: Number(ownerMatch[1]) } : {}) };
}

/** The note `text` names among `held`, owned by `defaultOwner` unless the text names one. */
function findNote(
  text: string,
  held: PromissoryNote[],
  defaultOwner: PlayerId | undefined,
): { note: PromissoryNote } | { error: string } {
  const named = noteNamed(text);
  if (!named) return { error: `No promissory note is called "${text}".` };
  const { id } = named;
  const owner = named.owner ?? defaultOwner;
  if (owner !== undefined) return { note: { id, owner } };
  const mine = held.filter((n) => n.id === id);
  if (mine.length === 1) return { note: mine[0] };
  if (mine.length === 0) return { error: `You do not hold a ${promissoryNotesById[id]?.name ?? id}.` };
  return { error: `You hold more than one ${promissoryNotesById[id]?.name}; name its owner, e.g. "${promissoryNotesById[id]?.name} P${mine[0].owner}".` };
}

/** Takes cards named in `wanted` out of `pool`, by id or name. */
function pick(wanted: string[], pool: string[], name: (id: string) => string): { ids: string[] } | { error: string } {
  const left = [...pool];
  const ids: string[] = [];
  for (const w of wanted) {
    const i = left.findIndex((id) => normalise(id) === normalise(w) || normalise(name(id)) === normalise(w));
    if (i < 0) return { error: `"${w}" is not there to trade.` };
    ids.push(left.splice(i, 1)[0]);
  }
  return { ids };
}

/**
 * The PROPOSE_TRANSACTION an agent's trade argument describes, or why it
 * cannot be written. The engine still has the last word (the harness tries
 * it before it becomes the move): this only names the cards.
 */
export function composeTrade(state: GameState, seat: PlayerId, args: TradeArgs): { action: GameAction } | { error: string } {
  const other = state.players[args.to];
  if (!other || args.to === seat) return { error: `There is no other player P${args.to}.` };
  const me = state.players[seat];
  const pok = state.options.expansions.includes("pok");
  const sides: TransactionSide[] = [];
  for (const [which, side, holder] of [
    ["give", args.give, seat],
    ["receive", args.receive, args.to],
  ] as const) {
    const built: TransactionSide = {};
    if (side.trade_goods) built.tradeGoods = side.trade_goods;
    if (side.commodities) built.commodities = side.commodities;
    if (side.promissory_note) {
      const found = findNote(side.promissory_note, which === "give" ? me.promissoryNotes : [], which === "give" ? undefined : args.to);
      if ("error" in found) return found;
      built.promissoryNotes = [found.note];
    }
    if (side.action_cards?.length) {
      if (which === "receive") return { error: "You cannot ask for action cards: the other player's hand is hidden." };
      const found = pick(side.action_cards, me.actionCards, (id) => actionCardsById[id]?.name ?? id);
      if ("error" in found) return found;
      built.actionCards = found.ids;
    }
    if (side.relic_fragments?.length) {
      if (!pok) return { error: "Relic fragments come with Prophecy of Kings, which this game does not use." };
      const found = pick(side.relic_fragments, state.players[holder].relicFragments, fragmentKind);
      if ("error" in found) return found;
      built.relicFragments = found.ids;
    }
    sides.push(built);
  }
  return { action: { type: "PROPOSE_TRANSACTION", to: args.to, give: sides[0], receive: sides[1] } };
}
