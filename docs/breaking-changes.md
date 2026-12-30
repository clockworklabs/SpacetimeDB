# Breaking changes

Read this before you open or triage a PR that changes something users can see.

A change is breaking if it removes, renames or changes the behavior of something a user relies on in the latest release, so that their module, client, script or data stops building, stops working or gives different results after they upgrade. Breaking changes ship only in a major version, and a person decides on each one.

Compare against the latest release, not `master`. Changing something that has not been released yet is not breaking.

## Where to look

- Module libraries and client SDKs, including their types and errors
- Generated bindings
- CLI commands, flags, output, prompts and exit codes
- HTTP and WebSocket APIs
- The module ABI, and wire and on-disk formats

Some features are marked unstable, such as the CLI commands whose help says `UNSTABLE`. The mark warns users that the feature may change, but people still use it. Describe the break as usual, say that the feature is marked unstable, and let a maintainer weigh it.

## Breaks that are easy to miss

The linked PRs show how to analyze a change. They do not show what was decided or when a break may ship.

- **A runtime value.** [#6568](https://github.com/clockworklabs/SpacetimeDB/pull/6568) keeps an enum variant's declared name in generated TypeScript. If the module declares `owner`, a client's `role.tag === "Owner"` becomes false. TypeScript reports it when `role` is typed. Plain JavaScript silently takes the wrong branch.
- **An error's type.** [#6349](https://github.com/clockworklabs/SpacetimeDB/pull/6349) rejects a failed procedure call with an `InternalError` instead of a string. `err === "..."` becomes false and `err.includes(...)` throws. TypeScript does not know the type of a rejection, so it may not report either.
- **Stricter input.** [#6938](https://github.com/clockworklabs/SpacetimeDB/pull/6938) makes the TypeScript SDK reject malformed hex. Its first version also rejected a valid ID with a trailing newline, which the released SDK accepts.
- **A type.** [#4940](https://github.com/clockworklabs/SpacetimeDB/pull/4940) makes optional fields optional keys in TypeScript rows. Code that passes a row to a type requiring the key stops compiling.
- **A CLI prompt.** [#6340](https://github.com/clockworklabs/SpacetimeDB/pull/6340) makes end of input an error instead of "no", so a script that runs the command without input can start to fail.
- **An addition.** A new required method on a public Rust trait stops existing implementations from compiling.

Additions and fixes for plain bugs are usually not breaking. Check whether working code could depend on the old behavior, and say so in the PR if it could.

A change to code generation reaches users when they regenerate their bindings, which may be long after they upgrade. Test it with regenerated bindings and unchanged client code.

## Check that "supports both" is true

Accepting an old and a new form covers only what users send. Check what they receive too.

In #6568, a client can create a value with either `Role.Owner` or `Role.owner`. A value it receives has one `tag`, `"owner"`, so an existing check for `"Owner"` still fails.

To test compatibility, write code the way a user of the latest release would, then run it unchanged against your version.

## Judge the impact

Answer these for the maintainer who will decide:

- Is the affected code the normal way to use the feature, or an edge case? Search our docs, templates, example modules and SDKs for it.
- Does it fail at build time, fail with a clear error at runtime, or silently give a different result? Silent is worst.
- What must users change: nothing, their code, or their stored data?
- What could you not check? You cannot see most users' code, so finding no uses in this repository does not prove there are none.

## What to do

1. Look for a compatible version. Add the new behavior alongside the old, make it opt-in, or deprecate the old form and keep it working.
2. If the change cannot work without the break, hold it for the next major version.
3. If it is technically breaking but the impact looks tiny, describe the impact and ask a maintainer to decide. Do not decide alone.

In the PR:

- Apply the `api-break` or `abi-break` label.
- Under "API and ABI breaking changes", say what breaks, for whom, and what they need to change. Write "None" only if nothing breaks. A break that the compiler catches is still a break.

For example:

> TypeScript clients that compare a failed procedure call's error to a string stop matching, because the error is now an `InternalError`. They need to compare `err.message` instead. The compiler may not report this.

## Related topics

- Whether a release can be rolled back is a separate question. Answer it under "Rollback safety impact" in the [PR template](../.github/pull_request_template.md).
- For schema changes that developers make to their own databases, see [Automatic Migrations](docs/00200-core-concepts/00100-databases/00500-migrations/00200-automatic-migrations.md).
