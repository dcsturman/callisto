# Local Development Setup

The repo supports three ways to run Callisto: native (cargo + npm in two terminals),
docker-compose, and cloud (via GitHub Actions). The first two are documented here.
Helper scripts live in `scripts/` and wrap the long command lines.

## One-time setup

1. Install Rust (stable), Node 24+, Docker, and the `gcloud` CLI.
2. Authenticate with Google for GCS access:
   ```bash
   gcloud auth application-default login
   ```
   This writes `~/.config/gcloud/application_default_credentials.json`, which is
   what both `scripts/dev-be.sh --gcs` and `compose.yaml` look for.
3. Make sure `fe/callisto/.env` exists with `VITE_GOOGLE_OAUTH_CLIENT_ID` filled
   in. Use `.env.example` as a template. The OAuth client must allow
   `http://localhost:50001` as a redirect URI.
4. (Only if you plan to run integration tests with TLS) generate dev certs:
   ```bash
   ./scripts/build_keys.sh
   ```
   For everyday dev the scripts use `--features no_tls_upgrade`, so this is optional.

## Option 1 — Two terminals (native)

Terminal A:
```bash
scripts/dev-be.sh           # local scenario files (callisto/scenarios)
# or
scripts/dev-be.sh --gcs     # read scenarios from GCS (see "GCS buckets per environment")
```

Terminal B:
```bash
scripts/dev-fe.sh
```

Open http://localhost:50001.

`dev-be.sh` builds with `--features no_tls_upgrade` so the frontend (which uses
`ws://`, not `wss://`, when `VITE_CALLISTO_BACKEND` is `http://...`) can connect
without messing with self-signed certs. Extra args are forwarded to `cargo run`,
so `scripts/dev-be.sh -- --port 31000` works.

## Option 2 — Docker compose

```bash
scripts/dev-up.sh             # local scenario files
scripts/dev-up.sh --gcs       # GCS scenarios (see "GCS buckets per environment")
scripts/dev-up.sh --gcs --build
```

Then start the frontend the same way as option 1:
```bash
scripts/dev-fe.sh
```

This brings up the AI service (`ai`, built from `ai-ships/`) beside the
backend. A ship switched to AI in the Ship's Computer card is crewed by it;
for now it gives no orders and simply says Ready each round. The two share a
local secret, `CALLISTO_SERVICE_TOKEN`, defaulted in `compose.yaml`. The AI
service connects with `ws://`, so the backend must run without TLS, as
`compose.override.yaml` sets up.

`dev-up.sh` layers compose files: `compose.yaml` is the base, your local
`compose.override.yaml` (gitignored, optional) is auto-included, and
`compose.gcs.yaml` is added when `--gcs` is passed.

## GCS buckets per environment

Prod and canary have separate scenario and ship-design buckets, so poking at
canary can't corrupt the production library.

| Content        | prod (`callisto-1731280702227`) | canary (`callisto-canary`)            |
| -------------- | ------------------------------- | ------------------------------------- |
| Scenarios      | `gs://callisto-scenarios`       | `gs://callisto-canary-scenarios`      |
| Ship designs   | `gs://callisto-ship-templates`  | `gs://callisto-canary-ship-templates` |

Which bucket each deployment reads is set by `--scenario-dir` / `--design-dir`
in the `GENERAL_ARGS` / `APP_ARGS` env vars of
`.github/workflows/{canary,prod}-be-merge.yml` — not in the Cloud Console.

The canary Cloud Run runtime service account
(`325308079155-compute@developer.gserviceaccount.com`) has
`roles/storage.objectAdmin` on the two canary buckets only.

Still shared between the two environments: `gs://callisto-be-user-profiles`
(the authorized-users list).

### Pushing local edits up

```bash
scripts/upload-scenarios.sh                  # -> canary (the default)
scripts/upload-designs.sh                    # -> canary (the default)

scripts/upload-designs.sh gazelle.json       # just one design, to canary
scripts/upload-designs.sh --env prod gazelle.json   # production, explicitly
scripts/upload-scenarios.sh --env both       # canary first, then prod
```

Both scripts default to **canary** — prod is only ever written when you pass
`--env prod` (or `--env both`), and the confirmation prompt names every bucket
it is about to write. `--dry-run` shows the resolved destination without
copying, `--yes` skips the prompt, and `DEST_BUCKET=gs://…` overrides `--env`
entirely for a one-off bucket. Files are JSON-validated with `jq` before any
upload, and the running server picks up changes on its next 5s reload poll.

## Sentry

Both the Rust backend and React frontend report errors to Sentry org `self-vt0`
(projects `callisto` and `callisto-fe`). DSNs are baked into the dev/CI paths so
nothing has to be exported by hand:

- Backend: `scripts/dev-be.sh` exports `SENTRY_DSN` and `SENTRY_ENVIRONMENT=development`.
  `compose.yaml` sets the same vars for docker runs (`SENTRY_ENVIRONMENT=docker-local`).
  `.github/workflows/{canary,prod}-be-merge.yml` pass them to Cloud Run via
  `--update-env-vars`. `--test` mode skips Sentry init entirely.
- Frontend: `fe/callisto/.env` provides `VITE_SENTRY_DSN` and
  `VITE_SENTRY_ENVIRONMENT`. The FE deploy workflows override the environment
  to `canary`/`production` at build time.
- Source-map upload runs only when `SENTRY_AUTH_TOKEN` is set (vite.config.mts
  conditionally includes the plugin). For canary/prod source maps to de-minify
  in the Sentry UI, add `SENTRY_AUTH_TOKEN` (org-level token, scope
  `project:releases`) to the GitHub Actions repo secrets.

## Scenario builder note

The scenario builder UI can create and edit scenarios in memory, but the save
path (writing back to local disk or GCS) is **not yet implemented** — there is
no `SaveScenario` payload or write-side helper in `callisto/src/lib.rs`. Use
`--gcs` if you need the cloud scenario library visible in the picker; you don't
need it just to iterate on the builder UI.

## Troubleshooting

**WebSocket handshake fails:**
- `VITE_CALLISTO_BACKEND` should be `http://localhost:30000` (not `https://`)
  unless you really want TLS — in which case the backend must be built without
  `no_tls_upgrade` and the browser must trust your dev cert.

**OAuth `redirect_uri_mismatch`:**
- `VITE_NODE_SERVER` must be `http://localhost:50001`.
- The Google OAuth client must list `http://localhost:50001` under both
  authorized redirect URIs and authorized JavaScript origins.
- The Vite dev server has to be on port 50001 — `dev-fe.sh` does this.

**OAuth `missing access_token`:**
- Usually a redirect URI mismatch. Frontend and backend `--web-server` must
  agree on the URL.

**GCS errors when using `--gcs`:**
- Run `gcloud auth application-default login`. Confirm with
  `gsutil ls gs://callisto-scenarios`.
- If the error is about a quota project, your account needs the "Service Usage
  Consumer" role on the project that
  `gcloud auth application-default set-quota-project` was given.

**Integration tests fail with "Connection refused":**
- Run `./scripts/build_keys.sh` to (re)generate TLS keys.
