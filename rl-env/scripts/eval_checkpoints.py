"""Score a run's checkpoints against a fixed network on a fixed suite, so a
skill slipping shows while the run goes on rather than after it:

    .venv/bin/python scripts/eval_checkpoints.py checkpoints/side-fighters-1 \\
        --against checkpoints/side-cap-2-defend/final.cside --every 10000000 --watch

Each checkpoint (every `--every` decisions) is exported and plays each suite
scenario from both seats against `--against`, `--games` games a seat. The
results go to `<run>/eval.jsonl`, a line a checkpoint and scenario, and a
table by group (small fights, fighters, capital fleets) is printed as each
checkpoint is scored. Checkpoints already in `eval.jsonl` are skipped, so
the script can be stopped and started again. With `--watch` it waits for new
checkpoints until the run's `final.pt` has been scored.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCENARIOS = ROOT.parent / "callisto" / "scenarios"
VERSUS = ROOT / "target" / "release" / "versus"

#: The suite, by group: what each group's scenarios test.
SUITE = {
    "small": ["Gazelle Duel", "Martin II vs Halaheike", "Martin II vs Five Patrol Corvettes"],
    "fighters": ["Fighter Screen", "Fighter Swarm"],
    "capital": ["Keelhaven All Alphas", "Keelhaven Hadrian Alpha"],
    # Fights beside a gas giant and its moons, where gravity and cover count.
    "planets": ["Thebus", "jupiter"],
}


def checkpoints(run: Path, every: int) -> list[tuple[int, Path]]:
    """The run's checkpoints at about every `every` decisions, oldest first,
    and `final.pt` last (as decision count 10**12) once it is there."""
    found = []
    for path in run.glob("side_*_decisions.pt"):
        match = re.match(r"side_(\d+)_decisions\.pt", path.name)
        if match:
            found.append((int(match.group(1)), path))
    found.sort()
    picked, next_at = [], 0
    for decisions, path in found:
        if decisions >= next_at:
            picked.append((decisions, path))
            next_at = (decisions // every + 1) * every
    final = run / "final.pt"
    if final.exists():
        picked.append((10**12, final))
    return picked


def play(scenario: str, seat: str, network: Path, against: str, games: int) -> list[dict]:
    """`games` games of `scenario` with `network` in `seat`."""
    other = "Red" if seat == "Blue" else "Blue"
    with tempfile.NamedTemporaryFile(suffix=".jsonl") as outcomes:
        subprocess.run(
            [
                str(VERSUS),
                "--scenario", str(SCENARIOS / f"{scenario}.json"),
                "--side", f"{seat}=side:{network}",
                "--side", f"{other}=side:{against}",
                "--games", str(games),
                "--rounds", "60",
                "--outcomes", outcomes.name,
            ],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env={"RUST_LOG": "off", "PATH": "/usr/bin:/bin"},
        )
        return [json.loads(line) for line in Path(outcomes.name).read_text().splitlines() if line]


def score(decisions: int, path: Path, against: str, games: int) -> list[dict]:
    """Export the checkpoint and play the suite; a record a scenario."""
    subprocess.run([sys.executable, str(ROOT / "scripts" / "export_side.py"), str(path)], check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    network = path.with_suffix(".cside")
    records = []
    for group, scenarios in SUITE.items():
        for scenario in scenarios:
            won = lost = drawn = 0
            for seat in ("Blue", "Red"):
                for game in play(scenario, seat, network, against, games):
                    if game["winner"] == seat:
                        won += 1
                    elif game["winner"] is None:
                        drawn += 1
                    else:
                        lost += 1
            records.append({"decisions": decisions, "checkpoint": path.name, "group": group,
                             "scenario": scenario, "won": won, "lost": lost, "drawn": drawn})
    return records


def table(records: list[dict]) -> str:
    """Wins by group, a row a checkpoint, as a share of the games."""
    rows = {}
    for r in records:
        row = rows.setdefault(r["decisions"], {})
        won, games = row.get(r["group"], (0, 0))
        row[r["group"]] = (won + r["won"] + r["drawn"] / 2, games + r["won"] + r["lost"] + r["drawn"])
    lines = ["checkpoint      " + "".join(f"{group:>10}" for group in SUITE)]
    for decisions in sorted(rows):
        name = "final" if decisions == 10**12 else f"{decisions / 1e6:.0f}M"
        cells = ""
        for group in SUITE:
            won, games = rows[decisions].get(group, (0, 0))
            cells += f"{won / games:>10.2f}" if games else f"{'':>10}"
        lines.append(f"{name:<16}{cells}")
    return "\n".join(lines)


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("run", type=Path, help="the run's checkpoint directory")
    p.add_argument("--against", required=True, help="the fixed network to play, a .cside file")
    p.add_argument("--every", type=int, default=10_000_000, help="decisions between checkpoints scored")
    p.add_argument("--games", type=int, default=10, help="games a seat a scenario")
    p.add_argument("--watch", action="store_true", help="wait for new checkpoints until final.pt is scored")
    args = p.parse_args()
    log = args.run / "eval.jsonl"
    while True:
        done = {json.loads(line)["checkpoint"] for line in log.read_text().splitlines()} if log.exists() else set()
        todo = [(d, path) for d, path in checkpoints(args.run, args.every) if path.name not in done]
        for decisions, path in todo:
            records = score(decisions, path, args.against, args.games)
            with log.open("a") as out:
                for record in records:
                    out.write(json.dumps(record) + "\n")
            print(table([json.loads(line) for line in log.read_text().splitlines()]), flush=True)
        if not args.watch or "final.pt" in done | {path.name for _, path in todo}:
            break
        time.sleep(120)


if __name__ == "__main__":
    main()
