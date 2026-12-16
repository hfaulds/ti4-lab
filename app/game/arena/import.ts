/**
 * Saves a game recorded by the Rust arena (`arena --record game.jsonl`) to the
 * app's database, every move included, so it can be watched and stepped
 * through at /game/<name>. Each move is replayed through the TypeScript
 * engine, so a recording the two engines disagree on is refused.
 *
 *   yarn arena:import game.jsonl
 */
import { readFileSync } from "node:fs";
import { createSavedGame, saveGame } from "~/drizzle/game.server";
import { applyAction } from "../engine";
import { testGame } from "../engine/testing";
import { factionsFor } from "./arena";
import { draftedMap } from "./maps";

const path = process.argv[2];
if (!path) throw new Error("usage: yarn arena:import game.jsonl");
const [first, ...rest] = readFileSync(path, "utf8").trim().split("\n");
const header = JSON.parse(first);
const moves = rest.map((line) => JSON.parse(line));

const initial = testGame({
  seed: header.seed,
  factions: factionsFor(header.seed, header.factions),
  victoryPoints: header.victoryPoints,
  map: header.maps === "fixed" ? undefined : draftedMap(header.seed),
});
const { urlName, id } = await createSavedGame(initial);
let state = initial;
for (const [i, move] of moves.entries()) {
  const applied = applyAction(state, move.p, move.a);
  if (!applied.ok) throw new Error(`Move ${i} does not replay: ${applied.error}`);
  if (!saveGame(id, applied.state, state.version, { player: move.p, action: move.a })) {
    throw new Error(`Saving move ${i} failed`);
  }
  state = applied.state;
}
console.log(`seed ${header.seed}: ${moves.length} moves, round ${state.round}, winner ${state.winner}`);
console.log(`lineup: ${header.lineup.join(" | ")}`);
console.log(`Saved as /game/${urlName}`);
