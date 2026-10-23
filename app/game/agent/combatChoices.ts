/**
 * The agent's combat choices: which of its units take hits, whether to fire
 * space cannon, which planets to bombard and where to land ground forces.
 * The scripted bot's own choice always comes first, and a decision only
 * reaches the agent when it holds more than one meaningfully different
 * option, so a long combat does not cost a model call per die roll.
 */
import { PlayerId } from "~/types";
import { isShip, technologiesById, UNIT_NAMES, UnitType } from "../data";
import { GameAction, HitAssignment } from "../actions";
import { GameState, HitSource, Prompt, TacticalStep, UnitCounts, UnitGroup } from "../types";
import { isDemilitarized, planetInfluence, planetResources } from "../engine/board";
import {
  canSustain,
  hitsPerSustain,
  hitTargets,
  SPACE_SOURCES,
  sustainAllowed,
} from "../engine/combat";
import { countOf, hasTech, openPrompts, totalUnits, unitOf, unitTypes } from "../engine/helpers";
import { applyAction } from "../engine/index";
import { bombarders, bombardmentTargets } from "../engine/tactical";
import { playerLabel, systemLabel, unitsLabel } from "./describe";
import { findPayment, NO_RESERVATION, reservationFor } from "./payment";

type HitsPrompt = Extract<Prompt, { kind: "assignHits" }>;
type CannonPrompt = Extract<Prompt, { kind: "spaceCannon" }>;

/** Tactical steps, asked of nobody by a prompt, that the agent decides when it has a real choice. */
export const CHOICE_STEPS: ReadonlySet<TacticalStep> = new Set<TacticalStep>(["bombardment", "commit"]);

/** The tactical step the player decides now, if it is one of the agent's. */
export function choiceStep(state: GameState, player: PlayerId): TacticalStep | undefined {
  const tactical = state.tactical;
  if (!tactical || tactical.player !== player || openPrompts(state).length > 0) return undefined;
  return CHOICE_STEPS.has(tactical.step) ? tactical.step : undefined;
}

const isLegal = (state: GameState, player: PlayerId, action: GameAction) => {
  try {
    return applyAction(state, player, action).ok;
  } catch {
    return false;
  }
};

const key = (action: GameAction) => JSON.stringify(action);

/** Actions without repeats, in order. */
function distinct(actions: GameAction[]) {
  const seen = new Set<string>();
  return actions.filter((a) => !seen.has(key(a)) && !!seen.add(key(a)));
}

// --- Hits -----------------------------------------------------------------------

type HitStyle = {
  /** Use SUSTAIN DAMAGE where the units can. */
  sustain: boolean;
  /** Sustain with the most expensive units first, rather than the cheapest. */
  dearFirst?: boolean;
  /** Lose every other unit before fighters. */
  spareFighters?: boolean;
};

/**
 * One way to take the hits: like the engine's suggestion (sustain, then lose
 * the cheapest units), varied by the style. The engine checks the result.
 */
function assignHits(state: GameState, prompt: HitsPrompt, style: HitStyle): HitAssignment {
  const { forces, eligible } = hitTargets(state, prompt);
  const id = prompt.player;
  const group = forces[id];
  const space = SPACE_SOURCES.includes(prompt.source) ? prompt.system : undefined;
  const cost = (type: UnitType) => unitOf(state, id, type)?.cost ?? 0;
  const types = unitTypes(group).filter(eligible);
  const assignment: HitAssignment = { sustain: [], destroy: {} };
  let remaining = prompt.hits;
  if (style.sustain && sustainAllowed(prompt.source)) {
    const order = [...types].sort((a, b) => (style.dearFirst ? cost(b) - cost(a) : cost(a) - cost(b)));
    for (const type of order) {
      if (!canSustain(state, id, type, space)) continue;
      const stack = group![type]!;
      for (let i = stack.damaged; i < stack.count && remaining > 0; i++) {
        assignment.sustain.push(type);
        remaining -= hitsPerSustain(state, id);
      }
    }
  }
  remaining = Math.max(0, remaining);
  const spared = (type: UnitType) => (style.spareFighters && type === "fighter" ? 1 : 0);
  const order = [...types].sort((a, b) => spared(a) - spared(b) || cost(a) - cost(b));
  const destroy = (type: UnitType, count: number) => {
    const lost = Math.min(count, remaining, countOf(group, type) - (assignment.destroy[type] ?? 0));
    if (lost <= 0) return 0;
    assignment.destroy[type] = (assignment.destroy[type] ?? 0) + lost;
    remaining -= lost;
    return lost;
  };
  // Hits that must find a non-fighter ship skip the fighters.
  let nonFighter = Math.max(0, (prompt.nonFighter ?? 0) - assignment.sustain.length);
  for (const type of order) {
    if (nonFighter <= 0) break;
    if (isShip(type) && type !== "fighter") nonFighter -= destroy(type, nonFighter);
  }
  for (const type of order) destroy(type, remaining);
  return assignment;
}

const HIT_STYLES: HitStyle[] = [
  { sustain: true },
  { sustain: false },
  { sustain: true, spareFighters: true },
  { sustain: true, dearFirst: true },
];

/** Other ways to take the hits than the bot's: without sustaining, sparing fighters, sustaining the costliest. */
function hitChoices(state: GameState, prompt: HitsPrompt): GameAction[] {
  return HIT_STYLES.map(
    (style): GameAction => ({ type: "ASSIGN_HITS", promptId: prompt.id, assignment: assignHits(state, prompt, style) }),
  );
}

// --- Space cannon ---------------------------------------------------------------

/** Firing, firing with Graviton Laser System where it is ready, and holding fire. */
function cannonChoices(state: GameState, prompt: CannonPrompt): GameAction[] {
  const id = prompt.player;
  const graviton =
    prompt.planet === undefined &&
    hasTech(state, id, "gls") &&
    !state.players[id].exhaustedTechnologies.includes("gls");
  return [
    { type: "FIRE_SPACE_CANNON", promptId: prompt.id, fire: true },
    ...(graviton
      ? [{ type: "FIRE_SPACE_CANNON", promptId: prompt.id, fire: true, gravitonLaser: true } as GameAction]
      : []),
    { type: "FIRE_SPACE_CANNON", promptId: prompt.id, fire: false },
  ];
}

// --- Bombardment and landings ---------------------------------------------------

const nothing = (action: GameAction) =>
  (action.type === "BOMBARD" && action.targets.length === 0) ||
  (action.type === "COMMIT_GROUND_FORCES" && action.landings.length === 0);

/** Every bombarding unit firing at one planet, for each planet that can be bombarded. */
function bombardChoices(state: GameState, id: PlayerId): GameAction[] {
  const units = bombarders(state, id, state.tactical!.system);
  const shooters = unitTypes(units).filter((type) => unitOf(state, id, type)?.bombardment !== undefined);
  return bombardmentTargets(state, id).map(
    (planet): GameAction => ({
      type: "BOMBARD",
      targets: shooters.map((unit) => ({ unit, planet, count: countOf(units, unit) })),
    }),
  );
}

const MECATOL_REX = "Mecatol Rex";
const CUSTODIANS_COST = 6;

/** Every ground force in space landing on one planet, for each planet not yet the player's. */
function landingChoices(state: GameState, id: PlayerId, botActions: GameAction[]): GameAction[] {
  const key = state.tactical!.system;
  const space = state.systems[key].space[id];
  const units: UnitCounts = {};
  for (const type of ["infantry", "mech"] as UnitType[]) {
    if (countOf(space, type) > 0) units[type] = countOf(space, type);
  }
  if (Object.keys(units).length === 0) return [];
  // The custodians are paid as the bot would pay them, or from any ready planets.
  const botPayment = botActions.flatMap((a) =>
    a.type === "COMMIT_GROUND_FORCES" && a.custodians ? [a.custodians] : [],
  )[0];
  const custodians =
    botPayment ??
    findPayment(state, id, CUSTODIANS_COST, "influence", reservationFor(state, id)) ??
    findPayment(state, id, CUSTODIANS_COST, "influence", NO_RESERVATION);
  return state.systems[key].planets
    .filter((planet) => state.planets[planet].controller !== id && !isDemilitarized(state.planets[planet]))
    .map(
      (planet): GameAction => ({
        type: "COMMIT_GROUND_FORCES",
        landings: [{ planet, units: { ...units } }],
        ...(planet === MECATOL_REX && state.custodians ? { custodians } : {}),
      }),
    );
}

/**
 * The bot's bombardment or landing, then the others, then doing nothing.
 * When only one way to bombard or land exists, and the bot takes it, the
 * menu holds just that: holding back is not worth a model call.
 */
export function withStepChoices(
  state: GameState,
  player: PlayerId,
  step: TacticalStep,
  botActions: GameAction[],
): GameAction[] {
  const top = botActions.find((a) => isLegal(state, player, a));
  if (!top) return botActions;
  const others =
    step === "bombardment" ? bombardChoices(state, player) : landingChoices(state, player, botActions);
  const real = distinct([top, ...botActions, ...others].filter((a) => !nothing(a))).filter((a) =>
    isLegal(state, player, a),
  );
  const none = botActions.find(nothing);
  if (nothing(top)) return distinct([top, ...real]);
  if (real.length < 2) return [top];
  return distinct([top, ...real, ...(none ? [none] : [])]);
}

/** The prompt's moves for the agent: the bot's choice first, then the others. */
export function withCombatChoices(state: GameState, prompt: Prompt, top: GameAction): GameAction[] {
  switch (prompt.kind) {
    case "assignHits":
      return [top, ...hitChoices(state, prompt)];
    case "spaceCannon":
      return [top, ...cannonChoices(state, prompt)];
    default:
      return [top];
  }
}

// --- Menu text ------------------------------------------------------------------

const SOURCE_TEXT: Record<HitSource, string> = {
  spaceCannonOffense: "space cannon fire",
  antiFighterBarrage: "anti-fighter barrage (fighters only)",
  barrageAllShips: "anti-fighter barrage that can hit any ship",
  spaceCombat: "space combat",
  bombardment: "bombardment",
  spaceCannonDefense: "space cannon defense",
  groundCombat: "ground combat",
  destroyShips: "an effect that destroys ships (SUSTAIN DAMAGE does not help)",
  destroyNonFighterShips: "an effect that destroys non-fighter ships (SUSTAIN DAMAGE does not help)",
};

const counted = (counts: Partial<Record<UnitType, number>>) =>
  (Object.entries(counts) as [UnitType, number][])
    .filter(([, n]) => n > 0)
    .map(([type, n]) => `${n} ${UNIT_NAMES[type].toLowerCase()}`)
    .join(", ");

/** The player's units where the hits land, after an assignment. */
function afterHits(state: GameState, prompt: HitsPrompt, assignment: HitAssignment): UnitGroup {
  const group = structuredClone(hitTargets(state, prompt).forces[prompt.player] ?? {});
  for (const type of assignment.sustain) group[type]!.damaged++;
  for (const [type, n] of Object.entries(assignment.destroy) as [UnitType, number][]) {
    const stack = group[type]!;
    stack.count -= n;
    stack.damaged = Math.min(stack.damaged, stack.count);
    if (stack.count <= 0) delete group[type];
  }
  return group;
}

function hitsText(state: GameState, prompt: HitsPrompt, assignment: HitAssignment) {
  const sustained: Partial<Record<UnitType, number>> = {};
  for (const type of assignment.sustain) sustained[type] = (sustained[type] ?? 0) + 1;
  const parts = [
    assignment.sustain.length ? `${counted(sustained)} sustain damage` : "",
    Object.keys(assignment.destroy).length ? `lose ${counted(assignment.destroy)}` : "",
  ].filter(Boolean);
  const left = unitsLabel(afterHits(state, prompt, assignment));
  return `Take the ${prompt.hits === 1 ? "hit" : `${prompt.hits} hits`}: ${parts.join(", ") || "no losses"}. ` +
    `Left there: ${left || "nothing"}`;
}

function planetText(state: GameState, seat: PlayerId, planet: string) {
  const owner = state.planets[planet].controller;
  const defenders = Object.entries(state.planets[planet].units)
    .filter(([p]) => Number(p) !== seat)
    .reduce((sum, [, units]) => sum + countOf(units, "infantry") + countOf(units, "mech"), 0);
  return `${planet} ${planetResources(state, planet)}/${planetInfluence(state, planet)} ` +
    `(${owner !== undefined ? `P${owner}'s` : "nobody's"}, ${defenders} defending ground forces)`;
}

/** Menu text for the combat moves this module offers, or undefined for any other move. */
export function describeCombatChoice(state: GameState, seat: PlayerId, action: GameAction): string | undefined {
  const [prompt] = openPrompts(state);
  switch (action.type) {
    case "ASSIGN_HITS":
      return prompt?.kind === "assignHits" ? hitsText(state, prompt, action.assignment) : undefined;
    case "FIRE_SPACE_CANNON": {
      if (prompt?.kind !== "spaceCannon") return undefined;
      if (!action.fire) return "Hold fire: do not use space cannon now";
      const at = `${playerLabel(state, prompt.target)}'s ${prompt.planet ? `ground forces on ${prompt.planet}` : "ships"}`;
      return action.gravitonLaser
        ? `Fire space cannon at ${at}, exhausting ${technologiesById.gls?.name ?? "Graviton Laser System"}: ` +
            "your hits must be assigned to non-fighter ships if able"
        : `Fire space cannon at ${at}`;
    }
    case "BOMBARD": {
      if (action.targets.length === 0) return "Do not bombard";
      const byPlanet = new Map<string, string[]>();
      for (const t of action.targets) {
        byPlanet.set(t.planet, [...(byPlanet.get(t.planet) ?? []), `${t.count} ${UNIT_NAMES[t.unit].toLowerCase()}`]);
      }
      return `Bombard ${[...byPlanet].map(([planet, units]) => `${planetText(state, seat, planet)} with ${units.join(", ")}`).join("; ")}`;
    }
    case "COMMIT_GROUND_FORCES": {
      const space = state.systems[state.tactical?.system ?? -1]?.space[seat];
      const aboard = countOf(space, "infantry") + countOf(space, "mech");
      const landed = action.landings.reduce((sum, l) => sum + totalUnits(toGroup(l.units)), 0);
      if (landed === 0) return `Land nothing: keep all ${aboard} ground forces in space`;
      const custodians = action.custodians
        ? `, paying 6 influence (${action.custodians.planets.join(", ") || "trade goods"}${action.custodians.tradeGoods ? ` and ${action.custodians.tradeGoods} trade goods` : ""}) to remove the custodians token for 1 VP`
        : "";
      return `Land ${action.landings.map((l) => `${counted(l.units)} on ${planetText(state, seat, l.planet)}`).join("; ")}` +
        `${custodians}; ${aboard - landed} stay in space`;
    }
    default:
      return undefined;
  }
}

const toGroup = (units: UnitCounts): UnitGroup =>
  Object.fromEntries(
    (Object.entries(units) as [UnitType, number][]).map(([type, count]) => [type, { count, damaged: 0 }]),
  );

/** What the agent is deciding in a combat prompt or step, or empty. */
export function combatMoment(state: GameState, seat: PlayerId): string[] {
  const [prompt] = openPrompts(state);
  const others = (key: number, planet?: string) => {
    const forces = planet ? state.planets[planet].units : state.systems[key].space;
    return Object.keys(forces)
      .map(Number)
      .filter((p) => p !== seat && totalUnits(forces[p]) > 0)
      .map((p) => `P${p}: ${unitsLabel(forces[p])}`)
      .join("; ");
  };
  if (prompt?.kind === "assignHits") {
    const where = `${systemLabel(state, prompt.system)}${prompt.planet ? `, on ${prompt.planet}` : ""}`;
    const from = prompt.from !== undefined ? ` by ${playerLabel(state, prompt.from)}` : "";
    const lines = [
      `Assign ${prompt.hits === 1 ? "1 hit" : `${prompt.hits} hits`} from ${SOURCE_TEXT[prompt.source]}${from} in ${where}.`,
      `Your units there: ${unitsLabel(hitTargets(state, prompt).forces[seat]) || "none"}. Others there: ${others(prompt.system, prompt.planet) || "none"}.`,
    ];
    if (prompt.nonFighter) lines.push(`${prompt.nonFighter} of the hits must go to non-fighter ships if able.`);
    return lines;
  }
  if (prompt?.kind === "spaceCannon") {
    return [
      `Space cannon: you may fire at ${playerLabel(state, prompt.target)}'s ${prompt.planet ? `ground forces landing on ${prompt.planet}` : "ships"} in ${systemLabel(state, prompt.system)} (${others(prompt.system, prompt.planet) || "none"}).`,
    ];
  }
  const step = choiceStep(state, seat);
  if (!step) return [];
  const key = state.tactical!.system;
  const space = state.systems[key].space[seat];
  const planets = state.systems[key].planets.filter((p) => state.planets[p].controller !== seat);
  return [
    step === "bombardment"
      ? `Bombardment in ${systemLabel(state, key)}: choose which planets your units bombard, before you land ground forces.`
      : `Invasion of ${systemLabel(state, key)}: choose where to land your ground forces in space (${counted({ infantry: countOf(space, "infantry"), mech: countOf(space, "mech") }) || "none"}). Ground forces left in space stay aboard.`,
    `Planets not yours here: ${planets.map((p) => planetText(state, seat, p)).join("; ") || "none"}.`,
  ];
}
