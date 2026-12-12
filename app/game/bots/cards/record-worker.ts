/**
 * A child process that plays games for the pick recorder and sends back
 * every strategy card pick in each.
 */
import { ArenaOptions, GameJob, playGame } from "../../arena/arena";
import { networkNamed } from "../net/models";
import { PickRecord, pickRecorder } from "./picks";

export type RecordRequest = {
  job: GameJob;
  options: ArenaOptions;
  explore: number;
  network: string;
};
export type RecordResponse =
  | { ok: true; job: GameJob; picks: PickRecord[]; endReason: string }
  | { ok: false; job: GameJob; error: string };

process.on("message", async ({ job, options, explore, network }: RecordRequest) => {
  let response: RecordResponse;
  try {
    const recorder = pickRecorder(job, networkNamed(network), explore);
    const result = await playGame(job, options, recorder.observe);
    response = { ok: true, job, picks: recorder.finish(), endReason: result.endReason };
  } catch (error) {
    response = { ok: false, job, error: (error as Error).stack ?? String(error) };
  }
  process.send!(response);
});
