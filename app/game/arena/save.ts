/**
 * Plays one arena game and saves it, every move included, to the app's
 * database, so it can be watched and stepped through at /game/<name>.
 *
 *   yarn arena:save --bots scorer,baseline --seed 3
 *
 * Bots are seated in order, repeating to fill the six seats.
 */
import { parseArgs } from "node:util";
import { createSavedGame, saveGame } from "~/drizzle/game.server";
import { applyAction } from "../engine";
import { DEFAULT_OPTIONS, factionsFor, playGame } from "./arena";
import { testGame } from "../engine/testing";

const { values } = parseArgs({
  options: {
    bots: { type: "string", default: "scorer" },
    seed: { type: "string", default: "1" },
    vp: { type: "string", default: String(DEFAULT_OPTIONS.victoryPoints) },
    factions: { type: "string", default: "test" },
  },
});

const seed = Number(values.seed);
const victoryPoints = Number(values.vp);
const names = values.bots!.split(/,(?![^,:]*=)/);
const pool = values.factions === "all" ? "all" : "test";
const lineup = factionsFor(seed, pool).map((_, seat) => names[seat % names.length]);

console.log(`Playing seed ${seed}: ${lineup.join(", ")}`);
const result = await playGame(
  { seed, rotation: 0, lineup },
  { ...DEFAULT_OPTIONS, victoryPoints, saveMoves: true, factions: pool },
);

// The same start the arena used, then every move replayed onto it.
const initial = testGame({ seed, factions: factionsFor(seed, pool), victoryPoints });
const { id, urlName } = await createSavedGame(initial);
let state = initial;
for (const move of result.recorded!) {
  const applied = applyAction(state, move.player, move.action);
  if (!applied.ok) throw new Error(`Replay diverged: ${applied.error}`);
  if (!saveGame(id, applied.state, state.version, move)) {
    throw new Error("Saving a move failed");
  }
  state = applied.state;
}

console.log(
  `${result.endReason} after ${result.rounds} rounds and ${result.moves} moves`,
);
for (const seat of result.seats) {
  console.log(
    `  ${seat.faction.padEnd(10)} ${seat.bot.padEnd(20)} ${seat.vp} VP${seat.won ? "  winner" : ""}`,
  );
}
console.log(`Saved as /game/${urlName}`);
