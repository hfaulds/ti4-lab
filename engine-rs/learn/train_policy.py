"""Train the policy head jointly with the value network (TRAINING.md, "Policy head").

  .venv/bin/python train_policy.py --name pol-020 --init gen-020 \\
      --policy-data data/policy-g20 --value-data data/gen-019 data/gen-020 data/policy-g20

Starts from a value model's checkpoint (models/<init>.pt) and adds the policy
head. Each step takes one batch of decisions (policy loss) and one batch of
value positions (train.py's loss, TD(lambda) targets):

  loss = value_mse + 0.1 * vp_mse + beta * CE(policy, target)
  target = (1 - alpha) * softmax(cand_value / tau) + alpha * one_hot(best)

cand_value is the scorer's blended value of each candidate in VP. The trunk
and value heads learn at --lr, the policy head at --head-lr. Reports the value
metrics of train.py (before and after) and the policy's agreement with the
full scorer's choice on held-out games."""
import argparse
import json
import os
import time

import torch
import torch.nn.functional as F
from safetensors.torch import save_file

from data import HERE, INPUTS, Window
from model import SIZES, ValueNet, export_tensors
from policy_data import PolicyWindow, soft_target
from train import device, evaluate, load_schema, own_proj_from_schema


def policy_metrics(model, pwin, dev, tau, alpha, ks=(1, 2, 3, 5, 8)):
    """Agreement with the full scorer's choice (`best`, the candidate of
    highest blended value) on held-out decisions:
      top{k}: best is among the policy's top k of all candidates;
      play{k}: what a pruned bot keeps: passing (always) plus the top k
        non-pass candidates; does that set hold best?
      regret{k}: VP the pruned set's best value is below the full best;
      gen{k}: play{k} with the generators' order instead of the policy
        (strategic moves, then tactical targets by their own score)."""
    model.eval()
    tot, n = {}, 0
    with torch.no_grad():
        for b in pwin.val_batches():
            keep = b["best"] >= 0
            b = {k: v[keep] for k, v in b.items()}
            t, h = model.trunk_forward(*[b[k].to(dev) for k in INPUTS])
            logits = model.policy_logits(t, h, *[b[k].to(dev) for k in ("cand", "cand_sys", "cand_mask")]).cpu()
            m = b["cand_mask"] > 0
            best = b["best"].long()
            val = b["cand_value"].masked_fill(~m, -1e9)
            target = soft_target(b["cand_value"], b["cand_mask"], best, tau, alpha)
            ce = -(target * torch.log_softmax(logits, -1)).sum(-1)
            k_ = len(best)
            add = lambda key, x: tot.__setitem__(key, tot.get(key, 0.0) + float(x))
            add("ce", ce.sum())
            add("entropy_target", -(target * torch.log(target.clamp(min=1e-12))).sum(-1).sum())
            is_pass = (b["cand"][:, :, 0] > 0.5) & m
            order = logits.argsort(-1, descending=True)
            rank_of = torch.empty_like(order)
            rank_of.scatter_(1, order, torch.arange(order.shape[1]).expand_as(order))
            # Non-pass rank by the policy, and by generator order (index order).
            np_logits = logits.masked_fill(is_pass | ~m, -1e10)
            np_rank = torch.empty_like(order)
            np_order = np_logits.argsort(-1, descending=True)
            np_rank.scatter_(1, np_order, torch.arange(order.shape[1]).expand_as(order))
            idx = torch.arange(m.shape[1]).expand_as(m)
            gen_rank = (idx - is_pass.long().cumsum(-1))  # index among non-pass candidates
            n_real = m.sum(-1)
            n_moves = n_real - is_pass.sum(-1)
            best_pass = is_pass[torch.arange(k_), best]
            top = val.max(-1).values
            for k in ks:
                add(f"top{k}", (rank_of[torch.arange(k_), best] < k).sum())
                kept = (np_rank < k) & ~is_pass & m | is_pass
                add(f"play{k}", (best_pass | kept[torch.arange(k_), best]).sum())
                add(f"regret{k}", (top - val.masked_fill(~kept, -1e9).max(-1).values).sum())
                gkept = (gen_rank < k) & ~is_pass & m | is_pass
                add(f"gen{k}", (best_pass | gkept[torch.arange(k_), best]).sum())
                add(f"pruned{k}", (n_moves > k).sum())
            add("n_cand", n_real.sum())
            add("best_is_pass", best_pass.sum())
            n += k_
    out = {k: round(v / max(n, 1), 4) for k, v in tot.items()}
    out["decisions"] = n
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--name", required=True)
    ap.add_argument("--init", required=True, help="value model to start from (models/<init>.pt)")
    ap.add_argument("--policy-data", nargs="+", required=True)
    ap.add_argument("--value-data", nargs="+", required=True)
    ap.add_argument("--schema", default=os.path.join(HERE, "schema.json"))
    ap.add_argument("--epochs", type=int, default=2, help="passes over the policy data")
    ap.add_argument("--batch", type=int, default=256, help="decisions per step")
    ap.add_argument("--value-batch", type=int, default=512, help="value positions per step (0: policy only, trunk frozen)")
    ap.add_argument("--lr", type=float, default=1e-4)
    ap.add_argument("--head-lr", type=float, default=1e-3)
    ap.add_argument("--wd", type=float, default=0.05)
    ap.add_argument("--dropout", type=float, default=0.3)
    ap.add_argument("--beta", type=float, default=0.1, help="weight of the policy loss")
    ap.add_argument("--tau", type=float, default=0.1, help="soft target temperature, VP")
    ap.add_argument("--alpha", type=float, default=0.5, help="weight of the one-hot best in the target")
    ap.add_argument("--lam", type=float, default=0.7)
    ap.add_argument("--max-steps", type=int, default=0)
    ap.add_argument("--max-value-shards", type=int)
    a = ap.parse_args()

    dev = device()
    t0 = time.time()
    pwin = PolicyWindow(a.policy_data)
    print(f"policy: {pwin.n} decisions in {len(pwin.paths)} shards, {len(pwin.val['best'])} val; "
          f"systems<={pwin.s_cap} candidates<={pwin.c_cap} ({time.time() - t0:.0f}s)", flush=True)
    schema = load_schema(a.schema)
    vp_col = schema["players"].index("vp/10")
    win = None
    if a.value_batch > 0:
        win = Window(a.value_data, target="td", lam=a.lam, max_shards=a.max_value_shards)
        print(f"value: {win.n} positions in {len(win.paths)} shards ({time.time() - t0:.0f}s)", flush=True)
    f_cand = pwin.val["cand"].shape[-1]
    dims = {k: pwin.val[x].shape[-1] for k, x in (("f_sys", "systems"), ("f_pl", "players"),
                                                    ("f_obj", "objectives"), ("f_g", "global"))}
    init_dims = json.load(open(os.path.join(HERE, "models", f"{a.init}.json")))["dims"]
    sizes = {k: v for k, v in init_dims.items() if k in SIZES}
    model = ValueNet(**dims, own_proj=own_proj_from_schema(schema), dropout=a.dropout, f_cand=f_cand, **sizes)
    missing, unexpected = model.load_state_dict(torch.load(os.path.join(HERE, "models", f"{a.init}.pt"))["model"],
                                                strict=False)
    assert not unexpected and all(k.startswith("policy.") or k.startswith("norm_cand") for k in missing), missing
    shift, scale = pwin.fit_norm()
    model.norm_cand_shift.copy_(shift)
    model.norm_cand_scale.copy_(scale)
    model.to(dev)

    head = [p for n, p in model.named_parameters() if n.startswith("policy.")]
    body = [p for n, p in model.named_parameters() if not n.startswith("policy.")]
    if a.value_batch <= 0:
        for p in body:
            p.requires_grad_(False)
    groups = [dict(params=head, lr=a.head_lr)] + ([dict(params=body, lr=a.lr)] if a.value_batch > 0 else [])
    opt = torch.optim.AdamW(groups, weight_decay=a.wd)

    def report(tag):
        r = {"at": tag, "policy": policy_metrics(model, pwin, dev, a.tau, a.alpha)}
        if win is not None:
            r["value"] = {k: v for k, v in evaluate(model, win, dev, vp_col).items() if k != "winner_acc_by_round"}
        print(json.dumps(r), flush=True)
        return r

    history = [report("start")]
    steps_per_epoch = sum(int(c * 0.9) for c in pwin.counts) // a.batch
    total = a.epochs * steps_per_epoch if not a.max_steps else min(a.max_steps, a.epochs * steps_per_epoch)
    sched = torch.optim.lr_scheduler.LambdaLR(opt, lambda s: max(0.0, 1 - s / max(total, 1)))
    step = 0
    vit = None
    for ep in range(a.epochs):
        model.train()
        t1 = time.time()
        if win is not None:
            vit = iter(win.train_batches(a.value_batch, seed=100 + ep))
        tl = torch.zeros(3, device=dev)
        nb = 0
        for b in pwin.train_batches(a.batch, seed=ep):
            keep = b["best"] >= 0
            b = {k: v[keep] for k, v in b.items()}
            t, h = model.trunk_forward(*[b[k].to(dev, non_blocking=True) for k in INPUTS])
            logits = model.policy_logits(t, h, *[b[k].to(dev) for k in ("cand", "cand_sys", "cand_mask")])
            target = soft_target(b["cand_value"], b["cand_mask"], b["best"], a.tau, a.alpha).to(dev)
            ce = -(target * torch.log_softmax(logits, -1)).sum(-1).mean()
            loss = a.beta * ce
            vl = torch.zeros((), device=dev)
            if vit is not None:
                try:
                    vb = next(vit)
                except StopIteration:
                    vit = iter(win.train_batches(a.value_batch, seed=1000 + step))
                    vb = next(vit)
                v, vp = model(*[vb[k].to(dev, non_blocking=True) for k in INPUTS])
                vl = F.mse_loss(v, vb["target"].to(dev)) + 0.1 * F.mse_loss(vp, vb["final_vp"].to(dev) / 10)
                loss = loss + vl
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            sched.step()
            tl += torch.stack([loss.detach(), ce.detach(), vl.detach()])
            nb += 1
            step += 1
            if nb % 200 == 0:
                x = (tl / nb).tolist()
                print(f"  epoch {ep + 1} step {nb}/{steps_per_epoch} loss {x[0]:.4f} ce {x[1]:.4f} value {x[2]:.4f} "
                      f"{nb * a.batch / (time.time() - t1):.0f} decisions/s", flush=True)
            if a.max_steps and step >= a.max_steps:
                break
        history.append(report(f"epoch {ep + 1}"))
        if a.max_steps and step >= a.max_steps:
            break

    os.makedirs(os.path.join(HERE, "models"), exist_ok=True)
    torch.save({"model": model.state_dict()}, os.path.join(HERE, "models", f"{a.name}.pt"))
    save_file(export_tensors(model), os.path.join(HERE, "models", f"{a.name}.safetensors"))
    side = dict(name=a.name, arch="value-net-v1 + policy head (ARCH.md)", schema_version=schema["version"],
                dims=model.dims, init=a.init, policy_data=a.policy_data, value_data=a.value_data,
                decisions=pwin.n, epochs=a.epochs, steps=step, batch=a.batch, value_batch=a.value_batch,
                lr=a.lr, head_lr=a.head_lr, wd=a.wd, dropout=a.dropout, beta=a.beta, tau=a.tau, alpha=a.alpha,
                lam=a.lam, history=history)
    with open(os.path.join(HERE, "models", f"{a.name}.json"), "w") as f:
        json.dump(side, f, indent=1)
    print(f"wrote models/{a.name}.safetensors ({time.time() - t0:.0f}s)")


if __name__ == "__main__":
    main()
