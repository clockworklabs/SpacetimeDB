# Review tiers

A path's review tier comes from the nearest `.deep` or `.vibe` marker in its directory or above it. Each marker is a symlink to its tier's doc: `docs/DEEP_DATABASE_STYLE.md` or `docs/VIBE_DATABASE_STYLE.md`. From highest to lowest, the tiers are Deep, Core and Vibe.

- `.deep`: Deep. The deep core (datastore and indexes, commitlog, snapshots, durability) and the crates it builds on. This code follows the style doc or is moving toward it. Read the doc in full before your first edit here, and follow it.
- No marker: Core. A person reviews every line, so keep diffs small and focused.
- `.vibe`: Vibe. Code that the database, the SDKs and the CLI do not depend on, such as the LLM benchmark tools. An AI may write PRs here in full, and a person gives them a cursory review before approval.

`git ls-files '*/.deep' '*/.vibe'` lists every marker.

- A PR's tier is the highest tier among the files it touches, so keep Deep changes in their own PR, and keep Vibe-only work in its own PR where you can.
- Deleting or weakening a test takes the tier of the code it covers, and the PR description must say so.
- A crate must not depend on a crate in a lower tier (dev-dependencies are exempt). Some Deep crates already depend on Core crates; do not add more.
- Do not add, remove, move or edit a marker unless asked. After changing one, run `cargo ci approvals-sync --write`, which regenerates `.claude/approvals.yml` from the markers.

These markers are provisional, and CI does not check any of this yet.

# Scripts and CI tooling

Write repository tooling and CI logic in Rust, as a `cargo ci` command in its own crate under `tools/ci/commands`. Do not add Bash or Python scripts: `cargo ci other-workflows new-script-check` rejects new ones. Do not reach for another scripting language to get around that. Keep each command's dependencies few, because every one adds to its compile time.

# Writing PRs

Use the [write-pull-requests skill](.agents/skills/write-pull-requests/SKILL.md) when preparing commits for a PR and when drafting or editing its GitHub description.
