# Scorer bot experiments

Arena runs comparing scorer variants. Each row is one `yarn arena` run: every
seed is played once per rotation of the bots around the 6-seat table.
"Δ VP" is the first bot's mean VP per seat minus the second's, ± one standard
error over games; ≥ 2 se is marked significant. Raw results are in
`arena-results/` (ignored by git), by timestamp.

Variants are named in the arena, e.g. `scorer:attacks=0,retreat=0`. Weights
(`value.ts`) and options (`scorer.ts`: `targets`, `attacks`, `retreat`,
`vote`) can both be set that way.

## Baselines

| Run | Games | Result |
|---|---|---|
| baseline vs passive | 40 | baseline 0.14 VP, passive 0.07: neither scores; games end when objectives run out |
| scorer (v1) vs baseline | 4 | scorer 5.75 VP, baseline 0.17 |
| scorer (tuned) vs baseline | 20 | scorer 6.77 VP, 11.6 planets; baseline 0.13 VP; scorer wins all 20 |

## Weights and features

| Change | Games | Δ VP | Verdict |
|---|---|---|---|
| `units` 0.6→1, `tacticToken` 1.5→1 | 16 | +1.19 ± 0.47 | significant, adopted |
| `units` 1→1.3 | 24 | −0.77 ± 0.49 | worse, rejected |
| `tacticToken` 1→0.6 | 24 | −0.75 ± 0.44 | worse, rejected |
| keep a garrison only under threat | — | fixed Jol-Nar never expanding (2 infantry, both on structured planets) | adopted |
| combat: attack fleets at ≥ 60% odds, retreat below 25%, `enemyUnits` 0.4 | 20 + 40 | +0.53 ± 0.53, +0.61 ± 0.32 | ~2 se combined, adopted |
| `homeThreat` 0 / 0.3 / 0.8 | 42 | all within ±0.05 | no effect: home defenders (dock, PDS, infantry) rarely outweighed; kept at 0.3 |
| agenda voting by simulating outcomes (`vote`) | 40 | +0.15 ± 0.36 | no measurable effect; kept (free, sensible) |
| progress for unmeasured objectives (`extraProgress`) | 40 | +0.35 ± 0.38 | not significant; kept |
| `reach` (credit for planets loaded carriers could take next turn) 0 / 0.3 / 0.8, plus staging loaded carriers into empty systems | 48 | 0.3 vs 0: +0.03 ± 0.32; 0.8 worse by 0.55 | no gain, removed |
| new tokens fill fleet to 6, strategy to 3 (vs 4 and 2) | 48 | −1.43 ± 0.30 | significantly worse: 8.9 activations a game instead of 13 |
| new tokens fill fleet to 5, strategy to 4 | 48 | −1.55 ± 0.25 | significantly worse |
| new tokens fill fleet to 3 or 4, strategy to 1 (vs 4 and 2) | 48 | +0.86 ± 0.32, +0.90 ± 0.29 | significant: 16.7 activations a game instead of 11.9; adopted fleet 4, strategy 1 |
| strategy target 0 (vs 1) | 48 | −0.44 ± 0.36 | worse (20 activations, but fewer secondaries); kept 1 |
| `tacticToken` 1→1.4 | 48 | −0.33 ± 0.33 | not better; kept 1 |
| systems simulated per turn (`targets`) 5 / 8 / 12 | 48 | 8 vs 5: +0.76 ± 0.33; 8 vs 12: −0.22 ± 0.31 | 5 is significantly worse, mostly because home production fell out of the top 5 (3.9 builds a game instead of 7); systems the bot can produce in are now always simulated, on top of the 8 |
| commodity swaps with neighbours (`trade`): offered when both sides' value rises, accepted when one's own does | 40 | +0.32 ± 0.29 | not significant, but understated: seats alternate trader / non-trader and only neighbours trade, so traders mostly faced refusals (5.8 offers, 0.7 accepted a game); kept |
| strategy card values: Leadership 6→9, Warfare 3→5 | 48 | −0.09 ± 0.34 | no change (Leadership is already first choice) |
| strategy card values: Imperial 5→8, Technology 5.5→7 | 48 | −0.95 ± 0.35 | significantly worse: passing up Leadership costs activations (13.7 a game instead of 18.9) |
| attack only at ≥ 80% odds (vs 60%) | 48 | −0.20 ± 0.30 vs default | no difference; kept 60% |
| strategy card values: Technology 5.5→4, Imperial 5→4 | 48 | −0.22 ± 0.29 vs default | no difference; kept |
| two-ply lookahead: top 3 candidates credited with their best follow-up action (`followUp` 0.5 / 1) | 36 | one-ply ahead by +0.17 ± 0.34 and +0.39 ± 0.42 | no gain at 3× the time; off by default. The follow-up ignores opponents' moves in between |
| **cumulative**: tonight's scorer vs itself with every new option off (`attacks=0,retreat=0,enemyUnits=0,homeThreat=0,vote=0,extraProgress=0,trade=0,strategy=2`) | 40 | +2.37 ± 0.19 | significant; wins 36 of 40. Changes without an off switch (production systems always simulated, technology chosen by simulation, decks reshuffled in simulations) are in both |
| `enemyUnits` 0.4 → 0.15 / 0.8 | 48 | default ahead by +0.27 ± 0.34 and +0.23 ± 0.37 | flat near 0.4; kept |

## Value network

`evaluate`'s hand-set weights replaced by a small network (`net/`) trained on
self-play to predict each seat's final victory points. Everything else about
the scorer stays: candidate moves, simulation, combat sampling.

    yarn net:selfplay --out arena-results/selfplay/<run> --seeds 450
    yarn net:train --data arena-results/selfplay/<run> --out app/game/bots/net/models/<name>.json
    yarn arena --bots scorer,scorer:net=<name>

- Features (`net/features.ts`): 65 numbers seen from one seat: victory points
  and the gap to the leader, objective progress split public / secret,
  planets and their values, tokens, technologies by colour, armies (own,
  neighbours', everyone's), strategy cards, phase, and `evaluate` itself.
- Network (`net/mlp.ts`): two ReLU layers (64, 32) plus a linear path from the
  inputs to the output, trained with Adam in plain TypeScript.
- Positions: every 6th move, from every seat; about 1,300 per game. Games,
  not positions, are split between training and validation.

Results are measured against the scorer with the hand-written value, over
48 games (16 seeds × 3 rotations). Data: 193 all-scorer games, 240k positions.

| Model | Target | Validation error: mean / `evaluate` fitted / model | Arena vs scorer | Verdict |
|---|---|---|---|---|
| v1: MLP 32-16 | final VP | 5.10 / 3.97 / 2.72 VP² | −2.15 ± 0.36 | much worse: takes 6.9 planets a game instead of 9.5 |
| v1-linear: no hidden layer | final VP | 5.10 / 3.97 / 2.83 | −2.43 ± 0.37 | much worse: 5.1 planets |
| v1 blended 25% / 50% with `evaluate` (`netShare`) | final VP | | −0.91 ± 0.31 / −1.03 ± 0.35 | still significantly worse |
| v2-round: MLP 32-16 | `evaluate` one round later (`--horizon 25`) | 14.1 / 1.94 / 1.71 (`evaluate` units ÷ 10) | −0.51 ± 0.33 | not significant |
| v2-round blended 50% | `evaluate` one round later | | +0.13 ± 0.31 | level with the scorer |
| v3-td blended 50%: trained on v2-round's blended value a round later (`--bootstrap v2-round`) | bootstrapped | 13.5 / 1.99 / 1.58 | −0.08 ± 0.28 | level |
| v2-2rounds blended 50% | `evaluate` two rounds later (`--horizon 50`) | 15.1 / 3.92 / 3.27 | −0.14 ± 0.37 | level |
| v4-td-large: MLP 64-32, bootstrapped from v3-td; 787 games (193 scorer + 594 v2-round-blend), 1M positions | bootstrapped | — / 1.84 / 1.36 | blended 50%: +0.17 ± 0.25; alone: +0.00 ± 0.26 (72 games) | level; the first network to hold level without `evaluate` in the blend. Takes more planets (7.6 vs 6.8 a game) |
| v5-pure: MLP 64-32, trained only on v4-td-large's own value a round later (`--bootstrap-share 1`), same data | bootstrapped, no `evaluate` | 11.2 / 2.22 / 1.35 | alone: −0.14 ± 0.26; v4 alone in the same run −0.31 ± 0.26 (72 games) | level. v4 alone measured +0.00 and −0.31 in two runs: differences under ~0.3 VP are noise at this size |
| v6: MLP 64-32 from v5-pure, all 1,193 games (1.5M positions) | bootstrapped, no `evaluate` | 10.9 / 2.67 / 1.30 | alone: **−0.34 ± 0.11 (300 games)** | significantly worse: more planets (7.7 vs 6.9) and activations, fewer objectives, behind from round 3 (1.47 vs 1.72 VP). Without `evaluate` in the target, generations drift towards expansion for its own sake |
| **v4-td-large blended 50%, retested** | bootstrapped | | **+0.42 ± 0.09 (300 games, paired by seed)** | **significantly better**: wins 18.9% of seats to the scorer's 14.4%; more planets (7.8 vs 6.9) and objectives (5.42 vs 5.18), ahead from round 6. The first network to beat the hand-written value. The 72-game estimate (+0.17 ± 0.25) was right in sign but couldn't show it |

The networks do change the bot's play: over one replayed scorer game (149
turns), v2-round alone picks the scorer's move 72% of the time, blended
50% 83%, v3-td blended 80%, and v1 56%. Level results mean the changed
decisions are no better or worse on average, not that nothing changed.

What went wrong with final VP as the target: the network predicts outcomes
well across positions (78% of same-moment seat pairs ordered right, against
72% for `evaluate`), but mostly from what no move changes: round, faction
(`commodityLimit` gives it away), the others' scores. Choosing a move
compares positions that differ only in what the move changed, a planet or a
few ships, whose effect on a final score 1,000 moves away is small next to
the noise; the network gets those differences wrong (the linear model's
weight per planet is −0.085 VP, offset by resources and influence) and the
bot acts on them. Predicting the hand-written value a round later is far
less noisy and shows a move's effect quickly, which is enough to match the
scorer; the next steps are to bootstrap from the model's own later values
(temporal-difference learning) and to record games played by it.

## Arena statistics

Comparisons are paired by seed (`compare` in `arena.ts`): a seed's
rotations play the same map and factions with the bots swapped, so
averaging within a seed first cancels faction and chair strength. On the
300-game v6 run that cut the variance 1.65×: ±0.086 instead of ±0.110.

`--until-significant` stops once every comparison with the first bot is 3.2
standard errors from zero, checked after each seed from `--min-seeds` (10)
on. Simulated over 10–150 seeds: equal bots are wrongly declared different
4% of the time; real differences of 0.5 VP settle in about 40 seeds (80
games for two bots), 0.3 VP in about 90 (73% detected within 150), 0.2 VP
is detected only a third of the time.

Checked by rerunning the v4 blend against the scorer on fresh seeds (from
2000): stopped after 26 seeds (52 games) at +0.68 ± 0.18, confirming the
300-game result. A run that stops early overstates the size of a
difference (it stops on a high), so take sizes from fixed-size runs.

## Speed

Engine, December 12: reaction windows gathered everything every player
held (every unit's abilities, every legendary planet) after nearly every
move, through immer's proxies, then kept what could respond: 54% of an
all-scorer game. Each window now has an index, built once, of the kinds of
reaction with an effect in it and the unit types whose abilities do, and
only those are gathered; `unitFor` caches its answers. An all-scorer game:
18.8 s → 8.6 s (2.2×); three mixed games (baseline, passive, scorer, the v4
network) 30.3 s → 14.7 s. Every move of all four games is unchanged.

All-scorer game: 44 s → 31 s by estimating production inside simulations
instead of trying every bundle through the engine. 70% of the remaining time
is the engine's `applyAction` (immer copies, reaction windows); emptying the
simulated log and turning off immer's auto-freeze made no difference.

## Strategy-card values

`yarn cards:record` played 1,200 games (all 17 base factions, 6 drawn per
seed, seeds 20000–21199) with the v4 blend bot taking 25% of its picks at
random: 58,556 picks, 14,462 random. `yarn cards:analyze` fits only the
random picks, so a card's effect is not confused with why the bot chose it.
Outcome: change in blended value (0.5 × v4 + 0.5 × evaluate/10) from the
pick to the start of the next round; controls for pick order, faction and 19
context features.

Card effect relative to the average card (± se of the difference):

| card | value a round on | VP that round | bot's own picks |
| --- | --- | --- | --- |
| leadership | +0.24 ± 0.05 | +0.01 ± 0.03 | 21% |
| construction | +0.18 ± 0.03 | −0.06 ± 0.01 | 9% |
| warfare | +0.15 ± 0.03 | −0.01 ± 0.02 | 3% |
| trade | +0.11 ± 0.03 | +0.04 ± 0.02 | 16% |
| technology | +0.10 ± 0.03 | −0.01 ± 0.02 | 19% |
| imperial | −0.23 ± 0.04 | +0.20 ± 0.02 | 19% |
| diplomacy | −0.25 ± 0.03 | −0.06 ± 0.02 | 3% |
| politics | −0.29 ± 0.03 | −0.10 ± 0.01 | 11% |

A trade good on the card is worth +0.15 ± 0.02. By round: warfare falls
from +0.31 (rounds 1–2) to −0.02 (7+); construction rises +0.05 → +0.26;
technology −0.05 → +0.16; politics −0.18 → −0.39.

Held-out games (20%), mean squared error against position only: one value
per card −2.65%; + card × round −2.74%; + card × context −2.95%; + card ×
faction −2.96%. Context adds a little; faction adds nothing measurable
(largest adjustment 0.02).

Doubt: imperial gains the most VP that round yet scores worst on value, and
by final VP and win rate (too noisy to rank: ± 0.05–0.09 VP) it is among the
best. The value measure may undercount scored points against board
position, which would teach the model to avoid imperial.

Arena, against the v4 blend, seeds 1–150, all factions, 300 games:

- `cards=v1` (value outcome): −0.19 ± 0.09 VP per seat; 13.2% wins against
  20.1%. It ended with 7.7 planets against 6.3: the value measure rewards
  board position over points, as the imperial result suggested.
- `cards=v1-vp2` (`--outcome vp2`, VP gained over two rounds): +0.05 ± 0.09,
  no difference. By VP the cards read sensibly: imperial goes from +0.02
  (rounds 1–2) to +0.36 (7+); warfare +0.15 → −0.18; trade best early
  (+0.17); diplomacy always weak (−0.10). Final-VP outcome agrees but is
  noisier. Context improves held-out error 1.1%, faction nothing.

The bot's fixed ranking already captures most of what picks are worth;
which card is picked moves a round's VP by about ±0.2, so a better ranking
is worth well under the 0.1–0.2 VP per seat these runs can see.

(The first run printed ± 0.44 for every card: the intercept and the card
indicators are collinear, so a card's own error is meaningless. It now
reports the error of card − average card.)

## Round planner

Where points were lost (6 all-v4-blend games, seeds 101–106, 306 seat
status phases): 50% scored no public objective, and in 77% of those the
nearest unmet one was over half done. 16% had two publics met, one wasted;
16% had a secret met. Of the near misses, 73 of 129 were objectives paid
for at status (sway_council 37, monument 18, then manipulate_law,
golden_age, trade_routes, centralize_trade): `evaluate` counts exhausted
planets towards costs, so the bot spends during the round what it needed
to score.

`planner.ts`: at a round's first decision each seat commits to the public
and the secret nearest to scoring, judging costs from ready planets and
trade goods as the status phase does. The scorer adds `plan` × Σ points ×
progress of the targets to its value; strategy cards that help an unmet
target gain `planCards` (3) × points still to go (technology: unit upgrade
and colour objectives; construction: structures; leadership: tokens;
trade and diplomacy: costs); research prompts are simulated. Off by
default (`plan=0`).

All seats planning (`plan=6`, same 6 seeds): 0.77 VP per status phase
against 0.70; every game ended in victory against 4 of 6.

Against the v4 blend, seeds 1–150, all factions, 300 games each:

| plan | VP per seat | planets (it, opponent) |
| --- | --- | --- |
| 3 | +0.19 ± 0.08 | 6.8, 7.2 |
| 6 | −0.02 ± 0.08 | 6.8, 7.2 |
| 12 | −0.25 ± 0.09 | 6.6, 7.3 |

Planning scores sooner (at round 2: 1.0 VP against 0.7 with `plan=6`) but
gives up growth, and a heavy plan loses the lead by round 5.

`plan=1.5` on the same seeds: −0.05 ± 0.08. Confirming `plan=3` on fresh
seeds 1000–1299 (600 games): +0.06 ± 0.06, and fewer wins (279 against 321
of 600 seats' worth). The +0.19 was mostly the luck of picking the best of
three on one seed set. Planning as built is no real gain: what it gains
in early points it loses in planets (6.8 against 7.2), and the early
lead does not compound.

Each part alone against the v4 blend, seeds 2000–2149, 300 games each:
`planCards=3` +0.07 ± 0.08; `planResearch=1` +0.01 ± 0.01 (lone research
prompts are rare: most research comes from the technology card, already
simulated); `plan=3,planCosts=0` −0.03 ± 0.06; `plan=3` −0.13 ± 0.08. No
part helps; holding back what pays for a cost is the one that leans
negative. The planner stays off.

## Opponent replies

`replies=<share>`: after each of the 4 leading candidates, every opponent
still acting gets one simulated tactical action against its likeliest
target among systems holding the bot's units; the share given of the worst
result's loss comes off the candidate's value. About 20% slower.

Against the v4 blend, seeds 3000–3149: `replies=1` −0.51 ± 0.15 (stopped
at 46 seeds: the worst case makes it timid); `replies=0.5` −0.02 ± 0.08.
Off by default.

## Automatic tuning (SPSA)

`yarn tune --out DIR --hours H` tunes 26 settings at once (`tune/params.ts`):
the 20 evaluation weights (multiplicative, ±20% probes), `netShare`,
`attackOdds`, `fleet`, `strategy`, `planCards` and `aim`. Each step perturbs every
setting by ±c with random signs and plays + against − (3 seats each, both
rotations of one seed); every setting moves by its sign times the VP margin.
About 19 steps (38 games) a minute on 9 workers; state resumes from
`state.json`. Run of 12–13 Dec in `arena-results/tune/run1`.

| block | steps | against v4 blend | against previous block |
| --- | --- | --- | --- |
| 1 (2.5 h) | 2,922 | +1.18 ± 0.31 (34 games, stopped early, seeds 60000+) | |
| 2 (+2.2 h) | 5,549 | +0.79 ± 0.08 (300 games, seeds 61000–61149) | +0.19 ± 0.09 (seeds 61500–61649) |
| 3 (+1.5 h) | 6,436 | +0.77 ± 0.07 (600 games, seeds 62000–62299) | −0.07 ± 0.08 (seeds 63000–63149) |

Tuning levelled off after block 2; blocks 2 and 3 are equally strong.
Block 3, rounded to 3 figures, is now the scorer's default
(`DEFAULT_WEIGHTS`, `DEFAULT_SCORER`). The old settings remain as presets:
`hand` (hand-set weights, no network) and `v4` (hand-set weights, v4 at
half share). `scorer` against `v4`, seeds 66000–66149: +0.79 ± 0.09.
The network's features still use the hand-set weights (`HAND_WEIGHTS`).

Against a different opponent, plain `scorer` (no network), seeds
64000–64149: block 2 +1.04 ± 0.08, the v4 blend +0.18 ± 0.09. The gain is
not tied to the opponent it was tuned against. `tuned` against
`tuned:netShare=0`, seeds 65000–65149: +0.83 ± 0.09, so the network still
matters with the tuned weights.

### Retraining the network on tuned games

800 all-tuned self-play games (seeds 20000–20799, `arena-results/selfplay/tuned`,
950k positions), trained as v4 was: horizon 25, `--bootstrap v4-td-large`,
share 0.5, MLP 64-32.

| model | data | validation error (network / `evaluate` fitted) | arena vs `scorer` (v4), seeds 67000–67149 |
| --- | --- | --- | --- |
| v7 | tuned games only | 1.53 / 2.07 (best at epoch 1: overfits) | −0.05 ± 0.08 |
| v7-all | tuned + the 1,193 older games | 1.41 / 1.95 (best at epoch 4) | +0.09 ± 0.08 |

No gain: v4 stays. Both run at the tuned `netShare` of 0.31, chosen for v4.
The target still blends the network with the hand-set `evaluate`, which the
bot no longer uses; recording the tuned `evaluate` with each position would
let the target match the bot.

### Game pace

Tuned `scorer` against `v4` (seeds 66000–66149, 300 games): 7.9 rounds on
average, 92% won outright. Leader's VP at the end of rounds 3–8: 2.6, 4.0,
5.6, 7.2, 8.6, 9.6; 34% of games are over by the end of round 7. The old
bots (v4 blend against the hand-set scorer) take 8.3 rounds, with the leader
on 5.3 after round 5. Good human games end late in round 5 or early in round 6.
Block 2 against the blend: 21.3% wins against 12.0%, 7.1 VP against 6.3,
more activations (16.5 against 15.0) and more planets (7.2 against 6.8).

What moved (block 2, against defaults): strategy tokens ×2.7, enemy units
×1.5, vp ×1.3, technology ×1.2, fleet tokens ×1.2, units ×0.64, action cards
×0.8, `fleet` 4 → 2 (fill the fleet pool to only 2 tokens, not 4, leaving more for tactics), `netShare`
0.5 → 0.31 (lean less on the network), `attackOdds` 0.6 → 0.50 and
`planCards` 0 → 2.9 (the planner's card bonus, which alone measured
+0.07, helps once the rest is tuned). Everything else stayed within ±15%.

## Points by source and Support for the Throne

The arena now reports pace (the leader's VP after rounds 4–7 and the share
of games won by then) and where each bot's points come from: publics,
secrets, Support for the Throne held, and other (custodians, Imperial on
Mecatol Rex, agendas). Human 10-point games end late in round 5 or early in
round 6, typically with 5 publics, 3 secrets, a Support for the Throne swap
and one more point.

27 all-tuned games before the swap: winners had 5.9 publics (7.5 VP, many
2-point stage II objectives from long games), 1.2 secrets, no Support for
the Throne, and 1.1 other (custodians, taken in rounds 3–4). Seats ended
holding 1.5 unscored secrets.

Swaps (`supportRound`, `supportVp`, `supportLead`; defaults 5, 7, 1):
willing from round 5 or at 7 VP, with a neighbour still holding their note
who would not reach the winning total and is at most 1 VP ahead; offered
to the furthest-behind such partner, and accepted on the same test.
Afterwards the search itself avoids activating the partner's systems, since
the simulated note goes back with its point. `hand` and `v4` never swap.

| run | games | result |
| --- | --- | --- |
| swap vs never (seeds 70000–70149) | 300 | +0.65 ± 0.05 |
| from round 3 vs round 5 (seeds 71000–71099, 3 bots) | 300 | −0.01 ± 0.07: swaps at 4.8 against 5.4, no cost seen |
| from round 7 or 9 VP vs round 5 | 300 | −0.52 ± 0.07: by then partners have given their notes away; only 40% get one |

All-tuned tables, seeds 72000–72099, 100 games each:

| | leader after r4 / r5 / r6 / r7 | games won by r5 / r6 / r7 |
| --- | --- | --- |
| nobody swaps | 4.3 / 6.0 / 7.5 / 8.8 | 1% / 8% / 31% |
| everyone swaps | 4.3 / 6.6 / 8.3 / 9.4 | 0% / 16% / 56% |

85% of seats swap, at round 5.1 on average. Games are faster, but still
about two rounds slower than good human play. Winners' secrets (1.2 of 3)
are now the largest gap.

## Re-tune on drafted maps

Arena games are now played on balanced drafted maps (`arena/maps.ts`), so
the settings were tuned again there: 8 hours from the previous defaults,
11,539 steps, 23,078 games (seeds 400000+, `arena-results/tune/drafted`).
The result, rounded to 3 figures, is now the default.

| run | games | tuned − previous defaults | wins (tuned / previous) |
| --- | --- | --- | --- |
| drafted maps, seeds 500000–500149 | 300 | +0.20 ± 0.08 | 149 / 151 |
| drafted maps, seeds 600000–600299 | 600 | +0.14 ± 0.06 | 295 / 305 |
| the old fixed map, seeds 610000–610149 | 300 | +0.00 ± 0.08 | 152 / 148 |

A gain in points but not in wins: the tuner maximises the VP margin. What
moved most: `enemyUnits` ×1.9, `objectiveMet` ×1.43, `vp` ×1.38, `secret`
×1.38, `fleetToken` ×1.35, `tradeGood` ×1.24; `planet` ×0.65, `actionCard`
×0.66, `progressPower` 2 → 1.42, `strategyToken` ×0.81, `netShare` 0.31 →
0.23, `planCards` 2.9 → 3.8.

Putting single settings back (tuned set ahead by, 300 games each, none
significant): `progressPower` 2 −0.06, `enemyUnits` 0.697 −0.11, `vp` and
`objectiveMet` together +0.03. No one setting carries the gain. Wider search
did not help either: 5 attack targets instead of 3, −0.04 ± 0.02 for the
tuned set; 12 tactical targets instead of 8, −0.06 ± 0.05.

`fleet` was inert: the fleet pool starts at 3, so any target of 3 or less
never adds a token, and the tuner's 2 → 1 played identical games. Its
default is now 3 (the same behaviour) and its range starts at 3.

Holding back planets for paid objectives was looked at first and dropped: in
54 games, a paid public that became affordable during the round and then went
unscored was, all but 3 times, given up for another public that status phase.
The rest that go unscored were never affordable: by round 4 about 3 of the
42 planets on the map are still free, so the economy stops growing.

## Closing out games

The settings tuned on drafted maps score more points but win no more often
(900 games against the previous defaults): they finish second 500 times
against 400 and last 404 times against 496, but first 444 times against
456. A seat on 9 VP at the end of a round went on to win 53% of the time
with the tuned settings and 63% with the old; when it lost, it nearly always
ended on 9. The tuner only measured VP margin, so a 10th point that wins
counted no more than any other.

Win share below is paired by seed: each game's winner counts +1 for the
first bot, −1 for the second; 600 games on drafted maps against `scorer`.

| change | win diff per game | VP |
| --- | --- | --- |
| `closing` 20 / 60 / 150: a bonus in `evaluate` for holding the points to win at the next status phase | +0.007 ± 0.005 / +0.010 ± 0.006 / +0.003 ± 0.006 | ±0.00 |
| `closingCards` 10: when the bot could win this round, prefer Imperial if scoring with it would win, else an early initiative | +0.027 ± 0.011 (308 of 600 wins) | +0.04 ± 0.01 |
| `closingCards` 30 | +0.030 ± 0.010 (309 of 600) | +0.02 ± 0.01 |
| aim at positional publics too (Intimidate Council, Make History, Become a Legend, Outer Rim, Control the Borderlands, Push Boundaries) | −0.010 ± 0.015 | −0.02 ± 0.02 |

`closing` changed almost no games: the bot rarely gives away a winning
status phase during the round, so it was dropped. The points that are
missing were never ready to score. `closingCards` 10 is now the default and
is tuned. The positional objectives now have progress measures in the
engine (shown with the other objectives' progress), which also aims research
and tactical targets at them; neutral for the bot. `evaluate` still values
them with its own measure, which the network's features depend on.

The tuner can now count wins: `yarn tune --win 3` adds 3 VP of margin for
each game a side wins.

A 6.5-hour tune with `--win 3` (9,900 steps from the current defaults,
seeds 1,100,000+) moved planetValue 1.06→1.89, tradeGood 1.02→1.95,
technology 3.19→5.23, specialty 0.59→1.08, progressPower 1.42→0.83 and
closingCards 10→19. Against the defaults it lost: win diff −0.023 ± 0.035
and VP −0.12 ± 0.06 over 600 drafted games (seeds 1,200,000+), −0.013 ±
0.046 and −0.07 ± 0.07 over 300 on the fixed map. Not adopted. A win is
one outcome per game against a VP margin per seat, so counting wins made
each step far noisier, and the settings drifted towards economy.

## What evaluate misses

1,080 all-scorer games on drafted maps (seeds 2,000,000+), 364k positions
(every 18th move, every seat). Each position records evaluate's raw terms,
the network's features and some candidates, against three outcomes: VP
gained over the next two rounds, final VP, and winning. Every column is
compared within its moment (same game, same move), so round, map and pace
drop out. `units` and `enemyUnits` are then the same thing (they sum to the
table's total) and only `units` is kept. Fits are on odd seeds and scored
on even, and the other way round; "points" are held-out R² added.

| | VP in 2 rounds | final VP | win |
| --- | --- | --- | --- |
| evaluate's terms, refitted | 28.6% | 44.4% | 17.4% |
| + each term × stage (leader's VP ÷ 10) | +2.2 | +3.8 | +1.5 |
| + holding Mecatol Rex | +1.1 | +0.7 | +2.2 |
| + `readyPoints` (best met public + best met secret) | +1.1 | — | +1.1 for "ready points would win" |
| + promissory notes held | +0.4 | — | — |
| + VP lead over the next seat | — | — | +1.8 |

The stage fits agree: met objectives, progress, planets, technology, and
strategy and tactic tokens all count for less as the leader nears 10, and a
technology predicts 0.3 final VP early but none late. Holding Mecatol Rex
predicts points beyond its planet value (the Imperial point). With
`readyPoints` in, the met-objective sum turns negative, as only one public
and one secret score each round, so evaluate overvalues a second met
public. These predict outcomes; whether acting on them wins is for the
arena.

## Observations

- Bots often pass with 2–7 tactic tokens unspent. That looked like waste, but
  tactic tokens turned out to be the bottleneck: moving new tokens out of the
  tactic pool cost 1.4–1.6 VP per seat.
- Effects of ~0.3 VP per seat need ~250 games to confirm at 2 se; a 40-game
  run resolves about ±0.7.
