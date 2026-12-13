/**
 * Plays bots against each other and measures how they do. Each seed is played
 * once per rotation of the lineup, so every bot sits in every seat (and plays
 * every faction) equally often and seat advantage cancels out.
 */
import { FactionId, PlayerId } from "~/types";
import { GameAction } from "../actions";
import { factionSetups, objectivesById } from "../data";
import { ActionResult, applyAction } from "../engine";
import { scoredObjectives, victoryPoints } from "../engine/control";
import { openPrompts } from "../engine/helpers";
import { botMove, TEST_FACTIONS, testGame } from "../engine/testing";
import { draftedMap } from "./maps";
import { RecordedMove } from "../history";
import { GameState } from "../types";
import { botNamed } from "./bots";

export type ArenaOptions = {
  /** Victory points needed to win. */
  victoryPoints: number;
  /** Moves after which an unfinished game is abandoned. */
  maxMoves: number;
  /** Keep every move, so the game can be replayed. */
  saveMoves: boolean;
  /**
   * Which factions sit down: "test", the six test factions in rotation, or
   * "all", six of the base game's seventeen drawn by the seed. Either way a
   * seed's factions are the same in every rotation.
   */
  factions?: FactionPool;
  /**
   * The board: "drafted", a balanced Milty map drawn by the seed (the
   * default), or "fixed", the one test map every game used before.
   */
  maps?: MapPool;
};

export type FactionPool = "test" | "all";
export type MapPool = "drafted" | "fixed";

export const DEFAULT_OPTIONS: ArenaOptions = {
  victoryPoints: 10,
  maxMoves: 20_000,
  saveMoves: false,
};

export type GameJob = {
  seed: number;
  rotation: number;
  /** The bot in each seat, by player id. */
  lineup: string[];
};

export type SeatResult = {
  seat: PlayerId;
  bot: string;
  faction: FactionId;
  vp: number;
  won: boolean;
  /** Victory points at the end of each round, from round 1. */
  vpByRound: number[];
  objectives: number;
  /** Where the final victory points came from. */
  sources: PointSources;
  /** The round the seat first held another player's Support for the Throne. */
  supportRound?: number;
  planets: number;
  decisions: number;
  /** Decisions the bot failed to make, which the baseline made instead. */
  fallbacks: number;
  decideMs: number;
  /**
   * How often the seat made each kind of move, fallbacks included; declining
   * to retreat or to land is not counted.
   */
  actions: Partial<Record<GameAction["type"], number>>;
};

export type PointSources = {
  /** Points from public objectives. */
  publics: number;
  /** Points from secret objectives. */
  secrets: number;
  /** Points from other players' Support for the Throne in the play area. */
  support: number;
  /** Everything else: custodians, Imperial on Mecatol Rex, agendas, relics. */
  other: number;
};

/** Where a player's victory points come from. */
export function pointSources(state: GameState, id: PlayerId): PointSources {
  const publics = state.publicObjectives
    .filter((o) => o.scoredBy.includes(id))
    .reduce((sum, o) => sum + (objectivesById[o.id]?.points ?? 0), 0);
  const secrets = state.players[id].scoredSecrets.reduce(
    (sum, secret) => sum + (objectivesById[secret]?.points ?? 1),
    0,
  );
  const support = heldSupport(state, id);
  return {
    publics,
    secrets,
    support,
    other: victoryPoints(state, id) - publics - secrets - support,
  };
}

const heldSupport = (state: GameState, id: PlayerId) =>
  state.players[id].promissoryNotesInPlay.filter((n) => n.id === "sftt").length;

export type EndReason =
  /** Someone reached the victory point goal. */
  | "victory"
  /** The public objectives ran out, and the leader won (LRR 61.15). */
  | "objectives"
  | "moveLimit"
  /** No one could make a legal move. */
  | "stalled";

export type GameResult = GameJob & {
  endReason: EndReason;
  rounds: number;
  moves: number;
  winner?: PlayerId;
  ms: number;
  seats: SeatResult[];
  /** The first few fallback reasons, to show what went wrong. */
  errors: string[];
  recorded?: RecordedMove[];
};

const SEATS = TEST_FACTIONS.length;
const MAX_ERRORS = 10;

/** Every game to play: each seed once per rotation of the bots around the table. */
export function schedule(botNames: string[], seeds: number[]): GameJob[] {
  const rotations = botNames.length;
  return seeds.flatMap((seed) =>
    Array.from({ length: rotations }, (_, rotation) => ({
      seed,
      rotation,
      lineup: Array.from(
        { length: SEATS },
        (_, seat) => botNames[(seat + rotation) % botNames.length],
      ),
    })),
  );
}

/** Factions by seat for a seed; the same in every rotation, so only the bots move. */
/** Every faction in the base game, which is what the arena plays. */
export const BASE_FACTIONS: FactionId[] = [
  ...new Set(
    factionSetups.filter((s) => s.source === "base").map((s) => s.faction),
  ),
];

export function factionsFor(
  seed: number,
  pool: FactionPool = "test",
): FactionId[] {
  if (pool === "all") {
    // A seeded shuffle, so the seed alone decides who plays.
    let s = (seed * 2654435761) | 0 || 1;
    const random = () => {
      s ^= s << 13;
      s ^= s >>> 17;
      s ^= s << 5;
      return (s >>> 0) / 4294967296;
    };
    const factions = [...BASE_FACTIONS];
    for (let i = factions.length - 1; i > 0; i--) {
      const j = Math.floor(random() * (i + 1));
      [factions[i], factions[j]] = [factions[j], factions[i]];
    }
    return factions.slice(0, TEST_FACTIONS.length);
  }
  const shift = seed % TEST_FACTIONS.length;
  return [...TEST_FACTIONS.slice(shift), ...TEST_FACTIONS.slice(0, shift)];
}

/** Whether a move is worth tallying: declining to retreat, land or trade is not. */
const counts = (action: GameAction) =>
  !(action.type === "ANNOUNCE_RETREAT" && action.to === undefined) &&
  !(action.type === "COMMIT_GROUND_FORCES" && action.landings.length === 0) &&
  !(action.type === "ANSWER_TRANSACTION" && !action.accept);

/** The player the game is waiting on, if any. */
export function waitingOn(state: GameState): PlayerId | undefined {
  if (state.phase === "finished") return undefined;
  return (
    openPrompts(state)[0]?.player ??
    // Offers wait on whoever they were made to.
    state.transactions[0]?.to ??
    state.activePlayer
  );
}

/** Turning down the open offer to a player, for bots that do not answer offers. */
function declineOffer(
  state: GameState,
  seat: PlayerId,
): GameAction | undefined {
  if (openPrompts(state).length > 0) return undefined;
  const offer = state.transactions.find((t) => t.to === seat);
  return (
    offer && {
      type: "ANSWER_TRANSACTION",
      transaction: offer.id,
      accept: false,
    }
  );
}

export async function playGame(
  job: GameJob,
  options: ArenaOptions = DEFAULT_OPTIONS,
  /** Sees every position reached, after each move, with the moves so far. */
  observe?: (
    state: GameState,
    moves: number,
    move: { player: PlayerId; action: GameAction },
  ) => void,
): Promise<GameResult> {
  const started = performance.now();
  const factions = factionsFor(job.seed, options.factions);
  let state = testGame({
    seed: job.seed,
    factions,
    victoryPoints: options.victoryPoints,
    map: options.maps === "fixed" ? undefined : draftedMap(job.seed),
  });
  const lineup = job.lineup.map(botNamed);
  const stats = lineup.map(() => ({
    decisions: 0,
    fallbacks: 0,
    decideMs: 0,
    actions: {} as SeatResult["actions"],
  }));
  const vpByRound: number[][] = lineup.map(() => []);
  const supportRound: (number | undefined)[] = lineup.map(() => undefined);
  const errors: string[] = [];
  const recorded: RecordedMove[] = [];
  let moves = 0;
  let endReason: EndReason | undefined;

  const noteError = (text: string) => {
    if (errors.length < MAX_ERRORS) errors.push(text);
  };

  while (state.phase !== "finished") {
    if (moves >= options.maxMoves) {
      endReason = "moveLimit";
      break;
    }
    const seat = waitingOn(state);
    if (seat === undefined) {
      endReason = "stalled";
      break;
    }
    const bot = lineup[seat];
    const stat = stats[seat];
    stat.decisions++;

    const before = performance.now();
    let action: GameAction | undefined;
    try {
      action = await bot.decide(state, seat);
    } catch (error) {
      noteError(
        `${bot.name} (seat ${seat}) threw: ${(error as Error).message}`,
      );
    }
    stat.decideMs += performance.now() - before;

    let player = seat;
    let result: ActionResult | undefined = action
      ? applyAction(state, seat, action)
      : undefined;
    // A bot that does not answer an offer turns it down; that is not a fallback.
    const decline = !result?.ok ? declineOffer(state, seat) : undefined;
    if (decline) {
      action = decline;
      result = applyAction(state, seat, decline);
    }
    if (!result?.ok) {
      stat.fallbacks++;
      noteError(
        result
          ? `${bot.name} (seat ${seat}) ${action!.type} rejected: ${result.error}`
          : `${bot.name} (seat ${seat}) had no move in ${state.phase}`,
      );
      const fallback = botMove(state);
      if (fallback) {
        player = fallback.player;
        action = fallback.action;
        result = applyAction(state, player, action);
      }
    }
    if (!result?.ok) {
      endReason = "stalled";
      break;
    }

    state = result.state;
    if (counts(action!)) {
      const tally = stats[player].actions;
      tally[action!.type] = (tally[action!.type] ?? 0) + 1;
    }
    moves++;
    observe?.(state, moves, { player, action: action! });
    if (options.saveMoves) {
      recorded.push({ version: state.version, player, action: action! });
    }
    if (state.round >= 1) {
      for (const id of state.seating) {
        vpByRound[id][state.round - 1] = victoryPoints(state, id);
        if (supportRound[id] === undefined && heldSupport(state, id) > 0)
          supportRound[id] = state.round;
      }
    }
  }

  const winner = state.winner;
  if (!endReason) {
    endReason =
      winner !== undefined &&
      victoryPoints(state, winner) >= options.victoryPoints
        ? "victory"
        : "objectives";
  }

  return {
    ...job,
    endReason,
    rounds: state.round,
    moves,
    winner,
    ms: performance.now() - started,
    errors,
    recorded: options.saveMoves ? recorded : undefined,
    seats: job.lineup.map((bot, id) => ({
      seat: id,
      bot,
      faction: factions[id],
      vp: victoryPoints(state, id),
      won: winner === id,
      vpByRound: fillGaps(vpByRound[id]),
      objectives: scoredObjectives(state, id),
      sources: pointSources(state, id),
      supportRound: supportRound[id],
      planets: Object.values(state.planets).filter((p) => p.controller === id)
        .length,
      ...stats[id],
    })),
  };
}

/** Rounds in which no move was made keep the score from the round before. */
function fillGaps(values: number[]): number[] {
  let last = 0;
  return Array.from(values, (value) => (last = value ?? last));
}

// --- Summaries ---------------------------------------------------------------

export type BotSummary = {
  bot: string;
  /** Seats played, across all games. */
  seats: number;
  wins: number;
  winRate: number;
  /** Win rate of a bot no better than the table: one seat in six. */
  fairWinRate: number;
  meanVp: number;
  vpStdErr: number;
  /** Mean victory points at the end of each round; finished games carry their final score forward. */
  meanVpByRound: number[];
  meanObjectives: number;
  meanSources: PointSources;
  /** Share of seats that held someone's Support for the Throne by the end. */
  supportShare: number;
  /** Mean round in which seats that got one first held a Support for the Throne. */
  meanSupportRound: number;
  meanPlanets: number;
  /** Mean moves of each kind per seat. */
  meanActions: Partial<Record<GameAction["type"], number>>;
  fallbackRate: number;
  msPerDecision: number;
};

export type Comparison = {
  a: string;
  b: string;
  /** Games in which both bots were seated. */
  games: number;
  /** Seeds whose games both bots were seated in. */
  seeds: number;
  /**
   * Mean over seeds of (a's mean VP − b's mean VP), each seed's difference
   * averaged over its rotations. A seed's rotations seat each bot in every
   * chair of the same map and factions, so pairing by seed cancels how
   * strong those factions and chairs are: 1.65× less variance than treating
   * games as independent, measured on 300 games.
   */
  vpDiff: number;
  stdErr: number;
};

export type Summary = {
  games: number;
  endReasons: Record<EndReason, number>;
  meanRounds: number;
  meanMoves: number;
  meanGameMs: number;
  bots: BotSummary[];
  comparisons: Comparison[];
  pace: Pace;
};

/** How fast games are won, whoever wins them. */
export type Pace = {
  /** The leader's mean victory points at the end of each round, from round 1. */
  leaderByRound: number[];
  /** Share of games won outright by the end of each round, from round 1. */
  wonByRound: number[];
  /** Where the winners' points came from, on average. */
  winnerSources: PointSources;
};

const meanSources = (list: PointSources[]): PointSources => ({
  publics: mean(list.map((s) => s.publics)),
  secrets: mean(list.map((s) => s.secrets)),
  support: mean(list.map((s) => s.support)),
  other: mean(list.map((s) => s.other)),
});

export function pace(games: GameResult[]): Pace {
  const maxRound = Math.max(0, ...games.map((g) => g.rounds));
  return {
    leaderByRound: Array.from({ length: maxRound }, (_, round) =>
      mean(
        games.map((g) =>
          Math.max(...g.seats.map((s) => s.vpByRound[round] ?? s.vp)),
        ),
      ),
    ),
    wonByRound: Array.from({ length: maxRound }, (_, round) =>
      mean(
        games.map((g) =>
          g.endReason === "victory" && g.rounds <= round + 1 ? 1 : 0,
        ),
      ),
    ),
    winnerSources: meanSources(
      games.flatMap((g) => g.seats.filter((s) => s.won).map((s) => s.sources)),
    ),
  };
}

const mean = (values: number[]) =>
  values.length ? values.reduce((a, b) => a + b, 0) / values.length : 0;

function stdErr(values: number[]) {
  if (values.length < 2) return 0;
  const m = mean(values);
  const variance =
    values.reduce((sum, v) => sum + (v - m) ** 2, 0) / (values.length - 1);
  return Math.sqrt(variance / values.length);
}

/** How much better `a` did than `b`, paired by seed. */
export function compare(games: GameResult[], a: string, b: string): Comparison {
  const bySeed = new Map<number, number[]>();
  let count = 0;
  for (const g of games) {
    if (!g.lineup.includes(a) || !g.lineup.includes(b)) continue;
    const diff =
      mean(g.seats.filter((s) => s.bot === a).map((s) => s.vp)) -
      mean(g.seats.filter((s) => s.bot === b).map((s) => s.vp));
    bySeed.set(g.seed, [...(bySeed.get(g.seed) ?? []), diff]);
    count++;
  }
  const diffs = [...bySeed.values()].map(mean);
  return {
    a,
    b,
    games: count,
    seeds: diffs.length,
    vpDiff: mean(diffs),
    stdErr: stdErr(diffs),
  };
}

export function summarize(games: GameResult[]): Summary {
  const names = [...new Set(games.flatMap((g) => g.lineup))];
  const maxRound = Math.max(0, ...games.map((g) => g.rounds));
  const endReasons: Record<EndReason, number> = {
    victory: 0,
    objectives: 0,
    moveLimit: 0,
    stalled: 0,
  };
  for (const game of games) endReasons[game.endReason]++;

  const bots = names.map((bot): BotSummary => {
    const seats = games.flatMap((g) => g.seats.filter((s) => s.bot === bot));
    const vps = seats.map((s) => s.vp);
    const decisions = seats.reduce((sum, s) => sum + s.decisions, 0);
    const wins = seats.filter((s) => s.won).length;
    return {
      bot,
      seats: seats.length,
      wins,
      winRate: seats.length ? wins / seats.length : 0,
      fairWinRate: 1 / SEATS,
      meanVp: mean(vps),
      vpStdErr: stdErr(vps),
      meanVpByRound: Array.from({ length: maxRound }, (_, round) =>
        mean(seats.map((s) => s.vpByRound[round] ?? s.vp)),
      ),
      meanObjectives: mean(seats.map((s) => s.objectives)),
      meanSources: meanSources(seats.map((s) => s.sources)),
      supportShare: mean(
        seats.map((s) => (s.supportRound !== undefined ? 1 : 0)),
      ),
      meanSupportRound: mean(
        seats.flatMap((s) =>
          s.supportRound !== undefined ? [s.supportRound] : [],
        ),
      ),
      meanPlanets: mean(seats.map((s) => s.planets)),
      meanActions: Object.fromEntries(
        [...new Set(seats.flatMap((s) => Object.keys(s.actions)))].map(
          (type) => [
            type,
            mean(seats.map((s) => s.actions[type as GameAction["type"]] ?? 0)),
          ],
        ),
      ),
      fallbackRate: decisions
        ? seats.reduce((sum, s) => sum + s.fallbacks, 0) / decisions
        : 0,
      msPerDecision: decisions
        ? seats.reduce((sum, s) => sum + s.decideMs, 0) / decisions
        : 0,
    };
  });

  const comparisons: Comparison[] = [];
  for (let i = 0; i < names.length; i++) {
    for (let j = i + 1; j < names.length; j++) {
      const [a, b] = [names[i], names[j]];
      comparisons.push(compare(games, a, b));
    }
  }

  return {
    games: games.length,
    endReasons,
    meanRounds: mean(games.map((g) => g.rounds)),
    meanMoves: mean(games.map((g) => g.moves)),
    meanGameMs: mean(games.map((g) => g.ms)),
    bots,
    comparisons,
    pace: pace(games),
  };
}
