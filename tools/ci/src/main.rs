#![allow(clippy::disallowed_macros)]

use anyhow::{bail, Result};
use duct::cmd;

struct Command {
    path: &'static [&'static str],
    package: &'static str,
}

// Each of these commands is in its own binary package, in order to keep the
// dependencies of each one as minimal as possible. Do not add new business
// logic commands that are not in their own binaries.
const COMMANDS: &[Command] = &[
    Command {
        path: &["test"],
        package: "ci-test",
    },
    Command {
        path: &["test-csharp-build"],
        package: "ci-test-csharp-build",
    },
    Command {
        path: &["lint"],
        package: "ci-lint",
    },
    Command {
        path: &["module-latest-deps"],
        package: "ci-module-latest-deps",
    },
    Command {
        path: &["portable-datastore"],
        package: "ci-portable-datastore",
    },
    Command {
        path: &["smoketests"],
        package: "ci-smoketests",
    },
    Command {
        path: &["sdk-tests"],
        package: "ci-sdk-tests",
    },
    Command {
        path: &["smoketests", "check-mod-list"],
        package: "ci-smoketest-checks",
    },
    Command {
        path: &["keynote-bench"],
        package: "ci-keynote-bench",
    },
    Command {
        path: &["update-flow"],
        package: "ci-update-flow",
    },
    Command {
        path: &["cli-docs"],
        package: "ci-cli-docs",
    },
    Command {
        path: &["global-json-policy"],
        package: "ci-global-json-policy",
    },
    Command {
        path: &["lockfile-policy"],
        package: "ci-lockfile-policy",
    },
    Command {
        path: &["agents-claude-sync"],
        package: "ci-agents-claude-sync",
    },
    Command {
        path: &["check-style"],
        package: "ci-check-style",
    },
    Command {
        path: &["publish-checks"],
        package: "ci-publish-checks",
    },
    Command {
        path: &["typescript-test"],
        package: "ci-typescript-test",
    },
    Command {
        path: &["typescript-submodules"],
        package: "ci-typescript-submodules",
    },
    Command {
        path: &["version-upgrade-check"],
        package: "ci-version-upgrade-check",
    },
    Command {
        path: &["docs"],
        package: "ci-docs-build",
    },
    Command {
        path: &["other-workflows", "coordinate"],
        package: "ci-workflow-coordinator",
    },
    Command {
        path: &["other-workflows", "codeowners-check"],
        package: "ci-codeowners-check",
    },
    Command {
        path: &["other-workflows", "new-script-check"],
        package: "ci-new-script-check",
    },
    Command {
        path: &["other-workflows", "plan-jobs"],
        package: "ci-plan-jobs",
    },
    Command {
        path: &["other-workflows", "cla-assistant"],
        package: "ci-cla-assistant",
    },
    Command {
        path: &["other-workflows", "watch"],
        package: "ci-workflow-watch",
    },
    Command {
        path: &["other-workflows", "run-spacetime"],
        package: "ci-run-spacetime",
    },
    Command {
        path: &["other-workflows", "check-release-deps"],
        package: "ci-check-release-deps",
    },
    Command {
        path: &["other-workflows", "llm-benchmark-summary"],
        package: "ci-llm-benchmark-summary",
    },
    Command {
        path: &["other-workflows", "ai-review"],
        package: "ci-ai-review",
    },
    Command {
        path: &["other-workflows", "cache-warm"],
        package: "ci-cache-warm",
    },
    Command {
        path: &["other-workflows", "csharp-testing-packages"],
        package: "ci-csharp-testing-packages",
    },
];

fn print_help() {
    println!("Usage: cargo ci [--skip <COMMAND>...]");
    println!("       cargo ci <COMMAND> [ARGS]...");
    println!();
    println!("Commands:");
    for command in COMMANDS {
        println!("  {}", command.path.join(" "));
    }
}

fn command_for(args: &[String]) -> Option<(&'static Command, usize)> {
    COMMANDS
        .iter()
        .filter_map(|command| {
            args.get(..command.path.len())
                .is_some_and(|head| head.iter().map(String::as_str).eq(command.path.iter().copied()))
                .then_some((command, command.path.len()))
        })
        .max_by_key(|(_, len)| *len)
}

fn is_skipped(command: &Command, skips: &[String]) -> bool {
    skips.iter().any(|skip| {
        command.path[0] == skip
            || command.path.join(" ") == *skip
            || command.path.last().is_some_and(|name| name == skip)
    })
}

fn run_package(package: &str, args: &[String]) -> Result<()> {
    let mut cargo_args = vec!["run", "--timings", "--package", package, "--"];
    cargo_args.extend(args.iter().map(String::as_str));
    cmd("cargo", cargo_args).run()?;
    Ok(())
}

fn run_all(skip: &[String]) -> Result<()> {
    for command in COMMANDS {
        if is_skipped(command, skip) {
            continue;
        }
        run_package(command.package, &[])?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        return run_all(&["other-workflows".to_owned()]);
    }

    if args[0] == "-h" || args[0] == "--help" {
        print_help();
        return Ok(());
    }

    if args[0] == "--skip" {
        let skip = &args[1..];
        if skip.is_empty() {
            bail!("--skip requires at least one command");
        }
        return run_all(skip);
    }

    let Some((command, consumed)) = command_for(&args) else {
        bail!("unknown cargo ci command `{}`", args[0]);
    };

    run_package(command.package, &args[consumed..])
}
