"""netloop: expert iteration with the network alone (TRAINING.md, "The network alone").

The best bot is a move-head model played with netOnly=1: the network values
every decision and `evaluate` is not consulted. Each generation g:

  1. selfplay   — `--games` games, every seat the best network-only bot, a
                  little exploration (and --selfplay-extra, e.g. explorePicks),
                  recording candidate shards (--cands) as well as values,
                  into learn/data/<prefix>-NNN.
  2. value      — train.py: TD(lambda) over the base dataset plus the last
                  `--window` generations, from the best's value network,
                  distilled from --teacher too.
  3. scale      — learnedScale of the new value network.
  4. move head  — train_move.py on the new value network: the head learns the
                  new network's blend (rescored at --rescore-share) over the
                  last `--cand-window` generations' candidates, anchored on
                  the last `--anchor-window` generations' positions, starting
                  from the best's head.
  5. gate       — the new head with netOnly against the best with netOnly,
                  sequential (gate.py); kept if accepted, or with --keep-ties
                  if it runs to the cap ahead on wins and VP.
  6. track      — a kept head also plays --track-bot.

So the head follows a blend whose learned half improves each generation, and
the games it learns from are its own. Appends to learn/<log-name>.jsonl and
.log. Run from engine-rs/:

    learn/.venv/bin/python learn/netloop.py --best mvbn-003 --best-value bnet-002 --until 20:00
"""
import argparse
import datetime as dt
import json
import os
import re
import subprocess
import time

from gate import sprt

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)  # engine-rs
PY = os.path.join(HERE, ".venv", "bin", "python")
BIN = os.path.join(ROOT, "target", "release")


def log(msg):
    line = f"{dt.datetime.now():%H:%M:%S} {msg}"
    print(line, flush=True)
    with open(os.path.join(HERE, f"{ARGS.log_name}.log"), "a") as f:
        f.write(line + "\n")


def run(cmd, out=None):
    log("$ " + " ".join(cmd))
    t = time.time()
    p = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if out:
        with open(out, "w") as f:
            f.write(p.stdout + p.stderr)
    if p.returncode != 0:
        raise RuntimeError(f"{cmd[0]} failed ({p.returncode}):\n{p.stdout[-2000:]}\n{p.stderr[-2000:]}")
    log(f"  done in {time.time() - t:.0f}s")
    return p.stdout


def bot(model, scale, temperature=0.0, extra=""):
    spec = f"scorer:learned={model},netShare={ARGS.share},learnedScale={scale:.2f},netOnly=1"
    return spec + (f",temperature={temperature}" if temperature else "") + (f",{extra}" if extra else "")


def measure_scale(model):
    out = run([os.path.join(BIN, "learned"), "scale", "--model", model])
    m = re.search(r"matching medians: ([0-9.]+)", out)
    return float(m.group(1)) if m else 25.0


def arena(a, b, seeds, first_seed, out):
    run([os.path.join(BIN, "arena"), "--bots", f"{a},{b}", "--seeds", str(seeds), "--first-seed", str(first_seed),
         "--threads", str(ARGS.threads), "--quiet", "--out", out])
    res = run([PY, os.path.join(HERE, "compare.py"), out, a, b])
    m = re.search(r"win diff per game ([-+0-9.]+) ± ([0-9.]+)\s+VP per seat ([-+0-9.]+) ± ([0-9.]+)", res)
    w, wse, v, vse = map(float, m.groups())
    return {"win": w, "win_se": wse, "vp": v, "vp_se": vse}


def tied_ahead(r):
    return r["decision"] == "reject (max seeds)" and r["win"] > 0 and r["vp"] > 0


def deadline(spec):
    now = dt.datetime.now()
    h, m = map(int, spec.split(":"))
    d = now.replace(hour=h, minute=m, second=0, microsecond=0)
    return d if d > now else d + dt.timedelta(days=1)


ap = argparse.ArgumentParser()
ap.add_argument("--best", required=True, help="starting move-head model (models/<name>)")
ap.add_argument("--best-value", required=True, help="the value network the best head was trained on")
ap.add_argument("--until", default="20:00")
ap.add_argument("--start-gen", type=int, default=1)
ap.add_argument("--prefix", default="nl")
ap.add_argument("--log-name", default="netloop")
ap.add_argument("--games", type=int, default=1200)
ap.add_argument("--sample-every", type=int, default=6)
ap.add_argument("--cands", type=float, default=0.5)
ap.add_argument("--temperature", type=float, default=0.05)
ap.add_argument("--share", type=float, default=0.527, help="netShare of the blend the head learns (and the bot spec)")
ap.add_argument("--extra", default="netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0")
ap.add_argument("--selfplay-extra", default="explorePicks=0.3")
ap.add_argument("--base", nargs="*", default=["learn/data/nC-009", "learn/data/nC-010", "learn/data/nC-011",
                                               "learn/data/cards-001", "learn/data/bigd-035", "learn/data/bigd-036"])
ap.add_argument("--prior", nargs="*", default=[f"learn/data/bnet-{i:03d}" for i in range(1, 7)],
                help="earlier generations' data (with candidates), oldest first, that start the windows")
ap.add_argument("--window", type=int, default=4, help="generations in the value network's window")
ap.add_argument("--cand-window", type=int, default=6)
ap.add_argument("--anchor-window", type=int, default=3)
ap.add_argument("--teacher", default="nC-008")
ap.add_argument("--teacher-weight", type=float, default=0.5)
ap.add_argument("--lr", type=float, default=1e-4)
ap.add_argument("--dropout", type=float, default=0.1)
ap.add_argument("--move-epochs", type=int, default=2, help="1 left the heads under-trained (TRAINING.md)")
ap.add_argument("--anchor-weight", type=float, default=0.5)
ap.add_argument("--gate-delta", type=float, default=0.05)
ap.add_argument("--gate-max-seeds", type=int, default=800)
ap.add_argument("--keep-ties", action="store_true")
ap.add_argument("--track-bot", default="scorer:learned=bnet-002,netShare=0.527,learnedScale=23.80,"
                                      "netCards=1,tradeNet=1,tradeNotes=0,tradeMargin=0")
ap.add_argument("--track-seeds", type=int, default=200)
ap.add_argument("--threads", type=int, default=10)
ARGS = ap.parse_args()

end = deadline(ARGS.until)
best, best_value = ARGS.best, ARGS.best_value
best_scale = measure_scale(best_value)
gens = list(ARGS.prior)
g = ARGS.start_gen
log(f"netloop: best {best} on {best_value} (learnedScale {best_scale:.1f}), until {end:%H:%M}")
while True:
    t0 = time.time()
    rec = {"gen": g, "best_before": best, "best_value_before": best_value}
    try:
        name = f"{ARGS.prefix}-{g:03d}"
        # 1. self-play with the network alone
        data = f"learn/data/{name}"
        sp_extra = ",".join(x for x in (ARGS.extra, ARGS.selfplay_extra) if x)
        run([os.path.join(BIN, "selfplay"), "--bots", bot(best, best_scale, ARGS.temperature, sp_extra),
             "--games", str(ARGS.games), "--first-seed", str(7_000_000 + g * 10_000), "--threads", str(ARGS.threads),
             "--sample-every", str(ARGS.sample_every), "--out", data, "--cands", str(ARGS.cands)],
            out=os.path.join(HERE, f"logs/{name}.selfplay"))
        gens.append(data)
        if dt.datetime.now() >= end:
            log("deadline reached after self-play")
            break
        # 2. value network
        vname = f"{name}v"
        run([PY, os.path.join(HERE, "train.py"), "--name", vname, "--data", *ARGS.base, *gens[-ARGS.window:],
             "--target", "td", "--lam", "0.7", "--epochs", "1", "--lr", str(ARGS.lr), "--dropout", str(ARGS.dropout),
             "--wd", "0.05", "--group", "32", "--init", os.path.join(HERE, "models", f"{best_value}.pt"),
             "--win-discount", "0.85", "--teacher", ARGS.teacher, "--teacher-weight", str(ARGS.teacher_weight)],
            out=os.path.join(HERE, f"logs/{vname}.train"))
        with open(os.path.join(HERE, "models", f"{vname}.json")) as f:
            rec["val"] = {k: v for k, v in json.load(f).get("best", {}).items() if not isinstance(v, (dict, list))}
        # 3. scale
        scale = measure_scale(vname)
        rec["scale"] = scale
        # 4. move head on the new value network
        run([PY, os.path.join(HERE, "train_move.py"), "--name", name, "--init", vname, "--head-from", best,
             "--data", *gens[-ARGS.cand_window:], "--epochs", str(ARGS.move_epochs),
             "--trunk-lr", "1e-4", "--rescore-share", str(ARGS.share), "--rescore-scale", f"{scale:.2f}",
             "--anchor", *gens[-ARGS.anchor_window:], "--anchor-weight", str(ARGS.anchor_weight)],
            out=os.path.join(HERE, f"logs/{name}.train"))
        with open(os.path.join(HERE, "models", f"{name}.json")) as f:
            mb = json.load(f).get("move_best", {})
            rec["move"] = {k: mb.get(k) for k in ("agree", "regret", "anchor_mse", "anchor_offset")}
        # 5. gate, network alone against network alone
        log(f"gate {name} against {best}")
        rec["gate"] = sprt(bot(name, scale, extra=ARGS.extra), bot(best, best_scale, extra=ARGS.extra),
                           7_500_000 + g * 1_000, os.path.join(HERE, f"logs/{name}.gate.jsonl"),
                           delta=ARGS.gate_delta, max_seeds=ARGS.gate_max_seeds, threads=ARGS.threads, log=log)
        kept = rec["gate"]["accept"] or (ARGS.keep_ties and tied_ahead(rec["gate"]))
        rec["kept"] = kept
        if kept:
            best, best_value, best_scale = name, vname, scale
            # 6. track against the blend
            rec["vs_track"] = arena(bot(best, best_scale, extra=ARGS.extra), ARGS.track_bot, ARGS.track_seeds,
                                    7_800_000 + g * 1_000, os.path.join(HERE, f"logs/{name}.track.jsonl"))
    except Exception as e:  # keep going: a failed generation is logged and skipped
        rec["error"] = str(e)[-1500:]
        log(f"generation {g} failed: {e}")
    rec["best_after"] = best
    rec["minutes"] = round((time.time() - t0) / 60, 1)
    with open(os.path.join(HERE, f"{ARGS.log_name}.jsonl"), "a") as f:
        f.write(json.dumps(rec) + "\n")
    log(f"gen {g}: {json.dumps(rec)}")
    g += 1
    if dt.datetime.now() >= end:
        break
log(f"netloop finished; best {best} on {best_value}")
