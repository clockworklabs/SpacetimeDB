//! Check submitted tests against a fixed module and one isolated fault at a time.
use super::{client::check_image, derive_cat_task_from_file, utils::run_with_timeout, Lang, ScoreDetails, Scorer};
use crate::bench::templates::normalize_source;
use anyhow::{ensure, Result};
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(crate) fn check_runtime(lang: Lang) -> Result<()> {
    match lang {
        Lang::Rust => check_image("llm-eval-rust", "rustc", "--version"),
        Lang::CSharp => check_image("llm-eval-csharp", "dotnet", "--list-sdks"),
        Lang::TypeScript => {
            let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/bindings-typescript");
            check_typescript_sdk(&sdk)?;
            check_image("node:22-bookworm-slim", "node", "--version")
        }
    }
}

// A missing SDK would look like a compile or assertion failure on every submission.
fn check_typescript_sdk(sdk: &Path) -> Result<()> {
    for required in [
        "node_modules/typescript/bin/tsc",
        "node_modules/tsup/package.json",
        "../../node_modules/@types/node/index.d.ts",
        "dist/index.d.ts",
        "dist/server/index.d.ts",
        "dist/server/test-utils/index.d.ts",
        "dist/server/test-utils/vitest.mjs",
        "dist/server/test-utils/portable-datastore-wasm/spacetimedb_portable_datastore_wasm.cjs",
        "dist/server/test-utils/portable-datastore-wasm/spacetimedb_portable_datastore_wasm_bg.wasm",
    ] {
        ensure!(
            sdk.join(required).is_file(),
            "Missing {required}. Run pnpm install, build the TypeScript SDK, and run pnpm prepare:test-utils-wasm."
        );
    }
    Ok(())
}

pub fn unit_tests(source: &str, lang: Lang) -> Box<dyn Scorer> {
    let (category, task) = derive_cat_task_from_file(source);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/benchmarks")
        .join(category)
        .join(task);
    Box::new(UnitTests { root, lang })
}

struct UnitTests {
    root: PathBuf,
    lang: Lang,
}

impl UnitTests {
    fn check(&self, output: &str) -> Result<ScoreDetails> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir = root.join("../../target/llm-runs");
        std::fs::create_dir_all(&dir)?;
        let mut input = tempfile::NamedTempFile::new_in(dir)?;
        input.write_all(normalize_source(output).as_bytes())?;
        let mut cmd = Command::new("node");
        cmd.arg("src/eval/unit_harness.mjs")
            .arg(&self.root)
            .arg(self.lang.as_str())
            .arg(input.path());
        let (code, stdout, stderr) = run_with_timeout(cmd, root, Duration::from_secs(360))?;
        let notes = String::from_utf8_lossy(&stderr);
        ensure!(
            matches!((code, stdout.as_slice()), (0, b"TEST_PASSED\n") | (1, b"TEST_FAILED\n")),
            "unit harness failed ({code}): {notes}"
        );
        Ok(ScoreDetails {
            pass: code == 0,
            partial: if code == 0 { 1.0 } else { 0.0 },
            notes: json!({"checks": notes}),
        })
    }
}

impl Scorer for UnitTests {
    fn id(&self) -> &'static str {
        "unit_test_fault_detection"
    }

    fn score(&self, output: &str) -> ScoreDetails {
        self.check(output)
            .unwrap_or_else(|err| panic!("unit test infrastructure: {err:#}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_test_runtime_fails_setup_before_scoring() {
        let sdk = tempfile::tempdir().unwrap();
        let error = check_typescript_sdk(sdk.path()).unwrap_err();
        assert!(error.to_string().contains("prepare:test-utils-wasm"));
    }

    #[test]
    #[ignore = "requires the local test images and TypeScript SDK, including Wasm"]
    fn candidate_crashes_and_timeouts_fail_the_test_without_stopping_the_batch() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/benchmarks/advanced/t_106_reducer_tests");
        for (lang, source, diagnostic) in [
            (
                Lang::TypeScript,
                r#"throw Error("init failed"); export function check() {}"#,
                "init failed",
            ),
            (Lang::Rust, "pub fn check() { std::process::abort(); }", "exited 134"),
            (Lang::Rust, "pub fn check() { loop {} }", "exited 124"),
        ] {
            let scorer = UnitTests {
                root: root.clone(),
                lang,
            };
            let score = scorer.score(source);
            assert!(!score.pass);
            assert!(score.notes.to_string().contains(diagnostic), "{}", score.notes);
        }

        // A crash on a faulty module must not earn credit for detecting the fault.
        let source = std::fs::read_to_string(root.join("answers/rust.rs")).unwrap();
        let crash = source.replace(
            "assert_eq!(row.text, text);",
            "if row.text != text { std::process::abort(); }",
        );
        assert_ne!(source, crash);
        let score = UnitTests { root, lang: Lang::Rust }.score(&crash);
        assert!(!score.pass);
        assert!(
            score.notes.to_string().contains("Missed: ignored edit"),
            "{}",
            score.notes
        );
    }
}
