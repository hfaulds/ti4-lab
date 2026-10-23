import { describe, expect, test } from "vitest";
import { GameState, Transaction } from "../types";
import { neighborsOf } from "../engine/board";
import { victoryPoints } from "../engine/control";
import { play, testGame } from "../engine/testing";
import { Decision, DecisionRequest, noUsage, Policy, readChoice } from "./policy";
import { scriptedCandidates, scriptedMove } from "./scriptedBot";
import { setupFor } from "./setups";
import { TableTalk } from "./talk";
import { agentToMove, buildMenu, OWN_TRADE, ownTrades, playAgentGame } from "./harness";
import { botTakesTrade, composeTrade, noteNamed, noteWorth, offerText, parseTrade, receivedOfferText, tradeSection } from "./trades";
import { parseChoose, parseProposeDeal } from "./tools";

const newGame = (seed: number) => testGame({ seed, ...setupFor(seed) });

function advance(state: GameState, until: (s: GameState) => boolean, talk = new TableTalk()) {
  let current = state;
  for (let i = 0; i < 5000 && !until(current); i++) {
    const move = scriptedMove(current, talk)!;
    talk.observe(current, move.player, move.action);
    current = play(current, move.player, move.action);
    talk.settle(current);
  }
  return current;
}

/** An action-phase turn start for a player with a neighbour. */
const turnWithNeighbour = (s: GameState) =>
  s.phase === "action" &&
  s.prompts.length === 0 &&
  s.transactions.length === 0 &&
  s.actionsThisTurn === 0 &&
  s.activePlayer !== undefined &&
  neighborsOf(s, s.activePlayer).filter((o) => !s.tradedWith.includes(o)).length > 0;

const setup = () => {
  const state = advance(newGame(1), turnWithNeighbour);
  const id = state.activePlayer!;
  const other = neighborsOf(state, id).find((o) => !state.tradedWith.includes(o))!;
  return { state, id, other };
};

const offer = (from: number, to: number, give: Transaction["give"], receive: Transaction["receive"]): Transaction => ({
  id: 999,
  from,
  to,
  give,
  receive,
});

describe("what a note is worth to a bot", () => {
  test("follows the table: a point is 6, Trade Agreement half the owner's commodity limit, the rest 1", () => {
    const { state, id } = setup();
    expect(noteWorth(state, { id: "sftt", owner: id })).toBe(6);
    expect(noteWorth(state, { id: "cf", owner: id })).toBe(1);
    expect(noteWorth(state, { id: "ps", owner: id })).toBe(1);
    expect(noteWorth(state, { id: "ta", owner: id })).toBe(Math.ceil(state.players[id].commodityLimit / 2));
    expect(noteWorth(state, { id: "war_funding", owner: id })).toBe(1);
  });

  test("a bot takes a note trade worth at least nothing to it, never a point for a player close to winning", () => {
    const { state, id, other } = setup();
    const ceasefire = { promissoryNotes: [{ id: "cf", owner: id }] };
    expect(botTakesTrade(state, offer(id, other, ceasefire, { tradeGoods: 1 }))).toBe(true);
    expect(botTakesTrade(state, offer(id, other, ceasefire, { tradeGoods: 2 }))).toBe(false);
    // Up to what it owes the proposer short.
    expect(botTakesTrade(state, offer(id, other, ceasefire, { tradeGoods: 2 }), 1)).toBe(true);
    const point = { promissoryNotes: [{ id: "sftt", owner: other }] };
    expect(botTakesTrade(state, offer(id, other, { tradeGoods: 6 }, point))).toBe(true);
    const close = structuredClone(state);
    close.players[id].bonusVictoryPoints = 8 - victoryPoints(state, id);
    expect(botTakesTrade(close, offer(id, other, { tradeGoods: 6 }, point))).toBe(false);
  });

  test("a bot answering a note trade puts accept first, unless the proposer broke a deal", () => {
    const { state, id, other } = setup();
    const offered = play(state, id, {
      type: "PROPOSE_TRANSACTION",
      to: other,
      give: { promissoryNotes: [{ id: "cf", owner: id }] },
      receive: {},
    });
    expect(scriptedCandidates(offered, new TableTalk())!.actions[0]).toMatchObject({ accept: true });
    const talk = new TableTalk();
    const deal = talk.propose(state, other, id, "a gift", { payment: { from: id, to: other, amount: 1 } });
    talk.accept(state, deal.id, id);
    talk.drop(state, deal.id, id);
    expect(scriptedCandidates(offered, talk)!.actions[0]).toMatchObject({ accept: false });
  });
});

describe("trades offered to an agent", () => {
  test("go to the agent with the bot's answer first, and the menu says what each note does", () => {
    const { state, id, other } = setup();
    const offered = play(state, id, {
      type: "PROPOSE_TRANSACTION",
      to: other,
      give: { promissoryNotes: [{ id: "cf", owner: id }] },
      receive: { tradeGoods: 0 },
    });
    expect(agentToMove(offered, [other])).toBe(other);
    expect(agentToMove(offered, [id])).toBeUndefined();
    const menu = buildMenu(offered, other, new TableTalk([other]));
    const bot = scriptedCandidates(offered, new TableTalk([other]))!.actions[0];
    expect(menu[0].action).toEqual(bot);
    expect(menu.map((c) => c.text)).toEqual([
      expect.stringMatching(/^Accept .*'s trade: you receive Ceasefire \(P\d+ \(.*\)'s note; for whoever holds it: After the P\d+/),
      expect.stringMatching(/^Decline /),
    ]);
  });
});

describe("trades the agent writes", () => {
  test("parse from choose, standing in for the candidate", () => {
    const raw = JSON.stringify({
      candidate: "",
      rationale: "Buy their Ceasefire.",
      plan_note: "",
      trade: { to: "P2", give: { trade_goods: 2 }, receive: { promissory_note: "Ceasefire" } },
    });
    expect(parseChoose(raw, ["A"])).toMatchObject({
      ok: true,
      value: { candidate: "", trade: { to: 2, give: { trade_goods: 2 }, receive: { promissory_note: "Ceasefire" } } },
    });
    expect(parseChoose(JSON.stringify({ candidate: "", rationale: "x", plan_note: "" }), ["A"]).ok).toBe(false);
    expect(parseTrade({ to: "everyone" }).ok).toBe(false);
    expect(parseTrade({ to: "P1", give: { trade_goods: -1 } }).ok).toBe(false);
    expect(noteNamed("P3's Ceasefire")).toEqual({ id: "cf", owner: 3 });
    expect(noteNamed("Trade Agreement (P1)")).toEqual({ id: "ta", owner: 1 });
    expect(noteNamed("Nonsense")).toBeUndefined();
  });

  test("are checked by the engine and the boundary, and errors go back to the model", () => {
    const { state, id, other } = setup();
    const trades = ownTrades(state, id, new TableTalk([id]))!;
    expect(trades.partners).toContain(other);
    const sale = trades.check({ to: other, give: { promissory_note: "Ceasefire" }, receive: { trade_goods: 0 } });
    expect(sale).toMatchObject({
      action: { type: "PROPOSE_TRANSACTION", to: other, give: { promissoryNotes: [{ id: "cf", owner: id }] } },
    });
    expect("text" in sale && sale.text).toMatch(/^Offer P\d+ .* a trade: you give Ceasefire/);
    const tooMuch = state.players[id].tradeGoods + 1;
    expect(trades.check({ to: other, give: { trade_goods: tooMuch }, receive: {} })).toMatchObject({
      error: expect.stringMatching(/does not have/),
    });
    expect(trades.check({ to: other, give: {}, receive: { action_cards: ["Sabotage"] } })).toMatchObject({
      error: expect.stringMatching(/hidden/),
    });
    expect(trades.check({ to: other, give: {}, receive: {} })).toMatchObject({ error: expect.stringMatching(/nothing/) });
    expect(composeTrade(state, id, { to: other, give: { promissory_note: "Nonsense" }, receive: {} })).toMatchObject({
      error: expect.stringMatching(/No promissory note/),
    });
    // Through choose: a bad trade is an error the model sees; a good one is the decision.
    const request = { menu: [{ label: "A", text: "Pass" }], trade: trades.check } as unknown as DecisionRequest;
    const bad = { candidate: "A", rationale: "x", plan_note: "", trade: { to: `P${other}`, give: { trade_goods: tooMuch } } };
    expect(readChoice(request, JSON.stringify(bad))).toMatchObject({ ok: false, error: /cannot be offered/ });
    const good = { ...bad, trade: { to: `P${other}`, give: { promissory_note: "Ceasefire" } } };
    expect(readChoice(request, JSON.stringify(good))).toMatchObject({ ok: true, value: { trade: { text: /Ceasefire/ } } });
    expect(readChoice({ ...request, trade: undefined }, JSON.stringify(good))).toMatchObject({ ok: false });
  });

  test("the turn says who the agent may trade with, without other players' hidden cards", () => {
    const { state, id, other } = setup();
    const text = tradeSection(state, id, [other]);
    expect(text).toMatch(/## Trading/);
    expect(text).toMatch(new RegExp(`- P${other} .*their own notes still in hand: `));
    for (const card of state.players[other].actionCards) expect(text).not.toContain(card);
    // Not on another player's turn, or in a tactical action.
    expect(ownTrades(state, other)).toBeUndefined();
  });

  test("a declined offer counts, and after two the agent may offer that player no more this round", () => {
    const { state, id, other } = setup();
    const talk = new TableTalk([id]);
    let current = state;
    for (let i = 0; i < 2; i++) {
      const proposal = { type: "PROPOSE_TRANSACTION" as const, to: other, give: { tradeGoods: 0 }, receive: {} };
      current = play(current, id, proposal);
      const decline = { type: "ANSWER_TRANSACTION" as const, transaction: current.transactions[0].id, accept: false };
      talk.observe(current, other, decline);
      current = play(current, other, decline);
    }
    expect(talk.mayOffer(current, id, other)).toBe(false);
    expect(ownTrades(current, id, talk)?.partners ?? []).not.toContain(other);
  });

  test("in a game: the agent's own trade is its move, logged as such, and the game goes on", async () => {
    /** Offers each partner its Ceasefire for nothing once, then plays the bot's game. */
    class GiftPolicy implements Policy {
      readonly name = "gift";
      offered = 0;
      async decide(request: DecisionRequest): Promise<Decision> {
        const base = { rationale: "Test.", planNote: "", citations: [], steps: [], usage: noUsage() };
        const to = /^- P(\d+) /m.exec(request.turn.split("## Trading")[1] ?? "")?.[1];
        if (request.trade && to && this.offered === 0) {
          const checked = request.trade({ to: Number(to), give: { promissory_note: "Ceasefire" }, receive: {} });
          if ("action" in checked) {
            this.offered++;
            return { ...base, trade: checked };
          }
        }
        return { ...base, label: request.menu[0].label };
      }
    }
    const policy = new GiftPolicy();
    const state = newGame(1);
    const seat = state.seating[0];
    const log = await playAgentGame({ state, agentSeats: [seat], policy, until: (s) => s.round > 2 });
    const traded = log.decisions.find((d) => d.chosen === OWN_TRADE);
    expect(traded).toBeDefined();
    expect(traded!.menu.at(-1)).toMatchObject({ label: OWN_TRADE, text: expect.stringMatching(/Ceasefire/) });
    // The bot that was offered a free note took it.
    const gift = log.actions.findIndex((a) => a.player === seat && a.action.type === "PROPOSE_TRANSACTION");
    expect(log.actions[gift + 1].action).toMatchObject({ type: "ANSWER_TRANSACTION", accept: true });
  });
});

describe("deals naming a note", () => {
  test("parse, are kept when the note changes hands with its payment, and break if never handed over", () => {
    expect(parseProposeDeal('{"to":"P2","text":"Your Ceasefire for 2","note":"Ceasefire","note_from":"them","payer":"me","trade_goods":2}')).toMatchObject({
      ok: true,
      value: { note: "Ceasefire", note_from: "them", payer: "me", trade_goods: 2 },
    });
    expect(parseProposeDeal('{"to":"P2","text":"x","note":"Ceasefire"}').ok).toBe(false);

    const { state, id, other } = setup();
    // Two agents: `id` buys `other`'s Ceasefire for 1 trade good.
    const talk = new TableTalk([id, other]);
    const reply = talk.toolsFor(state, id).propose({
      to: other,
      text: "Your Ceasefire for 1 trade good",
      note: "Ceasefire",
      note_from: "them",
      payer: "me",
      trade_goods: 1,
    });
    expect(reply).toMatch(/will answer/);
    const deal = talk.deals.at(-1)!;
    expect(deal.terms.note).toEqual({ id: "cf", owner: other, from: other, to: id });
    talk.accept(state, deal.id, other);
    expect(talk.describeFor(state, other)).toMatch(/you give P\d+ .* Ceasefire .* in a trade/);
    const funded = structuredClone(state);
    funded.players[id].tradeGoods = Math.max(1, funded.players[id].tradeGoods);
    const proposal = {
      type: "PROPOSE_TRANSACTION" as const,
      to: other,
      give: { tradeGoods: 1 },
      receive: { promissoryNotes: [{ id: "cf", owner: other }] },
    };
    const offered = play(funded, id, proposal);
    const accept = { type: "ANSWER_TRANSACTION" as const, transaction: offered.transactions[0].id, accept: true };
    talk.observe(offered, other, accept);
    expect(deal).toMatchObject({ noteGiven: true, paid: 1, status: "kept" });

    // Never handed over while the giver held it: broken by the giver.
    const late = new TableTalk([id, other]);
    late.toolsFor(state, id).propose({ to: other, text: "Ceasefire later", note: "Ceasefire", note_from: "them", until_round: state.round });
    late.accept(state, late.deals[0].id, other);
    late.settle(state);
    late.settle({ ...state, round: state.round + 1 });
    expect(late.deals[0]).toMatchObject({ status: "broken", by: other });
  });

  test("a bot will not promise a note, but takes one promised to it", () => {
    const { state, id, other } = setup();
    const talk = new TableTalk([id]);
    const give = talk.toolsFor(state, id).propose({ to: other, text: "Your Ceasefire", note: "Ceasefire", note_from: "them" });
    expect(give).toMatch(/declined it: the bots do not promise notes/);
    const take = talk.toolsFor(state, id).propose({ to: other, text: "My Ceasefire", note: "Ceasefire", note_from: "me" });
    expect(take).toMatch(/accepted it/);
  });
});

describe("trade text", () => {
  test("says what accepting nets: commodities received arrive as trade goods, those given were worth nothing", () => {
    const state = advance(newGame(1), turnWithNeighbour);
    const id = state.activePlayer!;
    const other = neighborsOf(state, id)[0];
    const mine = state.players[id].commodities;
    const offer: Transaction = { id: 1, from: other, to: id, give: { commodities: 2 }, receive: { commodities: 2 } };
    expect(receivedOfferText(state, offer)).toMatch(
      new RegExp(`Net for you: \\+2 trade goods; your commodities ${mine} → ${mine - 2} \\(worth nothing to you until traded\\)$`),
    );
    expect(receivedOfferText(state, offer, false)).toMatch(/You keep what you have$/);
    // The proposer's side: giving trade goods is a loss, and says so.
    expect(offerText(state, other, { tradeGoods: 1 }, { commodities: 2 }, id)).toMatch(/Net for you: \+1 trade good$/);
  });
});
