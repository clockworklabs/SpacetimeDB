use super::*;
use spacetimedb_lib::environment::{EnvVarType, EnvironmentDeclaration as Declaration, EnvironmentSchema};

#[tokio::test]
async fn inspector_environment_excludes_secrets_and_preserves_windows_dll_search() {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "schema_extract::tests::inspector_environment_child",
            "--ignored",
        ])
        .env("STDB_INSPECTOR_TEST_SECRET", "must-not-reach-inspector");
    configure_inspector_environment(&mut command);
    let explicit: Vec<_> = command.as_std().get_envs().collect();
    #[cfg(windows)]
    {
        let path = std::env::var_os("PATH");
        let expected: Vec<_> = path
            .as_deref()
            .map(|value| (std::ffi::OsStr::new("PATH"), Some(value)))
            .into_iter()
            .collect();
        assert_eq!(explicit, expected);
    }
    #[cfg(not(windows))]
    assert!(explicit.is_empty());
    let output = command.output().await.unwrap();
    assert!(
        output.status.success(),
        "isolated inspector process failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
#[ignore = "invoked by the isolated inspector environment regression"]
fn inspector_environment_child() {
    // CoreFoundation adds this variable during process initialization on macOS,
    // even when the parent supplies an empty environment.
    #[cfg(target_os = "macos")]
    assert!(std::env::vars_os().all(|(key, _)| key == "__CF_USER_TEXT_ENCODING"));
    #[cfg(windows)]
    assert!(std::env::vars_os().all(|(key, _)| key.as_encoded_bytes().eq_ignore_ascii_case(b"PATH")));
    #[cfg(all(not(windows), not(target_os = "macos")))]
    assert!(std::env::vars_os().next().is_none(), "unexpected inherited variable");
}

fn schema() -> EnvironmentSchema {
    EnvironmentSchema::new(vec![
        Declaration {
            name: "A".into(),
            ty: EnvVarType::String,
            optional: false,
        },
        Declaration {
            name: "B".into(),
            ty: EnvVarType::Union(vec!["true".into(), "false".into()]),
            optional: false,
        },
        Declaration {
            name: "C".into(),
            ty: EnvVarType::String,
            optional: false,
        },
        Declaration {
            name: "OPTIONAL".into(),
            ty: EnvVarType::String,
            optional: true,
        },
    ])
    .unwrap()
}

// These fixtures invoke only a locally generated executable in an owned tempdir.
// No CLI config, server credentials or user environment are imported.
#[cfg(unix)]
fn inspector(script: &str) -> (tempfile::TempDir, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("inspector");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    (dir, path)
}

// Inspectors run with an empty environment, so their scripts must name tools by
// absolute path. Resolve them from the test's own PATH rather than assuming a
// filesystem layout: Nix build sandboxes have neither /bin/cat nor /usr/bin/head.
#[cfg(unix)]
fn tool(name: &str) -> String {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(name))
                .find(|path| path.is_file())
        })
        .unwrap_or_else(|| panic!("`{name}` not found on PATH"))
        .display()
        .to_string()
}

#[cfg(unix)]
#[tokio::test]
async fn local_inspection_passes_exact_bytes_host_and_requires_success() {
    use spacetimedb_lib::db::raw_def::v10::{RawModuleDefV10, RawModuleDefV10Section};
    let raw = RawModuleDef::V10(RawModuleDefV10 {
        sections: vec![RawModuleDefV10Section::Environment(
            schema().into_declarations().into_iter().map(Into::into).collect(),
        )],
    });
    let json = serde_json::to_string(&SerdeWrapper(raw)).unwrap();
    let (dir, extractor) = inspector(&format!(
        "[ \"$1\" = extract-schema ] && [ \"$3\" = --host-type ] && [ \"$4\" = js ] || exit 2\n[ \"$({cat} \"$2\")\" = exact-artifact ] || exit 3\nprintf '%s' '{}'", json.replace('\'', "'\\''"),
        cat = tool("cat"),
    ));
    let result = inspect_with(
        extractor,
        b"exact-artifact".to_vec(),
        HostType::Js,
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!(result.environment(), &schema());
    drop(dir);
    let (_dir, extractor) = inspector(&format!("printf '%s' '{}'; exit 9", json.replace('\'', "'\\''")));
    assert!(
        inspect_with(extractor, b"anything".to_vec(), HostType::Wasm, Duration::from_secs(5))
            .await
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn synchronous_generate_adapter_uses_same_exact_byte_protocol_inside_a_runtime() {
    use spacetimedb_lib::db::raw_def::v10::{RawModuleDefV10, RawModuleDefV10Section};
    let raw = RawModuleDef::V10(RawModuleDefV10 {
        sections: vec![RawModuleDefV10Section::Environment(
            schema().into_declarations().into_iter().map(Into::into).collect(),
        )],
    });
    let json = serde_json::to_string(&SerdeWrapper(raw)).unwrap();
    let (_dir, extractor) = inspector(&format!(
        "[ \"$1\" = extract-schema ] && [ \"$3\" = --host-type ] && [ \"$4\" = wasm ] || exit 2\n[ \"$({cat} \"$2\")\" = generate-exact ] || exit 3\nprintf '%s' '{}'", json.replace('\'', "'\\''"),
        cat = tool("cat"),
    ));
    let module = inspect_blocking(extractor, b"generate-exact".to_vec(), HostType::Wasm).unwrap();
    assert_eq!(module.environment(), &schema());
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_and_oversize_inspector_output_never_becomes_diagnostics() {
    for (script, expected) in [
        (
            "printf 'generated-inspector-secret'".to_owned(),
            "returned invalid schema data",
        ),
        (
            format!("exec {} -c 16777217 /dev/zero", tool("head")),
            "exceeds output limit",
        ),
    ] {
        let (_dir, extractor) = inspector(&script);
        let error = inspect_with(extractor, b"input".to_vec(), HostType::Wasm, Duration::from_secs(5))
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains(expected), "{error}");
        assert!(!error.contains("generated-inspector-secret"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn timeout_and_caller_drop_produce_positive_wait_receipts() {
    for cancel in [false, true] {
        let (_dir, extractor) = inspector("while :; do :; done");
        let (started, started_receipt) = tokio::sync::oneshot::channel();
        let (reaped, reaped_receipt) = tokio::sync::oneshot::channel();
        let operation = tokio::spawn(inspect_observed(
            extractor,
            b"input".to_vec(),
            HostType::Wasm,
            if cancel {
                Duration::from_secs(30)
            } else {
                Duration::from_millis(300)
            },
            Observation {
                started: Some(started),
                reaped: Some(reaped),
            },
        ));
        assert!(
            tokio::time::timeout(Duration::from_secs(5), started_receipt)
                .await
                .unwrap()
                .unwrap()
                > 0
        );
        if cancel {
            operation.abort();
            let _ = operation.await;
        } else {
            assert!(operation.await.unwrap().is_err());
        }
        let status = tokio::time::timeout(Duration::from_secs(5), reaped_receipt)
            .await
            .unwrap()
            .unwrap();
        assert!(!status.success());
    }
}
