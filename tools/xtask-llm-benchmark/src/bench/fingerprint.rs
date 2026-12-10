//! A fingerprint covers everything that decides a task's result for one language and mode:
//! the prompt the model gets and the code that grades its answer. Equal fingerprints mean
//! a stored result is still current.

use anyhow::{Context, Result};
use blake3::Hasher;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::bench::utils::task_slug;
use crate::bench::TaskPaths;
use crate::context::hashing::normalize_lf;
use crate::eval::Lang;
use crate::generated::resolve_by_path;

/// Fingerprint per task id.
pub fn task_fingerprints(
    bench_root: &Path,
    tasks: &[TaskPaths],
    lang: Lang,
    mode: &str,
    context: &str,
) -> Result<HashMap<String, String>> {
    let src = bench_root.parent().context("benchmarks folder has no parent")?;
    let mut grading = Hasher::new();
    for path in [
        src.join("eval"),
        src.join("templates").join(lang.as_str()),
        src.join("bench").join("templates.rs"),
        src.join("bench").join("publishers.rs"),
    ] {
        hash_tree(&mut grading, src, &path)?;
    }

    tasks
        .iter()
        .map(|task| {
            let mut hasher = grading.clone();
            let prompt = (resolve_by_path(&task.root)?().make_prompt)(lang).build_segmented(mode, context);
            let texts = prompt.system.iter().chain(&prompt.static_prefix);
            for text in texts.chain(prompt.segments.iter().map(|segment| &segment.text)) {
                hasher.update(&normalize_lf(text.as_bytes()));
                hasher.update(&[0]);
            }
            hash_tree(&mut hasher, &task.root, &task.root.join("spec.rs"))?;
            let answers = task.root.join("answers");
            for entry in fs::read_dir(&answers).with_context(|| format!("read {}", answers.display()))? {
                let path = entry?.path();
                if path.file_stem().and_then(|stem| stem.to_str()) == Some(lang.as_str()) {
                    hash_tree(&mut hasher, &task.root, &path)?;
                }
            }
            Ok((task_slug(&task.root), hasher.finalize().to_hex().to_string()))
        })
        .collect()
}

/// Hashes each file's path relative to `base` and its contents, in path order.
/// A symlink hashes as its target, which is also what a checkout without symlinks writes.
fn hash_tree(hasher: &mut Hasher, base: &Path, path: &Path) -> Result<()> {
    let rel = path
        .strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let meta = fs::symlink_metadata(path).with_context(|| format!("read {}", path.display()))?;
    if meta.is_dir() {
        let mut entries = fs::read_dir(path)?
            .map(|e| e.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        for entry in entries {
            hash_tree(hasher, base, &entry)?;
        }
        return Ok(());
    }
    let contents = if meta.is_symlink() {
        fs::read_link(path)?.to_string_lossy().replace('\\', "/").into_bytes()
    } else {
        fs::read(path)?
    };
    hasher.update(rel.as_bytes());
    hasher.update(&[0]);
    hasher.update(&normalize_lf(&contents));
    hasher.update(&[0]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree_hash(files: &[(&str, &str)]) -> String {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("llm-fingerprint-test-{}-{n}", std::process::id()));
        for (name, contents) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        let mut hasher = Hasher::new();
        hash_tree(&mut hasher, &dir, &dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        hasher.finalize().to_hex().to_string()
    }

    #[test]
    fn tree_hash_ignores_line_endings_but_not_names_or_contents() {
        let base = tree_hash(&[("a/x.rs", "fn a() {}\n"), ("b.rs", "b\n")]);
        assert_eq!(base, tree_hash(&[("a/x.rs", "fn a() {}\r\n"), ("b.rs", "b\r\n")]));
        assert_ne!(base, tree_hash(&[("a/y.rs", "fn a() {}\n"), ("b.rs", "b\n")]));
        assert_ne!(base, tree_hash(&[("a/x.rs", "fn b() {}\n"), ("b.rs", "b\n")]));
    }

    #[test]
    fn every_task_has_a_fingerprint_per_language() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("benchmarks");
        let tasks = crate::bench::runner::select_tasks(&root, None).unwrap();
        let rust = task_fingerprints(&root, &tasks, Lang::Rust, "no_context", "").unwrap();
        let csharp = task_fingerprints(&root, &tasks, Lang::CSharp, "no_context", "").unwrap();
        assert_eq!(rust.len(), tasks.len());
        assert!(rust.iter().all(|(task, fingerprint)| csharp[task] != *fingerprint));
    }
}
