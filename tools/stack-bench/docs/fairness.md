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

## Spacetime can get SDK skills

Leaderboard runs give no stack skills or extra pages. In runs that turn them on,
Spacetime agents also receive Spacetime's public agent skills for the TypeScript
server, TypeScript client, and CLI. They are installed in the agent's own skills
folder, and the prompt names the folder and the skills. Other stacks receive
their setup only.

- **Why:** Spacetime's current SDK is newer than the models' training data.
  Without the skills, agents write code for an older API.
- **What they are:** the skills a Spacetime user installs from the SpacetimeDB
  repository. Corrections found while building StackBench were checked against
  the CLI and SDK source and proposed as a change to those skills.
- **Turning them on:** see the profiles in [Prompting](prompting.md#stack-setup).
- **In results:** every uploaded run records its profile.

The `neutral-dev` profiles also add one short page StackBench wrote,
`backends/workflows/spacetime-dev.md`, on using `spacetime dev`, as part of the
prompt. The prompt check that refuses internal words such as "test", "grader" and
"benchmark" covers that page. It skips only the public skills, which are product documents and discuss
testing.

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
