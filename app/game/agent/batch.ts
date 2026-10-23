/**
 * What in a played game is worth a reviewer's time: choices that still trip
 * a check, moves changed after a warning, fallbacks, points swaps offered or
 * accepted, and broken deals. The batch summary lists them and the reviewer
 * reads them.
 */
import { scanLog } from "./evals";
import type { DecisionRecord, ReplayLog } from "./harness";
import type { CheckId } from "./checks";

/** A decision (or a broken deal) worth reviewing, and why. */
export type Flagged = {
  /** Unique within a batch: the log's seed and the move. */
  id: string;
  file: string;
  kind: "decision" | "deal";
  move: number;
  round: number;
  player: number;
  faction: string;
  /** Why it was flagged, one reason per line. */
  why: string[];
  /** The checks the played choice trips. */
  tripped: CheckId[];
  /** For a broken deal, its id in the log's talk. */
  deal?: number;
};

const OUTAGE = /(session|usage|rate) limit|overloaded|timed out|fetch failed/i;

export function flaggedIn(file: string, log: ReplayLog): Flagged[] {
  const faction = (player: number) => log.factions[player] ?? `P${player}`;
  const tag = log.seed !== undefined ? `s${log.seed}` : file.replace(/^.*\/|\.json$/g, "");
  const byMove = new Map<number, Flagged>();
  const at = (d: Pick<DecisionRecord, "move" | "round" | "player">, why: string, tripped: CheckId[] = []) => {
    const flagged = byMove.get(d.move) ?? {
      id: `${tag}-m${d.move}`,
      file,
      kind: "decision" as const,
      move: d.move,
      round: d.round,
      player: d.player,
      faction: faction(d.player),
      why: [],
      tripped: [],
    };
    flagged.why.push(why);
    flagged.tripped.push(...tripped.filter((t) => !flagged.tripped.includes(t)));
    byMove.set(d.move, flagged);
  };

  if (log.initialState) {
    for (const hit of scanLog(log)) {
      const kept = hit.decision.review ? " (kept after the warning)" : "";
      const ids = hit.fired.map((f) => f.check);
      at(hit.decision, `${hit.chosen.label}. ${hit.chosen.text} trips ${ids.join(", ")}${kept}`, ids);
    }
  }
  for (const d of log.decisions.filter((d) => !d.forced)) {
    if (d.review && !d.review.kept) {
      at(d, `changed from ${d.review.first} to ${d.chosen} after ${d.review.fired.map((f) => f.check).join(", ")}`);
    }
    // A fallback forced by a usage limit or an outage says nothing about the agent.
    if (d.fallback && !OUTAGE.test(d.error ?? "")) at(d, `fallback: ${(d.error ?? "no choice").slice(0, 120)}`);
    // A swap hands another player a victory point, so each one is worth a look.
    const chosen = d.menu.find((m) => m.label === d.chosen)?.text ?? "";
    if (/points swap/.test(chosen) && /^(Offer|Accept)/.test(chosen)) at(d, `points swap: ${chosen.slice(0, 120)}`);
  }
  const deals: Flagged[] = (log.talk?.deals ?? [])
    .filter((deal) => deal.status === "broken")
    .map((deal) => ({
      id: `${tag}-deal${deal.id}`,
      file,
      kind: "deal",
      move: deal.move,
      round: deal.round,
      player: deal.by ?? deal.from,
      faction: faction(deal.by ?? deal.from),
      why: [`broke deal ${deal.id} (P${deal.from} to P${deal.to}: ${deal.text})${deal.reason ? `: ${deal.reason}` : ""}`],
      tripped: [],
      deal: deal.id,
    }));
  return [...byMove.values(), ...deals].sort((a, b) => a.move - b.move);
}
