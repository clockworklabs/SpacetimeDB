# SDK Test Client (TypeScript)

A TypeScript port of the Rust SDK test client at `sdks/rust/tests/test-client`.
It runs the same subcommands against the `sdk-test` family of modules
(`sdk-test`, `sdk-test-ts`, `sdk-test-cs` and `sdk-test-cpp`).

The tests are declared in `sdks/rust/tests/test.rs` by `declare_ts_client_tests_with_suffix!`.
Run them with, for example:

```bash
cargo test -p spacetimedb-sdk --test test typescript_ts_client::
```

## Layout

- `src/index.ts`: entry point, `node dist/index.js <subcommand>`.
- `src/test_handlers.ts`: one handler per subcommand, ported from `test_handlers.rs`.
- `src/simple_test_table.ts`, `src/unique_test_table.ts`, `src/pk_test_table.ts`:
  per-table accessors and the generic insert, delete and update checks.
- `src/test_counter.ts`: port of `sdks/rust/tests/test-counter`.
- `src/module_bindings`: generated bindings, committed so that CI can check they are current.

The client imports the bindings only through `./module_bindings/index.js`
and uses only their public API, so the directory can be replaced
with bindings from another CLI version.

## Build

```bash
pnpm install
pnpm --dir .. run build
pnpm run build
```

`pnpm run build` type-checks the client and the bindings with `tsc` in strict mode,
then bundles them into `dist/index.js` with esbuild.

## Regenerate bindings

The test harness regenerates `src/module_bindings` from the module under test.
CI prepares the client with bindings from `sdk-test-ts` and checks them against the committed copy.
To regenerate them by hand:

```bash
spacetime generate --lang typescript --include-private \
  --out-dir crates/bindings-typescript/sdk-test-client/src/module_bindings \
  --module-path modules/sdk-test-ts
pnpm --dir crates/bindings-typescript/sdk-test-client exec prettier --write src/module_bindings
```
