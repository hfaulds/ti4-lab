/**
 * Free-form moves: a game action the agent writes itself, for a legal move
 * its menu does not offer. The agent knows systems by tile number ("#26")
 * and players by label ("P2"), as its position shows them, so those are
 * turned into the engine's map positions and player ids here.
 */
import { GameAction } from "../actions";
import { GameState } from "../types";

/** Free-form answers a decision accepts before only the menu is. */
export const MAX_CUSTOM_FAILURES = 3;

/** How the choose tool describes the free-form action, with examples. */
export const CUSTOM_ACTION_HELP =
  "Optional, instead of candidate: a legal move the menu does not offer, as a JSON game action. " +
  'Write systems as tile numbers like "#26" and players as labels like "P2". Examples: ' +
  '{"type":"ACTIVATE_SYSTEM","system":"#26"}; ' +
  '{"type":"MOVE_SHIPS","moves":[{"from":"#25","ships":{"carrier":1,"destroyer":1}}],' +
  '"cargo":[{"system":"#25","planet":"Jord","units":{"infantry":2}},{"system":"#25","units":{"fighter":1}}]}; ' +
  '{"type":"COMMIT_GROUND_FORCES","landings":[{"planet":"Lodor","units":{"infantry":2}}]}; ' +
  '{"type":"PRODUCE","units":[{"type":"infantry","count":2,"planet":"Jord"}],"payment":{"planets":["Jord"],"tradeGoods":0}}; ' +
  '{"type":"ANNOUNCE_RETREAT","to":"#24"}. ' +
  "It is checked against the rules; if it is not legal you are told why and can choose again. " +
  "Use it only when no candidate will do.";

/** Turns tile numbers and player labels anywhere in `value` into engine ids. */
function translate(state: GameState, value: unknown): unknown {
  if (Array.isArray(value)) return value.map((v) => translate(state, v));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, translate(state, v)]));
  }
  if (typeof value !== "string") return value;
  const tile = /^#(\d+)$/.exec(value.trim());
  if (tile) {
    const system = Object.values(state.systems).find((s) => String(s.systemId) === tile[1]);
    return system ? system.key : value;
  }
  const player = /^P(\d+)$/i.exec(value.trim());
  if (player) return Number(player[1]);
  return value;
}

/**
 * The game action in a free-form answer (a JSON string or an object), or
 * why there is none. Legality is checked by the caller against the state.
 */
export function readCustomAction(
  state: GameState,
  raw: unknown,
): { ok: true; action: GameAction } | { ok: false; error: string } {
  let value = raw;
  if (typeof raw === "string") {
    try {
      value = JSON.parse(raw);
    } catch {
      return { ok: false, error: "action is not valid JSON." };
    }
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { ok: false, error: "action must be a JSON object with a type." };
  }
  const action = translate(state, value) as { type?: unknown };
  if (typeof action.type !== "string") return { ok: false, error: "action needs a type, e.g. \"MOVE_SHIPS\"." };
  return { ok: true, action: action as GameAction };
}
