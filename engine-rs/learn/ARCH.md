# Value network v1: exact forward pass

The reference is `model.py` (`ValueNet.forward`). This file is the spec for
reimplementing it (Rust: `engine/src/learn/net.rs`, checked by
`engine/tests/learn_net.rs`); outputs must match PyTorch within 1e-4.
`export_check.py` writes reference outputs to check against.

## Inputs (one position; batch dim omitted)

As in the shards (`FORMAT.md`). All float math is float32.

| name | shape | notes |
| --- | --- | --- |
| `systems` | `[S=64, F_sys]` | raw, un-normalised |
| `system_mask` | `[64]` | 1 = real system, 0 = padding |
| `edges` | `[E=512, 2]` int | system indices |
| `edge_mask` | `[512]` | 1 = real edge |
| `players` | `[6, F_pl]` | row 0 is `me` |
| `objectives` | `[O=16, F_obj]` | |
| `objective_mask` | `[16]` | |
| `global` | `[F_g]` | |

## Exported tensors (`models/<name>.safetensors`)

`Linear` weights are PyTorch layout `[out, in]`: `y = x @ W^T + b`.
D = 64.

| name | shape |
| --- | --- |
| `norm_sys_shift`, `norm_sys_scale` | `[F_sys]` |
| `norm_pl_shift`, `norm_pl_scale` | `[F_pl]` |
| `norm_obj_shift`, `norm_obj_scale` | `[F_obj]` |
| `norm_g_shift`, `norm_g_scale` | `[F_g]` |
| `own_proj` | `[F_sys, 6]` (fixed, not learned) |
| `sys_embed.weight`, `.bias` | `[64, F_sys]`, `[64]` |
| `pl_embed.weight`, `.bias` | `[64, F_pl]`, `[64]` |
| `obj_embed.weight`, `.bias` | `[64, F_obj]`, `[64]` |
| `mp.{r}.l1.weight`, `.bias` (r = 0,1,2) | `[64, 128]`, `[64]` |
| `mp.{r}.l2.weight`, `.bias` | `[64, 64]`, `[64]` |
| `trunk.l1.weight`, `.bias` | `[256, T]`, `[256]`, T = 64 + 384 + 384 + 64 + F_g |
| `trunk.l2.weight`, `.bias` | `[128, 256]`, `[128]` |
| `value_head.weight`, `.bias` | `[6, 128]`, `[6]` |
| `vp_head.weight`, `.bias` | `[6, 128]`, `[6]` |

The JSON sidecar `models/<name>.json` gives `dims` (`f_sys`, `f_pl`,
`f_obj`, `f_g`), `schema_version` and training info.

## Forward pass

`m = system_mask` as float, `relu(x) = max(x, 0)`, `lin(name, x) = x @ name.weight^T + name.bias`.

1. **Ownership** (from the raw features):
   `own = min(systems @ own_proj, 1) * m[:, None]` → `[64, 6]`.
   `own_proj[c, k]` is non-zero only for seat k's presence columns in
   `schema.json` `systems`: `p{k}_<unit>/4` for every unit type (carrier,
   cruiser, destroyer, dreadnought, fighter, flagship, warsun, infantry,
   mech, pds, spacedock; not `damaged`, not `command_token`), weighted 4
   (the divisor, so one unit counts 1), and `planets_controlled_p{k}`,
   weighted 1. So `own[s, k]` is 1 when seat k has any unit or controls
   any planet in system s, else 0. Read it from the file; don't rebuild it.
2. **Normalise:** `xs = (systems - norm_sys_shift) * norm_sys_scale`, and
   likewise `players` (pl), `objectives` (obj), `global` (g), per column.
3. **Embed systems:** `h = relu(lin(sys_embed, xs))` → `[64, 64]`. Padded
   rows are computed too; they never reach the output.
4. **Adjacency** `A [64, 64]`, zero-initialised: for each edge e with
   `edge_mask[e] = 1` and `(i, j) = edges[e]`, `A[i, j] += 1` and
   `A[j, i] += 1`. Then `A = min(A, 1)`, then `A[i, j] *= m[i] * m[j]`.
   (A self-edge i == j gives `A[i, i] = 1`.)
   `deg[i] = max(sum_j A[i, j], 1)`.
5. **Message passing**, for r = 0, 1, 2 in order:
   `nb = (A @ h) / deg[:, None]`;
   `u = relu(lin(mp.r.l1, concat([h, nb], -1)))` (h first, 128 wide);
   `h = h + lin(mp.r.l2, u)`.
6. **Pool systems:**
   `sys_mean = sum_s m[s] * h[s] / max(sum_s m[s], 1)` → `[64]`;
   `own_pool[k] = sum_s own[s, k] * h[s] / max(sum_s own[s, k], 1)` → `[6, 64]`.
7. **Players:** `p = relu(lin(pl_embed, xp))` → `[6, 64]`.
8. **Objectives:** `o = relu(lin(obj_embed, xo))` → `[16, 64]`;
   `obj_mean = sum_j om[j] * o[j] / max(sum_j om[j], 1)` with `om = objective_mask`.
9. **Concatenate**, in this order, row-major flattening:
   `z = [sys_mean (64), own_pool[0..6] (384), p[0..6] (384), obj_mean (64), xg (F_g)]`.
10. **Trunk:** `t = relu(lin(trunk.l2, relu(lin(trunk.l1, z))))` → `[128]`.
11. **Heads:** `value = softmax(lin(value_head, t))` (over the 6 seats,
    subtract max first); `vp = lin(vp_head, t)`, which is **final VP / 10**
    (multiply by 10 for VP).

Seat indices are relative to `me` (0 = me, then clockwise), as in the
encoding; the bot reads `value[0]`.

## Check file (`models/<name>.check.safetensors`)

`value [256, 6]` and `vp [256, 6]` (VP / 10) for rows `0..count` of the
shard named when it was made (`export_check.py --shard`); `count i64 [1]`.
A model with a move-score head also has `score [256]`.
Inputs are not copied: read the same rows from that shard.

## Policy head (optional)

A model trained by `train_policy.py` also has a policy head. Its sidecar gives `dims.f_cand`. The head gives one logit per candidate of the scorer's action choice (FORMAT.md, "Policy shards"). `ValueNet::policy_logits` in Rust checks it with `export_check.py --policy-shard` and `engine/tests/learn_net.rs` `policy_matches_pytorch`.

Inputs: one position, as above; `cand [C, F_cand]` raw; `cand_sys [C]` (a system row, or -1).

| name | shape |
| --- | --- |
| `norm_cand_shift`, `norm_cand_scale` | `[F_cand]` |
| `policy.l1.weight`, `.bias` | `[P1, 128 + 64 + F_cand]`, `[P1]` (P1 = 128) |
| `policy.l2.weight`, `.bias` | `[P2, P1]`, `[P2]` (P2 = 64) |
| `policy.l3.weight`, `.bias` | `[1, P2]`, `[1]` |

1. Run the forward pass above up to step 10. Keep `t [128]`, the trunk's output, and `h [64, 64]`, the system embeddings after message passing (step 5).
2. For each candidate c:
   - `hs = h[cand_sys[c]]` if `cand_sys[c] >= 0`, else zeros;
   - `x = concat([t, hs, (cand[c] - norm_cand_shift) * norm_cand_scale])`.
3. Compute `logit[c] = lin(policy.l3, relu(lin(policy.l2, relu(lin(policy.l1, x)))))`.

The value and vp heads are unchanged, so such a model also works as a plain value model.

## Move score head (optional)

A model trained by `train_move.py` also has a move-score head. Its sidecar gives `dims.move_hidden` (M, 64 by default). The head scores a position for `me`, in VP, as the scorer's blended value would: `values` divided by `weights.vp`, without the win/loss bonus. Only differences between one decision's candidates are trained, so its level is arbitrary. `Output::score` in Rust; `engine/tests/learn_net.rs` `matches_pytorch` checks it.

| name | shape |
| --- | --- |
| `move.l1.weight`, `.bias` | `[M, 128]`, `[M]` |
| `move.l2.weight`, `.bias` | `[1, M]`, `[1]` |

`score = lin(move.l2, relu(lin(move.l1, t)))`, where `t [128]` is the trunk's output (step 10).
