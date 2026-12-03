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

After a new install, **New batch** in the dashboard offers the leaderboard's
models. These steps run a Claude model. Another model needs its adapter's
credential; see [set up for model runs](appliance/README.md#set-up-for-model-runs).

1. Store a Claude credential. The command prompts for it and does not show it.
   - **Claude plan:** run `claude setup-token` with Claude Code installed, then
     paste the token it prints into:

     ```sh
     docker run --rm -it --mount type=volume,source=stack-bench-state,target=/state stack-bench-controller:local set-secret claude_subscription_token
     ```

   - **Anthropic API key:** store the key:

     ```sh
     docker run --rm -it --mount type=volume,source=stack-bench-state,target=/state stack-bench-controller:local set-secret anthropic_api_key
     ```

     Create `operator.env`, following
     [set up for model runs](appliance/README.md#set-up-for-model-runs). Change its
     `STACK_BENCH_AGENT_AUTH` line to `STACK_BENCH_AGENT_AUTH=api-key`. Then
     restart the dashboard from `tools/stack-bench`:

     ```sh
     docker compose --env-file operator.env -f appliance/docker-compose.yaml --profile dashboard up -d dashboard
     ```

     Running the demo again sets the dashboard back to the Claude plan. Run this
     command again afterwards.
2. In the dashboard, open **New batch** and choose models and stacks. With
   **Leaderboard settings**, the batch runs the way the StackBench 1.2
   leaderboard runs did: levels 1 to 3, three runs on each stack, a 100 USD cost
   cap and a 240-minute time limit per run, and no repairs. **Custom settings**
   shows the full form with the same values. Its **Production-quality app**
   setting is under **More settings**. It is on by default and recorded with the batch; it is the production-quality
   line described in [prompting](docs/prompting.md). In a `job prepare`
   selections file, the field is `productionQuality`.
3. Select **Review batch** and check the total cost cap.
4. Select **Start batch**, then open the batch to follow it. Model work spends
   provider credit.

The CLI runs the same flow; see [jobs](appliance/README.md#jobs).

## Read and keep results

Open a batch, then a run, to see its features, checks, logs, and transcript. Keeping
and exporting results is in
[results and cleanup](appliance/README.md#results-and-cleanup).

## Stop and clean up

The run's **Stop** control ends its active work and keeps its results. When no
run is active, stop the dashboard and cache containers in Docker Desktop. For
an interrupted run, follow the [recover-run skill](skills/recover-run/SKILL.md).
