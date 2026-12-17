"""Reference outputs for the Rust forward pass.

  .venv/bin/python export_check.py --name warm-v1 --shard data/warm/shard-000.safetensors

Runs models/<name>.safetensors (the exported weights, via the same names
the Rust side reads) on the first 256 positions of the shard, on the CPU in
float32, and writes models/<name>.check.safetensors with:
  value [256,6], vp [256,6]   reference outputs (vp in VP / 10)
  score [256]                 the move-score head's output, if the model has one
  shard_offset i64 [1] = 0, count i64 [1] = 256
The inputs are not copied: Rust reads the same rows from the shard.

With --policy-shard (a policy-NNNNN shard; the model must have a policy
head) it also writes models/<name>.policy-check.safetensors: logits
[count, C_MAX] for those rows' candidates (padding -1e9)."""
import argparse
import json
import os

import numpy as np
import torch
from safetensors.torch import load_file, save_file

from data import HERE, INPUTS, load_shard
from model import SIZES, ValueNet, export_tensors


def load_exported(name):
    w = load_file(os.path.join(HERE, "models", f"{name}.safetensors"))
    dims = json.load(open(os.path.join(HERE, "models", f"{name}.json")))["dims"]
    model = ValueNet(dims["f_sys"], dims["f_pl"], dims["f_obj"], dims["f_g"], w["own_proj"], f_cand=dims.get("f_cand"),
                     move_hidden=dims.get("move_hidden", 0), **{k: dims[k] for k in SIZES if k in dims})
    names = export_tensors(model).keys()  # export name order == state_dict order
    model.load_state_dict(dict(zip(model.state_dict().keys(), (w[n] for n in names))))
    return model.eval()


def spec_forward(w, systems, sm, edges, em, players, objectives, om, glob):
    """ARCH.md, step by step, for one position, in numpy."""
    lin = lambda n, x: x @ w[n + ".weight"].numpy().T + w[n + ".bias"].numpy()
    relu = lambda x: np.maximum(x, 0)
    W = lambda n: w[n].numpy()
    m = sm.astype(np.float32)
    own = np.minimum(systems @ W("own_proj"), 1) * m[:, None]
    norm = lambda x, k: (x - W(f"norm_{k}_shift")) * W(f"norm_{k}_scale")
    h = relu(lin("sys_embed", norm(systems, "sys")))
    S = len(m)
    A = np.zeros((S, S), np.float32)
    for e in range(len(em)):
        if em[e]:
            i, j = int(edges[e, 0]), int(edges[e, 1])
            A[i, j] += 1
            A[j, i] += 1
    A = np.minimum(A, 1) * m[:, None] * m[None, :]
    deg = np.maximum(A.sum(1), 1)[:, None]
    rounds = sum(1 for k in w if k.startswith("mp.") and k.endswith(".l1.weight"))
    for r in range(rounds):
        nb = (A @ h) / deg
        h = h + lin(f"mp.{r}.l2", relu(lin(f"mp.{r}.l1", np.concatenate([h, nb], -1))))
    sys_mean = (m[:, None] * h).sum(0) / max(m.sum(), 1)
    own_pool = (own.T @ h) / np.maximum(own.sum(0), 1)[:, None]
    p = relu(lin("pl_embed", norm(players, "pl")))
    omf = om.astype(np.float32)
    o = relu(lin("obj_embed", norm(objectives, "obj")))
    obj_mean = (omf[:, None] * o).sum(0) / max(omf.sum(), 1)
    z = np.concatenate([sys_mean, own_pool.ravel(), p.ravel(), obj_mean, norm(glob, "g")])
    t = relu(lin("trunk.l2", relu(lin("trunk.l1", z))))
    lv = lin("value_head", t)
    v = np.exp(lv - lv.max())
    return np.concatenate([v / v.sum(), lin("vp_head", t)])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", required=True)
    ap.add_argument("--shard", required=True)
    ap.add_argument("--count", type=int, default=256)
    ap.add_argument("--policy-shard")
    a = ap.parse_args()
    model = load_exported(a.name)
    if a.policy_shard:
        t = load_shard(a.policy_shard)
        x = [t[k][: a.count] for k in INPUTS]
        with torch.no_grad():
            th, h = model.trunk_forward(*x)
            logits = model.policy_logits(th, h, t["cand"][: a.count], t["cand_sys"][: a.count], t["cand_mask"][: a.count])
        out = os.path.join(HERE, "models", f"{a.name}.policy-check.safetensors")
        save_file({"logits": logits.contiguous(), "count": torch.tensor([len(logits)])}, out,
                  metadata={"shard": os.path.abspath(a.policy_shard), "model": a.name})
        print(f"wrote {out}: logits[0]={logits[0][t['cand_mask'][0] > 0].tolist()}")
    t = load_shard(a.shard)
    x = [t[k][: a.count] for k in INPUTS]
    x = [v.float() if v.is_floating_point() else v for v in x]
    with torch.no_grad():
        value, vp = model(*x)
        extra = {"score": model.move_score(model.trunk_forward(*x)[0]).contiguous()} if hasattr(model, "move") else {}
    out = os.path.join(HERE, "models", f"{a.name}.check.safetensors")
    save_file({"value": value.contiguous(), "vp": vp.contiguous(),
               "shard_offset": torch.tensor([0]), "count": torch.tensor([len(value)])} | extra, out,
              metadata={"shard": os.path.abspath(a.shard), "model": a.name})
    w = load_file(os.path.join(HERE, "models", f"{a.name}.safetensors"))
    ref = np.stack([spec_forward(w, *[v[i].numpy() for v in x]) for i in range(len(value))])
    err = np.abs(ref - np.concatenate([value.numpy(), vp.numpy()], 1)).max()
    print(f"ARCH.md numpy reimplementation max abs diff: {err:.2e}")
    print(f"wrote {out}: value[0]={value[0].tolist()} vp[0]={(vp[0] * 10).tolist()}")


if __name__ == "__main__":
    main()
