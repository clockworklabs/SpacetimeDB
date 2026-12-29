//! Decides which groups of CI jobs a change can affect, so the rest can be skipped.
//!
//! A group is skipped only when every changed file is known not to be one of its inputs. A file
//! this command does not recognise is an input to every group, and so is any doubt about what
//! changed. A push to `master` always runs every group, which catches a wrong rule after the merge.

#![allow(clippy::disallowed_macros)]

use anyhow::{Context, Result};
use ci_common::ensure_repo_root;
use clap::Parser;
use duct::cmd;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Decides which groups of CI jobs a change can affect.")]
struct Cli {
    /// Read the changed files from this file, one path per line, instead of asking git.
    #[arg(long)]
    files_from: Option<PathBuf>,
}

/// Jobs that are skipped together. `ci.yml` reads each group's output by the name given here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    /// The Rust test build and the Rust tests, which cover every crate in the workspace.
    Rust,
    /// Jobs that run the built server and CLI with modules and clients in every language: the
    /// build artifacts, the smoketests, the SDK tests, the wasm bindings build and the portable
    /// datastore check.
    Integration,
    /// The .NET jobs: the C# bindings and SDK tests, the C# testing packages, Unity and Godot.
    Csharp,
    /// The C++ compile tests.
    Cpp,
    /// The TypeScript tests and the TypeScript submodule checks.
    Typescript,
    /// Jobs that install no language toolchain but Rust's: the update flow, the release target
    /// check and the index scan benchmark.
    Native,
}

const GROUPS: [Group; 6] = [
    Group::Rust,
    Group::Integration,
    Group::Csharp,
    Group::Cpp,
    Group::Typescript,
    Group::Native,
];

impl Group {
    fn output(self) -> &'static str {
        match self {
            Group::Rust => "rust",
            Group::Integration => "integration",
            Group::Csharp => "csharp",
            Group::Cpp => "cpp",
            Group::Typescript => "typescript",
            Group::Native => "native",
        }
    }
}

/// The language a file belongs to, when it sits in a directory only that language's tools read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Language {
    Csharp,
    Cpp,
    Typescript,
}

/// Files at the repository root that only Node tooling reads.
const NODE_CONFIG: [&str; 5] = [
    "eslint.config.js",
    "package.json",
    "pnpm-lock.yaml",
    "pnpm-workspace.yaml",
    "tsconfig.json",
];

fn language_of(path: &str) -> Option<Language> {
    // `templates/basic-cs/...` and `modules/sdk-test-ts/...`: the directory's suffix names the language.
    if let Some(rest) = path
        .strip_prefix("templates/")
        .or_else(|| path.strip_prefix("modules/"))
    {
        let (directory, _) = rest.split_once('/')?;
        return if directory.ends_with("-ts") {
            Some(Language::Typescript)
        } else if directory.ends_with("-cs") {
            Some(Language::Csharp)
        } else if directory.ends_with("-cpp") {
            Some(Language::Cpp)
        } else {
            None
        };
    }
    if path.starts_with("crates/bindings-typescript/") || NODE_CONFIG.contains(&path) {
        Some(Language::Typescript)
    } else if path.starts_with("crates/bindings-csharp/") || path.starts_with("sdks/csharp/") {
        Some(Language::Csharp)
    } else if path.starts_with("crates/bindings-cpp/") {
        Some(Language::Cpp)
    } else {
        None
    }
}

/// The CLI's build script embeds every template and reads this package's version, so these files
/// are inputs to every job that compiles the CLI.
fn is_compiled_into_cli(path: &str) -> bool {
    path.starts_with("templates/") || path == "crates/bindings-typescript/package.json"
}

/// Files that GitHub or a job outside every group reads, and nothing else does: the CODEOWNERS
/// check and the release dependency check always run.
const READ_BY_NO_GROUP: [&str; 2] = [".github/CODEOWNERS", ".github/pull_request_template.md"];

/// Workspace crates that no other crate depends on and that only workflows other than `ci.yml`
/// run. The Rust tests still build and test them.
const STANDALONE_TOOLS: [&str; 2] = ["tools/release/", "tools/xtask-llm-benchmark/"];

const WORKFLOWS: &str = ".github/workflows/";

/// The workflow files `ci.yml` runs: itself and every reusable workflow it calls, directly or
/// through another one. `read` returns a workflow file's text.
fn workflows_ci_runs(read: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut found = vec![format!("{WORKFLOWS}ci.yml")];
    let mut next = 0;
    while let Some(workflow) = found.get(next).cloned() {
        next += 1;
        let Some(text) = read(&workflow) else { continue };
        for (start, _) in text.match_indices(&format!("./{WORKFLOWS}")) {
            let called = text[start + 2..]
                .split(|c: char| c.is_whitespace() || matches!(c, '@' | '\'' | '"'))
                .next()
                .unwrap_or_default();
            if !found.iter().any(|known| known == called) {
                found.push(called.to_owned());
            }
        }
    }
    found
}

/// The groups a changed file is an input to.
///
/// A workflow file that `ci.yml` does not run is read only when its own triggers fire.
///
/// A language's files are read only where that language's toolchain runs. The .NET jobs install
/// neither Node nor Emscripten, the TypeScript jobs install neither .NET nor Emscripten, and the
/// C++ compile tests install neither .NET nor Node. The Rust tests and the integration jobs use
/// all three languages.
fn groups_affected(path: &str, ci_workflows: &[String]) -> Vec<Group> {
    let is_other_workflow = path.strip_prefix(WORKFLOWS).is_some_and(|file| !file.contains('/'))
        && !ci_workflows.iter().any(|workflow| workflow == path);
    if is_other_workflow || READ_BY_NO_GROUP.contains(&path) {
        return Vec::new();
    }
    if STANDALONE_TOOLS.iter().any(|tool| path.starts_with(tool)) {
        return vec![Group::Rust];
    }
    let Some(language) = language_of(path) else {
        return GROUPS.to_vec();
    };
    let mut groups = vec![Group::Rust, Group::Integration];
    groups.push(match language {
        Language::Csharp => Group::Csharp,
        Language::Cpp => Group::Cpp,
        Language::Typescript => Group::Typescript,
    });
    if is_compiled_into_cli(path) {
        groups.push(Group::Native);
    }
    groups
}

/// For each group, the first changed file that is an input to it, or `None` if the group can be
/// skipped.
struct Plan {
    reasons: Vec<(Group, Option<String>)>,
}

impl Plan {
    fn run_everything(reason: &str) -> Self {
        let reasons = GROUPS.iter().map(|&group| (group, Some(reason.to_owned()))).collect();
        Self { reasons }
    }

    fn for_changes(files: &[String], ci_workflows: &[String]) -> Self {
        if files.is_empty() {
            return Self::run_everything("no changed files were found");
        }
        let reasons = GROUPS
            .iter()
            .map(|&group| {
                let input = files
                    .iter()
                    .find(|file| groups_affected(file, ci_workflows).contains(&group));
                (group, input.map(|file| format!("{file} changed")))
            })
            .collect();
        Self { reasons }
    }

    fn runs(&self, group: Group) -> bool {
        self.reasons
            .iter()
            .any(|(planned, reason)| *planned == group && reason.is_some())
    }
}

/// The files this event changes, or the reason they cannot be worked out.
fn changed_files() -> Result<Vec<String>, String> {
    let event = std::env::var("GITHUB_EVENT_NAME").unwrap_or_default();
    let head = std::env::var("GITHUB_SHA").map_err(|_| "GITHUB_SHA is not set".to_owned())?;
    let git = |args: &[&str]| cmd("git", args).read();

    let base = match event.as_str() {
        "pull_request" => {
            // The checkout is GitHub's merge of the pull request into its base, so its first
            // parent is the base.
            git(&["fetch", "--no-tags", "--quiet", "--depth=2", "origin", &head])
                .map_err(|_| "could not fetch the pull request's merge commit".to_owned())?;
            git(&["rev-parse", &format!("{head}^1")])
                .map_err(|_| "could not find the pull request's base commit".to_owned())?
        }
        "merge_group" => {
            std::env::var("MERGE_GROUP_BASE").map_err(|_| "the merge group has no base commit".to_owned())?
        }
        other => return Err(format!("`{other}` events run every job")),
    };
    if base.is_empty() || base.bytes().all(|byte| byte == b'0') {
        return Err("there is no base commit to compare against".to_owned());
    }

    git(&["fetch", "--no-tags", "--quiet", "--depth=1", "origin", &base])
        .map_err(|_| format!("could not fetch base commit {base}"))?;
    let diff = git(&["diff", "--no-renames", "--name-only", "-z", &base, &head])
        .map_err(|_| format!("could not diff against {base}"))?;
    Ok(diff
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}

fn append(variable: &str, text: &str) -> Result<()> {
    let Ok(path) = std::env::var(variable) else {
        return Ok(());
    };
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .with_context(|| format!("could not open {path}"))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("could not write to {path}"))
}

fn main() -> Result<()> {
    let args = Cli::parse();
    ensure_repo_root()?;

    let ci_workflows = workflows_ci_runs(|workflow| fs::read_to_string(workflow).ok());
    let plan = match args.files_from {
        Some(path) => {
            let files = fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
            let files = files
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            Plan::for_changes(&files, &ci_workflows)
        }
        None => match changed_files() {
            Ok(files) => Plan::for_changes(&files, &ci_workflows),
            Err(reason) => Plan::run_everything(&reason),
        },
    };

    let mut outputs = String::new();
    let mut summary = String::from("### CI plan\n\n| Job group | Decision | Why |\n| --- | --- | --- |\n");
    for (group, reason) in &plan.reasons {
        let name = group.output();
        let (decision, why) = match reason {
            Some(reason) => ("run", reason.as_str()),
            None => ("skip", "no changed file is an input to these jobs"),
        };
        println!("{name}: {decision} ({why})");
        outputs.push_str(&format!("{name}={}\n", plan.runs(*group)));
        summary.push_str(&format!("| `{name}` | {decision} | {why} |\n"));
    }
    append("GITHUB_OUTPUT", &outputs)?;
    append("GITHUB_STEP_SUMMARY", &summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ci_workflows() -> Vec<String> {
        workflows_ci_runs(|workflow| match workflow {
            ".github/workflows/ci.yml" => Some("    uses: ./.github/workflows/csharp-testing.yml\n".to_owned()),
            ".github/workflows/csharp-testing.yml" => Some("uses: './.github/workflows/nested.yml@main'".to_owned()),
            _ => None,
        })
    }

    fn skipped(files: &[&str]) -> Vec<Group> {
        let files = files.iter().map(|file| (*file).to_owned()).collect::<Vec<_>>();
        let plan = Plan::for_changes(&files, &ci_workflows());
        GROUPS.iter().copied().filter(|&group| !plan.runs(group)).collect()
    }

    #[test]
    fn a_rust_change_runs_every_group() {
        assert_eq!(skipped(&["crates/core/src/lib.rs"]), []);
        assert_eq!(skipped(&["crates/bindings-typescript/src/index.ts", "Cargo.lock"]), []);
        assert_eq!(skipped(&["tools/ci/common/src/lib.rs"]), []);
    }

    #[test]
    fn a_change_to_one_language_skips_the_other_languages_and_the_native_jobs() {
        assert_eq!(
            skipped(&["crates/bindings-typescript/src/index.ts", "pnpm-lock.yaml"]),
            [Group::Csharp, Group::Cpp, Group::Native]
        );
        assert_eq!(
            skipped(&["crates/bindings-csharp/Runtime/Module.cs", "sdks/csharp/src/Table.cs"]),
            [Group::Cpp, Group::Typescript, Group::Native]
        );
        assert_eq!(
            skipped(&[
                "crates/bindings-cpp/include/spacetimedb.h",
                "modules/sdk-test-cpp/src/lib.cpp"
            ]),
            [Group::Csharp, Group::Typescript, Group::Native]
        );
    }

    #[test]
    fn a_change_to_two_languages_runs_both() {
        assert_eq!(
            skipped(&["modules/sdk-test-ts/src/index.ts", "modules/sdk-test-cs/Lib.cs"]),
            [Group::Cpp, Group::Native]
        );
    }

    #[test]
    fn files_compiled_into_the_cli_keep_the_native_jobs() {
        assert_eq!(
            skipped(&["templates/basic-ts/spacetimedb/src/index.ts"]),
            [Group::Csharp, Group::Cpp]
        );
        assert_eq!(
            skipped(&["templates/basic-cs/spacetimedb/Lib.cs"]),
            [Group::Cpp, Group::Typescript]
        );
        assert_eq!(
            skipped(&["crates/bindings-typescript/package.json"]),
            [Group::Csharp, Group::Cpp]
        );
    }

    #[test]
    fn a_directory_without_a_language_suffix_runs_every_group() {
        assert_eq!(skipped(&["templates/keynote-2/src/main.ts"]), []);
        assert_eq!(skipped(&["modules/perf-test/src/lib.rs"]), []);
        assert_eq!(skipped(&["modules/Directory.Build.props"]), []);
        assert_eq!(skipped(&["templates/templates-list.json"]), []);
        // A file whose own name ends like a language, outside any language's directory.
        assert_eq!(skipped(&["crates/codegen/tests/snapshots/module-ts"]), []);
    }

    #[test]
    fn a_workflow_that_ci_does_not_run_skips_every_group() {
        assert_eq!(
            skipped(&[".github/workflows/release.yml", ".github/workflows/docs-publish.yaml"]),
            GROUPS
        );
    }

    #[test]
    fn a_workflow_that_ci_runs_skips_nothing() {
        assert_eq!(skipped(&[".github/workflows/ci.yml"]), []);
        assert_eq!(skipped(&[".github/workflows/csharp-testing.yml"]), []);
        // Called by a workflow that `ci.yml` calls.
        assert_eq!(skipped(&[".github/workflows/nested.yml"]), []);
        // Not a workflow file, and composite actions are not covered by the rule.
        assert_eq!(skipped(&[".github/workflows/scripts/build.rs"]), []);
        assert_eq!(skipped(&[".github/actions/setup-pnpm/action.yml"]), []);
    }

    #[test]
    fn files_only_github_reads_skip_every_group() {
        assert_eq!(
            skipped(&[".github/CODEOWNERS", ".github/pull_request_template.md"]),
            GROUPS
        );
        assert_eq!(skipped(&[".github/CODEOWNERS", "crates/core/src/lib.rs"]), []);
    }

    #[test]
    fn a_standalone_tool_runs_only_the_rust_tests() {
        assert_eq!(
            skipped(&["tools/release/src/main.rs", "tools/xtask-llm-benchmark/src/lib.rs"]),
            [
                Group::Integration,
                Group::Csharp,
                Group::Cpp,
                Group::Typescript,
                Group::Native
            ]
        );
        assert_eq!(skipped(&["tools/regen/src/main.rs"]), []);
    }

    #[test]
    fn no_changed_files_runs_every_group() {
        assert_eq!(skipped(&[]), []);
    }
}
