"""Value network, version 1. The exact forward pass is specified in ARCH.md;
keep the two in step. Only Linear, ReLU, masked sums/means, a min-clamp and
softmax are used so the Rust side (engine/src/learn/net.rs) can reproduce it."""
import torch
from torch import nn

D = 64  # default embedding width
SEATS = 6
ROUNDS = 3  # default message-passing rounds
H1, H2 = 256, 128  # default trunk widths
SIZES = ("d", "rounds", "h1", "h2")


def mlp(sizes):
    layers = []
    for i in range(len(sizes) - 1):
        layers.append(nn.Linear(sizes[i], sizes[i + 1]))
        if i < len(sizes) - 2:
            layers.append(nn.ReLU())
    return nn.Sequential(*layers)


class ValueNet(nn.Module):
    def __init__(self, f_sys, f_pl, f_obj, f_g, own_proj, dropout=0.0, f_cand=None, policy_hidden=(128, 64),
                 d=D, rounds=ROUNDS, h1=H1, h2=H2, move_hidden=0):
        """own_proj: [f_sys, 6] 0/1 matrix selecting, per seat, the system
        columns that mean "seat k is present here" (see ARCH.md). d, rounds,
        h1, h2: embedding width, message-passing rounds, trunk widths (saved
        in the sidecar's dims; the Rust side reads them, defaulting to 64, 3,
        256, 128). move_hidden > 0 adds the move-score head (ARCH.md, "Move
        score head"): an MLP [h2, move_hidden, 1] on the trunk's output giving
        the deciding seat's score of a candidate's end position, in VP."""
        super().__init__()
        self.dims = dict(f_sys=f_sys, f_pl=f_pl, f_obj=f_obj, f_g=f_g, d=d, rounds=rounds, h1=h1, h2=h2)
        D = d
        # Input normalisation x' = (x - shift) * scale, set from data.
        for name, f in (("sys", f_sys), ("pl", f_pl), ("obj", f_obj), ("g", f_g)):
            self.register_buffer(f"norm_{name}_shift", torch.zeros(f))
            self.register_buffer(f"norm_{name}_scale", torch.ones(f))
        self.register_buffer("own_proj", own_proj.float())
        self.sys_embed = nn.Linear(f_sys, D)
        self.pl_embed = nn.Linear(f_pl, D)
        self.obj_embed = nn.Linear(f_obj, D)
        self.mp = nn.ModuleList([mlp([2 * D, D, D]) for _ in range(rounds)])
        trunk_in = D + SEATS * D + SEATS * D + D + f_g
        # Dropout is training-only (identity at inference), so the export and
        # ARCH.md don't see it; the export renames trunk.1/trunk.4 to l1/l2.
        self.trunk = nn.Sequential(nn.Dropout(dropout), nn.Linear(trunk_in, h1), nn.ReLU(), nn.Dropout(dropout),
                                   nn.Linear(h1, h2), nn.ReLU())
        self.value_head = nn.Linear(h2, SEATS)
        self.vp_head = nn.Linear(h2, SEATS)
        if f_cand:
            # Policy head (ARCH.md, "Policy head"): one logit per candidate
            # from [trunk output t (128), target system's embedding h (64),
            # normalised candidate features].
            self.dims["f_cand"] = f_cand
            self.register_buffer("norm_cand_shift", torch.zeros(f_cand))
            self.register_buffer("norm_cand_scale", torch.ones(f_cand))
            self.policy = mlp([h2 + D + f_cand, *policy_hidden, 1])

        if move_hidden:
            self.dims["move_hidden"] = move_hidden
            self.move = mlp([h2, move_hidden, 1])

    def move_score(self, t):
        """[B] the move-score head's output (VP) from trunk_forward's t."""
        return self.move(t).squeeze(-1)

    def forward(self, systems, system_mask, edges, edge_mask, players, objectives, objective_mask, glob):
        """Returns (value [B,6] summing to 1, vp [B,6] in VP / 10)."""
        t, _ = self.trunk_forward(systems, system_mask, edges, edge_mask, players, objectives, objective_mask, glob)
        return torch.softmax(self.value_head(t), -1), self.vp_head(t)

    def policy_logits(self, t, h, cand, cand_sys, cand_mask):
        """Logits [B,C] for the candidates (masked-out ones -1e9). t [B,128]
        and h [B,S,D] from trunk_forward; cand [B,C,F_cand] raw; cand_sys
        [B,C] the target system row or -1."""
        B, C, _ = cand.shape
        idx = cand_sys.long().clamp(min=0)
        hs = torch.gather(h, 1, idx.unsqueeze(-1).expand(B, C, h.shape[-1]))
        hs = hs * (cand_sys >= 0).float().unsqueeze(-1)
        x = torch.cat([t.unsqueeze(1).expand(B, C, t.shape[-1]), hs,
                       (cand - self.norm_cand_shift) * self.norm_cand_scale], -1)
        return self.policy(x).squeeze(-1).masked_fill(cand_mask <= 0, -1e9)

    def trunk_forward(self, systems, system_mask, edges, edge_mask, players, objectives, objective_mask, glob):
        """(t [B,128] the trunk's output, h [B,S,D] final system embeddings)."""
        B, S, _ = systems.shape
        sm = system_mask.float()  # [B,S]
        # Ownership weights from the raw features, before normalisation.
        own = torch.clamp(systems @ self.own_proj, max=1.0) * sm.unsqueeze(-1)  # [B,S,6]

        x = (systems - self.norm_sys_shift) * self.norm_sys_scale
        h = torch.relu(self.sys_embed(x))  # [B,S,D]

        adj = adjacency(edges, edge_mask, S) * sm.unsqueeze(1) * sm.unsqueeze(2)  # [B,S,S]
        deg = torch.clamp(adj.sum(-1, keepdim=True), min=1.0)
        for f in self.mp:
            nb = (adj @ h) / deg
            h = h + f(torch.cat([h, nb], -1))

        sys_mean = (h * sm.unsqueeze(-1)).sum(1) / torch.clamp(sm.sum(1, keepdim=True), min=1.0)  # [B,D]
        own_sum = own.transpose(1, 2) @ h  # [B,6,D]
        own_pool = own_sum / torch.clamp(own.sum(1).unsqueeze(-1), min=1.0)

        p = torch.relu(self.pl_embed((players - self.norm_pl_shift) * self.norm_pl_scale))  # [B,6,D]
        om = objective_mask.float()
        o = torch.relu(self.obj_embed((objectives - self.norm_obj_shift) * self.norm_obj_scale))
        obj_mean = (o * om.unsqueeze(-1)).sum(1) / torch.clamp(om.sum(1, keepdim=True), min=1.0)
        g = (glob - self.norm_g_shift) * self.norm_g_scale

        z = torch.cat([sys_mean, own_pool.reshape(B, -1), p.reshape(B, -1), obj_mean, g], -1)
        return self.trunk(z), h


def adjacency(edges, edge_mask, S):
    """[B,S,S] with A[i,j] = 1 when a masked-in edge joins i and j in either
    direction (duplicates collapse to 1)."""
    B, E, _ = edges.shape
    e = edges.long()
    w = edge_mask.float()
    flat = torch.zeros(B, S * S, device=edges.device)
    flat.scatter_add_(1, e[..., 0] * S + e[..., 1], w)
    flat.scatter_add_(1, e[..., 1] * S + e[..., 0], w)
    return torch.clamp(flat.view(B, S, S), max=1.0)


# Export names: torch state_dict key -> name in the .safetensors file.
def export_tensors(model):
    out = {}
    for k, v in model.state_dict().items():
        name = k.replace("trunk.1.", "trunk.l1.").replace("trunk.4.", "trunk.l2.")
        for r in range(model.dims["rounds"]):
            name = name.replace(f"mp.{r}.0.", f"mp.{r}.l1.").replace(f"mp.{r}.2.", f"mp.{r}.l2.")
        for i, l in ((0, 1), (2, 2), (4, 3)):
            name = name.replace(f"policy.{i}.", f"policy.l{l}.")
        name = name.replace("move.0.", "move.l1.").replace("move.2.", "move.l2.")
        out[name] = v.detach().float().cpu().contiguous()
    return out
