//! Checks that the bindings of each language register the same manual migrations for the same
//! module, as `crates/schema/tests/ensure_same_schema.rs` does for the rest of a module.
//! That comparison goes through `ponder_auto_migrate`, which ignores the migrations section.
//!
//! Tests whose names contain `csharp` are skipped in environments without dotnet.
// TODO: Add TypeScript once `sdk-test-ts` has a migration matching `sdk-test`'s.
use serial_test::serial;
use spacetimedb_schema::auto_migrate::ponder_auto_migrate;
use spacetimedb_testing::modules::{CompilationMode, CompiledModule};

/// Compares the migrations of `module` (Rust) with those of `module-<suffix>`.
fn assert_same_migrations(module: &str, suffix: &str) {
    let rust = CompiledModule::compile(module, CompilationMode::Debug).extract_schema_blocking();
    let other_name = format!("{module}-{suffix}");
    let other = CompiledModule::compile(&other_name, CompilationMode::Debug).extract_schema_blocking();

    let (rust, other) = (rust.migrations_map(), other.migrations_map());
    assert!(!rust.is_empty(), "`{module}` declares no migrations to compare");
    assert_eq!(
        rust.keys().collect::<Vec<_>>(),
        other.keys().collect::<Vec<_>>(),
        "`{module}` and `{other_name}` register different migration hashes, in registration order"
    );
    for (hash, rust) in rust {
        let other = &other[hash];
        assert_eq!(rust.name, other.name, "migration {hash} has different names");
        assert_eq!(
            rust.namespace, other.namespace,
            "migration {hash} has different namespaces"
        );
        // An incompatible difference is an error rather than a step.
        let steps = ponder_auto_migrate(&other.dropped, &rust.dropped)
            .unwrap_or_else(|e| {
                panic!("migration {hash} has incompatible dropped definitions in `{module}` and `{other_name}`: {e:?}")
            })
            .steps;
        assert!(
            steps.is_empty(),
            "migration {hash} has different dropped definitions in `{module}` and `{other_name}`: {steps:#?}"
        );
    }
}

#[test]
#[serial]
#[cfg_attr(
    target_os = "macos",
    ignore = "NativeAOT-LLVM is only supported on Windows and Linux"
)]
fn ensure_same_migrations_rust_csharp_sdk_test() {
    assert_same_migrations("sdk-test", "cs");
}
