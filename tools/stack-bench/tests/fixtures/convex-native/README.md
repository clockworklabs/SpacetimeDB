# Convex lifecycle fixture

`convex-coding-deploy.integration.ts` and `convex-owned-lifecycle.integration.ts` deploy
this app to a Convex backend StackBench owns. It is not a reference app and is never
given to an agent.

Both tests are opt-in and run inside the Linux controller. `package.json` pins the
direct dependencies, and the tests install them with npm.

- `convex/`: the functions and schema under test.
- `prepare-auth.mjs`: writes the local auth configuration and signing keys.
- `probe-owned.mjs`: calls the deployed functions and checks stored rows through
  `snapshot.mjs`.
