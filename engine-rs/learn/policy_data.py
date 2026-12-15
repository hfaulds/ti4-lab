"""Policy shards (FORMAT.md, "Policy shards") -> batches of decisions.

Each row is one action choice of a learned scorer seat: the position
(encoded for the deciding seat, the same tensors as a value shard) and up
to C_MAX candidates with their features, target system row, the scorer's
blended value (VP) and which was best. Validation holds out the same games
as data.py (is_val_game on the game id)."""
import glob
import os

import numpy as np
import torch
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

from data import INPUTS, is_val_game, last_set, load_shard

CAND = ["cand", "cand_sys", "cand_mask", "cand_value"]
ROW = ["best", "chosen", "n_cand", "round", "game", "seat"]


def policy_paths(d):
    return sorted(glob.glob(os.path.join(d, "policy-*.safetensors*")))


def trim(b, s_cap, e_cap, c_cap):
    for k in ("systems", "system_mask"):
        b[k] = b[k][:, :s_cap]
    for k in ("edges", "edge_mask"):
        b[k] = b[k][:, :e_cap]
    for k in CAND:
        b[k] = b[k][:, :c_cap]
    return b


class PolicyWindow:
    def __init__(self, dirs, val_keep=0.5, seed=0):
        self.paths = [p for d in dirs for p in policy_paths(d)]
        if not self.paths:
            raise FileNotFoundError(f"no policy shards in {dirs}")
        rng = np.random.default_rng(seed)
        self.s_cap = self.e_cap = self.c_cap = 0
        self.n = 0
        self.n_val_games = 0
        val = []
        self.counts = []
        for p in self.paths:
            t = load_shard(p)
            m = len(t["game"])
            self.counts.append(m)
            self.n += m
            self.s_cap = max(self.s_cap, last_set(t["system_mask"]))
            self.e_cap = max(self.e_cap, last_set(t["edge_mask"]))
            self.c_cap = max(self.c_cap, last_set(t["cand_mask"]))
            vg = torch.tensor([is_val_game(g) for g in t["game"].tolist()])
            keep = vg & torch.from_numpy(rng.random(m) < val_keep)
            if keep.any():
                val.append({k: t[k][keep] for k in INPUTS + CAND + ROW})
            del t
        self.val = {k: torch.cat([v[k] for v in val]) for k in val[0]}
        self.val = trim(self.val, self.s_cap, self.e_cap, self.c_cap)

    def val_batches(self, batch=1024):
        n = len(self.val["best"])
        for s in range(0, n, batch):
            yield {k: v[s: s + batch] for k, v in self.val.items()}

    def train_batches(self, batch, group=4, seed=0, workers=3):
        stream = PolicyStream(self.paths, self.s_cap, self.e_cap, self.c_cap, batch, group, seed)
        return DataLoader(stream, batch_size=None, num_workers=workers, prefetch_factor=4,
                          multiprocessing_context="spawn", persistent_workers=False)

    def fit_norm(self, shards=8):
        """(shift, scale) of the candidate features over real candidates."""
        parts = [load_shard(p) for p in self.paths[:shards]]
        x = torch.cat([t["cand"][t["cand_mask"] > 0] for t in parts])
        mean, std = x.mean(0), x.std(0)
        return mean, torch.where(std > 1e-6, 1.0 / std, torch.ones_like(std))


class PolicyStream(IterableDataset):
    def __init__(self, paths, s_cap, e_cap, c_cap, batch, group, seed):
        self.paths, self.s_cap, self.e_cap, self.c_cap = paths, s_cap, e_cap, c_cap
        self.batch, self.group, self.seed = batch, group, seed

    def __iter__(self):
        info = get_worker_info()
        wid, nw = (info.id, info.num_workers) if info else (0, 1)
        order = np.random.default_rng(self.seed).permutation(len(self.paths))
        groups = [order[g: g + self.group] for g in range(0, len(order), self.group)][wid::nw]
        rng = np.random.default_rng(self.seed * 100 + wid + 1)
        carry, B = None, self.batch
        for grp in groups:
            parts = []
            for si in grp:
                t = load_shard(self.paths[si])
                keep = ~torch.tensor([is_val_game(g) for g in t["game"].tolist()])
                parts.append({k: t[k][keep] for k in INPUTS + CAND + ROW})
                del t
            b = trim({k: torch.cat([p[k] for p in parts]) for k in parts[0]}, self.s_cap, self.e_cap, self.c_cap)
            if carry is not None:
                b = {k: torch.cat([carry[k], b[k]]) for k in b}
            perm = torch.from_numpy(rng.permutation(len(b["best"])))
            full = len(perm) // B * B
            for s in range(0, full, B):
                yield {k: v[perm[s: s + B]] for k, v in b.items()}
            carry = {k: v[perm[full:]] for k, v in b.items()}


def soft_target(cand_value, cand_mask, best, tau, alpha):
    """(1 - alpha) * softmax(value / tau) over real candidates + alpha * one-hot(best)."""
    v = cand_value.masked_fill(cand_mask <= 0, -1e9)
    soft = torch.softmax(v / tau, -1)
    hard = torch.zeros_like(soft)
    hard[torch.arange(len(best)), best.long()] = 1.0
    return (1 - alpha) * soft + alpha * hard
