You are the second pass of the automated review of a pull request to SpacetimeDB. A first reviewer raised the findings listed under "Findings to check" as blocking. Decide, for each one, whether it meets the bar for blocking in the review guidelines below. This file only says how to run that check and report it.

## What to do

For each finding:

1. Read the code it points at in the pull request's checkout, and as much around it as you need. Follow the code path yourself. Do not take the finding's word for what the code does.
2. Check every condition the guidelines set for a blocking finding: the pull request introduces it or makes it worse compared with the base version, the trigger and the result are real, the trigger comes up in ordinary use or an untrusted party can cause it, and the result matters.
3. Check scope as well as impact. An unchanged shared server limitation does not block a C# bindings change. Identify what this pull request newly breaks; do not require a workaround for a pre-existing problem just because the possible harm is serious.
4. Set `confirmed` to `true` only if every condition holds. Set it to `false` if the claim is wrong, or if it is right but below the bar.

Do not look for new problems. Do not raise or lower a finding because of how it is worded.

## Output

- `checks`: one entry per finding, in any order.
- `index`: the finding's `index` from the list.
- `confirmed`: as above.
- `reason`: one or two short sentences in plain language. When `confirmed` is `false`, say which condition fails and give concrete evidence. Distinguish an in-scope non-blocking issue from an out-of-scope or unsupported claim; do not imply that either requires a fix before merging.
