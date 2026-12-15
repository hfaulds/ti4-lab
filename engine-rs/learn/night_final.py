"""Final matches for the overnight experiment: each run's best network against
gen-029 and against the old model (plain `scorer`), 400 fresh seeds each.
Writes learn/night_final.jsonl."""
import json
import os
import re
import subprocess

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
G29 = "scorer:learned=gen-029,netShare=0.427,learnedScale=13.5"


def best_of(run):
    """The run's final best model, its netShare and learnedScale."""
    path = os.path.join(HERE, f"night{run}.jsonl")
    if not os.path.exists(path):
        return None
    recs = [json.loads(l) for l in open(path)]
    last = recs[-1]
    best, share = last["best_after"], last["share_after"]
    if best == "gen-029":
        return None
    scale = next(r["scale"] for r in recs if r.get("kept") and r["best_after"] == best)
    return best, share, scale, sum(1 for r in recs if r.get("kept")), len(recs)


def match(a, b, out):
    subprocess.run([os.path.join(ROOT, "target/release/arena"), "--bots", f"{a},{b}", "--seeds", "400",
                    "--first-seed", "9900000", "--threads", "10", "--quiet", "--out", out], cwd=ROOT, check=True,
                   capture_output=True)
    res = subprocess.run([os.path.join(HERE, ".venv/bin/python"), os.path.join(HERE, "compare.py"), out, a, b],
                         capture_output=True, text=True, check=True).stdout
    m = re.search(r"win diff per game ([-+0-9.]+) ± ([0-9.]+)\s+VP per seat ([-+0-9.]+) ± ([0-9.]+)", res)
    return dict(zip(("win", "win_se", "vp", "vp_se"), map(float, m.groups())))


rows = []
for run in "ABC":
    b = best_of(run)
    if not b:
        rows.append({"run": run, "best": None})
        continue
    best, share, scale, kept, gens = b
    spec = f"scorer:learned={best},netShare={share},learnedScale={scale:.2f}"
    row = {"run": run, "best": best, "spec": spec, "kept": kept, "generations": gens}
    row["vs_gen029"] = match(spec, G29, os.path.join(HERE, f"logs/final-{run}-g29.jsonl"))
    row["vs_old"] = match(spec, "scorer", os.path.join(HERE, f"logs/final-{run}-old.jsonl"))
    rows.append(row)
    print(json.dumps(row), flush=True)
# gen-029 against the old model on the same seeds, for reference.
rows.append({"run": "gen-029", "vs_old": match(G29, "scorer", os.path.join(HERE, "logs/final-g29-old.jsonl"))})
print(json.dumps(rows[-1]), flush=True)
with open(os.path.join(HERE, "night_final.jsonl"), "w") as f:
    f.write("\n".join(json.dumps(r) for r in rows) + "\n")
