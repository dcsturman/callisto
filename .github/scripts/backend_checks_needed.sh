#!/usr/bin/env bash
# Decide whether a pull request can affect the backend, so that one that only
# touches the frontend doesn't wait for the backend's checks. Writes
# `needed=true` or `needed=false` to $GITHUB_OUTPUT.
#
# The checks that use this are required on canary and main. GitHub blocks a
# merge while a required check never reports, so the workflow must not get a
# `paths` filter: the jobs always run, and skip their steps instead.
#
# Needs a checkout with `fetch-depth: 2`. A pull request is checked out as a
# merge into its base branch, so the first parent is the base.
set -euo pipefail

# Everything that the backend's checks read. The two frontend paths are
# compared with the Rust code by tests/frontend_message_types.rs and
# src/rules_tables.rs. The Rust tools also look for their settings in the
# folders above callisto/.
backend_paths=(
  callisto
  .cargo
  Cargo.toml
  clippy.toml
  .clippy.toml
  rust-toolchain
  rust-toolchain.toml
  rustfmt.toml
  .rustfmt.toml
  fe/callisto/src/generated
  fe/callisto/src/lib/weaponRules.json
  .github/scripts/backend_checks_needed.sh
  .github/workflows/be-testing-pull-request.yml
)

needed=true
if [ "${GITHUB_EVENT_NAME:-}" = pull_request ]; then
  # An error here fails the job, so nothing passes unchecked.
  base=$(git rev-parse --verify 'HEAD^1')
  git rev-parse --quiet --verify 'HEAD^2' > /dev/null || { echo "Expected a merge commit" >&2; exit 1; }
  changed=$(git diff --name-only --no-renames "$base" HEAD -- "${backend_paths[@]}")
  if [ -z "$changed" ]; then
    needed=false
    echo "Nothing the backend's checks read has changed, so they are skipped."
  else
    echo "Changed files the backend's checks read:"
    echo "$changed"
  fi
fi
echo "needed=$needed" >> "$GITHUB_OUTPUT"
