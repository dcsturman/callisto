"""Success-guided sampling: families keep their shares, even fights are drawn
more than lopsided ones, and unplayed fights start even."""

import collections
import queue

from pathlib import Path

import torch

from callisto_rl import default_pool
from callisto_rl.curriculum import Curriculum, Knobs, expand, family
from callisto_rl.side_ppo import Player, Settings
from callisto_rl.sidenet import SideNet


def test_families():
    assert family("gen:skirmish:3") == "gen:skirmish"
    assert family("gen:skirmish@17") == "gen:skirmish"
    assert family("gen:skirmish+world:2") == "gen:skirmish+world"
    assert family("/x/scenarios/jupiter.json") == "files"


def test_expand_keeps_each_familys_share():
    pool = ["a.json", "b.json"] + [f"gen:skirmish:{s}" for s in range(6)] + ["gen:battle@4", "gen:battle@9"]
    out, shares = expand(pool, 3)
    assert out == ["a.json", "b.json", "gen:skirmish@0", "gen:skirmish@1", "gen:skirmish@2", "gen:battle@4", "gen:battle@9"]
    assert shares == {"files": 0.2, "gen:skirmish": 0.6, "gen:battle": 0.2}


def test_expand_takes_in_the_kinds_that_replay_their_fights():
    pool = [f"gen:capital:{s}" for s in range(4)] + [f"gen:skirmish:{s}" for s in range(12)]
    out, shares = expand(pool, 6)
    assert [e for e in out if family(e) == "gen:capital"] == [f"gen:capital@{s}" for s in range(6)]
    assert shares == {"gen:capital": 0.25, "gen:skirmish": 0.75}, "more fights, not more games"


def test_draws_follow_the_shares_and_favour_even_fights():
    pool = ["a.json"] + [f"gen:skirmish@{s}" for s in range(3)]
    c = Curriculum(pool, {"files": 0.25, "gen:skirmish": 0.75}, Knobs(window=20, prior=4), seed=1)
    # Untried fights are drawn alike.
    w = c.weights("gen:skirmish")
    assert abs(w.max() - w.min()) < 1e-9
    for _ in range(20):
        c.record("gen:skirmish@0", True)  # blue always wins
        c.record("gen:skirmish@1", None)  # never decided
        c.record("gen:skirmish@2", len(c.results.get("gen:skirmish@2", [])) % 2 == 0)  # even
    w = c.weights("gen:skirmish")
    # About 0.92 won (with the prior) keeps roughly half an even fight's weight.
    assert w[2] > 1.5 * w[0] and w[2] > 4 * w[1]
    assert w[0] > 0 and w[1] > 0, "every fight keeps a chance"
    drawn = collections.Counter(c.draw() for _ in range(4000))
    assert 800 < drawn["a.json"] < 1200
    assert drawn["gen:skirmish@2"] > drawn["gen:skirmish@0"] + drawn["gen:skirmish@1"]
    stats = c.stats()
    assert stats["curriculum/skirmish/played_share"] == 1.0
    assert 1.0 < stats["curriculum/skirmish/fights_in_play"] < 3.0


def test_unknown_fights_are_ignored():
    c = Curriculum(["gen:dogfight@0"], {"gen:dogfight": 1.0})
    c.record("gen:escort@4", True)
    assert c.draw() == "gen:dogfight@0"


def test_a_result_is_put_down_to_the_fight_the_engine_played():
    """Through several fights a slot, each result the trainer records is for
    the fight the engine says has just ended."""
    torch.manual_seed(0)
    settings = Settings(games=4, max_rounds=2, threads=2, device="cpu", baselines_start=0.0, seed=3)
    pool, shares = expand(default_pool(["Tessaly Crossing.json", "gen:skirmish:0", "gen:dogfight:0"]), 5)
    player = Player(settings, SideNet(), queue.Queue())
    curriculum = player.curriculum = Curriculum(pool, shares, seed=5)
    recorded = []
    keep = curriculum.record
    curriculum.record = lambda entry, blue_won: (recorded.append(entry), keep(entry, blue_won))
    files = [entry for entry in pool if family(entry) == "files"]
    group = player._group([curriculum.draw() for _ in range(settings.games)] + files, 0)
    group.store = {k: [] for k in ("views", "actions", "log_probs", "values", "rewards", "dones")}
    results = []
    while len(results) < 6 * settings.games:
        group.stepping = group.eng.step(player._choose(group))
        player._finish(group, results)
    names = [entry if entry.startswith("gen:") else Path(entry).stem for entry in recorded]
    assert names == [result["scenario"] for result in results]
    assert len(set(names)) > 4, "the slots moved from fight to fight"


def test_no_stand_in_plays_the_learners_side():
    """However the learner's side changes from game to game, the engine never
    has a baseline left over on it, and always has one where the opponent is."""
    torch.manual_seed(0)
    settings = Settings(games=8, max_rounds=2, threads=2, device="cpu", baselines_start=0.5, seed=3)
    pool, shares = expand(default_pool(["gen:skirmish:0", "gen:dogfight:0"]), 5)
    player = Player(settings, SideNet(), queue.Queue())
    curriculum = player.curriculum = Curriculum(pool, shares, seed=5)
    group = player._group([curriculum.draw() for _ in range(settings.games)], 0)
    group.store = {k: [] for k in ("views", "actions", "log_probs", "values", "rewards", "dones")}
    results = []
    moved = 0
    while len(results) < 10 * settings.games:
        group.stepping = group.eng.step(player._choose(group))
        before = group.learner_side.copy()
        for ended in group.stepping[3]:
            game = ended["game"]
            side, opponent = int(before[game]), group.opponents[game]
            assert ended["stand_ins"][side] is None, "the network plays the learner's side"
            assert ended["stand_ins"][1 - side] == (opponent.which if opponent.kind == "baseline" else None)
        player._finish(group, results)
        moved += int((group.learner_side != before).sum())
    assert moved > 0, "the learner changed sides"
