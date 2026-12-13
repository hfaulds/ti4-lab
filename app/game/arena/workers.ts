/**
 * Plays games in parallel child processes. Each worker takes the next game
 * from `next` as soon as it is free, so a caller can decide what to play
 * from the results so far.
 */
import { fork } from "node:child_process";
import { fileURLToPath } from "node:url";
import { ArenaOptions, GameJob, GameResult, playGame } from "./arena";
import type { WorkerRequest, WorkerResponse } from "./worker";

export async function playInWorkers(
  /** The next game to play, or nothing to let this worker finish. */
  next: () => GameJob | undefined,
  options: ArenaOptions,
  workers: number,
  onResult: (result: GameResult) => void,
) {
  if (workers <= 1) {
    for (let job = next(); job; job = next()) {
      onResult(await playGame(job, options));
    }
    return;
  }
  const workerPath = fileURLToPath(new URL("./worker.ts", import.meta.url));
  await Promise.all(
    Array.from({ length: workers }, async () => {
      let job = next();
      if (!job) return;
      const child = fork(workerPath, [], { execArgv: ["--import", "tsx"] });
      try {
        for (; job; job = next()) {
          const request: WorkerRequest = { job, options };
          const response = await new Promise<WorkerResponse>(
            (resolve, reject) => {
              child.once("message", (message) =>
                resolve(message as WorkerResponse),
              );
              child.once("exit", (code) =>
                reject(new Error(`Arena worker exited with code ${code}.`)),
              );
              child.send(request);
            },
          );
          child.removeAllListeners("exit");
          if (!response.ok) {
            throw new Error(
              `Seed ${response.job.seed} rotation ${response.job.rotation} failed:\n${response.error}`,
            );
          }
          onResult(response.result);
        }
      } finally {
        child.kill();
      }
    }),
  );
}
