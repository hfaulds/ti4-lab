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

## Speed

All-scorer game: 44 s → 31 s by estimating production inside simulations
instead of trying every bundle through the engine. 70% of the remaining time
is the engine's `applyAction` (immer copies, reaction windows); emptying the
simulated log and turning off immer's auto-freeze made no difference.

## Observations

- Bots often pass with 2–7 tactic tokens unspent. That looked like waste, but
  tactic tokens turned out to be the bottleneck: moving new tokens out of the
  tactic pool cost 1.4–1.6 VP per seat.
- Effects of ~0.3 VP per seat need ~250 games to confirm at 2 se; a 40-game
  run resolves about ±0.7.
