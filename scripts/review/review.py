#!/usr/bin/env python3
"""Counts and searches for the weekly code base review.

Run from anywhere inside the repository:

    scripts/review/review.py numbers          # the figures tracked week to week
    scripts/review/review.py long-functions   # Rust functions outside tests, longest first
    scripts/review/review.py unreferenced     # Rust items whose name appears nowhere else
    scripts/review/review.py test-only        # Rust items that only tests refer to
    scripts/review/review.py repeats          # runs of lines that appear more than once
    scripts/review/review.py panics           # unwrap, expect and panic! outside tests, by file

These are text searches, not a compiler, so each result is a place to look
and has to be confirmed in the code before it is reported. They know two
things about this repository: Rust is formatted by rustfmt, so a function
ends at the first closing brace at its own indent, and a file's tests are
everything from its first `#[cfg(test)]` module to its end.

The numbers are only comparable from week to week while this file counts
them the same way, so a change to how something is counted should be
mentioned in that week's report.
"""

import argparse
import collections
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(subprocess.run(["git", "rev-parse", "--show-toplevel"], capture_output=True, text=True, check=True).stdout.strip())

# Rust that ships: the three crates' sources, without examples or tests/.
RUST_SOURCE = ["callisto/src", "ai-ships/src", "rl-env/src"]
# Everything that can refer to a Rust item, tests and examples included.
RUST_ALL = ["callisto", "ai-ships", "rl-env"]
FRONTEND = "fe/callisto/src"
PYTHON = ["rl-env", "ai-ships", "scripts"]

LONG_FUNCTION = 300
EXEMPTION = "Existing code, not yet checked"
ITEM = re.compile(r"^\s*(?:pub(?:\([a-z]+\))? )?(?:async )?(?:const )?(fn|struct|enum|const|static|type|trait) (\w+)")
FUNCTION = re.compile(r"^(\s*)(?:pub(?:\([a-z]+\))? )?(?:async )?(?:const )?fn (\w+)")
TEST_MODULE = re.compile(r"^\s*#\[cfg\(test\)\]")
WORD = re.compile(r"\b[A-Za-z_][A-Za-z0-9_]*\b")
# Names that are called through a trait or a macro, never by their own name.
IMPLICIT = {"main", "new", "default", "fmt", "from", "deref", "drop"}


def tracked(*patterns):
  """Files git tracks under the given paths, relative to the repository root."""
  out = subprocess.run(["git", "ls-files", "--", *patterns], capture_output=True, text=True, check=True, cwd=ROOT).stdout
  return [line for line in out.splitlines() if line]


def read(path):
  """A tracked file's lines."""
  return (ROOT / path).read_text(encoding="utf-8", errors="replace").split("\n")


def rust_files(roots):
  """Tracked Rust files under the given folders."""
  return [f for f in tracked(*roots) if f.endswith(".rs")]


def is_test_file(path):
  """Whether a whole file is test code."""
  return "/tests/" in path or path.endswith("unit_tests.rs")


def tests_start(lines):
  """The index of a file's first `#[cfg(test)] mod`, or the file's length if it has none."""
  for i, line in enumerate(lines[:-1]):
    if TEST_MODULE.match(line) and re.search(r"\bmod\b", lines[i + 1]):
      return i
  return len(lines)


def without_comments(lines):
  """Lines with `//` comments removed, so that a name in a comment is not a use."""
  return [re.sub(r"//.*", "", line) for line in lines]


def shipped_rust():
  """Each shipped Rust file with its lines outside tests."""
  files = {}
  for path in rust_files(RUST_SOURCE):
    if is_test_file(path):
      continue
    lines = read(path)
    files[path] = lines[: tests_start(lines)]
  return files


def functions():
  """Every function outside tests as (length in lines, file, line number, name)."""
  found = []
  for path, lines in shipped_rust().items():
    for i, line in enumerate(lines):
      match = FUNCTION.match(line)
      if not match:
        continue
      indent, name = match.groups()
      end = i
      while end < len(lines):
        text = lines[end].rstrip()
        # A declaration with no body, in a trait.
        if end >= i and text.endswith(";") and "{" not in "".join(lines[i : end + 1]):
          break
        if end > i and text == indent + "}":
          break
        if end == i and text.endswith("}"):
          break
        end += 1
      found.append((end - i + 1, path, i + 1, name))
  return sorted(found, reverse=True)


def panic_counts():
  """unwrap, expect and panic! outside tests as (total, file, has an exemption)."""
  rows = []
  for path, lines in shipped_rust().items():
    code = "\n".join(without_comments(lines))
    total = len(re.findall(r"\.unwrap\(\)", code)) + len(re.findall(r"\.expect\(", code)) + len(re.findall(r"\bpanic!\(", code))
    exempt = EXEMPTION in "\n".join(lines[:12])
    rows.append((total, path, exempt))
  return sorted(rows, reverse=True)


def items(files):
  """Named Rust items in the given files as (file, line number, kind, name)."""
  for path, lines in files.items():
    for i, line in enumerate(lines):
      match = ITEM.match(line)
      if match and match.group(2) not in IMPLICIT:
        yield path, i + 1, match.group(1), match.group(2)


def unreferenced():
  """Items whose name appears once in all the Rust in the repository: their own definition."""
  words = collections.Counter()
  for path in rust_files(RUST_ALL):
    words.update(WORD.findall("\n".join(without_comments(read(path)))))
  return [item for item in items(shipped_rust()) if words[item[3]] <= 1]


def test_only():
  """Items that code outside tests names once, and that tests name as well."""
  shipped = shipped_rust()
  outside = collections.Counter()
  for lines in shipped.values():
    outside.update(WORD.findall("\n".join(without_comments(lines))))
  # Examples and binaries are real callers too.
  for path in rust_files(RUST_ALL):
    if path not in shipped and not is_test_file(path):
      outside.update(WORD.findall("\n".join(without_comments(read(path)))))
  gone = {item[3] for item in unreferenced()}
  return [item for item in items(shipped) if outside[item[3]] <= 1 and item[3] not in gone]


def repeats(window):
  """Runs of at least `window` lines that appear twice, as (length, first place, second place)."""
  sources = {}
  for path in rust_files(RUST_SOURCE):
    if not is_test_file(path):
      lines = read(path)
      sources[path] = lines[: tests_start(lines)]
  for path in tracked(FRONTEND):
    if path.endswith((".ts", ".tsx")) and ".test." not in path:
      sources[path] = read(path)
  for path in tracked(*PYTHON):
    if path.endswith(".py") and "/tests/" not in path:
      sources[path] = read(path)

  skip = ("//", "*", "/*", "#", "import ", "use ", "from ")
  squeezed = {}
  index = collections.defaultdict(list)
  for path, lines in sources.items():
    kept = [(i, re.sub(r"\s+", "", line)) for i, line in enumerate(lines) if len(line.strip()) > 3 and not line.strip().startswith(skip)]
    squeezed[path] = kept
    for k in range(len(kept) - window + 1):
      index["\n".join(text for _, text in kept[k : k + window])].append((path, k))

  seen = set()
  found = []
  for places in index.values():
    if len(places) < 2:
      continue
    (path_a, a), (path_b, b) = places[0], places[1]
    if (path_a, a, path_b, b) in seen or (path_a == path_b and abs(a - b) < window):
      continue
    length = window
    lines_a, lines_b = squeezed[path_a], squeezed[path_b]
    while a + length < len(lines_a) and b + length < len(lines_b) and lines_a[a + length][1] == lines_b[b + length][1]:
      length += 1
    for step in range(length - window + 1):
      seen.add((path_a, a + step, path_b, b + step))
    found.append((length, f"{path_a}:{lines_a[a][0] + 1}", f"{path_b}:{lines_b[b][0] + 1}"))
  return sorted(found, reverse=True)


def numbers():
  """The figures the weekly report tracks, as (name, value)."""
  panics = panic_counts()
  remote = subprocess.run(["git", "ls-remote", "--heads", "origin"], capture_output=True, text=True, cwd=ROOT)
  lines = lambda paths, ends: sum(len(read(p)) for p in tracked(*paths) if p.endswith(ends))
  return [
    ("unwrap, expect and panic! outside tests", sum(row[0] for row in panics)),
    ("files with a lint exemption", sum(1 for row in panics if row[2])),
    (f"functions over {LONG_FUNCTION} lines", sum(1 for row in functions() if row[0] > LONG_FUNCTION)),
    ("items nothing refers to", len(unreferenced())),
    ("items only tests refer to", len(test_only())),
    ("repeated runs of 10 or more lines", len(repeats(10))),
    ("lines of Rust (callisto, ai-ships, rl-env)", lines(RUST_ALL, ".rs")),
    ("lines of TypeScript (fe/callisto/src)", lines([FRONTEND], (".ts", ".tsx"))),
    ("remote branches", len(remote.stdout.splitlines()) if remote.returncode == 0 else "not available"),
  ]


def main():
  parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
  parser.add_argument("command", choices=["numbers", "long-functions", "unreferenced", "test-only", "repeats", "panics"])
  parser.add_argument("--limit", type=int, default=40, help="rows to print (default 40)")
  parser.add_argument("--window", type=int, default=10, help="for repeats: the shortest run to report (default 10)")
  args = parser.parse_args()

  if args.command == "numbers":
    for name, value in numbers():
      print(f"{value:>8}  {name}")
  elif args.command == "long-functions":
    for length, path, line, name in functions()[: args.limit]:
      print(f"{length:>5}  {path}:{line}  {name}")
  elif args.command == "panics":
    for total, path, exempt in panic_counts()[: args.limit]:
      if total:
        print(f"{total:>5}  {path}{'  (exempt)' if exempt else ''}")
  elif args.command in ("unreferenced", "test-only"):
    for path, line, kind, name in (unreferenced() if args.command == "unreferenced" else test_only())[: args.limit]:
      print(f"{path}:{line}  {kind} {name}")
  else:
    for length, first, second in repeats(args.window)[: args.limit]:
      print(f"{length:>4}  {first}  {second}")


if __name__ == "__main__":
  sys.exit(main())
