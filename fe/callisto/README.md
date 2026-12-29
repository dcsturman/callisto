# Callisto frontend

The browser client: React 19 and Three.js (through `@react-three/fiber`), built with Vite, with Redux Toolkit for state.

Run every command from this folder.

| Command | What it does |
|---|---|
| `npm ci` | Installs the packages in `package-lock.json`. |
| `npm start` | Starts the Vite development server. |
| `npm run build` | Type-checks with `tsc`, then builds for production. |
| `npm test` | Runs the Vitest tests. |
| `npx eslint . --max-warnings 0` | Lints, as CI does. |

The development server needs to know where the backend is. [`LOCAL_DEV.md`](../../LOCAL_DEV.md) at the top of the repository has the full recipe, including the environment variables and how to sign in locally.

[`CLAUDE.md`](../../CLAUDE.md) describes how the source is laid out.
