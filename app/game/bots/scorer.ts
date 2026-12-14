/**
 * A bot that plays by looking ahead: code proposes a handful of candidate
 * moves, each is simulated through the engine, and the bot takes the one
 * whose result `evaluate` scores highest. Fights are simulated several times
 * and averaged; optionally (`followUp`) the leading candidates are also
 * credited with the best action that could follow them.
 *
 * Simulations reseed the dice and reshuffle the decks, so the bot cannot
 * see the rolls or draws to come. Choices with no real alternatives (hit
 * assignment, reaction windows) are left to the engine's test bot.
 */
import { produce as immer } from "immer";
import { PlayerId } from "~/types";
import { isShip, objectivesById } from "../data";
import { UnitCounts } from "../data/types";
import { GameAction } from "../actions";
import { applyAction } from "../engine";
import { agendaOutcomes } from "../engine/agenda";
import {
  controlledPlanets,
  otherShipOwners,
  planetInfluence,
  planetResources,
} from "../engine/board";
import { paymentValue } from "../engine/economy";
import {
  countOf,
  openPrompts,
  shuffle,
  totalUnits,
  unitTypes,
} from "../engine/helpers";
import { victoryPoints } from "../engine/control";
import { objectiveProgress } from "../engine/objectives";
import { spaceCombatOdds } from "../engine/odds";
import { availableStrategyCards } from "../engine/phases";
import { botMove } from "../engine/testing";
import { GameState, Prompt, SystemKey } from "../types";
import type { Bot } from "../arena/bots";
import {
  CARD_VALUES,
  CardValues,
  cardPreference,
  TokenTargets,
  landingFor,
  movementFor,
  poolsAfterGaining,
  productionActions,
  scoringActions,
  secondaryActions,
  strategicActions,
  tacticalTargets,
  technologyChoices,
} from "./plans";
import {
  closingCardBonus,
  DEFAULT_WEIGHTS,
  evaluate,
  unitWorth,
  Weights,
} from "./value";
import { features } from "./net/features";
import { networkNamed } from "./net/models";
import { CardModel, cardValue, contextOf } from "./cards/model";
import { explorationPick } from "./cards/picks";
import { strategyKind } from "../engine/strategic";
import { Network, predictRaw } from "./net/mlp";
import {
  planCardBonus,
  planProgress,
  planRound,
  planStands,
  RoundPlan,
} from "./planner";

export type ScorerOptions = {
  weights: Weights;
  /** Systems without enemy fleets simulated as tactical action targets each turn. */
  targets: number;
  /** Systems with enemy fleets simulated as attack targets each turn; 0 never attacks. */
  attacks: number;
  /** Retreat from space combats that are likely lost. */
  retreat: boolean;
  /** Vote on agendas by simulating each outcome; otherwise abstain. */
  vote: boolean;
  /** Tokens to fill the fleet and strategy pools to before tactics. */
  tokens: TokenTargets;
  /** Offer and accept commodity swaps; otherwise decline every offer. */
  trade: boolean;
  /** How much the bot wants each strategy card, before trade goods and other bonuses. */
  cards: CardValues;
  /** The space combat odds the bot needs before attacking a fleet. */
  attackOdds: number;
  /**
   * Share of the best follow-up action's gain added to the leading
   * candidates' value: a second ply of lookahead. 0 looks one action ahead.
   */
  followUp: number;
  /** A trained value network to judge positions with, in place of `evaluate`. */
  network?: Network;
  /** The network's share of the value when there is one; the rest is `evaluate`'s. */
  netShare: number;
  /** Share of strategy card picks made at random, to learn what cards are worth. */
  explorePicks: number;
  /** Learned card values to pick strategy cards by, in place of the fixed ranking. */
  cardModel?: CardModel;
  /**
   * Value per point of the round plan's targets, times how near each is to
   * being scored by the status phase (see `planner.ts`). 0 plans nothing.
   */
  plan: number;
  /** Whether objectives paid for at status count in the plan's value: holding back what pays for them. */
  planCosts: boolean;
  /** Card value per point of a plan target a strategy card helps towards, still to go. */
  planCards: number;
  /** Simulate research choices, so that one advancing a plan target can win. */
  planResearch: boolean;
  /**
   * Share of the worst opponent reply's damage taken off the leading
   * candidates: after each, every opponent still acting gets one tactical
   * action against the player's units, and the worst for the player counts.
   * 0 assumes nobody answers.
   */
  replies: number;
  /**
   * Support for the Throne swaps: a point for each side, but the note goes
   * back (and the point with it) if the holder activates a system with the
   * giver's units, so swapping early limits who the bot can attack. The bot
   * is willing to swap from round `supportRound`, or once it has
   * `supportVp` victory points, with a partner no more than `supportLead`
   * points ahead who would not reach the winning total. 99 never swaps.
   */
  supportRound: number;
  supportVp: number;
  supportLead: number;
  /**
   * How strongly research and the systems simulated each turn lean towards
   * objectives the bot could score: wormholes or Mecatol Rex for a secret, a
   * second faction technology. 0 ignores them.
   */
  aim: number;
  /**
   * Added to a strategy card's value, times how much it helps a bot that
   * could win this round (`closingCardBonus`). 0 ignores it.
   */
  closingCards: number;
};

/** The value network the scorer uses unless told otherwise. */
export const DEFAULT_NETWORK = "v4-td-large";

/**
 * The scorer's settings. The network, its share, attack odds, token targets
 * and `planCards` were tuned with the weights (EXPERIMENTS.md, "Automatic
 * tuning"): +0.77 VP per seat against the hand-set weights with the same
 * network at half share.
 */
export const DEFAULT_SCORER: ScorerOptions = {
  weights: DEFAULT_WEIGHTS,
  targets: 8,
  attacks: 3,
  retreat: true,
  vote: true,
  tokens: { fleet: 3, strategy: 2 },
  trade: true,
  cards: CARD_VALUES,
  attackOdds: 0.442,
  followUp: 0,
  network: networkNamed(DEFAULT_NETWORK),
  netShare: 0.227,
  explorePicks: 0,
  plan: 0,
  planCosts: true,
  planCards: 3.82,
  planResearch: false,
  replies: 0,
  supportRound: 5,
  supportVp: 7,
  supportLead: 1,
  aim: 0.904,
  closingCards: 10,
};

/** Steps a simulated tactical action may take before it is abandoned. */
const MAX_SIMULATED_STEPS = 80;
/** Candidates whose follow-up is simulated, when looking two actions ahead. */
const FOLLOW_UP_CANDIDATES = 3;
/** Agenda outcomes simulated when voting; planet elections are narrowed to this many. */
const MAX_VOTE_OUTCOMES = 8;
/** Dice samples averaged for a tactical action that leads to combat. */
const COMBAT_SAMPLES = 4;
/** Candidates whose opponent replies are simulated. */
const REPLY_CANDIDATES = 4;
/** Systems each opponent's reply is chosen from, before keeping those that hit the player. */
const REPLY_SCAN = 8;
/** Technologies simulated for a research prompt, when the bot has a plan. */
const RESEARCH_CANDIDATES = 6;
/** Retreat when the odds of winning a space combat fall below this. */
const RETREAT_ODDS = 0.25;

/** Whether activating a system means a fight: enemy ships, or enemy units on its planets. */
function contested(state: GameState, id: PlayerId, key: SystemKey) {
  const system = state.systems[key];
  return (
    otherShipOwners(system, id).length > 0 ||
    system.planets.some((name) =>
      state.seating.some(
        (other) =>
          other !== id && totalUnits(state.planets[name].units[other]) > 0,
      ),
    )
  );
}

/** Whether the player has ships in a system, or units on its planets. */
function holdsUnitsOf(state: GameState, id: PlayerId, key: SystemKey) {
  const system = state.systems[key];
  return (
    totalUnits(system.space[id]) > 0 ||
    system.planets.some(
      (name) =>
        state.planets[name].controller === id ||
        totalUnits(state.planets[name].units[id]) > 0,
    )
  );
}

/** Whether to retreat from the space combat in a system: only when it is likely lost. */
function shouldRetreat(state: GameState, id: PlayerId, key: SystemKey) {
  const system = state.systems[key];
  const [enemy] = otherShipOwners(system, id);
  if (enemy === undefined) return false;
  const side = (owner: PlayerId) => {
    const group = system.space[owner];
    const units: UnitCounts = {};
    const damaged: UnitCounts = {};
    for (const type of unitTypes(group).filter(isShip)) {
      units[type] = countOf(group, type);
      if (group?.[type]?.damaged) damaged[type] = group[type]!.damaged;
    }
    const player = state.players[owner];
    return {
      faction: player.faction,
      technologies: player.technologies,
      units,
      damaged,
    };
  };
  const odds = spaceCombatOdds(side(id), side(enemy), {
    expansions: state.options.expansions,
  });
  return odds.attackerWins < RETREAT_ODDS;
}

/**
 * A copy of the state to simulate on, without what the player cannot know:
 * the dice no longer match the real game's and every deck is reshuffled, so
 * a simulated draw is a guess. Its log starts empty, as nothing reads it.
 */
function reseeded(state: GameState, salt: number): GameState {
  let rng = (state.rng ^ Math.imul(salt + 1, 0x9e3779b1)) | 0;
  rng = Math.imul(rng ^ (rng >>> 16), 0x85ebca6b) | 0;
  const copy: GameState = { ...state, rng, log: [] };
  const decks = {} as GameState["decks"];
  for (const name of Object.keys(state.decks) as (keyof GameState["decks"])[]) {
    const deck = state.decks[name];
    decks[name] = { draw: shuffle(copy, deck.draw), discard: deck.discard };
  }
  copy.decks = decks;
  return copy;
}

const baselineFor = (state: GameState, seat: PlayerId) => {
  const move = botMove(state);
  return move?.player === seat ? move.action : undefined;
};

export function scorerBot(
  name: string,
  description: string,
  options: Partial<ScorerOptions> = {},
): Bot {
  const {
    weights,
    targets,
    attacks,
    retreat,
    vote,
    tokens,
    trade,
    cards: cardValues,
    attackOdds,
    followUp,
    network,
    netShare,
    explorePicks,
    cardModel,
    plan: planWeight,
    planCosts,
    planCards,
    planResearch,
    replies,
    supportRound,
    supportVp,
    supportLead,
    aim,
    closingCards,
  } = {
    ...DEFAULT_SCORER,
    ...options,
  };
  const planning = planWeight > 0 || planCards > 0 || planResearch;
  /** Each seat's plan for the round, made from the real game, never a simulation. */
  const plans = new Map<PlayerId, RoundPlan>();
  function updatePlan(state: GameState, id: PlayerId) {
    if (!planning) return;
    const current = plans.get(id);
    if (!current || !planStands(state, id, current))
      plans.set(id, planRound(state, id));
  }

  const value = (state: GameState, id: PlayerId) => {
    const plan = planWeight ? plans.get(id) : undefined;
    const planned =
      plan && !state.players[id].eliminated
        ? planWeight * planProgress(state, id, plan, planCosts)
        : 0;
    return planned + baseValue(state, id);
  };

  const baseValue = (state: GameState, id: PlayerId) => {
    if (!network || state.players[id].eliminated) {
      return evaluate(state, id, weights);
    }
    // The network predicts final victory points; weigh them as `evaluate` does.
    let learned = weights.vp * predictRaw(network, features(state, id));
    if (state.winner !== undefined)
      learned += state.winner === id ? 1000 : -100;
    if (netShare === 1) return learned;
    return netShare * learned + (1 - netShare) * evaluate(state, id, weights);
  };

  /** The candidate that scores best once applied, if any is legal. */
  function best(state: GameState, id: PlayerId, actions: GameAction[]) {
    let chosen: GameAction | undefined;
    let top = -Infinity;
    actions.forEach((action, i) => {
      const result = applyAction(reseeded(state, i), id, action);
      if (!result.ok) return;
      const score = value(result.state, id);
      if (score > top) {
        top = score;
        chosen = action;
      }
    });
    return chosen;
  }

  /**
   * The production that looks best without simulating it: the units' worth
   * less the ready resources spent, by the bot's weights.
   */
  function estimateBest(state: GameState, id: PlayerId, actions: GameAction[]) {
    let chosen: GameAction | undefined;
    let top = -Infinity;
    for (const action of actions) {
      if (action.type !== "PRODUCE") continue;
      const worth = action.units.reduce(
        (sum, order) => sum + unitWorth(state, id, order.type) * order.count,
        0,
      );
      const spent = paymentValue(state, action.payment, "resources");
      const score =
        weights.units * worth -
        weights.ready * spent -
        weights.tradeGood * action.payment.tradeGoods;
      if (score > top) {
        top = score;
        chosen = action;
      }
    }
    return chosen;
  }

  function firstLegal(state: GameState, id: PlayerId, actions: GameAction[]) {
    return actions.find((action) => applyAction(state, id, action).ok);
  }

  function answer(
    state: GameState,
    id: PlayerId,
    prompt: Prompt,
    simulated: boolean,
  ): GameAction | undefined {
    switch (prompt.kind) {
      case "vote":
        return (
          (simulated || !vote ? undefined : chooseVote(state, id)) ??
          baselineFor(state, id)
        );
      case "chooseSecret":
        return {
          type: "CHOOSE_SECRET",
          keep: chooseSecret(state, id, prompt.options),
        };
      case "returnSecret": {
        // Give back the secret furthest from being scored.
        const [worst] = [...state.players[id].secretObjectives].sort(
          (a, b) => secretScore(state, id, a) - secretScore(state, id, b),
        );
        return worst
          ? { type: "RETURN_SECRET", objective: worst }
          : baselineFor(state, id);
      }
      case "scoreObjectives":
        return firstLegal(state, id, scoringActions(state, id));
      case "redistribute":
        return {
          type: "REDISTRIBUTE",
          pools: poolsAfterGaining(state, id, prompt.gained, tokens),
        };
      case "secondary":
        return best(
          state,
          id,
          secondaryActions(state, id, prompt, tokens, aim),
        );
      case "announceRetreat":
        if (
          retreat &&
          !prompt.required &&
          prompt.options.length > 0 &&
          shouldRetreat(state, id, prompt.system)
        ) {
          return { type: "ANNOUNCE_RETREAT", to: prompt.options[0] };
        }
        return baselineFor(state, id);
      case "research":
        // With a plan, simulate the likeliest choices: one may advance a target.
        if (planResearch && prompt.count === 1 && !simulated) {
          const chosen = best(
            state,
            id,
            technologyChoices(state, id, aim)
              .slice(0, RESEARCH_CANDIDATES)
              .map((technology) => ({
                type: "RESEARCH",
                promptId: prompt.id,
                research: [{ technology }],
              })),
          );
          if (chosen) return chosen;
        }
        return {
          type: "RESEARCH",
          promptId: prompt.id,
          research: technologyChoices(state, id, aim)
            .slice(0, prompt.count)
            .map((technology) => ({ technology })),
        };
      default:
        return baselineFor(state, id);
    }
  }

  /** The next step of the player's own tactical action. */
  function tacticalStep(
    state: GameState,
    id: PlayerId,
    simulated: boolean,
  ): GameAction | undefined {
    switch (state.tactical!.step) {
      case "movement":
        return movementFor(state, id, attackOdds);
      case "bombardment":
        return { type: "BOMBARD", targets: [] };
      case "commit":
        return landingFor(state, id);
      case "production":
        // Inside a simulation, estimate rather than trying every bundle.
        return simulated
          ? estimateBest(state, id, productionActions(state, id))
          : best(state, id, productionActions(state, id));
      default:
        return baselineFor(state, id);
    }
  }

  /**
   * How to vote on the agenda: every ready planet for the outcome whose
   * result scores best, or abstaining, simulated to the agenda's resolution.
   * Planets exhausted to vote are readied after the agenda phase, so votes
   * are nearly free.
   */
  function chooseVote(state: GameState, id: PlayerId): GameAction | undefined {
    const card = state.agenda?.card;
    if (!card) return undefined;
    const planets = controlledPlanets(state, id)
      .filter((p) => !p.exhausted && planetInfluence(state, p.name) > 0)
      .map((p) => p.name);
    const abstain: GameAction = { type: "CAST_VOTES", planets: [] };
    if (planets.length === 0) return abstain;
    const candidates = [
      abstain,
      ...voteOutcomes(state, id, card).map(
        (outcome): GameAction => ({ type: "CAST_VOTES", outcome, planets }),
      ),
    ];
    let chosen: GameAction = abstain;
    let top = -Infinity;
    candidates.forEach((action, i) => {
      const score = playOutAgenda(state, id, action, i);
      if (score !== undefined && score > top) {
        top = score;
        chosen = action;
      }
    });
    return chosen;
  }

  function playOutAgenda(
    state: GameState,
    id: PlayerId,
    vote: GameAction,
    salt: number,
  ) {
    const number = state.agenda!.number;
    const voted = applyAction(reseeded(state, salt), id, vote);
    if (!voted.ok) return undefined;
    let current = voted.state;
    for (let step = 0; step < MAX_SIMULATED_STEPS; step++) {
      if (current.phase !== "agenda" || current.agenda?.number !== number)
        break;
      if (
        current.agenda.result !== undefined &&
        openPrompts(current).length === 0
      )
        break;
      const [prompt] = openPrompts(current);
      const who = prompt?.player ?? current.activePlayer;
      if (who === undefined) break;
      let action = who === id ? react(current, id, true) : undefined;
      action ??= botMove(current)?.action;
      if (!action) break;
      const result = applyAction(current, who, action);
      if (!result.ok) return undefined;
      current = result.state;
    }
    return value(current, id);
  }

  /** Everything but the choice of what to do with a turn, which needs lookahead. */
  function react(
    state: GameState,
    id: PlayerId,
    simulated = false,
  ): GameAction | undefined {
    const [prompt] = openPrompts(state);
    if (prompt)
      return prompt.player === id
        ? answer(state, id, prompt, simulated)
        : undefined;
    if (state.activePlayer !== id) return undefined;
    if (state.phase === "action" && state.tactical)
      return tacticalStep(state, id, simulated);
    return undefined;
  }

  /**
   * Plays a tactical action against a system out to its end; the value
   * reached, averaged over several dice samples when there is a fight.
   */
  function simulateTactical(state: GameState, id: PlayerId, target: SystemKey) {
    const samples = contested(state, id, target) ? COMBAT_SAMPLES : 1;
    let total = 0;
    let end: GameState | undefined;
    for (let sample = 0; sample < samples; sample++) {
      const result = playOut(state, id, target, target * 31 + sample);
      if (!result) return undefined;
      total += result.score;
      end ??= result.state;
    }
    return { score: total / samples, end: end! };
  }

  /**
   * How much more the player could gain with one more action from a
   * position, as if it were their next turn and nobody else had moved:
   * credit for setting up what one action alone cannot reach.
   */
  function followUpGain(end: GameState, id: PlayerId) {
    if (end.phase !== "action" || end.players[id].pools.tactic <= 0) return 0;
    const next = immer(end, (draft) => {
      draft.activePlayer = id;
      draft.actionsThisTurn = 0;
      draft.prompts = [];
      draft.pending = undefined;
      draft.tactical = undefined;
      draft.strategic = undefined;
      draft.transactions = [];
    });
    const base = value(next, id);
    let best = base;
    for (const target of tacticalTargets(
      next,
      id,
      targets,
      attacks,
      attackOdds,
      aim,
    )) {
      const result = simulateTactical(next, id, target);
      if (result && result.score > best) best = result.score;
    }
    return best - base;
  }

  /**
   * How much the worst single tactical action an opponent could answer with
   * would cost the player, from a position: each opponent still acting
   * attacks its likeliest target among systems holding the player's units.
   */
  function replyLoss(end: GameState, id: PlayerId, salt: number) {
    if (end.phase !== "action") return 0;
    const base = value(end, id);
    let worst = base;
    for (const opponent of end.seating) {
      if (opponent === id) continue;
      const player = end.players[opponent];
      if (player.passed || player.eliminated || player.pools.tactic <= 0)
        continue;
      const turn = immer(end, (draft) => {
        draft.activePlayer = opponent;
        draft.actionsThisTurn = 0;
        draft.prompts = [];
        draft.pending = undefined;
        draft.tactical = undefined;
        draft.strategic = undefined;
        draft.transactions = [];
      });
      const target = tacticalTargets(
        turn,
        opponent,
        REPLY_SCAN,
        attacks,
        attackOdds,
        aim,
      ).find((key) => holdsUnitsOf(turn, id, key));
      if (target === undefined) continue;
      const result = playOut(turn, opponent, target, salt + opponent * 101);
      if (result) worst = Math.min(worst, value(result.state, id));
    }
    return base - worst;
  }

  function playOut(
    state: GameState,
    id: PlayerId,
    target: SystemKey,
    salt: number,
  ): { score: number; state: GameState } | undefined {
    let current = reseeded(state, salt);
    const activated = applyAction(current, id, {
      type: "ACTIVATE_SYSTEM",
      system: target,
    });
    if (!activated.ok) return undefined;
    current = activated.state;
    for (let step = 0; step < MAX_SIMULATED_STEPS; step++) {
      if (current.phase === "finished") break;
      // Stop once the action is over: reaction windows after it rarely change much.
      if (!current.tactical) break;
      const [prompt] = openPrompts(current);
      const who = prompt?.player ?? current.activePlayer;
      if (who === undefined) break;
      let action = who === id ? react(current, id, true) : undefined;
      action ??= botMove(current)?.action;
      if (!action) break;
      let result = applyAction(current, who, action);
      if (!result.ok) {
        const fallback = botMove(current);
        if (!fallback) return undefined;
        result = applyAction(current, fallback.player, fallback.action);
        if (!result.ok) return undefined;
      }
      current = result.state;
    }
    return { score: value(current, id), state: current };
  }

  /** Partners offered a trade this round, by seat, so a refusal is not repeated. */
  const offered = new Map<
    PlayerId,
    { round: number; partners: Set<PlayerId> }
  >();

  /**
   * A commodity swap worth offering a neighbour: both sides' commodities
   * become trade goods when they change hands, so it helps both. Offered
   * only when it raises the player's value and, by the same weights, the
   * partner's too: a guess that they accept. The partner's side is judged
   * from what is public, their commodities and trade goods.
   */
  function tradeOffer(state: GameState, id: PlayerId): GameAction | undefined {
    let record = offered.get(id);
    if (!record || record.round !== state.round) {
      record = { round: state.round, partners: new Set() };
      offered.set(id, record);
    }
    const mine = state.players[id].commodities;
    let chosen: GameAction | undefined;
    let top = 0;
    for (const partner of state.seating) {
      if (partner === id || record.partners.has(partner)) continue;
      if (state.tradedWith.includes(partner)) continue;
      const theirs = state.players[partner].commodities;
      if (mine === 0 && theirs === 0) continue;
      const offer: GameAction = {
        type: "PROPOSE_TRANSACTION",
        to: partner,
        give: { commodities: mine },
        receive: { commodities: theirs },
      };
      const proposed = applyAction(state, id, offer);
      if (!proposed.ok) continue;
      const transaction = proposed.state.transactions.at(-1)!;
      const accepted = applyAction(proposed.state, partner, {
        type: "ANSWER_TRANSACTION",
        transaction: transaction.id,
        accept: true,
      });
      if (!accepted.ok) continue;
      const gain = value(accepted.state, id) - value(state, id);
      const theirGain = weights.tradeGood * mine - weights.commodity * theirs;
      if (gain > top && theirGain > 0) {
        top = gain;
        chosen = offer;
      }
    }
    if (chosen?.type === "PROPOSE_TRANSACTION") record.partners.add(chosen.to);
    return chosen;
  }

  /** Whether the player would swap Support for the Throne with a partner now. */
  function swapsSupportWith(state: GameState, id: PlayerId, partner: PlayerId) {
    const vp = victoryPoints(state, id);
    const theirs = victoryPoints(state, partner);
    const holds = (who: PlayerId) =>
      state.players[who].promissoryNotes.some(
        (n) => n.id === "sftt" && n.owner === who,
      );
    return (
      (state.round >= supportRound || vp >= supportVp) &&
      holds(id) &&
      holds(partner) &&
      theirs + 1 < state.options.victoryPoints &&
      theirs <= vp + supportLead
    );
  }

  /** Partners offered a swap this round, by seat, so a refusal is not repeated. */
  const supportOffered = new Map<
    PlayerId,
    { round: number; partners: Set<PlayerId> }
  >();

  /**
   * A Support for the Throne swap to offer, with the partner furthest
   * behind among those the player would swap with: the one least likely to
   * win with the point.
   */
  function supportOffer(
    state: GameState,
    id: PlayerId,
  ): GameAction | undefined {
    let record = supportOffered.get(id);
    if (!record || record.round !== state.round) {
      record = { round: state.round, partners: new Set() };
      supportOffered.set(id, record);
    }
    let chosen: (GameAction & { type: "PROPOSE_TRANSACTION" }) | undefined;
    let lowest = Infinity;
    for (const partner of state.seating) {
      if (partner === id || record.partners.has(partner)) continue;
      if (
        state.players[partner].eliminated ||
        state.tradedWith.includes(partner)
      )
        continue;
      if (!swapsSupportWith(state, id, partner)) continue;
      const offer: GameAction & { type: "PROPOSE_TRANSACTION" } = {
        type: "PROPOSE_TRANSACTION",
        to: partner,
        give: { promissoryNotes: [{ id: "sftt", owner: id }] },
        receive: { promissoryNotes: [{ id: "sftt", owner: partner }] },
      };
      if (!applyAction(state, id, offer).ok) continue;
      const theirs = victoryPoints(state, partner);
      if (theirs < lowest) {
        lowest = theirs;
        chosen = offer;
      }
    }
    if (chosen) record.partners.add(chosen.to);
    return chosen;
  }

  /** Accepts an offer that raises the player's value. */
  function answerOffer(state: GameState, id: PlayerId): GameAction | undefined {
    const offer = state.transactions.find((t) => t.to === id);
    if (!offer) return undefined;
    const answer = (accept: boolean): GameAction => ({
      type: "ANSWER_TRANSACTION",
      transaction: offer.id,
      accept,
    });
    // Giving away its own Support for the Throne only on its own terms.
    const givesSupport = (offer.receive.promissoryNotes ?? []).some(
      (n) => n.id === "sftt" && n.owner === id,
    );
    if (givesSupport && !swapsSupportWith(state, id, offer.from))
      return answer(false);
    if (!trade && !givesSupport) return answer(false);
    const accepted = applyAction(state, id, answer(true));
    return answer(accepted.ok && value(accepted.state, id) > value(state, id));
  }

  /** The player's action for this turn: the best tactical or strategic action, or passing. */
  function chooseAction(state: GameState, id: PlayerId): GameAction {
    if (state.actionsThisTurn > 0) return { type: "END_TURN" };
    const swap = supportOffer(state, id);
    if (swap) return swap;
    if (trade) {
      const offer = tradeOffer(state, id);
      if (offer) return offer;
    }
    const player = state.players[id];
    const strategic = strategicActions(state, id, tokens, aim);
    const mustUseCard = player.strategyCards.some((card) => !card.exhausted);

    type Candidate = { action: GameAction; score: number; end?: GameState };
    const candidates: Candidate[] = [];
    // Passing ends the player's actions for the round: no follow-up.
    if (!mustUseCard)
      candidates.push({ action: { type: "PASS" }, score: value(state, id) });
    strategic.forEach((action, i) => {
      const result = applyAction(reseeded(state, i), id, action);
      if (result.ok) {
        candidates.push({
          action,
          score: value(result.state, id),
          end: result.state,
        });
      }
    });
    if (player.pools.tactic > 0) {
      for (const target of tacticalTargets(
        state,
        id,
        targets,
        attacks,
        attackOdds,
        aim,
      )) {
        const result = simulateTactical(state, id, target);
        if (result) {
          candidates.push({
            action: { type: "ACTIVATE_SYSTEM", system: target },
            score: result.score,
            end: result.end,
          });
        }
      }
    }
    if (followUp > 0) {
      const leaders = candidates
        .filter((c) => c.end)
        .sort((a, b) => b.score - a.score)
        .slice(0, FOLLOW_UP_CANDIDATES);
      for (const candidate of leaders) {
        candidate.score += followUp * followUpGain(candidate.end!, id);
      }
    }
    if (replies > 0) {
      const leaders = [...candidates]
        .sort((a, b) => b.score - a.score)
        .slice(0, REPLY_CANDIDATES);
      leaders.forEach((candidate, i) => {
        candidate.score -=
          replies * replyLoss(candidate.end ?? state, id, 7919 * (i + 1));
      });
    }
    let chosen: Candidate | undefined;
    for (const candidate of candidates) {
      if (!chosen || candidate.score > chosen.score) chosen = candidate;
    }
    return chosen?.action ?? baselineFor(state, id) ?? { type: "PASS" };
  }

  return {
    name,
    description,
    decide(state, seat) {
      updatePlan(state, seat);
      const [prompt] = openPrompts(state);
      if (!prompt && state.transactions.some((t) => t.to === seat)) {
        return answerOffer(state, seat);
      }
      if (prompt || state.tactical)
        return react(state, seat) ?? baselineFor(state, seat);
      if (state.activePlayer !== seat) return undefined;
      if (state.phase === "strategy") {
        const explored = explorationPick(state, seat, explorePicks);
        if (explored) return { type: "PICK_STRATEGY_CARD", card: explored };
        const cards = availableStrategyCards(state);
        const context =
          cardModel && contextOf(cardModel, features(state, seat));
        const faction = state.players[seat].faction;
        const plan = planCards ? plans.get(seat) : undefined;
        const planned = (card: string) =>
          plan
            ? planCards * planCardBonus(state, seat, plan, strategyKind(card))
            : 0;
        return {
          type: "PICK_STRATEGY_CARD",
          card: cards
            .map((card) => ({
              card,
              score:
                (cardModel && context
                  ? cardValue(
                      cardModel,
                      context,
                      faction,
                      strategyKind(card),
                      state.strategyCardBonus[card] ?? 0,
                    )
                  : cardPreference(state, seat, card, cardValues)) +
                planned(card) +
                (closingCards
                  ? closingCards * closingCardBonus(state, seat, card)
                  : 0),
            }))
            .sort((a, b) => b.score - a.score)[0].card,
        };
      }
      if (state.phase === "action") return chooseAction(state, seat);
      return baselineFor(state, seat);
    },
  };
}

/** Outcomes worth simulating a vote for: all of them, or for planet elections the likeliest to matter. */
function voteOutcomes(state: GameState, id: PlayerId, card: string): string[] {
  const outcomes = agendaOutcomes(state, card);
  if (outcomes.length <= MAX_VOTE_OUTCOMES) return outcomes;
  // Planet elections: the player's own best planets, then everyone else's.
  const worth = (name: string) =>
    planetResources(state, name) + planetInfluence(state, name);
  const planets = outcomes.filter((o) => state.planets[o]);
  const mine = planets
    .filter((name) => state.planets[name].controller === id)
    .sort((a, b) => worth(b) - worth(a));
  const theirs = planets
    .filter((name) => state.planets[name].controller !== id)
    .sort((a, b) => worth(b) - worth(a));
  return [
    ...mine.slice(0, MAX_VOTE_OUTCOMES / 2),
    ...theirs.slice(0, MAX_VOTE_OUTCOMES / 2),
  ];
}

/** The secret objective the player is furthest towards, preferring ones scored in the status phase. */
function chooseSecret(state: GameState, id: PlayerId, options: string[]) {
  return [...options].sort(
    (a, b) => secretScore(state, id, b) - secretScore(state, id, a),
  )[0];
}

/** How promising a secret objective is: scored in the status phase, and progress towards it. */
function secretScore(state: GameState, id: PlayerId, objective: string) {
  const progress = objectiveProgress(state, id, objective);
  return (
    (objectivesById[objective]?.phase === "status" ? 1 : 0) +
    (progress ? Math.min(1, progress.have / progress.need) : 0)
  );
}
