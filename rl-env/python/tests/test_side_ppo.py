"""Training's player: a game that holds its exploration steady gives the same
orders from the same views until a new game starts in its slot, and a game
that does not samples afresh every round."""

import queue

import numpy as np

from callisto_rl import default_pool
from callisto_rl.side_ppo import Player, Settings
from callisto_rl.sidenet import SideNet

KEYS = ("views", "actions", "log_probs", "values", "rewards", "dones")


def player(held_noise):
    """A player on four games of one scenario against itself, and its group."""
    pool = default_pool(["Fighter Swarm.json"])
    settings = Settings(
        games=4, threads=2, device="cpu", scenarios=pool, held_noise=held_noise, baselines_start=0.0, baselines_end=0.0
    )
    made = Player(settings, SideNet(), queue.Queue())
    return made, made._group(pool, 0)


def chosen(made, group):
    """The learner's orders for the group's games, from the views it has now."""
    group.store = {key: [] for key in KEYS}
    return made._choose(group)[group.learner_rows]


def test_held_noise_repeats_orders():
    made, group = player(1.0)
    first, again = chosen(made, group), chosen(made, group)
    assert group.held.all()
    assert np.array_equal(first, again)
    # A new game in a slot draws that slot's noise again, and no other's.
    group.redraw[1] = True
    after = chosen(made, group)
    assert not np.array_equal(first[1], after[1])
    assert np.array_equal(np.delete(first, 1, axis=0), np.delete(after, 1, axis=0))


def test_noise_is_fresh_by_default():
    made, group = player(0.0)
    assert not group.held.any()
    assert not np.array_equal(chosen(made, group), chosen(made, group))
