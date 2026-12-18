"""Shards -> replay window -> batches with targets, split by game.

Shards are described in FORMAT.md. A window of millions of positions doesn't
fit in RAM (~45 KB each, dense), so:
  1. An index pass reads every shard once and keeps only the labels (and a
     sample of validation positions). Targets are computed there, over whole
     games, since games cross shard boundaries.
  2. Training streams shards in groups (shuffled shard order, shuffled
     positions within a group), decompressed in DataLoader worker processes.
Positions are trimmed to the window's largest system and edge counts, which
drops padding (the model is mask-aware, so this changes nothing)."""
import glob
import os
import zlib

import numpy as np
import torch
import zstandard
from safetensors.torch import load, save_file
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

INPUTS = ["systems", "system_mask", "edges", "edge_mask", "players", "objectives", "objective_mask", "global"]
HERE = os.path.dirname(os.path.abspath(__file__))


def shard_paths(d):
    return sorted(glob.glob(os.path.join(d, "shard-*.safetensors*")))


def load_shard(path):
    raw = open(path, "rb").read()
    if path.endswith(".zst"):
        raw = zstandard.ZstdDecompressor().decompress(raw, max_output_size=1 << 31)
    return load(raw)


def is_val_game(gid, every=10):
    """Validation holds out 1 game in `every`, chosen by a hash of the id."""
    return zlib.crc32(np.int64(gid).tobytes()) % every == 0


class Window:
    """A replay window over one or more shard directories (oldest first)."""

    def __init__(self, dirs, target="result", lam=0.7, value_temp=40.0, val_keep=0.1, max_shards=None, seed=0,
                 win_discount=1.0, win_round=6, evaluate=False):
        self.paths = [p for d in dirs for p in shard_paths(d)][:max_shards]
        self.dir_of = {p: di for di, d in enumerate(dirs) for p in shard_paths(d)}
        if not self.paths:
            raise FileNotFoundError(f"no shards in {dirs}")
        rng = np.random.default_rng(seed)
        lab = {k: [] for k in ("gid", "seat", "ply", "round", "result", "final_vp", "value_now", "present")}
        if evaluate:  # also carry each row's evaluate (raw scorer units) into the batches
            lab["evaluate"] = []
        val, self.offsets, n = [], [], 0
        self.s_cap = self.e_cap = 0
        for p in self.paths:
            t = load_shard(p)
            m = len(t["game"])
            self.offsets.append(n)
            n += m
            gid = t["game"].long() + (self.dir_of[p] << 40)  # ids are unique per dataset (directory)
            for k in ("seat", "ply", "round", "result", "final_vp", "value_now") + (("evaluate",) if evaluate else ()):
                lab[k].append(t[k])
            lab["gid"].append(gid)
            lab["present"].append(t["players"][:, :, 0] > 0)
            self.s_cap = max(self.s_cap, last_set(t["system_mask"]))
            self.e_cap = max(self.e_cap, last_set(t["edge_mask"]))
            vg = torch.tensor([is_val_game(g) for g in gid.tolist()])
            keep = vg & torch.from_numpy(rng.random(m) < val_keep)
            if keep.any():
                val.append({k: t[k][keep] for k in INPUTS} | {"_i": torch.nonzero(keep).squeeze(1) + self.offsets[-1]})
        self.n = n
        self.offsets.append(n)
        L = {k: torch.cat(v) for k, v in lab.items()}
        self.L = L
        self.is_val = torch.tensor([is_val_game(g) for g in L["gid"].tolist()])
        res = L["result"]
        self.winner = torch.where(res.max(1).values >= 0.999, res.argmax(1), torch.full((n,), -1))
        self.scorer = value_shares(L["value_now"], L["present"], value_temp)
        goal = discounted_result(L, res, win_discount, win_round)
        self.target = td_targets(L, self.scorer, lam, goal) if target == "td" else goal
        self.lab = dict(target=self.target, winner=self.winner, final_vp=L["final_vp"], round=L["round"].long(),
                        is_val=self.is_val, result=res, scorer=self.scorer)
        if evaluate:
            self.lab["evaluate"] = L["evaluate"]
        self.val = self._attach({k: torch.cat([v[k] for v in val]) for k in val[0]}) if val else None

    def _attach(self, b):
        return attach(b, self.lab, self.s_cap, self.e_cap)

    def train_batches(self, batch, group=16, seed=0, workers=3):
        """CPU batches over the training games for one epoch, decompressed and
        shuffled by `workers` processes (each takes every workers-th group of
        `group` shards)."""
        stream = ShardStream(self.paths, self.offsets, self.lab, self.s_cap, self.e_cap, batch, group, seed)
        return DataLoader(stream, batch_size=None, num_workers=workers, prefetch_factor=4,
                          multiprocessing_context="spawn", persistent_workers=False)

    def val_batches(self, batch=4096):
        for s in range(0, len(self.val["target"]), batch):
            yield {k: v[s: s + batch] for k, v in self.val.items()}

    def fit_norm(self, shards=8):
        """Per-feature (shift, scale) from the first shards' training
        positions, over real rows only. Constant features get scale 1."""
        parts = [load_shard(p) for p in self.paths[:shards]]
        out = {}
        for name, key, mask in (("sys", "systems", "system_mask"), ("pl", "players", None),
                                ("obj", "objectives", "objective_mask"), ("g", "global", None)):
            x = torch.cat([t[key][t[mask] > 0] if mask else t[key].reshape(-1, t[key].shape[-1]) for t in parts])
            mean, std = x.mean(0), x.std(0)
            out[name] = (mean, torch.where(std > 1e-6, 1.0 / std, torch.ones_like(std)))
        return out


def attach(b, lab, s_cap, e_cap):
    """Trim padding and add the per-position labels (by global index `_i`)."""
    i = b.pop("_i")
    for k in ("systems", "system_mask"):
        b[k] = b[k][:, :s_cap]
    for k in ("edges", "edge_mask"):
        b[k] = b[k][:, :e_cap]
    for k in ("target", "winner", "final_vp", "round", "result", "scorer") + (("evaluate",) if "evaluate" in lab else ()):
        b[k] = lab[k][i]
    return b


class ShardStream(IterableDataset):
    def __init__(self, paths, offsets, lab, s_cap, e_cap, batch, group, seed):
        self.paths, self.offsets, self.lab = paths, offsets, lab
        self.s_cap, self.e_cap, self.batch, self.group, self.seed = s_cap, e_cap, batch, group, seed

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
                i = torch.arange(self.offsets[si], self.offsets[si + 1])
                keep = ~self.lab["is_val"][i]
                parts.append({k: t[k][keep] for k in INPUTS} | {"_i": i[keep]})
                del t
            b = attach({k: torch.cat([p[k] for p in parts]) for k in parts[0]}, self.lab, self.s_cap, self.e_cap)
            if carry is not None:
                b = {k: torch.cat([carry[k], b[k]]) for k in b}
            perm = torch.from_numpy(rng.permutation(len(b["target"])))
            full = len(perm) // B * B
            for s in range(0, full, B):
                yield {k: v[perm[s: s + B]] for k, v in b.items()}
            carry = {k: v[perm[full:]] for k, v in b.items()}


def last_set(mask):
    nz = torch.nonzero(mask.sum(0) > 0)
    return int(nz.max()) + 1 if len(nz) else 1


def value_shares(value_now, present, value_temp):
    """value_now as seat shares: softmax over present seats of
    value_now / value_temp (value_now is in raw scorer units; 40 fits the
    scorer's values to warm-start results best). Rows that already sum to 1
    (a network's shares) are used as they are."""
    vn = value_now.float()
    shares = torch.softmax((vn / value_temp).masked_fill(~present, -1e9), -1)
    already = (vn.sum(1) - 1).abs() < 1e-3
    return torch.where(already.unsqueeze(1), vn, shares)


def discounted_result(L, res, gamma, win_round):
    """The result with late wins counted for less: each game's result moves
    toward an even split over the present seats by gamma per round the game
    ended after `win_round` (gamma = 1 leaves it unchanged). Metrics against
    the result still use the undiscounted one."""
    if gamma >= 1.0:
        return res.clone()
    gid = L["gid"]
    _, inv = torch.unique(gid, return_inverse=True)
    end = torch.zeros(int(inv.max()) + 1, dtype=torch.long).scatter_reduce(
        0, inv, L["round"].long(), reduce="amax")[inv]
    present = L["present"].float()
    even = present / present.sum(1, keepdim=True).clamp(min=1)
    k = (gamma ** (end - win_round).clamp(min=0).float()).unsqueeze(1)
    return even + (res.float() - even) * k


def td_targets(L, V, lam, result=None):
    """TD(lambda) value target (TRAINING.md "Targets"), bootstrapping from V
    (value_shares of value_now). For each (game, seat), positions ordered by
    ply; succ(t) is the first later position of that seat with
    round >= round(t) + 1. Then
      G(t) = (1 - lam) * V(succ) + lam * G(succ),
      G(t) = result(t)                 when there is no successor."""
    V = V.numpy()
    G = (L["result"] if result is None else result).float().clone().numpy()
    key = (L["gid"] * 8 + L["seat"].long()).numpy()
    order = np.lexsort((L["ply"].numpy(), key))
    keys, rounds = key[order], L["round"].numpy()[order]
    bounds = np.flatnonzero(np.diff(keys)) + 1
    for start, end in zip(np.r_[0, bounds], np.r_[bounds, len(order)]):
        j = end
        for i in range(end - 1, start - 1, -1):
            while j - 1 > i and rounds[j - 1] >= rounds[i] + 1:
                j -= 1
            if j < end and rounds[j] >= rounds[i] + 1:
                G[order[i]] = (1 - lam) * V[order[j]] + lam * G[order[j]]
    return torch.from_numpy(G)


def synthetic(path, n=4096, f_sys=123, f_pl=164, f_obj=109, f_g=260, game0=0, seed=0):
    """A random raw shard of the documented shapes, for development."""
    g = torch.Generator().manual_seed(seed)
    result = torch.zeros(n, 6)
    result[torch.arange(n), torch.randint(0, 6, (n,), generator=g)] = 1
    f = lambda *s: torch.rand(*s, generator=g)
    t = {
        "systems": f(n, 64, f_sys), "system_mask": (torch.arange(64) < 40).float().repeat(n, 1),
        "edges": torch.randint(0, 40, (n, 512, 2), generator=g, dtype=torch.int32),
        "edge_mask": (torch.arange(512) < 200).float().repeat(n, 1), "players": f(n, 6, f_pl),
        "objectives": f(n, 16, f_obj), "objective_mask": (torch.arange(16) < 6).float().repeat(n, 1), "global": f(n, f_g),
        "game": (game0 + torch.arange(n) // 600).int(), "seat": (torch.arange(n) % 6).int(), "ply": torch.arange(n).int(),
        "round": (torch.arange(n) % 600 // 100).int(), "final_vp": torch.randint(0, 11, (n, 6), generator=g).float(),
        "result": result, "value_now": f(n, 6) * 100, "evaluate": torch.zeros(n),
    }
    os.makedirs(os.path.dirname(path), exist_ok=True)
    save_file(t, path)
