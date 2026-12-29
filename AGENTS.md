# Review tiers

A path's review tier comes from the nearest `.deep` or `.vibe` marker in its directory or above it. Each marker is a symlink to its tier's doc: `docs/DEEP_DATABASE_STYLE.md` or `docs/VIBE_DATABASE_STYLE.md`. From highest to lowest, the tiers are Deep, Core and Vibe.

- `.deep`: Deep. The deep core (datastore and indexes, commitlog, snapshots, durability) and the crates it builds on. This code follows the style doc or is moving toward it. Read the doc in full before your first edit here, and follow it.
- No marker: Core. A person reviews every line as well as the AI reviewer, so keep diffs small and focused.
- `.vibe`: Vibe. Code and content that does not run in the database server or inside a customer's module, such as the docs, the CLI, the client SDKs and the LLM benchmark tools. The TypeScript package, `crates/bindings-typescript`, is the one exception: it is Vibe as a whole, including the library that TypeScript modules are built on. An AI may write PRs here in full, and the AI reviewer's approval is enough to merge them.

`git ls-files '*/.deep' '*/.vibe'` lists every marker.

- A PR's tier is the highest tier among the files it touches, so keep Deep changes in their own PR, and keep Vibe-only work in its own PR where you can.
- Deleting or weakening a test takes the tier of the code it covers, and the PR description must say so.
- A crate must not depend on a crate in a lower tier (dev-dependencies are exempt). Some Deep crates already depend on Core crates; do not add more.
- Do not add, remove, move or edit a marker unless asked.

## Who reviews a PR

The automated AI reviewer reviews every PR, whatever its tier. The tier decides what else a PR needs before it merges:

| PR's tier | AI review | Human review |
|---|---|---|
| Vibe | Required. Its approval is enough to merge. | Not required. The author takes on the reviewer's responsibility, which includes acting on the AI review's notes. |
| Core | Required. | Required, from one person other than the author. |
| Deep | Required. | Required, from one person other than the author. It covers the design, the code, the documentation and any change to tests, simulation or assertions. |

- The AI reviewer approves a PR only when every file it changes is Vibe and the review found nothing blocking. On any other PR it only comments, because GitHub would count its approval as the human one.
- Its approval is for the commit it reviewed. Each push gets a new review, and an earlier approval is withdrawn unless the new review repeats it.
- A PR that adds, removes, moves or edits a marker needs a human review, whatever its tier.
- Breaking changes to a released API or ABI ship only in a major version. Do not make one unless asked. The AI reviewer reports every one as blocking and never approves a PR that makes one, so a person decides.
- `REVIEW.md` says what the AI reviewer treats as blocking.

The AI reviewer is on trial: its review is not a required check yet, so a Core or Deep PR can merge without one.

# Scripts and CI tooling

Write repository tooling and CI logic in Rust, as a `cargo ci` command in its own crate under `tools/ci/commands`. Do not add Bash or Python scripts: `cargo ci other-workflows new-script-check` rejects new ones. Do not reach for another scripting language to get around that. Keep each command's dependencies few, because every one adds to its compile time.

# Writing PRs

Use the [write-pull-requests skill](.agents/skills/write-pull-requests/SKILL.md) when preparing commits for a PR and when drafting or editing its GitHub description.
