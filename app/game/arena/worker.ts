/**
 * A child process that plays arena games sent to it by the CLI, one at a
 * time, and sends back each result.
 */
import { ArenaOptions, GameJob, playGame } from "./arena";

export type WorkerRequest = { job: GameJob; options: ArenaOptions };
export type WorkerResponse =
  | { ok: true; result: Awaited<ReturnType<typeof playGame>> }
  | { ok: false; job: GameJob; error: string };

process.on("message", async ({ job, options }: WorkerRequest) => {
  let response: WorkerResponse;
  try {
    response = { ok: true, result: await playGame(job, options) };
  } catch (error) {
    response = {
      ok: false,
      job,
      error: (error as Error).stack ?? String(error),
    };
  }
  process.send!(response);
});
