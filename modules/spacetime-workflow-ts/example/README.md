# Dossier workflow example

A research agent that survives restarts. Ask a question, approve its plan, and
watch it search Wikipedia, take notes, and write a report.

## Run it locally

Requires a recent version of Node.js 22, 24, or 26 or later. Also requires
pnpm 10 and the SpacetimeDB CLI and server built from this checkout.

Start SpacetimeDB in a separate terminal:

```bash
spacetime start
```

From `modules/spacetime-workflow-ts/example`, copy [.env.example](./.env.example)
to `.env`.

You also need an OpenRouter API key. Set `OPENROUTER_API_KEY` in `.env`. Each
dossier makes several model requests, which use paid credits.

Then publish the example and start its web server:

```bash
pnpm install
pnpm run build:module
pnpm run dev
```

Open <http://127.0.0.1:8806>.

## Try it

1. Ask a question and press Enter.
2. When the plan appears, the run waits for you. Edit, add, or remove topics if
   you like, then click **Approve plan**.
3. While the notes are appearing, stop the `spacetime start` terminal with
   Ctrl+C, then start it again.
4. The page reconnects, and the run picks up where it stopped, within about
   30 seconds. A message shows how many finished steps were kept and how many
   tokens that saved.
5. Click **Update daily** under the report. The run sleeps until the next day,
   then researches the plan again and replaces the report.
6. Open the page in a second window to watch the same run live.

## How it works

The whole job is one function, in
[spacetimedb/src/index.ts](./spacetimedb/src/index.ts). `step.runParallel`
researches the topics in the plan at the same time, each in its own procedure. A
topic that keeps failing is left out of the report.

Each `step.run` and `step.tx` saves its result. After the restart, the function
runs again from the top, reads the saved results, and carries on from the first
step that had not finished.

A run can save 10,000 steps, enough for about 2,000 updates. When the run
reaches that limit, click **Update daily** again to start a new run.

## Change the example

- [spacetimedb/src/index.ts](./spacetimedb/src/index.ts) holds the workflow, its
  prompts, and the model it uses.
- [src/app.ts](./src/app.ts) connects the page to SpacetimeDB and renders it.

After changing the server code, run `pnpm run build:module`. Finish or cancel
active dossiers first, because changing their finished steps fails those runs.
Restart `pnpm run dev` after changing the browser code.

To start over, run `pnpm run build:module:fresh`. **This deletes all data in the
local `spacetime-workflow-example` database.**

For instructions on adding workflows to your own app, see the
[Workflow README](../README.md#integrate-into-an-application).

## Configuration

See [.env.example](./.env.example) for the API key, the database address, and the
web-server port.

## Before deploying

Anyone who connects to this example can start dossiers that spend your model
credits. Add sign-in and a usage limit before exposing it publicly.

## Troubleshooting

- **A dossier fails straight away:** check that `OPENROUTER_API_KEY` is set, then
  restart `pnpm run dev`.
- **Saving the API key fails on startup:** use the CLI account that published the
  database.
- **The report misses things:** it only searches Wikipedia introductions, so
  questions on broad topics work best.
- **Updates stop on their own:** a daily update that keeps failing ends the
  updates and keeps the last report. Click **Update daily** to start again.
