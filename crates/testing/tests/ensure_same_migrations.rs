//! Checks that C# registers the same manual migrations as Rust for the same module.
//! `crates/schema/tests/ensure_same_schema.rs` compares the rest of the module through
//! `ponder_auto_migrate`, which ignores the migrations section.
//!
//! Tests whose names contain `csharp` are skipped in environments without dotnet.
// TODO: Compare TypeScript too once `sdk-test-ts` has a migration matching `sdk-test`'s.
use serial_test::serial;
use spacetimedb_schema::auto_migrate::ponder_auto_migrate;
use spacetimedb_testing::modules::{CompilationMode, CompiledModule};

#[test]
#[serial]
#[cfg_attr(
    target_os = "macos",
    ignore = "NativeAOT-LLVM is only supported on Windows and Linux"
)]
fn ensure_same_migrations_rust_csharp_sdk_test() {
    let rust = CompiledModule::compile("sdk-test", CompilationMode::Debug).extract_schema_blocking();
    let csharp = CompiledModule::compile("sdk-test-cs", CompilationMode::Debug).extract_schema_blocking();
    let (rust, csharp) = (rust.migrations_map(), csharp.migrations_map());

    assert!(!rust.is_empty(), "`sdk-test` declares no migrations to compare");
    assert_eq!(
        rust.keys().collect::<Vec<_>>(),
        csharp.keys().collect::<Vec<_>>(),
        "different migration hashes, in registration order"
    );
    for (hash, rust) in rust {
        let csharp = &csharp[hash];
        assert_eq!(rust.name, csharp.name, "migration {hash} has different names");
        // An incompatible difference is an error, and a compatible one is a step.
        let diff = ponder_auto_migrate(&csharp.dropped, &rust.dropped).map(|plan| plan.steps);
        assert!(
            matches!(&diff, Ok(steps) if steps.is_empty()),
            "migration {hash} has different dropped definitions: {diff:#?}"
        );
    }
}
