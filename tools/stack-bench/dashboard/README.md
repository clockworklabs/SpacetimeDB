# StackBench dashboard

The dashboard is a local web view of campaign results and a way to start runs.
It reads the plans, campaign state, and evidence that the CLI writes, and starts
runs through the same job and campaign commands. It does not grade anything
itself.

## Pages

- **Studies** (`/`): one row per study, newest first, with its models, stacks,
  best score, cost, and status.
- **Study** (`/c/:key`): each model's score and cost by stack, scored as on
  stackbench.org, then the runs, the features
  (`?questlines=grid|graph|replay`, `&model=N` for another model), and the
  study settings.
- **Run** (`/c/:key/a/:attemptId`): the run's score, features, cost, time, and
  status, and `?tab=features|transcript|screenshots|files|log`. Features lists
  each feature's status and opens to its checks, with each check's expected
  value and observation; `&questlines=graph` shows the dependency graph.
  Transcript shows the agent's sessions, including tool calls. Log shows the
  controller's output.
- **New study** (`/new`): choose models and stacks, review the run count and
  cost cap, and start. Try it, the default, runs level 1 once on one stack
  within a 20 USD cap. Leaderboard settings runs them with the settings of the
  StackBench 1.2 leaderboard runs, from the `stackbench-1-2` preset. Custom
  settings adds level, runs each, cost cap, and time limit, with the workload,
  guidance, repairs, and the rest under More settings. Its values start from the
  chosen preset under `results/run-presets/`.
- **Accounts** (`/accounts`): one account for each model provider, an API key
  or a plan login, that New study uses. Models without one show
  **Account not ready**.
- **Saved plans** (`/plans`): the exact configuration behind each run.
- **Checks** (`/checks`): search the installed check definitions and inspect
  their steps, waits, and pass rules.

## Start and stop

From `tools/stack-bench`, after [appliance setup](../appliance/README.md):

```sh
docker compose --env-file operator.env -f appliance/docker-compose.yaml --profile dashboard up -d dashboard
docker compose --env-file operator.env -f appliance/docker-compose.yaml --profile dashboard stop dashboard
```

Open `localhost:7331`. Docker publishes the port on the loopback interface only,
and writes need the browser's origin and a per-server token, so there is no
password. Do not expose it on a shared network. Outside the appliance,
`pnpm run dashboard` serves a read-only view of `tools/stack-bench/results`;
`--port` and `--results` change the defaults.

Start, Resume, and Stop run the CLI in a controller container. Stop interrupts
the attempt; it does not pause it. Resume continues scheduled dependency work.
Starting a run submits a job; starting again with the same reviewed settings
returns the same job.

Cost shown as `~$` is a live estimate from completed responses at the plan's
rates. The final receipt replaces it, and estimates never enter scores or budgets.

## Routes

| route | returns |
| --- | --- |
| `GET /api/health` | `read-only` or `controller` |
| `GET /api/overview?page=N` | study summaries, 20 per page |
| `GET /api/campaigns/:key` | the campaign sheet |
| `GET /api/campaigns/:key/live` | live spend, activity, and phase |
| `GET /api/campaigns/:key/progression` | the dependency graph and its replay |
| `GET /api/campaigns/:key/attempts/:id/checks` | per-check outcome and history |
| `GET /api/campaigns/:key/attempts/:id/package` | the evidence listing |
| `GET /api/campaigns/:key/attempts/:id/log?from=N` | log bytes after `N` |
| `GET /api/campaigns/:key/attempts/:id/transcript` | paged transcript messages |
| `GET /api/campaigns/:key/attempts/:id/time` | time allowance and grants |
| `POST /api/campaigns/:key/attempts/:id/time` | request more time |
| `GET /api/campaigns/:key/artifacts/:id` | one allowlisted artifact |
| `GET /api/events` | server-sent change events |
| `GET /api/plans` | the discovered plans |
| `GET /api/session` | whether controls are available, and the browser token |
| `GET /api/run-setup` | workload choices and defaults |
| `POST /api/runs/prepare` | the review of a run setup |
| `POST /api/runs` | start a reviewed run |
| `GET /api/accounts` | each provider's account and whether it is ready |
| `POST /api/accounts`, `POST /api/accounts/remove` | save or remove an account |
| `GET /api/reference-runs` | reference qualification runs |
| `POST /api/jobs`, `GET /api/jobs`, `GET /api/jobs/:id`, `POST /api/jobs/:id/start`, `POST /api/jobs/:id/cancel` | the job queue |
| `POST /api/campaigns/:key/resume` | run scheduled dependency work |
| `POST /api/campaigns/:key/stop` | stop the controller shown by the page |

The dashboard records the controller operations it starts in
`<results>/dashboard/operations.jsonl`. It never edits grades or source.
