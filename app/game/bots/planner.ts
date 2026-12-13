/**
 * The round planner. A player scores at most one public and one secret
 * objective in each status phase, so at the start of a round the bot commits
 * to the public and the secret it is closest to, and values positions by how
 * near they are to scoring those two by the status phase.
 *
 * The plan judges a cost the way the status phase does: from ready planets and
 * trade goods. `evaluate` counts exhausted planets too, so that growing the
 * economy is rewarded; on its own it lets the bot spend, during the round,
 * the influence it needed to score.
 */
import { PlayerId } from "~/types";
import { objectivesById } from "../data";
import {
  controlledPlanets,
  planetInfluence,
  planetResources,
} from "../engine/board";
import { objectiveStatus } from "../engine/objectives";
import { StrategyKind } from "../engine/strategic";
import { GameState } from "../types";
import { objectiveOutlook } from "./value";

export type RoundPlan = {
  round: number;
  /** The public and the secret objective aimed for, either possibly missing. */
  targets: string[];
};

type Cost = NonNullable<ReturnType<typeof objectiveStatus>["cost"]>;

/**
 * How far ready planets, trade goods and pools go towards a cost now: what
 * the status phase will check. The scarcest part decides.
 */
export function readyCostProgress(state: GameState, id: PlayerId, cost: Cost) {
  const player = state.players[id];
  const ready = controlledPlanets(state, id).filter((p) => !p.exhausted);
  const sum = (worth: (name: string) => number) =>
    ready.reduce((total, p) => total + worth(p.name), 0);
  const parts: number[] = [];
  const spareGoods = Math.max(0, player.tradeGoods - (cost.tradeGoods ?? 0));
  if (cost.tradeGoods) parts.push(player.tradeGoods / cost.tradeGoods);
  const needResources = cost.resources ?? 0;
  const needInfluence = cost.influence ?? 0;
  if (needResources && needInfluence) {
    const best = sum((name) =>
      Math.max(planetResources(state, name), planetInfluence(state, name)),
    );
    parts.push((best + spareGoods) / (needResources + needInfluence));
    parts.push((sum((name) => planetResources(state, name)) + spareGoods) / needResources);
    parts.push((sum((name) => planetInfluence(state, name)) + spareGoods) / needInfluence);
  } else if (needResources) {
    parts.push((sum((name) => planetResources(state, name)) + spareGoods) / needResources);
  } else if (needInfluence) {
    parts.push((sum((name) => planetInfluence(state, name)) + spareGoods) / needInfluence);
  }
  if (cost.tokens)
    parts.push((player.pools.tactic + player.pools.strategy) / cost.tokens);
  if (cost.actionCards) parts.push(player.actionCards.length / cost.actionCards);
  if (cost.relicFragments)
    parts.push(player.relicFragments.length / cost.relicFragments);
  return parts.length ? Math.min(1, ...parts) : 0;
}

/** Status-phase objectives the player could aim for, with how near each is now. */
function reachable(state: GameState, id: PlayerId, only?: readonly string[]) {
  const secrets = new Set(state.players[id].secretObjectives);
  return objectiveOutlook(state, id, 1, only).map((outlook) => {
    const status = objectiveStatus(state, id, outlook.objective);
    const reach = outlook.met
      ? 1
      : status.cost
        ? readyCostProgress(state, id, status.cost)
        : outlook.fraction;
    return {
      objective: outlook.objective,
      points: outlook.points,
      secret: secrets.has(outlook.objective),
      reach,
    };
  });
}

/** The public and the secret objective nearest to being scored. */
export function planRound(state: GameState, id: PlayerId): RoundPlan {
  const options = reachable(state, id).sort(
    (a, b) =>
      b.reach - a.reach ||
      b.points - a.points ||
      a.objective.localeCompare(b.objective),
  );
  const targets = [
    options.find((o) => !o.secret && o.reach > 0),
    options.find((o) => o.secret && o.reach > 0),
  ]
    .filter((o) => o !== undefined)
    .map((o) => o.objective);
  return { round: state.round, targets };
}

/** Whether the player has already scored an objective. */
function scored(state: GameState, id: PlayerId, objective: string) {
  return (
    state.players[id].scoredSecrets.includes(objective) ||
    state.publicObjectives.some(
      (o) => o.id === objective && o.scoredBy.includes(id),
    )
  );
}

/**
 * Points of the plan's targets, each times how near it is to being scored by
 * the status phase. A target already scored counts in full, so scoring it is
 * never a loss; one that can no longer be scored counts nothing.
 */
export function planProgress(
  state: GameState,
  id: PlayerId,
  plan: RoundPlan,
  /** Count objectives paid for at status; without them nothing is held back. */
  costs = true,
) {
  let total = 0;
  const outlooks = new Map(
    reachable(state, id, plan.targets).map((o) => [o.objective, o] as const),
  );
  for (const objective of plan.targets) {
    if (!costs && isCost(objective)) continue;
    const points = objectivesById[objective]?.points ?? 1;
    if (scored(state, id, objective)) total += points;
    else total += points * (outlooks.get(objective)?.reach ?? 0);
  }
  return total;
}

/** Whether a plan still fits the game: made this round, and no target lost. */
export function planStands(state: GameState, id: PlayerId, plan: RoundPlan) {
  if (plan.round !== state.round) return false;
  const open = new Set(
    reachable(state, id, plan.targets).map((o) => o.objective),
  );
  return plan.targets.every(
    (objective) => open.has(objective) || scored(state, id, objective),
  );
}

/** Kinds of objective, by what helps towards them. */
const HELPED_BY: Partial<Record<StrategyKind, (objective: string) => boolean>> = {
  technology: (o) =>
    ["develop", "diversify", "revolutionize", "master_science"].includes(o),
  construction: (o) =>
    ["build_defenses", "infrastructure", "massive_cities", "protect_border"].includes(o),
  leadership: (o) => ["lead", "galvanize"].includes(o),
  // Trade goods pay any part of a cost; diplomacy readies spent planets.
  trade: (o) => isCost(o),
  diplomacy: (o) => isCost(o),
};

const COST_OBJECTIVES = new Set([
  "monument",
  "lead",
  "trade_routes",
  "sway_council",
  "amass_wealth",
  "centralize_trade",
  "golden_age",
  "galvanize",
  "manipulate_law",
  "vast_reserves",
]);
const isCost = (objective: string) => COST_OBJECTIVES.has(objective);

/**
 * How much a strategy card helps the plan: the points of the targets it
 * helps towards, times how far each still has to go.
 */
export function planCardBonus(
  state: GameState,
  id: PlayerId,
  plan: RoundPlan,
  kind: StrategyKind,
) {
  const helps = HELPED_BY[kind];
  if (!helps) return 0;
  const outlooks = new Map(
    reachable(state, id, plan.targets).map((o) => [o.objective, o] as const),
  );
  let bonus = 0;
  for (const objective of plan.targets) {
    const outlook = outlooks.get(objective);
    if (!outlook || !helps(objective)) continue;
    bonus += outlook.points * (1 - outlook.reach);
  }
  return bonus;
}
