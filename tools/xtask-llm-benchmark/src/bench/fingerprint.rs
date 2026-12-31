//! Hash of a task's prompt and grading code. An unchanged hash means the stored result is current.

use anyhow::{Context, Result};
use blake3::Hasher;
use spacetimedb_data_structures::map::HashMap;
use std::fs;
use std::path::Path;

use crate::bench::utils::task_slug;
use crate::bench::TaskPaths;
use crate::context::hashing::{normalize_lf, stable_rel_for_hash};
use crate::eval::Lang;
use crate::generated::resolve_by_path;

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
        hash_tree(&mut grading, src, &path, lang)?;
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
            hash_tree(&mut hasher, &task.root, &task.root, lang)?;
            Ok((task_slug(&task.root), hasher.finalize().to_hex().to_string()))
        })
        .collect()
}

/// Prefixes each task fingerprint with the model call's hash, so a changed call reruns.
pub fn call_fingerprints(tasks: &HashMap<String, String>, call_id: &str) -> HashMap<String, String> {
    let call = blake3::hash(call_id.as_bytes()).to_hex();
    tasks
        .iter()
        .map(|(task, fingerprint)| (task.clone(), format!("{call}-{fingerprint}")))
        .collect()
}

pub fn same_call(a: &str, b: &str) -> bool {
    matches!((a.split_once('-'), b.split_once('-')), (Some((x, _)), Some((y, _))) if x == y)
}

/// Skips files and folders named after another language.
/// A symlink hashes as its target path, like a checkout without symlinks.
fn hash_tree(hasher: &mut Hasher, base: &Path, path: &Path, lang: Lang) -> Result<()> {
    let rel = stable_rel_for_hash(base, path);
    let meta = fs::symlink_metadata(path).with_context(|| format!("read {}", path.display()))?;
    if meta.is_dir() {
        let mut entries = fs::read_dir(path)?
            .map(|e| e.map(|e| e.path()))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort();
        let other_lang = |entry: &Path| {
            let stem = entry.file_stem().and_then(|stem| stem.to_str());
            stem != Some(lang.as_str()) && matches!(stem, Some("rust" | "csharp" | "typescript"))
        };
        for entry in entries.iter().filter(|entry| !other_lang(entry)) {
            hash_tree(hasher, base, entry, lang)?;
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
        hash_tree(&mut hasher, &dir, &dir, Lang::Rust).unwrap();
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
    fn tree_hash_skips_only_files_for_other_languages() {
        let base = tree_hash(&[("receiver/lib.rs", "a"), ("mutants/rust.json", "b")]);
        assert_ne!(base, tree_hash(&[("receiver/lib.rs", "x"), ("mutants/rust.json", "b")]));
        assert_ne!(base, tree_hash(&[("receiver/lib.rs", "a"), ("mutants/rust.json", "x")]));
        let with_csharp = [
            ("receiver/lib.rs", "a"),
            ("mutants/rust.json", "b"),
            ("mutants/csharp.json", "x"),
            ("client/csharp/Program.cs", "x"),
        ];
        assert_eq!(base, tree_hash(&with_csharp));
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

    #[test]
    fn call_fingerprints_change_with_the_call() {
        let tasks = HashMap::from_iter([("t_001".to_string(), "task".to_string())]);
        let base = call_fingerprints(&tasks, "openrouter openai/m \"medium\"");
        assert_eq!(base, call_fingerprints(&tasks, "openrouter openai/m \"medium\""));
        assert_ne!(base, call_fingerprints(&tasks, "openrouter openai/m \"high\""));
        assert_ne!(base, call_fingerprints(&tasks, "openai m \"medium\""));

        let other_task = HashMap::from_iter([("t_001".to_string(), "changed".to_string())]);
        let same = call_fingerprints(&other_task, "openrouter openai/m \"medium\"");
        let other = call_fingerprints(&tasks, "openrouter openai/m \"high\"");
        assert!(same_call(&base["t_001"], &same["t_001"]));
        assert!(!same_call(&base["t_001"], &other["t_001"]));
        assert!(!same_call("legacy", "legacy"));
    }
}
