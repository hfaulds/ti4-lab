/** The scorer settings the tuner moves, and the bot a set of them makes. */
import { DEFAULT_NETWORK, DEFAULT_SCORER } from "../scorer";
import { DEFAULT_WEIGHTS } from "../value";

export type Param = {
  key: string;
  base: number;
  /** Perturbation, in the setting's own units ("linear") or log units ("log"). */
  c: number;
  scale: "log" | "linear";
  min: number;
  max: number;
  /** Whole numbers only: the bot is given the rounded value. */
  round?: boolean;
};

/** What is tuned: every weight of `evaluate`, and the scorer's main options. */
export const PARAMS: Param[] = [
  ...Object.entries(DEFAULT_WEIGHTS).map(
    ([key, base]): Param => ({ key, base, c: 0.2, scale: "log", min: -2.3, max: 2.3 }),
  ),
  { key: "netShare", base: DEFAULT_SCORER.netShare, c: 0.1, scale: "linear", min: 0, max: 1 },
  { key: "attackOdds", base: DEFAULT_SCORER.attackOdds, c: 0.05, scale: "linear", min: 0.3, max: 0.95 },
  // The fleet pool starts at 3, so a target below 3 never adds a token: 3 is "never".
  { key: "fleet", base: DEFAULT_SCORER.tokens.fleet, c: 1, scale: "linear", min: 3, max: 8, round: true },
  { key: "strategy", base: DEFAULT_SCORER.tokens.strategy, c: 1, scale: "linear", min: 0, max: 4, round: true },
  { key: "planCards", base: DEFAULT_SCORER.planCards, c: 1, scale: "linear", min: 0, max: 8 },
  { key: "aim", base: DEFAULT_SCORER.aim, c: 0.5, scale: "linear", min: 0, max: 4 },
  { key: "closingCards", base: DEFAULT_SCORER.closingCards, c: 4, scale: "linear", min: 0, max: 40 },
];

const PREFIX = `scorer:net=${DEFAULT_NETWORK}`;

/** Where each setting starts: its default. */
export const initialTheta = () => PARAMS.map((p) => (p.scale === "log" ? 0 : p.base));

export function settingValue(p: Param, theta: number) {
  const value = p.scale === "log" ? p.base * Math.exp(theta) : theta;
  if (p.round) return Math.round(value);
  return Number(value.toPrecision(4));
}

/** The bot a set of settings makes, as the arena names it. */
export function specFor(theta: number[]) {
  return `${PREFIX},${PARAMS.map((p, i) => `${p.key}=${settingValue(p, theta[i])}`).join(",")}`;
}

export const clamp = (p: Param, theta: number) => Math.min(p.max, Math.max(p.min, theta));

