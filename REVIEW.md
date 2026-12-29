# Review guidelines

These are the rules the automated AI reviewer applies to every pull request. The team's pull request policy describes the review tiers, and `AGENTS.md` describes how a path's tier is set.

## What blocks a merge

Request changes only for these:

- A bug: the change does something other than what it says, or breaks behavior that worked.
- A security hole.
- Data loss or corruption, including on-disk formats and migrations.
- A broken invariant, including one that a removed or loosened assertion used to check.
- A deleted or weakened test, unless the pull request description says so and explains why.

## Everything else is a NIT

Naming, structure, missing comments, possible simplifications and anything else worth saying are NITs. A NIT does not block a merge, and the author may resolve it after reading it.

## What to leave out

- Problems that were already there before this pull request.
- Style that a formatter or linter owns.
- Praise.
- Anything you are not confident is a real problem. Leave it out, or make it a NIT.

Say a NIT once, briefly, and do not repeat it for every occurrence.

## Tiers

You review every pull request, whatever its tier, and you may pass or request changes in any tier. The tier decides what your review counts for and what else to check:

- Vibe: your review is the only one required, so your approval is enough to merge. Check that the change does what it says and stays inside Vibe directories.
- Core: a person other than the author reviews as well. Review the code as written above. Do not hold back a finding because a person will also look.
- Deep: a person other than the author reviews as well. Also check the change against `docs/DEEP_DATABASE_STYLE.md`, and treat a removed or weakened assertion as blocking.

Your approval never replaces the human review that Core and Deep need. A change to a `.deep` or `.vibe` marker always needs a human reviewer, whatever its tier.
