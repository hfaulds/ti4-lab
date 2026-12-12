/**
 * A child process that plays self-play games sent by the self-play CLI and
 * sends back, for each, sampled positions from every seat's point of view
 * with how the game ended for that seat.
 */
import { ArenaOptions, GameJob, playGame } from "../../arena/arena";
import { featureRows, SelfPlayGame } from "./dataset";

export type SelfPlayRequest = {
  job: GameJob;
  options: ArenaOptions;
  sampleEvery: number;
};
export type SelfPlayResponse =
  | { ok: true; game: SelfPlayGame }
  | { ok: false; job: GameJob; error: string };

process.on("message", async ({ job, options, sampleEvery }: SelfPlayRequest) => {
  let response: SelfPlayResponse;
  try {
    const recorder = featureRows(sampleEvery);
    const result = await playGame(job, options, recorder.observe);
    response = { ok: true, game: recorder.finish(job, result) };
  } catch (error) {
    response = { ok: false, job, error: (error as Error).stack ?? String(error) };
  }
  process.send!(response);
});
