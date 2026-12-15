# Training a value network by self-play

The plan for learning TI4 play on the Rust engine. The base game comes
first. The encoding already has room for Prophecy of Kings and Thunder's
Edge, so the switch later is a change of data, not of schema.

## Approach: expert iteration on the scorer's search

The scorer already does a one-ply search:
1. It generates candidate moves (`bots/plans.rs`).
2. It simulates each through the engine.
3. It scores the result with a value function: `evaluate`, blended with a
   small network.

We keep the search and replace the value function with a larger network
that understands the map. The network trains on positions from its own
games, by bootstrapping (temporal-difference learning). This worked for v4
in TypeScript: `app/game/bots/EXPERIMENTS.md`, "Value network".

- **What it doesn't do yet:** a policy head (which candidates to try) and
  MCTS (search deeper than one ply). Both come after the value loop works.
- **Why no policy-based AlphaZero:** TI4's moves are compound (a fleet's
  movement, production orders). A full policy over them is a research
  problem of its own. The candidate generator is a ready-made, strong move
  prior.

## Parts

| Part | Where | Runs on |
| --- | --- | --- |
| Encoder: state and seat to tensors | `engine/src/learn/encode.rs` | CPU (Rust) |
| Self-play: games with exploration, writing shards | `engine/src/bin/selfplay.rs` | CPU, 10 threads |
| Inference: forward pass of the trained network | `engine/src/learn/net.rs` (hand-written, `matrixmultiply`, batched) | CPU |
| Training | `learn/` (Python, PyTorch) | GPU (MPS, M1 Max) |
| Gate: new network against the last and against `scorer` | `bin/arena` | CPU |

Weights go from PyTorch to Rust as safetensors. Rust and PyTorch must agree
on a shared set of test inputs to within 1e-4.

## Encoding (version 1)

Everything is seen from one seat (`me`), with the other players rotated so
that `me` is player 0, then clockwise. Only what that seat could see is
used: their own hand, and counts of everyone else's hidden cards.

- **`systems`: `[S, F_sys]`**, one row per system on the board.
  - Tile: anomalies, wormholes, planet count, and total resources and
    influence.
  - For each of the 6 players, relative to `me`: ship counts by type,
    ground forces, structures, and command token present.
  - Planets, summed: controller one-hot (6 plus none), exhausted,
    specialties, traits, legendary, attachments.
  - Flags: home system of seat k, Mecatol Rex, frontier token, activated
    this turn.
  - PoK and TE slots exist but are zero in base games: mechs, exploration
    tokens and relics.
- **`edges`: `[E, 2]`**, adjacency as `board::adjacent_systems`, with
  wormholes included.
- **`players`: `[6, F_pl]`**, per seat relative to `me`:
  - VP, and VP to go
  - command pools and trade goods/commodities
  - technologies by colour, plus a multi-hot over technologies
  - strategy cards held and exhausted
  - passed
  - action card count, secrets held and scored, and promissory notes
  - planets, resources and influence
  - leaders and relics (zero in base games)
- **`objectives`: `[O, F_obj]`**, the revealed publics plus `me`'s own
  secrets: points, stage, and who has scored it. Progress comes from
  `objective_progress` for every seat.
- **`global`: `[F_g]`**:
  - round, phase one-hot, speaker relative to `me`, laws in play;
  - the 65 hand-made features from `bots/net/features.rs` (a strong
    shortcut: v4 proved them useful).

## Network (version 1)

1. Embed each system row and each player row: a linear layer, then ReLU,
   width 64.
2. Run 3 rounds of message passing over the edges:
   `h ← h + MLP([h, mean of neighbours' h])`.
3. Pool the systems: their mean, plus the system rows weighted by
   ownership, per seat.
4. Concatenate everything, and pass it through an MLP (256 → 128).
5. Heads:
   - `value[6]`: each seat's expected share of the result, `softmax` over
     seats. The share is 1 for the winner, or, if nobody wins, final VP
     divided by the sum.
   - `vp[6]`: each seat's predicted final VP, as an auxiliary loss.

The bot uses the value of `me`, blended with `evaluate` as v4 was (the
`netShare` setting): `scorer:learned=<model>[,netShare=x][,learnedScale=k]`.
The learned term is `weights.vp × learnedScale × value[0]` (plus the
scorer's ±win bonus), so `learnedScale` is VP per unit of result share. Its
default, 25, makes the term's spread across a decision's candidates match
`evaluate`'s (median of per-decision standard deviations over 446 decisions
of scorer games with `dev`: `cargo run --release --bin learned -- scale`).
Re-measure for each new model; `learned bench` times the forward pass.
`engine/tests/learn_net.rs` checks it against PyTorch (`export_check.py`).

## Targets

Bootstrapped TD(λ):
- The target for a position is λ-mixed between the network's value for
  this seat about one round later and, at the end of the game, the actual
  result.
- λ = 0.7 to start. Earlier experiments found final results alone too
  noisy, and pure bootstrapping drifts (v6).
- Keep `evaluate` in the blend during play while the network is young.

## Loop

For each generation:
1. **Self-play:** about 2,000 games with the current network, with all six
   seats driven by it.
   - Exploration: softmax over the candidates' values at temperature τ
     (0.1 early), and greedy in the final round.
   - Sample every move, every seat, and write shards to
     `learn/data/gen-NNN/`.
2. **Train** on a replay window of the last 5 generations: Adam, batch
   1024, MSE on value plus 0.1 × MSE on VP, on the GPU (MPS). Export
   `learn/models/gen-NNN.safetensors`.
3. **Gate:** 600 paired-seed games against the last accepted network and
   against `scorer`. Accept when win share and VP are ≥ 2 se better against
   the last network. Track progress against `scorer`.
4. Repeat.

At about 4 games per second, self-play is about 9 minutes per generation,
and training should be about as long.

## Milestones

1. The network trained on scorer games (a supervised warm start) matches
   v4 in the arena.
2. The loop beats `scorer` by ≥ 2 se on win share.
3. Switch to PoK and TE once their parity recordings exist.

## Results

### Warm start (2026-12-14)

`warm-td` was trained on 2,000 scorer games (4.0M positions) with TD(λ=0.7) targets bootstrapped from the scorer's value. It beat `result` targets, which memorised individual games within one epoch:

| Model | Error vs result | Picks the winner | Scorer's estimate on the same games |
|---|---|---|---|
| `warm-td` | 0.112 | 47% | 0.119, 41% |

In the arena, blended into the scorer in place of v4, it was worse than the old model (plain `scorer`), and worse the more weight it got:

| netShare | Win diff per game | VP per seat |
|---|---|---|
| 0.227 | −0.07 ± 0.055 | −0.10 ± 0.09 |
| 0.5 | −0.15 ± 0.05 | −0.38 ± 0.09 |

It predicted outcomes well but separated the candidates of one decision badly, having only seen positions on the scorer's own path.

### First self-play loop (2026-12-14 21:29 to 2026-12-15 07:03)

`learn/loop.py --best warm-td --games 2000 --share 0.227` ran 22 generations, about 26 minutes each. Each generation:
- 2,000 self-play games, sampling every 6th move, temperature 0.05 VP;
- one epoch of training on `warm-sparse` plus the last 4 generations;
- a gate of 300 paired games against the current best.

Eleven generations were kept: 1–3, 5, 6, 8 and 10–12, then 20. Nearly all the gains came in the first 12 generations. From 13 to 22 only gen 20 was kept.

Final match against the old model (`scorer`, the v4 net at 0.227), 400 fresh seeds (8,000,000+), 800 paired games:

| Bot | Games won (of 800) | Win diff per game | VP per seat |
|---|---|---|---|
| `scorer:learned=gen-020,netShare=0.227,learnedScale=21.5` | 464 vs 336 | **+0.160 ± 0.031** | **+0.27 ± 0.05** |
| `scorer:learned=gen-008,netShare=0.227,learnedScale=21.4` | 463 vs 337 | +0.158 ± 0.032 | +0.18 ± 0.06 |

The learned value is still only 22.7% of the blend, so `evaluate` still carries most of the decision. Next: a policy head (see the memory of the plan), then selective search.
