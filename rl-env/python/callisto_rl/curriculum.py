"""Success-guided sampling: which fight a game slot plays next.

After "A Balanced Data Diet" (arXiv 2610.12465). Every fight in the pool keeps
its last few results, and is drawn the more often the nearer its blue side's
recent win rate is to an even fight: a fight the network always wins, or
always loses, teaches it little, as whatever it does the result is the same.
The pool is split into families (a kind of generated fight, or the scenario
files), each drawn in its own share, so the curriculum moves fights within a
family but never starves one kind of fight for another.

A fight's weight is a Beta-shaped bump in its win rate ``p``, peaked at
``target``, ``(p + eps) ** (kappa * target) * (1 - p + eps) ** (kappa * (1 -
target))``, softened by ``temperature`` (raised to ``1 / temperature``) and
times the share of its games decided, so a fight that keeps running out of
rounds fades too. ``prior`` pseudo-games, an even split, all decided, stand in
for results a fight has not had yet; with the sides already bought to about
the same strength by the generator, an even guess is the right one.
"""

from __future__ import annotations

import collections
import random
import re
from dataclasses import dataclass
from typing import Sequence

import numpy as np

#: A generated entry's seed, after its kind: ``gen:skirmish:3`` or ``gen:skirmish@3``.
_SEED = re.compile(r"[:@]\d+$")


def family(entry: str) -> str:
    """The family a pool entry belongs to: its kind, for a generated fight
    (``gen:skirmish+world``), or ``files`` for a scenario file."""
    return _SEED.sub("", entry) if entry.startswith("gen:") else "files"


def expand(pool: Sequence[str], seeds: int) -> tuple[list[str], dict[str, float]]:
    """The pool with each family of generated fights (``gen:skirmish:3``) made
    ``seeds`` fights each played as drawn (``gen:skirmish@0`` and on), and
    each family's share of the games: what it had in ``pool``, by its number of
    entries. That takes in the capital, carrier and fleet kinds, which without
    a curriculum replay the few fights their entries name: they get more
    fights, not more games. Scenario files, and fights already kept as drawn
    (``gen:skirmish@17``), stay as they are."""
    counts = collections.Counter(family(entry) for entry in pool)
    shares = {name: n / len(pool) for name, n in counts.items()}
    out: list[str] = []
    expanded: set[str] = set()
    for entry in pool:
        name = family(entry)
        if entry.startswith("gen:") and "@" not in entry:
            if name not in expanded:
                expanded.add(name)
                out += [f"{name}@{seed}" for seed in range(seeds)]
        else:
            out.append(entry)
    return list(dict.fromkeys(out)), shares


@dataclass
class Knobs:
    window: int = 20
    target: float = 0.5
    kappa: float = 2.0
    temperature: float = 2.0
    eps: float = 1e-4
    prior: float = 4.0


class Curriculum:
    def __init__(self, pool: Sequence[str], shares: dict[str, float], knobs: Knobs | None = None, seed: int = 0):
        self.k = knobs or Knobs()
        self.rng = random.Random(seed)
        self.entries: dict[str, list[str]] = collections.defaultdict(list)
        for entry in pool:
            self.entries[family(entry)].append(entry)
        total = sum(shares.get(name, 0.0) for name in self.entries)
        self.shares = {name: shares.get(name, 0.0) / total for name in self.entries}
        self.where = {entry: (name, i) for name, entries in self.entries.items() for i, entry in enumerate(entries)}
        #: Each fight's recent results for blue: 1 won, 0 lost, None drawn.
        self.results: dict[str, collections.deque] = {}
        self.p = {name: np.full(len(entries), 0.5) for name, entries in self.entries.items()}
        self.decided = {name: np.ones(len(entries)) for name, entries in self.entries.items()}
        self.played = {name: np.zeros(len(entries), dtype=np.int64) for name, entries in self.entries.items()}
        self.drawn: collections.deque = collections.deque(maxlen=2000)

    def record(self, entry: str, blue_won: bool | None) -> None:
        """Take in one game of ``entry``: blue won, lost, or (None) drawn."""
        if entry not in self.where:
            return
        name, i = self.where[entry]
        results = self.results.setdefault(entry, collections.deque(maxlen=self.k.window))
        results.append(None if blue_won is None else float(blue_won))
        decided = [r for r in results if r is not None]
        half = self.k.prior / 2
        self.p[name][i] = (sum(decided) + half) / (len(decided) + self.k.prior)
        self.decided[name][i] = (len(decided) + self.k.prior) / (len(results) + self.k.prior)
        self.played[name][i] += 1

    def weights(self, name: str) -> np.ndarray:
        """The chance of each of the family's fights, given the family is drawn."""
        k, p = self.k, self.p[name]
        w = (p + k.eps) ** (k.kappa * k.target) * (1 - p + k.eps) ** (k.kappa * (1 - k.target))
        w = (w + k.eps) ** (1 / k.temperature) * self.decided[name]
        return w / w.sum()

    def draw(self) -> str:
        names = list(self.shares)
        name = self.rng.choices(names, weights=[self.shares[n] for n in names])[0]
        entries = self.entries[name]
        i = self.rng.choices(range(len(entries)), weights=self.weights(name))[0]
        self.drawn.append((name, float(self.p[name][i])))
        return entries[i]

    def stats(self) -> dict[str, float]:
        """For the log, per family: how near even the fights drawn lately were
        (mean |p - 0.5|), how many fights the draws are really spread over
        (the exponential of their entropy), and the share played at least once."""
        out: dict[str, float] = {}
        for name in self.entries:
            w = self.weights(name)
            spread = float(np.exp(-(w * np.log(w + 1e-12)).sum()))
            tag = name.removeprefix("gen:")
            out[f"curriculum/{tag}/fights_in_play"] = spread
            out[f"curriculum/{tag}/played_share"] = float((self.played[name] > 0).mean())
            recent = [abs(p - 0.5) for n, p in self.drawn if n == name]
            if recent:
                out[f"curriculum/{tag}/drawn_off_even"] = float(np.mean(recent))
        return out
