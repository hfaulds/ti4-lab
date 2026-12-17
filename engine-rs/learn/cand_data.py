"""Candidate shards (FORMAT.md, "Candidate shards") -> batches of whole decisions.

A row is one end position of one candidate of a decision; a decision's rows
are consecutive and share (game, seat, ply). A shard can cut a decision in
two, so an index pass counts every decision's rows over all shards and only
decisions whose rows all lie in one shard are used. Decisions with a won
game among their ends (the scorer's +1000 / -100 bonus, which the Rust bot
adds itself) are left out too.

Batches hold whole decisions, about `rows` rows each, with:
  dec   [R] the row's decision, 0..ND-1 within the batch;
  cand  [R] the candidate's index in its decision (0..C-1);
  score, cand_score, value_now, final_vp, evaluate, best, chosen as stored.
  td    [R] with `td=` settings: the decision's TD(lambda) return for the
        deciding seat (`td_returns`), the same for all its rows; NaN when
        the game has no sampled position of that seat.
Validation holds out the same games as data.py (is_val_game on the game id)."""
import glob
import os

import numpy as np
import torch
from torch.utils.data import DataLoader, IterableDataset, get_worker_info

from data import INPUTS, is_val_game, last_set, load_shard

LABELS = ["game", "seat", "ply", "cand", "score", "cand_score", "value_now", "final_vp", "evaluate", "best", "chosen"]
WIN_SCORE = 50.0  # VP: an end this far above or below its decision's median holds a win bonus


def cand_paths(d):
    return sorted(glob.glob(os.path.join(d, "cands-*.safetensors*")))


def decision_keys(t):
    return (t["game"].long() << 24) | (t["ply"].long() << 3) | t["seat"].long()


def usable(t, total):
    """Rows of decisions that lie wholly in this shard and hold no win, and
    each row's decision index in the shard."""
    u, inv, cnt = torch.unique(decision_keys(t), return_inverse=True, return_counts=True)
    whole = (torch.tensor([total[k] for k in u.tolist()]) == cnt)[inv]
    return usable_rows(t["score"], inv, whole)


def usable_rows(score, inv, whole):
    """(rows kept, inv): rows whose decision is whole (per row) and whose
    ends' scores all lie within WIN_SCORE of the decision's median."""
    ok = whole.clone()
    for d in torch.unique(inv[whole]).tolist():
        m = inv == d
        sd = score[m]
        if (sd - sd.median()).abs().max() > WIN_SCORE:
            ok[m] = False
    return ok, inv


def trim(b, s_cap, e_cap):
    for k in ("systems", "system_mask"):
        b[k] = b[k][:, :s_cap]
    for k in ("edges", "edge_mask"):
        b[k] = b[k][:, :e_cap]
    return b


def pack(b, inv, order, rows):
    """Batches of whole decisions (in `order`) of about `rows` rows each."""
    members = {}
    for i, d in enumerate(inv.tolist()):
        members.setdefault(d, []).append(i)
    cur, n = [], 0
    for d in order:
        cur.append(d)
        n += len(members[d])
        if n >= rows:
            yield batch_of(b, members, cur)
            cur, n = [], 0
    if cur:
        yield batch_of(b, members, cur)


def batch_of(b, members, decs):
    idx = torch.tensor([i for d in decs for i in members[d]])
    out = {k: v[idx] for k, v in b.items()}
    out["dec"] = torch.tensor([j for j, d in enumerate(decs) for _ in members[d]])
    return out


class CandWindow:
    def __init__(self, dirs, val_keep=0.15, seed=0, td=None):
        """td: None, or the Window settings (lam, value_temp, win_discount,
        win_round) for each decision's TD return, from the value shards
        (`shard-*`) of the same directories."""
        self.paths = [p for d in dirs for p in cand_paths(d)]
        if not self.paths:
            raise FileNotFoundError(f"no candidate shards in {dirs}")
        # One pass: rows per decision over all shards, and a sample of the
        # held-out games' decisions (kept whole once every count is known).
        rng = np.random.default_rng(seed)
        total, keys, val, rounds = {}, [], [], {}
        self.s_cap = self.e_cap = 0
        for p in self.paths:
            t = load_shard(p)
            key = decision_keys(t)
            u, inv, cnt = torch.unique(key, return_inverse=True, return_counts=True)
            for k, c in zip(u.tolist(), cnt.tolist()):
                total[k] = total.get(k, 0) + c
            keys.append((u, cnt))
            first = torch.zeros(len(u), dtype=torch.long).scatter_(0, inv.flip(0), torch.arange(len(inv)).flip(0))
            rounds.update(zip(u.tolist(), t["round"][first].tolist()))
            self.s_cap = max(self.s_cap, last_set(t["system_mask"]))
            self.e_cap = max(self.e_cap, last_set(t["edge_mask"]))
            vg = torch.tensor([is_val_game(g) for g in t["game"].tolist()])
            keep = vg & torch.from_numpy(rng.random(len(u)) < val_keep)[inv]
            if keep.any():
                val.append({k: t[k][keep] for k in INPUTS + LABELS} | {"_k": key[keep], "_n": cnt[inv[keep]]})
            del t
        self.total = total
        self.td = td_returns(dirs, rounds, **td) if td is not None else None
        self.decisions = sum(int((torch.tensor([total[k] for k in u.tolist()]) == c).sum()) for u, c in keys)
        v = {k: torch.cat([x[k] for x in val]) for k in val[0]}
        whole = torch.tensor([total[k] for k in v["_k"].tolist()]) == v.pop("_n")
        _, inv = torch.unique(v["_k"], return_inverse=True)
        ok, _ = usable_rows(v["score"], inv, whole)
        if self.td is not None:
            v["td"] = td_of(v["_k"], self.td)
        self.val = trim({k: x[ok] for k, x in v.items() if k != "_k"}, self.s_cap, self.e_cap)
        _, self.val["_d"] = torch.unique(inv[ok], return_inverse=True)

    def val_batches(self, rows=2048):
        d = self.val["_d"]
        b = {k: v for k, v in self.val.items() if k != "_d"}
        yield from pack(b, d, range(int(d.max()) + 1), rows)

    def train_batches(self, rows, group=4, seed=0, workers=3):
        stream = CandStream(self.paths, self.total, self.s_cap, self.e_cap, rows, group, seed, self.td)
        return DataLoader(stream, batch_size=None, num_workers=workers, prefetch_factor=4,
                          multiprocessing_context="spawn", persistent_workers=False)


class CandStream(IterableDataset):
    def __init__(self, paths, total, s_cap, e_cap, rows, group, seed, td=None):
        self.paths, self.total, self.s_cap, self.e_cap, self.td = paths, total, s_cap, e_cap, td
        self.rows, self.group, self.seed = rows, group, seed

    def __iter__(self):
        info = get_worker_info()
        wid, nw = (info.id, info.num_workers) if info else (0, 1)
        order = np.random.default_rng(self.seed).permutation(len(self.paths))
        groups = [order[g: g + self.group] for g in range(0, len(order), self.group)][wid::nw]
        rng = np.random.default_rng(self.seed * 100 + wid + 1)
        for grp in groups:
            parts, invs, off = [], [], 0
            for si in grp:
                t = load_shard(self.paths[si])
                ok, inv = usable(t, self.total)
                keep = ok & ~torch.tensor([is_val_game(g) for g in t["game"].tolist()])
                parts.append({k: t[k][keep] for k in INPUTS + LABELS})
                if self.td is not None:
                    parts[-1]["td"] = td_of(decision_keys(t)[keep], self.td)
                invs.append(inv[keep] + off)
                off += int(inv.max()) + 1
                del t
            b = trim({k: torch.cat([p[k] for p in parts]) for k in parts[0]}, self.s_cap, self.e_cap)
            _, inv = torch.unique(torch.cat(invs), return_inverse=True)
            yield from pack(b, inv, rng.permutation(int(inv.max()) + 1).tolist(), self.rows)


def td_returns(dirs, rounds, lam=0.7, value_temp=40.0, win_discount=1.0, win_round=6):
    """{decision key: TD(lambda) return of the deciding seat} for decisions
    keyed as `decision_keys`, with their rounds in `rounds`. The rule is
    data.py's: the successor is the seat's first sampled position (value
    shards) in a later round, and the return is (1 - lam) * V(succ) +
    lam * G(succ), V the playing network's shares and G that position's
    TD(lambda) target. Without a successor, the seat's (discounted) result.
    Seats are rotated in the shards, so index 0 is the seat's own."""
    from data import Window
    out = {}
    keys = np.array(list(rounds.keys()), dtype=np.int64)
    game, ply_seat = keys >> 24, keys & ((1 << 24) - 1)
    seat, rnd = ply_seat & 7, np.array([rounds[k] for k in keys.tolist()], dtype=np.int64)
    for d in dirs:
        w = Window([d], target="td", lam=lam, value_temp=value_temp, val_keep=0.0, win_discount=win_discount,
                   win_round=win_round)
        g = (w.L["gid"].long() * 8 + w.L["seat"].long()).numpy()
        r = w.L["round"].long().numpy()
        order = np.lexsort((w.L["ply"].numpy(), g))
        K, R = g[order], r[order]
        G, V = w.target[order, 0].numpy(), w.scorer[order, 0].numpy()
        q = game * 8 + seat
        at = np.searchsorted(K * 1000 + R, q * 1000 + rnd + 1, side="left")
        has = (at < len(K)) & (K[np.minimum(at, len(K) - 1)] == q)
        last = np.searchsorted(K, q, side="right") - 1
        seen = (last >= 0) & (K[np.maximum(last, 0)] == q)
        a = np.minimum(at, len(K) - 1)
        val = np.where(has, (1 - lam) * V[a] + lam * G[a], G[np.maximum(last, 0)])
        for k, x, ok in zip(keys.tolist(), val.tolist(), seen.tolist()):
            if ok:
                out[k] = x
    return out


def td_of(key, td):
    return torch.tensor([td.get(k, float("nan")) for k in key.tolist()], dtype=torch.float32)


def per_candidate(x, dec, cand, nd, nc):
    """[ND, C] means of row values x over each candidate's rows, and the mask
    of candidates present."""
    idx = dec * nc + cand
    s = torch.zeros(nd * nc, device=x.device).index_add_(0, idx, x)
    n = torch.zeros(nd * nc, device=x.device).index_add_(0, idx, torch.ones_like(x))
    return (s / n.clamp(min=1)).view(nd, nc), (n > 0).view(nd, nc)


def centred(p, m):
    """p minus each decision's mean over its present candidates (0 elsewhere)."""
    mean = (p * m).sum(1, keepdim=True) / m.sum(1, keepdim=True).clamp(min=1)
    return (p - mean) * m
