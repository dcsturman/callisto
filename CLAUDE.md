# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Repository layout

A backend and a frontend that talk over a JSON-over-WebSocket protocol, plus the AI that crews ships and the code that trains it:

- `callisto/` — Rust crate. Both the binary (`src/main.rs`) and library (`src/lib.rs`) live here. All game logic, physics, and the WS server.
- `fe/callisto/` — Vite + React 19 frontend using Three.js via `@react-three/fiber`. Redux Toolkit for state.
- `ai-ships/` — Rust crate. The AI that crews ships: the trained network, scripted commanders and the language-model admiral. Runs as its own service beside the backend, and logs in to it as a service (`callisto/src/service_auth.rs`, `ai_service.rs`).
- `rl-env/` — Rust crate and Python package that train the network. It links `ai-ships` and `callisto`, so a change to either can break it.
- `compose.yaml` + `compose.override.yaml` — local Docker dev. The override sets `TLS_UPGRADE=0` so the backend runs without TLS for local dev.
- `math/BangBang.ipynb` — derivation notebook for the bang-bang flight-path solver used by `computer.rs`.

## Common commands

### Backend (run from `callisto/`)

- Build / run locally without TLS (matches `compose.override.yaml` and CI): `cargo build --features ci,no_tls_upgrade`
- Lint (must pass; CI uses clippy pedantic with `-D warnings`): `cargo fmt -- --check` and `cargo clippy --all-targets --all-features -- -D warnings`
- Unit + integration tests: `cargo test --release` (or `cargo nextest r --all --features ci,no_tls_upgrade` to match CI)
- After changing a message type: `UPDATE_MESSAGE_TYPES=1 cargo test --features no_tls_upgrade --test frontend_message_types` rewrites the TypeScript types in `fe/callisto/src/generated/`. Commit the result: CI fails if they are out of date
- Run a single test: `cargo test --release <test_name>` — integration tests live in `tests/webserver.rs`; unit tests live next to their modules, and `src/unit_tests.rs` holds the ones that drive a player's game directly, without a socket
- Coverage: `./scripts/run_coverage.sh` (uses `cargo llvm-cov`; cd's into `callisto/` itself)
- Integration tests require TLS certs. Generate them once: `./scripts/build_keys.sh` (accept defaults; cd's into `callisto/keys/` itself). Or run with `--features no_tls_upgrade` to skip TLS entirely.

### Frontend (run from `fe/callisto/`)

- Dev server: `npm start` (alias for `vite`). `LOCAL_DEV.md` shows the full incantation: `export VITE_CALLISTO_BACKEND=http://localhost:30000 && export VITE_NODE_SERVER=http://localhost:50001 && npm start -- --port 50001`
- Build (typechecks first): `npm run build` (= `tsc && vite build`)
- Tests: `npm test` (Vitest)
- Lint: `npx eslint . --max-warnings 0`

### Full stack via Docker

```
docker compose -f compose.yaml -f compose.override.yaml up be
```

Then start the frontend separately as above. The override mounts `./callisto/scenarios` into the container so scenario JSON edits hot-reload without rebuilding.

## Backend architecture

Entry flow: `main.rs` binds a `TcpListener`, optionally upgrades each connection to TLS (gated by the `no_tls_upgrade` feature), then to a WebSocket via `tokio_tungstenite::accept_hdr_async`. A `HeaderCallback` extracts the session-key cookie during the handshake. Established sockets are forwarded over an mpsc channel to a single long-running `Processor` task.

The crate's `server` feature, on by default, holds what only the running server needs: `main.rs`, `processor.rs`, `player.rs`, `ai_service.rs`, `gcs.rs` (Google storage) and their libraries. `ai-ships` and `rl-env` leave it out, so that they compile only the rules of the game. Put new server-only code and libraries behind it. Without it, a `gs://` path gives an error.

Core types and where they live:

- `processor::Processor` — owns the WS connection receiver, the auth template and the `server::GameTable` (every running game, its scenario and who is in it). Multiplexes incoming WS frames against connection events and reload notifications using `futures::select`.
- `server::Server` — one per active scenario instance. Holds `Mutex<Entities>` (current state) plus `initial_scenario` (immutable copy used for `Reset`), and how the game rolls its dice (`Dice`). Server IDs are random and shared between players in the same scenario.
- `entity::Entities` — the per-scenario world: ships, missiles, planets, the queued `ShipActionList` for the next turn, and `MetaData`. Ships, planets and missiles are plain values owned by maps kept in name order (so that a seed always gives the same game), and refer to each other by name; the one lock is the `Mutex<Entities>` in `Server`.
- `player::PlayerManager` — per-connection wrapper, for the connection and per-player state only (authentication, the game joined, the role). What belongs to the game as a whole goes in `Server`, and what changes the game state goes in `Entities`. It shares its `Server` with the other players in the game through an `Arc`, and has none until the player joins a game.
- `payloads.rs` — the JSON wire types. `RequestMsg` (client → server) and `ResponseMsg` (server → client) are the entry points; everything else is reachable from those enums. Each type derives `ts_rs::TS`, which gives the frontend its TypeScript form. `ts-rs` reads the serde attributes but not all of them: mark a field that can be left out with `#[ts(optional)]`, or a struct where every such field is an `Option` with `#[ts(optional_fields)]`, and state a `Vec3` field as `[f64; 3]`.
- `combat.rs`, `computer.rs`, `crew.rs`, `missile.rs`, `planet.rs`, `ship.rs`, `action.rs`, `rules_tables.rs` — game logic. `computer.rs` solves flight paths by searching over the flight time.
- `round.rs` (`Entities::play_round`, the phases of a round in order), `gravity.rs` (the pull of planets and how the flight computer flies through it), `cover.rs` (planets in the line of fire), `flight.rs` (carriers launching and recovering craft), `helm.rs` (what the pilot asks of the navigation computer), `tactics.rs` (a commander's orders turned into what a console sends), `software.rs` (ship software and Bandwidth), `reload.rs`, `summary.rs` (a round's results added up) and `game_log.rs` (a record of each game) — more game logic, each with a module comment at the top.
- `authentication.rs` — `Authenticator` trait with `GoogleAuthenticator` (OAuth, validates JWTs against fetched Google public keys) and `MockAuthenticator` (used when `--test` is set).

Global, hot-reloadable state lives in `OnceCell<RwLock<Arc<...>>>`s:

- Scenarios: `lib.rs::SCENARIOS` — populated from `--scenario-dir` (local path or `gs://` GCS bucket).
- Ship templates: `ship::SHIP_TEMPLATES` (similar pattern) — populated from `--design-dir`. Each design lives in its own JSON file inside that directory; reloads merge new/updated entries and never delete existing ones (so a removed-on-disk design keeps working in memory until the next restart).

A background task (`watch_reloadable_data`) polls fingerprints every 5s and pushes `ReloadNotification::{Scenarios,ShipTemplates}` into the processor when the source changes. This is why edits to files under `callisto/scenarios/` and `callisto/ship_templates/` take effect without restart.

Test mode (`--test`) does three things: swaps in `MockAuthenticator`, seeds RNGs deterministically (`SmallRng::seed_from_u64`), and installs a panic hook that exits cleanly on the magic string "Time to exit" so integration tests can shut the server down.

Logging uses `tracing` with `tracing-stackdriver` so structured fields land in GCP. The constants `LOG_FILE_USE`, `LOG_AUTH_RESULT`, `LOGOUT`, `LOG_SCENARIO_ACTIVITY` are the `target` values used by `event!` calls — search by these to find every log of a given category.

## Frontend architecture

- `src/App.tsx` — top-level router-by-state: shows `Authentication`, `ScenarioManager`, or the in-game `Simulator` based on `socketReady`/`authenticated`/`joinedScenario` flags from Redux. 3D components are `lazy()`-imported to keep the initial bundle small.
- `src/lib/serverManager.ts` — single source of truth for the WebSocket. Builds and dispatches every outgoing request, parses every `ResponseMsg`, and updates Redux slices. Adds `ws://` for http backends, `wss://` for https.
- `src/generated/` — the message types, generated from the Rust ones by `callisto/tests/frontend_message_types.rs`. Never edit them by hand, and use them (`generated/Ship`) rather than declaring a message's type again. Every request goes through `send` in `serverManager.ts`, which takes only a `RequestMsg`.
- `src/state/` — Redux Toolkit slices: `serverSlice` (entities, templates, auth, socket-ready), `userSlice` (email, joined scenario, role+ship), `uiSlice` (events, proposed plan, results), `actionsSlice` (queued ship actions), `tutorialSlice` (tutorial step + `AppMode`). Persisted to `sessionStorage` via `redux-persist`, with `server` blacklisted (always re-fetched).
- `src/components/space/` — Three.js scene (Spaceview, Ships, Effects). `src/components/controls/` — HUD/UI. `src/components/scenarios/` — auth and scenario-selection screens.
- Path aliases configured in `vite.config.mts`: `components/`, `lib/`, `state/`, `assets/`, `@/`. Use these instead of long relative paths.

## Code style

[`docs/code_review_guide.md`](docs/code_review_guide.md) has the full rules for Rust code and for reviews. Read it before reviewing a change or writing more than a few lines of Rust. In short:

- Comments: a one or two sentence summary on every function, then `# Arguments`, `# Returns`, `# Errors`, `# Panics` and `# Safety` where they apply. Give meaning and units, not types. Never describe the history of a change. Tests and trait implementations are exempt.
- Ownership: borrow by default and plan for the borrow checker instead of cloning. Use `Arc` only for data really shared between threads or tasks, and `Rc` only for real shared ownership.
- Prefer iterators for transforming data, and plain loops for early exits and side effects.
- Outside tests, handle errors with `Result` and `?`. Use `unwrap()` or `expect()` only in the rare case where we know it is safe, with a comment above it explaining why and an `#[allow(clippy::unwrap_used)]` (or `expect_used`) on that statement.
- There should be almost no way to get an unexpected panic. Never let input cause one, including through `panic!`, indexing, slicing or dividing by zero.
- Match the project's own enums without `_`. Never hold a lock across an `.await`. Never let `HashMap` order affect a game.
- Every pull request that changes code is reviewed in its own thread as soon as it opens, before it is merged.
- Older code doesn't all follow these rules. Follow them in new and changed code, and clean up older code in separate PRs.

Formatting and linting:

- Rust: `rustfmt.toml` enforces 2-space indent, max width 120, compressed fn-param layout. Clippy pedantic is on with `-D warnings` in CI; `similar_names` is allowed.
- TypeScript: ESLint 10 flat config with `typescript-eslint` recommended + `@eslint-react` recommended. Leave `@eslint-react/dom-no-unknown-property` off, because @react-three/fiber relies on unknown props.

## Things to know

- Scenarios are JSON files under `callisto/scenarios/` and load by filename. Editing one in place reloads it server-side within ~5s.
- `--scenario-dir` can be a GCS path (`gs://callisto-scenarios`); the code paths in `lib.rs` (`list_local_or_cloud_dir`, `read_local_or_cloud_file`, `get_local_or_cloud_dir_fingerprint`) transparently handle both. Cloud mode requires `gcloud auth application-default login` or `GOOGLE_APPLICATION_CREDENTIALS`.
- Game-mechanics deviations from Mongoose Traveller (no dogfighting, missile differences, how planetary gravity and cover work, etc.) are documented in `callisto/FAQ.md`. Read it before changing combat or flight-path behavior.
- `LOCAL_DEV.md` has the most accurate local-dev recipe and OAuth troubleshooting tips.
