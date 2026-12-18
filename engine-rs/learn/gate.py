"""Sequential gate: paired arena games in batches until it is clear whether bot A
is better than bot B, instead of a fixed number of seeds.

The statistic is the win difference per game, paired by seed (as compare.py):
x = (games A won - games B won) / games, for each seed's two rotations. A
sequential probability ratio test (normal approximation, variance estimated
from the games so far) weighs

    H0: A is no better than B (mean 0)
    H1: A is better by --delta wins per game

after each batch, and stops at the first boundary:
    accept  LLR >= log((1 - beta) / alpha)   A is better
    reject  LLR <= log(beta / (1 - alpha))   A is not better
With alpha 0.05 and beta 0.2, a network as good as the best is kept about 5% of
the time, and one better by delta about 80%. At --max-seeds without a decision
the gate rejects.

    learn/.venv/bin/python learn/gate.py BOT_A BOT_B --first-seed 9990000 --out learn/logs/x.gate.jsonl
"""
import argparse
import json
import math
import os
import subprocess
from collections import defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)  # engine-rs
ARENA = os.environ.get("ARENA_BIN") or os.path.join(ROOT, "target", "release", "arena")


def paired(lines, a, b):
    """Per-seed win and VP-per-seat differences, A minus B, averaged over the seed's games."""
    by_seed = defaultdict(lambda: [0.0, 0.0, 0])
    for line in lines:
        g = json.loads(line)
        seats = g["seats"]
        won = {bot: any(s["won"] for s in seats if s["bot"] == bot) for bot in (a, b)}
        vp = {bot: [s["vp"] for s in seats if s["bot"] == bot] for bot in (a, b)}
        d = by_seed[g["seed"]]
        d[0] += won[a] - won[b]
        d[1] += sum(vp[a]) / len(vp[a]) - sum(vp[b]) / len(vp[b])
        d[2] += 1
    return [w / n for w, _, n in by_seed.values()], [v / n for _, v, n in by_seed.values()]


def mean_se(xs):
    n = len(xs)
    m = sum(xs) / n
    var = sum((x - m) ** 2 for x in xs) / max(n - 1, 1)
    return m, math.sqrt(var / n), var


def llr(xs, delta):
    """Log likelihood ratio of H1 (mean delta) over H0 (mean 0), normal with the sample variance."""
    _, _, var = mean_se(xs)
    var = max(var, 1e-6)
    return delta / var * (sum(xs) - len(xs) * delta / 2)


def sprt(a, b, first_seed, out, delta=0.05, alpha=0.05, beta=0.2, batch=50, min_seeds=100, max_seeds=800,
         threads=10, log=print):
    """Plays A against B in batches of seeds from first_seed; returns the decision and the statistics."""
    upper = math.log((1 - beta) / alpha)
    lower = math.log(beta / (1 - alpha))
    lines = []
    seeds = 0
    open(out, "w").close()
    while True:
        part = out + ".part"
        subprocess.run([ARENA, "--bots", f"{a},{b}", "--seeds", str(batch), "--first-seed", str(first_seed + seeds),
                        "--threads", str(threads), "--quiet", "--out", part], cwd=ROOT, check=True,
                       capture_output=True, text=True)
        with open(part) as f:
            new = [l for l in f.read().splitlines() if l.strip()]
        os.remove(part)
        with open(out, "a") as f:
            f.write("\n".join(new) + "\n")
        lines += new
        seeds += batch
        win, vp = paired(lines, a, b)
        w, wse, _ = mean_se(win)
        v, vse, _ = mean_se(vp)
        l = llr(win, delta)
        decision = None
        if seeds >= min_seeds:
            if l >= upper:
                decision = "accept"
            elif l <= lower:
                decision = "reject"
            elif seeds >= max_seeds:
                decision = "reject (max seeds)"
        log(f"  gate {seeds} seeds: win {w:+.3f} ± {wse:.3f}, VP {v:+.2f} ± {vse:.2f}, "
            f"LLR {l:+.2f} in ({lower:.2f}, {upper:.2f})" + (f" -> {decision}" if decision else ""))
        if decision:
            return {"decision": decision, "accept": decision == "accept", "seeds": seeds,
                    "win": round(w, 3), "win_se": round(wse, 3), "vp": round(v, 2), "vp_se": round(vse, 2),
                    "llr": round(l, 2)}


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("a")
    ap.add_argument("b")
    ap.add_argument("--first-seed", type=int, required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--delta", type=float, default=0.05)
    ap.add_argument("--alpha", type=float, default=0.05)
    ap.add_argument("--beta", type=float, default=0.2)
    ap.add_argument("--batch", type=int, default=50)
    ap.add_argument("--max-seeds", type=int, default=800)
    ap.add_argument("--threads", type=int, default=10)
    x = ap.parse_args()
    r = sprt(x.a, x.b, x.first_seed, x.out, x.delta, x.alpha, x.beta, x.batch, max_seeds=x.max_seeds,
             threads=x.threads, log=lambda m: print(m, flush=True))
    print(json.dumps(r))
