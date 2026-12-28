"""The per-side network: a network trained at eight a side loads at twenty,
its trimmed batches give the same scores as untrimmed ones, and the Rust
port the engine plays gives the same scores as PyTorch."""

import importlib.util
from pathlib import Path

import numpy as np
import torch

from callisto_rl import default_pool
from callisto_rl._engine import SideEngine, side_net_logits
from callisto_rl.policy import Heads
from callisto_rl.sidenet import HEADS, SideNet
from callisto_rl.vec_env import DESIGNS

HERE = Path(__file__).resolve().parents[2]
CHECKPOINT = HERE / "checkpoints" / "side-4" / "final.pt"


def views(scenarios, games=4):
    eng = SideEngine(default_pool(scenarios), str(DESIGNS), games, threads=2)
    return [torch.as_tensor(v) for v in eng.observe()[:5]]


def net():
    return SideNet.load(CHECKPOINT) if CHECKPOINT.exists() else SideNet()


def test_trimming_changes_nothing():
    """A batch of small fleets scores the same alone as inside a batch with
    a twenty-ship side, which leaves it untrimmed."""
    model = net().eval()
    small = views(["Tessaly Crossing.json"])
    big = views(["Fighter Swarm.json"])
    with torch.no_grad():
        alone, value_alone = model(*small)
        mixed, value_mixed = model(*[torch.cat([s, b]) for s, b in zip(small, big)])
    rows = len(small[0])
    # Only ships that are there: an empty row's single open choice is never scored.
    open_ = small[4].bool() & (small[0][..., 0] > 0.5).unsqueeze(-1)
    assert torch.allclose(value_alone, value_mixed[:rows], atol=1e-4)
    assert torch.allclose(alone[open_], mixed[:rows][open_], atol=1e-4)


def test_trimming_keeps_empty_rows_certain():
    """An empty row's log-probability is 0 whether or not the batch is
    trimmed past it, so playing and learning, which trim differently, agree."""
    model = net().eval()
    small = views(["Tessaly Crossing.json"])
    big = views(["Fighter Swarm.json"])
    actions = torch.zeros(len(small[0]), small[0].shape[1], HEADS, dtype=torch.long)
    with torch.no_grad():
        alone, _, _ = model.evaluate(*small, actions)
        mixed, _, _ = model.evaluate(*[torch.cat([s, b]) for s, b in zip(small, big)],
                                     torch.cat([actions, torch.zeros(len(big[0]), big[0].shape[1], HEADS, dtype=torch.long)]))
    assert torch.allclose(alone, mixed[: len(small[0])], atol=1e-3)


def test_given_noise_decides_the_sample():
    """The same noise gives the same orders from the same views, other noise
    gives others, and the log-probability returned is the orders' own."""
    model = net().eval()
    big = views(["Fighter Swarm.json"])
    noise = Heads.noise(len(big[0]), big[0].shape[1], HEADS, model.layout.widest)
    with torch.no_grad():
        first, log_prob, _ = model.act(*big, noise=noise)
        again, _, _ = model.act(*big, noise=noise)
        other, _, _ = model.act(*big, noise=Heads.noise(*noise.shape))
        scored, _, _ = model.evaluate(*big, first)
    assert torch.equal(first, again)
    assert not torch.equal(first, other)
    assert torch.allclose(log_prob, scored, atol=1e-3)


def test_rust_port_matches(tmp_path):
    model = net().eval()
    spec = importlib.util.spec_from_file_location("export_side", HERE / "scripts" / "export_side.py")
    export_side = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(export_side)
    path = tmp_path / "net.pt"
    model.save(path)
    cside = export_side.export(str(path))
    for scenario in ["Tessaly Crossing.json", "Gazelle Duel.json"]:
        own, foes, side, pairs, masks = views([scenario], games=2)
        with torch.no_grad():
            ours, _ = model(own, foes, side, pairs, masks)
        for entry in range(len(own)):
            rust = torch.as_tensor(side_net_logits(str(cside), own[entry].numpy(), foes[entry].numpy(), side[entry].numpy(), pairs[entry].numpy()))
            open_ = masks[entry].bool() & (own[entry][:, 0] > 0.5).unsqueeze(-1)
            assert torch.allclose(ours[entry][open_], rust[open_], atol=1e-4), scenario


def test_an_older_network_ignores_the_post_until_trained():
    """A network trained before Hold sides were told their post loads with
    zero weight on the new inputs, so it scores Jupiter -- where the Aslan
    hold Europa and those inputs are set -- exactly as with them blanked."""
    from callisto_rl._engine import OWN_FEATS, SIDE_FEATS

    own, foes, side, pairs, masks = views(["jupiter.json"])
    assert side[:, 10].max() == 1.0, "the holding side is told it has a post"
    assert side[:, 10].min() == 0.0, "the attacking side, which holds nothing, is not"
    blank_own, blank_side = own.clone(), side.clone()
    blank_own[..., 73:OWN_FEATS] = 0.0
    blank_side[..., 10:SIDE_FEATS] = 0.0
    model = net().eval()
    with torch.no_grad():
        told, _ = model(own, foes, side, pairs, masks)
        blank, _ = model(blank_own, foes, blank_side, pairs, masks)
    assert torch.allclose(told, blank)


def test_a_widened_network_keeps_off_point_defence():
    """A network trained before the defend head loads with that head's
    first choice, "none", well ahead: a greedy pick never defends, and a
    sampled one mostly does not, so it plays as it did before."""
    from callisto_rl._engine import SIDE_HEAD_SIZES
    from callisto_rl.sidenet import DEFEND, PLAIN, widened

    fresh = SideNet().state_dict()
    defend_at = sum(SIDE_HEAD_SIZES[h] for h in PLAIN[: PLAIN.index(DEFEND)])
    saved = {k: (_old_layout(v)[: defend_at - 7] if k.startswith("plain.") else v) for k, v in fresh.items()}
    out = widened(saved, fresh)
    rows = slice(defend_at, defend_at + SIDE_HEAD_SIZES[DEFEND])
    assert torch.equal(out["plain.weight"][rows], torch.zeros_like(fresh["plain.weight"][rows]))
    assert out["plain.bias"][rows].tolist() == [3.0, 0.0, 0.0]
    assert torch.equal(out["plain.bias"][:DODGE_AT + 3], fresh["plain.bias"][:DODGE_AT + 3])


# Where the dodge head starts in the plain layer, and how a layer looked
# before it grew from three choices to ten: the same rows, less the seven new.
def _dodge_at() -> int:
    from callisto_rl._engine import SIDE_HEAD_SIZES
    from callisto_rl.sidenet import DODGE, PLAIN

    return sum(SIDE_HEAD_SIZES[h] for h in PLAIN[: PLAIN.index(DODGE)])


DODGE_AT = _dodge_at()


def _old_layout(v: torch.Tensor) -> torch.Tensor:
    return torch.cat([v[: DODGE_AT + 3], v[DODGE_AT + 10 :]])


def test_a_widened_network_dodges_as_it_did():
    """A network trained when the dodge head had three choices (0, 1, 2 G)
    keeps them, scores the seven new ones (3 to 9 G) below them with no
    weight, and every head after it lines up as before."""
    from callisto_rl.sidenet import GROWN_BIAS, widened

    fresh = SideNet().state_dict()
    saved = {k: (_old_layout(v) if k.startswith("plain.") else v) for k, v in fresh.items()}
    out = widened(saved, fresh)
    new = slice(DODGE_AT + 3, DODGE_AT + 10)
    assert torch.equal(out["plain.weight"][new], torch.zeros_like(fresh["plain.weight"][new]))
    assert out["plain.bias"][new].tolist() == [GROWN_BIAS] * 7
    for key in ("plain.weight", "plain.bias"):
        assert torch.equal(out[key][: DODGE_AT + 3], fresh[key][: DODGE_AT + 3])
        assert torch.equal(out[key][DODGE_AT + 10 :], fresh[key][DODGE_AT + 10 :])
