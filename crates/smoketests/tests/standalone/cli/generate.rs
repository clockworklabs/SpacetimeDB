use predicates::prelude::*;
use spacetimedb_guard::ensure_binaries_built;
use spacetimedb_smoketests::{copy_module_fixture, patch_module_cargo_to_local_bindings};
use std::process::Command;

fn cli_cmd() -> Command {
    Command::new(ensure_binaries_built())
}

/// Standalone-only: this builds a local module and generates bindings without contacting a server.
#[test]
fn cli_generate_with_config_but_no_match_uses_cli_args() {
    // Test that when config exists but doesn't match CLI args, we use CLI args
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");

    // Initialize a new project (creates <project-path>/spacetimedb/)
    let output = cli_cmd()
        .args([
            "init",
            "--non-interactive",
            "--lang",
            "rust",
            "--project-path",
            temp_dir.path().to_str().unwrap(),
            "test-project",
        ])
        .current_dir(temp_dir.path())
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let project_dir = temp_dir.path().to_path_buf();
    let module_dir = project_dir.join("spacetimedb");
    patch_module_cargo_to_local_bindings(&module_dir).expect("failed to patch module Cargo.toml");

    // Create a config with a different module-path filter
    let config_content = r#"{
  "generate": [
    {
      "language": "typescript",
      "out-dir": "./config-output",
      "module-path": "config-module-path"
    }
  ]
}"#;
    std::fs::write(module_dir.join("spacetime.json"), config_content).expect("failed to write config");

    // Build the module first
    let output = cli_cmd()
        .args(["build", "--module-path", module_dir.to_str().unwrap()])
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output_dir = module_dir.join("cli-output");
    std::fs::create_dir(&output_dir).expect("failed to create output dir");

    // Generate with different module-path from CLI - should use CLI args, not config
    let output = cli_cmd()
        .args([
            "generate",
            "--lang",
            "rust",
            "--out-dir",
            output_dir.to_str().unwrap(),
            "--module-path",
            module_dir.to_str().unwrap(),
        ])
        .current_dir(&module_dir)
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Verify files were generated in the CLI-specified output directory
    assert!(
        predicate::path::exists().eval(&output_dir.join("lib.rs"))
            || predicate::path::exists().eval(&output_dir.join("mod.rs")),
        "Generated files should exist in CLI-specified output directory"
    );
}

/// Standalone-only: receiver/module bindings are generated from a local Rust module without contacting a server.
#[test]
fn cli_generate_rust_module_bindings() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");

    let output = cli_cmd()
        .args([
            "init",
            "--non-interactive",
            "--lang",
            "rust",
            "--project-path",
            temp_dir.path().to_str().unwrap(),
            "test-project",
        ])
        .current_dir(temp_dir.path())
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let module_dir = temp_dir.path().join("spacetimedb");
    patch_module_cargo_to_local_bindings(&module_dir).expect("failed to patch module Cargo.toml");

    let output = cli_cmd()
        .args(["build", "--module-path", module_dir.to_str().unwrap()])
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output_dir = module_dir.join("receiver-bindings");
    let output = cli_cmd()
        .args([
            "generate",
            "--lang",
            "rust",
            "--bindings",
            "module",
            "--out-dir",
            output_dir.to_str().unwrap(),
            "--module-path",
            module_dir.to_str().unwrap(),
        ])
        .current_dir(&module_dir)
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let root = std::fs::read_to_string(output_dir.join("mod.rs")).expect("generated mod.rs should exist");
    assert!(root.contains("pub struct Identity(pub spacetimedb::Identity);"));
    assert!(root.contains("impl spacetimedb::rt::RemoteReducer for add"));
    assert!(root.contains("const NAME: &'static str = \"add\";"));
    assert!(!root.contains("DbConnection"));
    assert!(!output_dir.join("add_reducer.rs").exists());
}

#[test]
fn cli_generate_two_scoped_receiver_types_compile_in_sender() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");
    for (name, fixture) in [
        ("world", "idc-receiver"),
        ("auth", "idc-receiver"),
        ("sender", "idc-two-dependencies-types"),
    ] {
        let module_dir = temp_dir.path().join(name);
        copy_module_fixture(fixture, &module_dir).expect("failed to copy module fixture");
        patch_module_cargo_to_local_bindings(&module_dir).expect("failed to patch module Cargo.toml");
    }
    std::fs::write(
        temp_dir.path().join("spacetime.json"),
        r#"{
  "server": "local",
  "children": [
    { "database": "world", "module-path": "./world" },
    { "database": "auth", "module-path": "./auth" },
    {
      "database": "sender",
      "module-path": "./sender",
      "dependencies": [
        { "name": "game_world", "database": "world" },
        { "name": "auth", "database": "auth" }
      ]
    }
  ]
}"#,
    )
    .expect("failed to write spacetime.json");

    let output = cli_cmd()
        .args(["generate", "sender"])
        .current_dir(temp_dir.path())
        .output()
        .expect("failed to execute generate");
    assert!(
        output.status.success(),
        "generate failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for dependency in ["game_world", "auth"] {
        let path = temp_dir
            .path()
            .join("sender/src/remote_bindings")
            .join(dependency)
            .join("ping_details_type.rs");
        let source = std::fs::read_to_string(path).expect("generated receiver type is missing");
        assert!(source.contains(&format!("#[sats(name = \"{dependency}.PingDetails\")]")));
    }
    let sender_dir = temp_dir.path().join("sender");
    let output = cli_cmd()
        .args(["build", "--module-path", sender_dir.to_str().unwrap()])
        .output()
        .expect("failed to execute build");
    assert!(
        output.status.success(),
        "sender build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
/// Standalone-only: a sender module can use generated receiver bindings from a spacetime.json dependency.
#[test]
fn cli_generate_receiver_bindings_from_dependency_compile_in_sender() {
    let temp_dir = tempfile::tempdir().expect("failed to create temp dir");
    let receiver_dir = temp_dir.path().join("receiver");
    let sender_dir = temp_dir.path().join("sender");

    copy_module_fixture("idc-receiver", &receiver_dir).expect("failed to copy receiver fixture");
    copy_module_fixture("idc-sender", &sender_dir).expect("failed to copy sender fixture");
    patch_module_cargo_to_local_bindings(&receiver_dir).expect("failed to patch receiver Cargo.toml");
    patch_module_cargo_to_local_bindings(&sender_dir).expect("failed to patch sender Cargo.toml");

    std::fs::write(
        temp_dir.path().join("spacetime.json"),
        r#"{
  "server": "local",
  "children": [
    {
      "database": "game-world",
      "module-path": "./receiver"
    },
    {
      "database": "lobby",
      "module-path": "./sender",
      "dependencies": [
        { "name": "game_world", "database": "game-world" }
      ]
    }
  ]
}
"#,
    )
    .expect("failed to write spacetime.json");

    let output = cli_cmd()
        .args(["generate", "lobby"])
        .current_dir(temp_dir.path())
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "generate failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let remote_bindings_mod = std::fs::read_to_string(sender_dir.join("src/remote_bindings/mod.rs"))
        .expect("generated remote_bindings mod.rs should exist");
    assert!(remote_bindings_mod.contains("pub mod game_world;"));

    let generated = sender_dir.join("src/remote_bindings/game_world/mod.rs");
    let root = std::fs::read_to_string(&generated).expect("generated receiver binding should exist");
    assert!(root.contains("pub struct Identity(pub spacetimedb::Identity);"));
    assert!(root.contains("impl spacetimedb::rt::RemoteReducer for receive_ping"));
    assert!(root.contains("receive_ping"));

    let output = cli_cmd()
        .args(["build", "--module-path", sender_dir.to_str().unwrap()])
        .output()
        .expect("failed to execute");
    assert!(
        output.status.success(),
        "sender build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An incompatible SDK must leave bindings intact; upgrading it lets the same command succeed.
#[test]
fn cli_generate_csharp_requires_sdk_upgrade_before_changing_bindings() {
    use spacetimedb_lib::db::raw_def::v10::RawModuleDefV10;
    use spacetimedb_lib::sats::serde::SerdeWrapper;
    use spacetimedb_lib::RawModuleDef;

    let project = tempfile::tempdir().unwrap();
    // Source-path discovery still requires this directory when using --module-def.
    std::fs::create_dir(project.path().join("spacetimedb")).unwrap();
    let output_dir = project.path().join("src/module_bindings");
    std::fs::create_dir_all(&output_dir).unwrap();
    let project_file = project.path().join("Game.csproj");
    let set_version = |version: &str| {
        std::fs::write(&project_file, format!(r#"<Project><ItemGroup><PackageReference Include="SpacetimeDB.ClientSDK" Version="{version}"/></ItemGroup></Project>"#)).unwrap()
    };
    set_version("2.16.0");
    let module_def = project.path().join("module.json");
    std::fs::write(
        &module_def,
        serde_json::to_vec(&SerdeWrapper(RawModuleDef::V10(RawModuleDefV10::default()))).unwrap(),
    )
    .unwrap();

    // Exercise both overwriting a generated file and deleting an obsolete generated file.
    let original = "// THIS FILE IS AUTOMATICALLY GENERATED BY SPACETIMEDB.\n// Existing bindings\n";
    for file in ["SpacetimeDBClient.g.cs", "Obsolete.g.cs"] {
        std::fs::write(output_dir.join(file), original).unwrap();
    }
    let generate = || {
        cli_cmd()
            .args(["generate", "--lang", "csharp", "--no-config", "--yes", "--module-def"])
            .arg(&module_def)
            .arg("--out-dir")
            .arg(&output_dir)
            .current_dir(project.path())
            .output()
            .expect("failed to execute generate")
    };

    let rejected = generate();
    assert!(!rejected.status.success(), "generation should reject the old SDK");
    let error = String::from_utf8_lossy(&rejected.stderr);
    for expected in ["2.16.0", "2.17.0", "dotnet add", "re-run the same generate command"] {
        assert!(error.contains(expected), "missing {expected:?} in error: {error}");
    }
    assert!(error.contains(&project.path().display().to_string()), "{error}");
    for file in ["SpacetimeDBClient.g.cs", "Obsolete.g.cs"] {
        assert_eq!(std::fs::read_to_string(output_dir.join(file)).unwrap(), original);
    }
    assert_eq!(std::fs::read_dir(&output_dir).unwrap().count(), 2);

    set_version("2.17.0");
    let generated = generate();
    assert!(
        generated.status.success(),
        "generation after SDK upgrade failed: {}",
        String::from_utf8_lossy(&generated.stderr)
    );
    assert_ne!(
        std::fs::read_to_string(output_dir.join("SpacetimeDBClient.g.cs")).unwrap(),
        original
    );
    assert!(!output_dir.join("Obsolete.g.cs").exists());

    set_version("$(ClientSdkVersion)");
    let unknown = generate();
    assert!(unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("dotnet list"));
}
