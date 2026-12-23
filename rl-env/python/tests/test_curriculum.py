"""Success-guided sampling: families keep their shares, even fights are drawn
more than lopsided ones, and unplayed fights start even."""

import collections

from callisto_rl.curriculum import Curriculum, Knobs, expand, family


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
