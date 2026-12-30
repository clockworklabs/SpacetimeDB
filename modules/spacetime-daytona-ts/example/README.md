# Daytona example

A Python playground. Create a temporary Daytona sandbox, run Python in it, and
read the output in the browser. Daytona runs the code. Spacetime keeps track
of each sandbox, each run, and whether it succeeded.

## Run it locally

This example uses a real Daytona account. Creating a sandbox uses paid Daytona
credits. You need an API key that can manage sandboxes and run commands, and
access to the `daytona-base` image in Daytona v2.

Use Node.js 24, pnpm 10, and the Spacetime CLI and server.

Start SpacetimeDB in a separate terminal:

```bash
spacetime start
```

The module reads the API key from its environment. Set it in the terminal you
publish from; publishing stores it in the database. In PowerShell:

```powershell
$env:DAYTONA_API_KEY = '...'
```

In bash, use `export DAYTONA_API_KEY=...`.

If you used the earlier Daytona API, delete your old sandboxes in Daytona.
Set the API key as above. In the next step, replace `pnpm run build:module`
with `pnpm run build:module:fresh`. **This deletes all data in the local
`spacetime-daytona-example` database.**

From `modules/spacetime-daytona-ts/example`, run:

```bash
pnpm install
pnpm --dir ../../../crates/bindings-typescript run build
pnpm run build:module
pnpm run dev
```

Open <http://127.0.0.1:8816>. The page shows a `spacetime call` command. Run it
with the CLI account you used to publish the example. Anyone you authorize
can spend your Daytona credits and grant access to others.

## Try it

1. Click **Create sandbox** and wait for **Run** to become available.
2. Click **Run**. The output shows `4 orders`, `25 items`, and
   `Saved /tmp/report.txt`.
3. Open **Examples**, choose **Read report**, and click **Run**. The output
   shows the report saved by the first run: files stay in the sandbox between
   runs.
4. Edit the code and run it again. Try `raise ValueError("Try another input")`
   to see a failed run and Python's error.
5. Run `import time; time.sleep(30)` and click **Stop**. Your report stays in the sandbox.
6. Open **Sandbox**, click **Delete sandbox**, and confirm. Wait for `Deleted`,
   then check in Daytona that the sandbox is gone.

Daytona blocks outbound connections and deletes the sandbox after 10 minutes.
Commands time out after 60 seconds. Tabs with the same identity share a
sandbox. Each tab displays its own result. Reloading shows the latest command
in the shared sandbox.

## Change the example

- [spacetimedb/src/index.ts](./spacetimedb/src/index.ts) configures the
  sandbox, checks access, and passes your code to `runPython`. Its views
  show each user their sandbox and commands.
- [src/app.ts](./src/app.ts) handles the controls and shows the output.
- [src/presets.ts](./src/presets.ts) holds the two example scripts.

For compatible server changes, run `pnpm run build:module`. Restart
`pnpm run dev` after changing the browser code.

For instructions on adding sandboxes to your own app, see the
[Daytona package README](../README.md).

## Configuration

See [.env.example](./.env.example) to change the database address or web-server
port. The web server never reads the API key.

To replace the API key, set `DAYTONA_API_KEY` and run:

```bash
spacetime publish --server local --env-only spacetime-daytona-example
```

## Before deploying

Use your app's account permissions to control who can run code and who can
grant access.

## Troubleshooting

- **`daytona.operator_only`:** run the `spacetime call` command shown on the
  page.
- **`daytona.http_401` or `daytona.http_403`:** check the API key and its
  permissions, then publish it again with `--env-only`.
- **The output didn't load:** click **Retry output**. This reads the output
  again without running the code again.
- **A sandbox or run shows `Unknown`:** Daytona may have done the work, but
  SpacetimeDB couldn't confirm it. Check the sandbox in Daytona before running
  the code again, or delete the sandbox.
- **`daytona.untrusted_toolbox`:** Daytona returned a command address the
  submodule doesn't trust. Check it with Daytona before adding it to
  `toolboxOrigins` in [spacetimedb/src/index.ts](./spacetimedb/src/index.ts).
