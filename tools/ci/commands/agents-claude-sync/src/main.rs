#![allow(clippy::disallowed_macros)]

use anyhow::{bail, Result};
use ci_common::ensure_repo_root;
use clap::Parser;
use duct::cmd;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Verify that the git-tracked files under `.claude` are identical to those under `.agents`.
///
/// `.agents` is the source of truth. Claude Code only discovers skills under `.claude`, so `.claude`
/// holds a literal copy (not symlinks, which break on Windows checkouts).
/// To fix a mismatch, run `rm -rf .claude && cp -r .agents .claude` and commit the result.
#[derive(Parser)]
struct Cli {}

/// Maps each tracked file's path (relative to `dir`) to its contents.
fn tracked_files(dir: &str) -> Result<BTreeMap<String, Vec<u8>>> {
    let output = cmd!("git", "ls-files", "-z", "--", dir).stdout_capture().run()?.stdout;
    let mut files = BTreeMap::new();
    for path in output.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8(path.to_vec())?;
        // A file deleted from the working tree but still in the index counts as absent.
        if !Path::new(&path).exists() {
            continue;
        }
        let rel = path.strip_prefix(&format!("{dir}/")).unwrap_or(&path).to_owned();
        files.insert(rel, fs::read(Path::new(&path))?);
    }
    Ok(files)
}

fn main() -> Result<()> {
    Cli::parse();
    ensure_repo_root()?;

    let agents = tracked_files(".agents")?;
    let claude = tracked_files(".claude")?;

    let mut ok = true;
    for (path, contents) in &agents {
        match claude.get(path) {
            None => {
                eprintln!("Error: .agents/{path} has no counterpart in .claude");
                ok = false;
            }
            Some(other) if other != contents => {
                eprintln!("Error: .claude/{path} differs from .agents/{path}");
                ok = false;
            }
            Some(_) => {}
        }
    }
    for path in claude.keys().filter(|p| !agents.contains_key(*p)) {
        eprintln!("Error: .claude/{path} has no counterpart in .agents");
        ok = false;
    }

    if !ok {
        bail!(".claude does not match .agents. `.agents` is the source of truth; fix with: rm -rf .claude && cp -r .agents .claude");
    }
    println!("OK: .claude matches .agents ({} files)", agents.len());
    Ok(())
}
