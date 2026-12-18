#![allow(clippy::disallowed_macros)]
use ignore::{DirEntry, WalkBuilder};
use regex::Regex;
use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct ReplaceOptions {
    pub dry_run: bool,
    pub only_exts: Option<Vec<String>>,
    pub follow_symlinks: bool,
    pub include_hidden: bool,
    pub ignore_globs: Vec<String>,
}

fn is_probably_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0)
}

fn should_process_file(path: &Path, only_exts: &Option<Vec<String>>) -> bool {
    if let Some(exts) = only_exts {
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            return exts.iter().any(|e| e.eq_ignore_ascii_case(ext));
        }
        return false;
    }
    true
}

pub struct ReplaceStats {
    pub files_changed: usize,
    pub occurrences: usize,
}

/// Replace only occurrences inside `} from 'spacetimedb'` or `} from "spacetimedb"`
/// (works for both `import { ... } from ...` and `export { ... } from ...`),
/// and imports from `spacetimedb/schema`, which point at the schema entry
/// beside the root SDK entry.
pub fn replace_in_tree(
    root: impl AsRef<Path>,
    replacement_index_ts: &str,
    replacement_other_ts: &str,
    options: &ReplaceOptions,
) -> io::Result<ReplaceStats> {
    let root = root.as_ref().to_path_buf();
    if !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Not a directory: {}", root.display()),
        ));
    }

    // We intentionally DO NOT include a trailing semicolon so we preserve it (or its absence).
    let re_single = Regex::new(r#"}\s*from\s*'spacetimedb'"#).unwrap();
    let re_double = Regex::new(r#"}\s*from\s*"spacetimedb""#).unwrap();
    let re_schema = Regex::new(r#"(from\s*['"])spacetimedb/schema(['"])"#).unwrap();

    let mut builder = WalkBuilder::new(&root);
    builder
        .follow_links(options.follow_symlinks)
        .hidden(!options.include_hidden)
        .git_exclude(true)
        .git_ignore(true)
        .git_global(true);
    builder.add_ignore("node_modules");
    builder.add_ignore("target");
    builder.add_ignore(".git");
    for g in &options.ignore_globs {
        builder.add_ignore(g);
    }

    let mut files_changed = 0usize;
    let mut total_matches = 0usize;

    for result in builder.build() {
        let entry: DirEntry = match result {
            Ok(e) => e,
            Err(err) => {
                eprintln!("walk error: {err}");
                continue;
            }
        };

        let path = entry.path();
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if !should_process_file(path, &options.only_exts) {
            continue;
        }

        // Only operate on .ts files.
        // If you want .tsx too, add it here.
        let is_ts = path.extension().and_then(|e| e.to_str()) == Some("ts");
        if !is_ts {
            continue;
        }

        // Determine depth relative to root, in case we need to add ../
        let rel_parent = path
            .parent()
            .and_then(|p| p.strip_prefix(&root).ok())
            .unwrap_or_else(|| Path::new(""));
        let depth = rel_parent.components().count();

        // Decide which replacement to use for this file
        let is_index_ts = depth == 0 && path.file_name().and_then(|n| n.to_str()) == Some("index.ts");
        let repl = if is_index_ts {
            replacement_index_ts
        } else {
            replacement_other_ts
        };
        let repl = if depth > 0 {
            format!("{}{}", "../".repeat(depth), repl)
        } else {
            repl.to_string()
        };

        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(err) => {
                eprintln!("read error {}: {err}", path.display());
                continue;
            }
        };
        if !is_probably_text(&bytes) {
            continue;
        }

        let content = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let matches = re_single.find_iter(&content).count()
            + re_double.find_iter(&content).count()
            + re_schema.find_iter(&content).count();
        if matches == 0 {
            continue;
        }

        // The schema entry is beside the root SDK entry, not exported from it.
        let root_entry = Path::new(replacement_index_ts);
        let entry_name = root_entry
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SDK replacement must name an entry file"))?;
        let schema_entry = root_entry
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join("schema")
            .join(entry_name);
        let schema_repl = format!(
            "{}{}",
            "../".repeat(depth),
            schema_entry.to_string_lossy().replace('\\', "/")
        );
        let content = re_schema.replace_all(&content, |caps: &regex::Captures<'_>| {
            format!("{}{schema_repl}{}", &caps[1], &caps[2])
        });

        // Do the replacements, preserving quote style
        let updated1 = re_single.replace_all(&content, format!("}} from '{}'", repl));
        let updated = re_double.replace_all(&updated1, format!("}} from \"{}\"", repl));

        if options.dry_run {
            let which = if is_index_ts { "index.ts" } else { "*.ts" };
            println!("[dry-run] {} ({} matches, rule: {})", path.display(), matches, which);
        } else if let Err(err) = fs::write(path, updated.as_ref()) {
            eprintln!("write error {}: {err}", path.display());
            continue;
        } else {
            let which = if is_index_ts { "index.ts" } else { "*.ts" };
            println!("✔ {} ({} matches, rule: {})", path.display(), matches, which);
        }

        files_changed += 1;
        total_matches += matches;
    }

    Ok(ReplaceStats {
        files_changed,
        occurrences: total_matches,
    })
}
