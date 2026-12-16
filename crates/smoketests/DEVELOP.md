# Smoketests Development Guide

## Running Tests

### Recommended: cargo smoketest

```bash
cargo smoketest
```

This command:
1. Builds `spacetimedb-cli` and `spacetimedb-standalone` binaries
2. Runs all smoketests in parallel using nextest (or cargo test if nextest isn't installed)

To run specific tests:
```bash
cargo smoketest test_sql_format
cargo smoketest "cli::"  # Run all CLI tests
```

### CLI Command Timeouts

The harness's blocking CLI command and module-build helpers use a 300-second timeout per invocation by default. Background subscription streams are not covered by this timeout. A timeout fails the test and reports the command and captured output; output may be unavailable if a descendant process keeps a pipe open.

Set `SMOKETEST_CLI_TIMEOUT_SECS` to a nonnegative integer number of seconds to override the per-command limit, for example `SMOKETEST_CLI_TIMEOUT_SECS=600 cargo smoketest` for slow cold builds. An unset or invalid value uses the default. This is a smoketest-harness setting, not a CLI flag or server request timeout.

### Remote Servers

Run against a standalone-compatible remote server with:

```bash
cargo ci smoketests --server https://example.spacetimedb.com
```

Maincloud and maincloud staging require SpacetimeAuth-issued tokens rather than
server-issued tokens. Use `--auth-host` for those:

```bash
cargo ci smoketests --server https://maincloud.staging.spacetimedb.com --auth-host
```

The runner invokes `spacetime login` once, then copies that logged-in config
into each isolated smoketest config. Tests that need throwaway server-issued
identities should call `require_server_issued_login!()` so they skip in
SpacetimeAuth mode.

### WARNING: Stale Binary Risk

**Smoketests use pre-built binaries and DO NOT automatically rebuild them.**

If you modify code in `spacetimedb-cli`, `spacetimedb-standalone`, or their dependencies,
you MUST rebuild before running tests:

```bash
# Option 1: Use cargo smoketest (always rebuilds first)
cargo smoketest

# Option 2: Manually rebuild, then run tests directly
cargo build -p spacetimedb-cli -p spacetimedb-standalone --features spacetimedb-standalone/allow_loopback_http_for_tests
cargo nextest run -p spacetimedb-smoketests
```

**If you run `cargo nextest run` or `cargo test` directly without rebuilding,
you may be testing against OLD binaries.** This can cause confusing test failures
or, worse, tests that pass when they shouldn't.

To check which binary you're testing against:
```bash
ls -la target/debug/spacetimedb-cli*  # Check modification time
```

### Why This Design?

Running `cargo build` from inside parallel tests causes race conditions on Windows
where multiple processes try to replace running executables ("Access denied" errors).
Pre-building avoids this entirely.

### Alternative: cargo test

Standard `cargo test` also works, but you must rebuild first:

```bash
cargo build -p spacetimedb-cli -p spacetimedb-standalone --features spacetimedb-standalone/allow_loopback_http_for_tests
cargo test -p spacetimedb-smoketests
```

## Test Performance

Each test takes ~15-20s due to:
- **WASM compilation** (~12s): Each test compiles a fresh Rust module to WASM
- **Server spawn** (~2s): Each test starts its own SpacetimeDB server
- **Module publish** (~2s): Server processes and initializes the WASM module

When running tests in parallel, resource contention increases individual test times but reduces overall runtime.

## Writing Tests

See existing tests for patterns. Key points:

```rust
use spacetimedb_smoketests::Smoketest;

const MODULE_CODE: &str = r#"
use spacetimedb::{ReducerContext, Table};

#[spacetimedb::table(accessor = example, public)]
pub struct Example { value: u64 }

#[spacetimedb::reducer]
pub fn add(ctx: &ReducerContext, value: u64) {
    ctx.db.example().insert(Example { value });
}
"#;

#[test]
fn test_example() {
    let test = Smoketest::builder()
        .module_code(MODULE_CODE)
        .build();

    test.call("add", &["42"]).unwrap();
    test.assert_sql("SELECT * FROM example", "value\n-----\n42");
}
```
