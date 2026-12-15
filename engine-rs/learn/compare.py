"""Paired comparison of two bots from `arena --out` results (one JSON line per game).

Each game's two rotations give the bots the same seats in turn, so per seed the
difference in win share and mean VP per seat is paired; standard errors are over seeds.

    python learn/compare.py results.jsonl BOT_A BOT_B
"""
import json
import math
import sys
from collections import defaultdict

path, a, b = sys.argv[1], sys.argv[2], sys.argv[3]
by_seed = defaultdict(lambda: {"win": 0.0, "vp": 0.0, "games": 0})
wins = {a: 0, b: 0}
timing = {a: [0.0, 0], b: [0.0, 0]}  # decide ms, decisions (when the arena recorded them)
games = 0
for line in open(path):
    g = json.loads(line)
    games += 1
    seats = g["seats"]
    vp = {bot: [s["vp"] for s in seats if s["bot"] == bot] for bot in (a, b)}
    won = {bot: any(s["won"] for s in seats if s["bot"] == bot) for bot in (a, b)}
    for bot in (a, b):
        wins[bot] += won[bot]
    for s in seats:
        if s["bot"] in timing and "decide_ms" in s:
            timing[s["bot"]][0] += s["decide_ms"]
            timing[s["bot"]][1] += s["decisions"]
    d = by_seed[g["seed"]]
    d["win"] += won[a] - won[b]
    d["vp"] += sum(vp[a]) / len(vp[a]) - sum(vp[b]) / len(vp[b])
    d["games"] += 1


def mean_se(xs):
    m = sum(xs) / len(xs)
    v = sum((x - m) ** 2 for x in xs) / max(len(xs) - 1, 1)
    return m, math.sqrt(v / len(xs))


per_game_win = [d["win"] / d["games"] for d in by_seed.values()]
per_game_vp = [d["vp"] / d["games"] for d in by_seed.values()]
w, wse = mean_se(per_game_win)
v, vse = mean_se(per_game_vp)
print(f"{games} games, {len(by_seed)} seeds: wins {a} {wins[a]} / {b} {wins[b]}")
print(f"win diff per game {w:+.3f} ± {wse:.3f}   VP per seat {v:+.2f} ± {vse:.2f}")
if all(t[1] for t in timing.values()):
    print("ms per decision: " + "   ".join(f"{bot} {t[0] / t[1]:.2f}" for bot, t in timing.items()))
