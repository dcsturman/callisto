"""The engine as a Stable-Baselines3 ``VecEnv``: one entry per ship.

Every ship the network plays is an entry, all sharing one policy, so a batch
of 32 Tessaly games against a baseline is 128 entries. A ship's reward is her
side's. When a game ends, every one of its ships is done and the game starts
again at once; a ship destroyed earlier stays an entry, seeing zeros, with
only the do-nothing choice open, until her game ends.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, Sequence

import numpy as np
from gymnasium import spaces
from stable_baselines3.common.vec_env.base_vec_env import VecEnv

from ._engine import HEAD_SIZES, MASK_LEN, OBS_LEN, Engine

REPO = Path(__file__).resolve().parents[3]
SCENARIOS = REPO / "callisto" / "scenarios"
DESIGNS = REPO / "callisto" / "ship_templates"

#: The training pool: the scenarios the LLM commanders were measured on.
POOL = ["Tessaly Crossing.json", "jupiter.json", "Marduk Encounter.json", "Thebus.json"]
#: The per-side network's pool: the four above and the larger ones, up to 24
#: ships a side, which only it can play.
SIDE_POOL = POOL + [
    "Gazelle Duel.json", "Fighter Screen.json", "Aslan Border Clash.json", "Stealth Strike.json", "Fighter Swarm.json",
    # A convoy that must jump clear against corsairs that must stop it: the
    # one scenario where a side's goal is Escape.
    "Convoy Escape.json",
    # Short-reach heavy guns against long-reach ones: the brawlers must close,
    # the kiters must keep their distance.
    "Brawlers and Kiters.json",
    # A picket that must hold a refuelling point against corsairs that must
    # break it: Hold from Blue's seat, where Jupiter has it from Red's.
    "Picket at the Refuelling Point.json",
]

#: Generated fights (``rl-env/src/generate.rs``): capital ships, spinals and
#: batteries, and carriers with their craft aboard, drawn from a seed apiece.
#: Four of each kind, so the pool is about half the scenario files and half
#: these, and the old skills keep being trained.
GEN_POOL = [f"gen:{kind}:{seed}" for kind in ("capital", "carrier", "fleet") for seed in range(4)]
#: The per-side network's pool from the capital-ship retrain on.
CAPITAL_POOL = SIDE_POOL + GEN_POOL
#: Skirmishes (``gen:skirmish``): armed ships up to 5,000 tons from every
#: design, small craft among them, the sides bought to about the same fighting
#: strength, their fittings varied, at any range, drawn afresh every game, so the
#: network learns from what a ship is rather than which scenario it is in.
SKIRMISH_POOL = [f"gen:skirmish:{seed}" for seed in range(16)]
#: Fleet actions (``gen:battle``): capital ships from every capital design,
#: a screen of escorts, a train of support ships and craft aboard, in
#: squadrons, the sides bought to about the same price, drawn afresh every
#: game as the skirmishes are.
BATTLE_POOL = [f"gen:battle:{seed}" for seed in range(16)]
#: Fighter fights, drawn afresh every game: mostly fighters on both sides
#: (``gen:dogfight``), ships with fighters in support (``gen:escort``), and
#: fighters against ships of about the same strength (``gen:strike``).
FIGHTER_POOL = [f"gen:{kind}:{seed}" for kind in ("dogfight", "escort", "strike") for seed in range(8)]
#: The per-side network's pool from side-fighters-1 on: the scenario files,
#: there to measure goals against; the fixed capital, carrier and fleet
#: fights, which side-skirmish-1 went without and lost its capital and
#: carrier play; and skirmishes, fleet actions and fighter fights, drawn
#: afresh. Fighters are in about half the games.
GENERAL_POOL = SIDE_POOL + GEN_POOL + SKIRMISH_POOL + BATTLE_POOL + FIGHTER_POOL
#: Fights beside a world (a kind marked ``+world``): every kind of generated
#: fight with a planet, a moon or a rock put near the fleets for each game,
#: and now and then a moon going round it, so the network meets pull, ground
#: to keep off and bodies that hide ships from each other.
WORLD_POOL = (
    [f"gen:skirmish+world:{seed}" for seed in range(8)]
    + [f"gen:battle+world:{seed}" for seed in range(8)]
    + [f"gen:{kind}+world:{seed}" for kind in ("dogfight", "escort", "strike") for seed in range(4)]
    + [f"gen:{kind}+world:{seed}" for kind in ("capital", "carrier", "fleet") for seed in range(2)]
)
#: The per-side network's pool from side-gravity-1 on: everything before,
#: and fights beside a world in about three games in ten. Several of the
#: scenario files have planets too, which pull from this build on.
GRAVITY_POOL = GENERAL_POOL + WORLD_POOL


def pool_file(path: str | Path) -> list[str]:
    """The pool entries in a pool file, one a line, skipping blank lines and
    ``#`` comments: as ``src/bin/calibrate.rs`` writes the even generated
    fights (``gen:skirmish@17``, each played as drawn)."""
    lines = Path(path).read_text().splitlines()
    return [line.strip() for line in lines if line.strip() and not line.lstrip().startswith("#")]


def default_pool(names: Sequence[str] = POOL) -> list[str]:
    """The pool's scenarios, as paths: a file by its path in the scenarios
    directory, a generated fight (``gen:...``) by its name."""
    return [name if name.startswith("gen:") else str(SCENARIOS / name) for name in names]


class ShipVecEnv(VecEnv):
    """Many callisto games, one entry per ship the network plays."""

    def __init__(
        self,
        scenarios: Sequence[str] | None = None,
        games: int = 32,
        opponent: str | None = "close",
        max_rounds: int = 40,
        seed: int = 0,
        threads: int = 10,
        designs: str | None = None,
        random_goals: float = 0.0,
        destroy_goals: float = 0.0,
    ):
        self.engine = Engine(
            list(scenarios or default_pool()),
            str(designs or DESIGNS),
            games,
            max_rounds=max_rounds,
            opponent=opponent,
            seed=seed,
            threads=threads,
            random_goals=random_goals,
            destroy_goals=destroy_goals,
        )
        self.slot_info = self.engine.slot_info()
        observation_space = spaces.Box(low=-1.5, high=1.5, shape=(OBS_LEN,), dtype=np.float32)
        action_space = spaces.MultiDiscrete(HEAD_SIZES)
        super().__init__(self.engine.num_slots, observation_space, action_space)
        self._masks = np.ones((self.num_envs, MASK_LEN), dtype=bool)
        self._actions: np.ndarray | None = None
        self._rounds = np.zeros(self.num_envs, dtype=np.int64)
        self.opponent = opponent
        #: Every game finished so far, as the engine reported it.
        self.finished: list[dict[str, Any]] = []
        #: The same, one entry per side the network played: scenario, side
        #: name, opponent, outcome, return, rounds.
        self.results: list[dict[str, Any]] = []

    # -- VecEnv -------------------------------------------------------------

    def reset(self) -> np.ndarray:
        obs, self._masks = self.engine.observe()
        return obs

    def step_async(self, actions: np.ndarray) -> None:
        self._actions = np.asarray(actions, dtype=np.int64).reshape(self.num_envs, len(HEAD_SIZES))

    def step_wait(self):
        assert self._actions is not None, "step_async first"
        obs, self._masks, rewards, dones, terminal, finished = self.engine.step(self._actions)
        self._actions = None
        self._rounds += 1
        infos: list[dict[str, Any]] = [{} for _ in range(self.num_envs)]
        by_game = {game["game"]: game for game in finished}
        self.finished.extend(finished)
        for game in finished:
            for side in (0, 1):
                if game["agent"][side]:
                    self.results.append(
                        {
                            "scenario": game["scenario"],
                            "side": game["sides"][side],
                            "goal": game["goals"][side],
                            "opponent": self.opponent or "self",
                            "outcome": outcome_for(game, side),
                            "return": float(game["returns"][side]),
                            "rounds": int(game["rounds"]),
                        }
                    )
        for entry in np.flatnonzero(dones):
            game_index, side, _ship = self.slot_info[entry]
            game = by_game.get(game_index)
            info = infos[entry]
            info["terminal_observation"] = terminal[entry]
            if game is not None:
                info["episode"] = {"r": float(game["returns"][side]), "l": int(game["rounds"])}
                info["outcome"] = outcome_for(game, side)
            self._rounds[entry] = 0
        return obs, rewards, dones, infos

    def close(self) -> None:
        pass

    def action_masks(self) -> np.ndarray:
        """Every entry's mask, for MaskablePPO."""
        return self._masks

    def env_method(self, method_name: str, *args, indices=None, **kwargs) -> list[Any]:
        if method_name == "action_masks":
            return list(self._masks[self._indices(indices)])
        raise NotImplementedError(method_name)

    def has_attr(self, attr_name: str) -> bool:
        return attr_name in ("action_masks", "render_mode")

    def get_attr(self, attr_name: str, indices=None) -> list[Any]:
        if attr_name == "render_mode":
            return [None for _ in self._indices(indices)]
        raise AttributeError(attr_name)

    def set_attr(self, attr_name: str, value: Any, indices=None) -> None:
        raise NotImplementedError(attr_name)

    def env_is_wrapped(self, wrapper_class, indices=None) -> list[bool]:
        return [False for _ in self._indices(indices)]

    def _indices(self, indices) -> list[int]:
        if indices is None:
            return list(range(self.num_envs))
        if isinstance(indices, int):
            return [indices]
        return list(indices)


def outcome_for(game: dict[str, Any], side: int) -> str:
    """How a finished game went for one side: won, drove off, draw, fled, lost."""
    end, loser = game["end"], game["loser"]
    if end == "draw":
        return "draw"
    ours = loser == side
    if end == "destroyed":
        return "lost" if ours else "won"
    return "fled" if ours else "drove off"
