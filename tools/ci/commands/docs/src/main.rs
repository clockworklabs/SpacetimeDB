#![allow(clippy::disallowed_macros)]
use anyhow::{bail, Result};
use ci_common::pnpm;
use clap::Parser;
use duct::cmd;

/// The generated file that the website serves as its `llms.txt`.
const LLMS_MD: &str = "docs/static/llms.md";

/// Builds the docs site and checks that `docs/static/llms.md` matches the build.
#[derive(Parser)]
struct Cli {}

fn main() -> Result<()> {
    Cli::parse();

    pnpm(["install"]).dir("docs").run()?;
    pnpm(["build"]).dir("docs").run()?;

    // Regenerate `llms.md` from the build, then fail if the committed copy differs.
    cmd!("node", "scripts/generate-llms.mjs").dir("docs").run()?;
    let changed = cmd!("git", "status", "--porcelain", "--", LLMS_MD).read()?;
    if !changed.is_empty() {
        let diff = cmd!("git", "diff", "--stat", "--", LLMS_MD).read()?;
        bail!(
            "{LLMS_MD} is out of date with the docs.\n\
             Run `cargo ci docs` locally and commit the regenerated file.\n{diff}"
        );
    }
    println!("{LLMS_MD} is up to date");
    Ok(())
}
