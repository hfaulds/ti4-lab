/**
 * Training data for the value network: positions from self-play games, each
 * seen from one seat, labelled with the victory points that seat finished
 * with.
 *
 * A run is a directory holding `meta.json` and one `.f32` file per game:
 * rows of `FEATURE_COUNT` features, then the seat, its final victory points
 * and whether it won, as little-endian 32-bit floats.
 */
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { GameJob, GameResult } from "../../arena/arena";
import { GameState } from "../../types";
import { FEATURE_COUNT, features } from "./features";

/** Floats per row: the features, then seat, final victory points and win. */
export const ROW_WIDTH = FEATURE_COUNT + 3;

export type SelfPlayGame = {
  job: GameJob;
  endReason: GameResult["endReason"];
  rounds: number;
  moves: number;
  finalVp: number[];
  winner?: number;
  rows: Float32Array;
};

export type RunMeta = {
  featureNames: string[];
  bots: string[];
  sampleEvery: number;
  victoryPoints: number;
};

/**
 * Records every `sampleEvery`th position of a game for every seat still in
 * it, then labels the rows once the game is over.
 */
export function featureRows(sampleEvery: number) {
  const samples: { seat: number; x: Float32Array }[] = [];
  return {
    observe(state: GameState, moves: number) {
      if (moves % sampleEvery !== 0) return;
      if (state.phase === "setup" || state.phase === "finished") return;
      for (const seat of state.seating) {
        if (state.players[seat].eliminated) continue;
        samples.push({ seat, x: features(state, seat) });
      }
    },
    finish(job: GameJob, result: GameResult): SelfPlayGame {
      const finalVp = result.seats.map((s) => s.vp);
      const rows = new Float32Array(samples.length * ROW_WIDTH);
      samples.forEach(({ seat, x }, i) => {
        const at = i * ROW_WIDTH;
        rows.set(x, at);
        rows[at + FEATURE_COUNT] = seat;
        rows[at + FEATURE_COUNT + 1] = finalVp[seat];
        rows[at + FEATURE_COUNT + 2] = result.winner === seat ? 1 : 0;
      });
      return {
        job,
        endReason: result.endReason,
        rounds: result.rounds,
        moves: result.moves,
        finalVp,
        winner: result.winner,
        rows,
      };
    },
  };
}

export const gameFileName = (job: GameJob) => `${job.seed}-${job.rotation}.f32`;

/** Every game's rows in the runs given, each game as one array. */
export function loadGames(dirs: string[]): { name: string; rows: Float32Array }[] {
  const games: { name: string; rows: Float32Array }[] = [];
  for (const dir of dirs) {
    const metaPath = join(dir, "meta.json");
    if (!existsSync(metaPath)) throw new Error(`No self-play run in ${dir}`);
    const meta = JSON.parse(readFileSync(metaPath, "utf8")) as RunMeta;
    if (meta.featureNames.length !== FEATURE_COUNT) {
      throw new Error(
        `${dir} has ${meta.featureNames.length} features; the code has ${FEATURE_COUNT}. Record it again.`,
      );
    }
    for (const file of readdirSync(dir).filter((f) => f.endsWith(".f32")).sort()) {
      const buffer = readFileSync(join(dir, file));
      const rows = new Float32Array(
        buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength),
      );
      games.push({ name: join(dir, file), rows });
    }
  }
  return games;
}
