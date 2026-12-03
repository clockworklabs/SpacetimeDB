# Start your first StackBench run

## Requirements

- A clean, normal Git clone of this repository. Release builds reject a changed
  or worktree checkout.
- Docker running Linux containers for `linux/amd64`, with BuildKit and the
  Compose plugin.
- Internet access for base images, npm packages, and the model provider.
- 4 CPUs, 8 GiB of memory, and 40 GiB of free storage allocated to Docker.
- On Windows, a PowerShell terminal for the commands. Git Bash changes their paths.

Docker keeps the images and results on its configured disk; pick that disk in
Docker Desktop before the first build if the system drive is short of space.
Run one StackBench installation per Docker daemon; the demo shares its state
volume, container names, and ports.

## Run the demo

From the repository root:

```sh
docker compose -f tools/stack-bench/appliance/demo.compose.yaml run --build --rm demo
```

The command builds the images, prepares the state volume, starts the dashboard,
and grades the supplied reference apps on five stacks. It makes no model calls
and needs no credentials. The first run downloads the base images, the Spacetime
release, npm packages, and the database images. Leave the command running until
it reports completion or an error, then open
[localhost:7331](http://localhost:7331).

## Run a model

1. In the dashboard, open **Accounts**. For each provider whose models you want
   to run, choose API key or the plan, paste the key or token, or choose the
   login file, then select **Save**. For a Claude plan, the token is the one
   `claude setup-token` prints. The other plans' files are listed in
   [provider credentials](appliance/README.md#provider-credentials).
2. Open **New study** and choose models and stacks. A model whose provider has
   no account shows **Account not ready**. **Try it**, the default, runs level
   1 once on one stack with a 20 USD cost cap and a 120-minute time limit.
   **Leaderboard settings** runs the study the way the StackBench 1.2
   leaderboard runs did: levels 1 to 3, three runs on each stack, a 100 USD
   cost cap and a 240-minute time limit per run, and no repairs. **Custom
   settings** shows the full form with the chosen values. Its
   **Production-quality app** setting is under **More settings**. It
   is on by default and recorded with the study; it is the production-quality
   line described in [prompting](docs/prompting.md). In a `job prepare`
   selections file, the field is `productionQuality`.
3. Select **Review study** and check the total cost cap.
4. Select **Start study**, then open the study to follow it. Model work spends
   provider credit.

The CLI runs the same flow; see [jobs](appliance/README.md#jobs).

## Read and keep results

Open a study, then a run, to see its features, checks, logs, and transcript. Keeping
and exporting results is in
[results and cleanup](appliance/README.md#results-and-cleanup).

## Stop and clean up

The run's **Stop** control ends its active work and keeps its results. When no
run is active, stop the dashboard and cache containers in Docker Desktop. For
an interrupted run, follow the [recover-run skill](skills/recover-run/SKILL.md).
