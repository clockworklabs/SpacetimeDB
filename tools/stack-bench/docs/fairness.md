# Fairness

Clockwork Labs makes Spacetime, one of the stacks StackBench ranks. This page
records where the stacks are treated differently, and why.

## What every stack shares

- One feature list and one set of checks. Prompts differ only in each stack's
  setup and interface details.
- The same time limit and cost cap for every run in a study.
- Seeded bugs: for each stack, every L3 check must catch one before the checks
  count as qualified.
- The same network rules. Coding sessions cannot reach GitHub, where the checks
  are public, and its known mirrors are blocked by name. Grading cannot reach
  anything outside the attempt.

## SDK skills are optional

Leaderboard runs give no stack SDK skills or extra pages. Two options, used in
other plans such as the demo, add Spacetime material:

- **SDK skills:** Spacetime's public agent skills for the TypeScript server,
  TypeScript client, and CLI.
- **Dev workflow:** one short page StackBench wrote on using `spacetime dev`.

[Prompting](prompting.md#stack-setup) lists the profiles that turn them on. Every
uploaded run records its profile.

## Which Spacetime runs

The controller uses Spacetime 2.16.3: the CLI and server from its GitHub
release, and the TypeScript SDK from npm. Each run records the version.

## Where stacks differ in grading

[Grading](grading.md) lists the differences that follow from how each stack
works:

- what a restart restarts
- how a crash interrupts checkout
- what counts as a refusal

When checks came out undecided only on Convex, the grader was fixed and the runs
repeated. Those runs were not scored as failures.
