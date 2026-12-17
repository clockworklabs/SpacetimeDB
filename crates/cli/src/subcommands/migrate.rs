//! `spacetime migrate`: tools for manual migrations.

use crate::api::ClientApi;
use crate::config::Config;
use crate::spacetime_config::find_and_load_with_env;
use crate::subcommands::db_arg_resolution::{load_config_db_targets, resolve_database_arg};
use crate::subcommands::publish::default_publish_module_path;
use crate::subcommands::{build, generate};
use crate::util::{database_identity, detect_module_language, get_auth_header, ModuleLanguage, YesOrNo};
use crate::{common_args, HostType};
use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches};
use dialoguer::{theme::ColorfulTheme, Input};
use spacetimedb_codegen::{
    DroppedSchema, Lang, Rust, TypeScript, GENERATED_MIGRATION_MARKER, TYPESCRIPT_MIGRATION_SCHEMA_PATH,
};
use spacetimedb_schema::def::ModuleDef;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// The module, and so the directory under `src`, that holds a module's migrations by default.
const MIGRATION_MOD: &str = "migration";

/// The entry file of a TypeScript module, relative to its `src` directory, without its extension.
const TS_ENTRY: &str = "index";

/// The function that the `index.ts` of a TypeScript module's migration directory exports,
/// which registers each migration in the directory with the module's schema.
const TS_REGISTER_FN: &str = "registerMigrations";

const GENERATE_USAGE: &str = "spacetime migrate generate [database] [--no-config]";

pub fn cli() -> clap::Command {
    clap::Command::new("migrate")
        .about("Manage manual migrations of a database's schema")
        .subcommand_required(true)
        .subcommand(generate_cli())
}

fn generate_cli() -> clap::Command {
    clap::Command::new("generate")
        .about("Generate a manual migration from a database's current schema to the module's schema")
        .long_about(
            "Generate a manual migration from a database's current schema to the module's schema.\n\n\
             Builds the module, compares its schema to the one the database is running, and writes \
             a file declaring the tables the new schema removes or changes incompatibly, along \
             with a `migrate` function to fill in, in a `migrate.rs` or `migrate.ts` file next to it. \
             Add the migration to your module and publish it to migrate the database's data to the \
             new schema. Rust and TypeScript modules are supported.\n\n\
             Run the command again after changing the module's schema further: it replaces the \
             declared tables, and leaves an existing `migrate` file as it is.",
        )
        .arg(
            Arg::new("database")
                .required(false)
                .help("The name or identity of the database to migrate"),
        )
        .arg(common_args::server().help("The nickname, host name or URL of the server hosting the database"))
        .arg(
            Arg::new("module_path")
                .long("module-path")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Path to the module project. Defaults to the project's configured module path"),
        )
        .arg(
            Arg::new("wasm_file")
                .long("bin-path")
                .value_parser(clap::value_parser!(PathBuf))
                .conflicts_with("js_file")
                .conflicts_with("build_options")
                .help("Read the new schema from this compiled module, instead of building the module"),
        )
        .arg(
            Arg::new("js_file")
                .value_parser(clap::value_parser!(PathBuf))
                .long("js-path")
                .help("The system path (absolute or relative) to the bundled javascript file we should inspect"),
        )
        .arg(
            Arg::new("build_options")
                .long("build-options")
                .alias("build-opts")
                .action(ArgAction::Set)
                .default_value("")
                .help("Options to pass to the build command, for example --build-options='--lint-dir='"),
        )
        .arg(
            Arg::new("out")
                .long("out")
                .short('o')
                .value_parser(clap::value_parser!(PathBuf))
                .help(
                    "Where to write the migration's tables, instead of asking. Defaults to \
                     `src/migration/migration_<hash>.rs`, or `.ts`, in the module. The `migrate` function goes in \
                     `migrate.rs` or `migrate.ts`, in the directory of the same name",
                ),
        )
        .arg(common_args::anonymous())
        .arg(common_args::yes())
        .arg(
            Arg::new("no_config")
                .long("no-config")
                .action(ArgAction::SetTrue)
                .help("Ignore spacetime.json configuration"),
        )
}

pub async fn exec(config: Config, args: &ArgMatches) -> anyhow::Result<()> {
    match args.subcommand() {
        Some(("generate", args)) => exec_generate(config, args).await,
        Some((cmd, _)) => anyhow::bail!("Invalid subcommand: migrate {cmd}"),
        None => unreachable!("`migrate` requires a subcommand"),
    }
}

async fn exec_generate(mut config: Config, args: &ArgMatches) -> anyhow::Result<()> {
    let no_config = args.get_flag("no_config");
    let force = args.get_flag("force");
    let anon_identity = args.get_flag("anon_identity");

    let config_targets = load_config_db_targets(no_config)?;
    let resolved = resolve_database_arg(
        args.get_one::<String>("database").map(|s| s.as_str()),
        config_targets.as_deref(),
        GENERATE_USAGE,
    )?;
    let server = args
        .get_one::<String>("server")
        .map(|s| s.as_str())
        .or(resolved.server.as_deref());

    let module_path = module_path(args, &resolved.database, no_config)?;
    let language = detect_module_language(&module_path)?;
    let typescript = TypeScript::default();
    let lang: &dyn Lang = match language {
        ModuleLanguage::Rust => &Rust,
        ModuleLanguage::Javascript => &typescript,
        ModuleLanguage::Csharp | ModuleLanguage::Cpp => anyhow::bail!(
            "`{}` is a {language:?} module. Generating migrations is only supported for Rust and TypeScript modules. \
             If this is not the right module, pass --module-path.",
            module_path.display()
        ),
    };

    // The schema the database is running now...
    let api = ClientApi::new(crate::api::Connection {
        host: config.get_host_url(server)?,
        auth_header: get_auth_header(&mut config, anon_identity, server, !force).await?,
        database_identity: database_identity(&config, &resolved.database, server).await?,
        database: resolved.database.clone(),
    });
    let old: ModuleDef = api
        .module_def()
        .await
        .with_context(|| format!("could not get the schema of database `{}`", resolved.database))?
        .try_into()
        .context("the database's schema is invalid")?;

    // ...and the schema of the module that will replace it.
    let (path, host_type) = if let Some(path) = args.get_one::<PathBuf>("wasm_file") {
        println!("Skipping build. Instead we are inspecting {}", path.display());
        (path.clone(), HostType::Wasm)
    } else if let Some(path) = args.get_one::<PathBuf>("js_file") {
        println!("Skipping build. Instead we are inspecting {}", path.display());
        (path.clone(), HostType::Js)
    } else {
        let build_options = args.get_one::<String>("build_options").unwrap();
        build::exec_with_argstring(&module_path, build_options, false, None).await?
    };
    let new = generate::extract_descriptions(&path, host_type).context("could not extract the module's schema")?;

    let dropped = DroppedSchema::new(&old, &new).with_context(|| {
        format!(
            "the module's schema can't be migrated from the schema of database `{}`",
            resolved.database
        )
    })?;
    if dropped.tables.is_empty() {
        println!(
            "Note: the module's schema doesn't remove or incompatibly change any tables, \
             so the migration won't see any dropped tables."
        );
    } else {
        let names: Vec<&str> = dropped.tables.iter().map(|t| &*t.accessor_name).collect();
        println!("Tables to migrate: {}", names.join(", "));
    }
    if !dropped.lost_sequences.is_empty() {
        eprintln!(
            "Warning: the new schema has no sequence with the same name as these sequences of changed tables, \
             so their state will be lost and the new tables' sequences will start over:"
        );
        for lost in &dropped.lost_sequences {
            eprintln!("  - `{}` ({}.{})", lost.sequence, lost.table, lost.column);
        }
        eprintln!(
            "If the migration copies rows with values generated by these sequences, \
             new rows may be given values that are already in use."
        );
    }
    let files = lang.generate_migration(&dropped)?;

    let src_dir = module_path.join("src");
    let migration_dir = src_dir.join(MIGRATION_MOD);
    let default_path = migration_dir.join(&files.dropped.filename);
    let Some(out_path) = choose_out_path(args, &default_path, force)? else {
        println!("Aborting");
        return Ok(());
    };
    let migrate_path = match language {
        // The tables file declares `mod migrate;`, so that's where Rust will look for the function.
        ModuleLanguage::Rust => submodule_dir(&out_path).join("migrate.rs"),
        // The tables file re-exports `migrate` from this path, relative to itself.
        _ => out_path.parent().unwrap_or(Path::new("")).join(&files.migrate.filename),
    };

    write_file(&out_path, &files.dropped.code)?;
    println!("Wrote the dropped tables to {}.", out_path.display());

    if migrate_path.exists() {
        // The user may have filled this in already, which is the point of keeping it apart.
        println!("Left {} as it is.", migrate_path.display());
        let existing = std::fs::read_to_string(&migrate_path)
            .with_context(|| format!("could not read {}", migrate_path.display()))?;
        let unread = unread_tables(&existing, dropped.tables.iter().map(|t| &*t.accessor_name), language);
        if !unread.is_empty() {
            eprintln!(
                "Warning: it doesn't seem to read these dropped tables, whose rows are lost unless it copies them: {}",
                unread.join(", ")
            );
        }
    } else {
        let code = match language {
            ModuleLanguage::Rust => files.migrate.code,
            // The function imports the schema's type from the entry file, assuming the default layout.
            _ => {
                let entry = src_dir.join(TS_ENTRY);
                let migrate_dir = migrate_path.parent().unwrap_or(Path::new(""));
                match relative_import(migrate_dir, &entry) {
                    Some(import) => files.migrate.code.replacen(
                        &format!("\"{TYPESCRIPT_MIGRATION_SCHEMA_PATH}\""),
                        &format!("\"{import}\""),
                        1,
                    ),
                    None => files.migrate.code,
                }
            }
        };
        write_file(&migrate_path, &code)?;
        println!("Wrote the migration function to {}.", migrate_path.display());
    }

    // In the default directory, the `migration` module is ours to keep up to date.
    // Anywhere else, the user chose the layout, so including the migration is up to them.
    let in_migration_dir = out_path
        .parent()
        .is_some_and(|parent| same_path(parent, &migration_dir));
    match language {
        ModuleLanguage::Rust => {
            let mod_name = submodule_dir(&out_path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let to_add = if in_migration_dir {
                let mod_file = declare_migration(&src_dir, &mod_name)?;
                println!("Declared `mod {mod_name};` in {}.", mod_file.display());
                let declared_in_root = ["lib.rs", "main.rs"].iter().any(|root| {
                    std::fs::read_to_string(src_dir.join(root)).is_ok_and(|code| declares_mod(&code, MIGRATION_MOD))
                });
                (!declared_in_root).then_some(MIGRATION_MOD)
            } else {
                Some(&*mod_name)
            };
            match to_add {
                Some(name) => {
                    println!("Add `mod {name};` to your module, fill in `migrate`, then publish the module to run it.")
                }
                None => println!("Fill in `migrate`, then publish the module to run it."),
            }
        }
        _ => {
            let entry_file = src_dir.join(TS_ENTRY).with_extension("ts");
            let entry_dir = entry_file.parent().unwrap_or(Path::new(""));
            let to_add = if in_migration_dir {
                let stem = out_path.file_stem().unwrap_or_default().to_string_lossy();
                let index = declare_ts_migration(&migration_dir, &stem)?;
                println!("Added it to {}.", index.display());
                let registered =
                    std::fs::read_to_string(&entry_file).is_ok_and(|code| code.contains(&format!("{TS_REGISTER_FN}(")));
                let import = relative_import(entry_dir, &migration_dir).unwrap_or_else(|| format!("./{MIGRATION_MOD}"));
                (!registered).then(|| {
                    format!(
                        "import {{ {TS_REGISTER_FN} }} from \"{import}\";\n\
                         export const migrations = {TS_REGISTER_FN}(spacetimedb);"
                    )
                })
            } else {
                let import = relative_import(entry_dir, &out_path.with_extension(""))
                    .unwrap_or_else(|| out_path.with_extension("").display().to_string());
                let ident = js_identifier(&out_path.file_stem().unwrap_or_default().to_string_lossy());
                Some(format!(
                    "import * as {ident} from \"{import}\";\n\
                     export const {ident}_export = spacetimedb.migration({ident}.dropped, {ident}.migrate);"
                ))
            };
            match to_add {
                Some(lines) => {
                    println!(
                        "Add these lines to {}, where `spacetimedb` is the schema it exports:\n",
                        entry_file.display()
                    );
                    for line in lines.lines() {
                        println!("    {line}");
                    }
                    println!("\nThen fill in `migrate`, and publish the module to run it.");
                }
                None => println!("Fill in `migrate`, then publish the module to run it."),
            }
        }
    }
    Ok(())
}

/// Whether `a` and `b` name the same file, which need not exist.
fn same_path(a: &Path, b: &Path) -> bool {
    match (std::path::absolute(a), std::path::absolute(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Whether `code` declares the module `name`, as in `mod name;` or `pub mod name;`.
fn declares_mod(code: &str, name: &str) -> bool {
    let declaration = format!("mod {name};");
    code.lines().any(|line| {
        let line = line.trim();
        !line.starts_with("//") && line.ends_with(&declaration)
    })
}

/// Declares `mod <mod_name>;` in the `migration` module under `src_dir`, unless it already is.
///
/// The module is `migration.rs` if that exists, and `migration/mod.rs` otherwise,
/// which is created if need be. Returns the file.
fn declare_migration(src_dir: &Path, mod_name: &str) -> anyhow::Result<PathBuf> {
    let sibling = src_dir.join(MIGRATION_MOD).with_extension("rs");
    let mod_file = if sibling.is_file() {
        sibling
    } else {
        src_dir.join(MIGRATION_MOD).join("mod.rs")
    };
    let mut code = match std::fs::read_to_string(&mod_file) {
        Ok(code) => code,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            "// The manual migrations of this module, written by `spacetime migrate generate`.\n\n".to_owned()
        }
        Err(e) => return Err(e).with_context(|| format!("could not read {}", mod_file.display())),
    };
    if !declares_mod(&code, mod_name) {
        if !code.is_empty() && !code.ends_with('\n') {
            code.push('\n');
        }
        code.push_str(&format!("mod {mod_name};\n"));
        write_file(&mod_file, &code)?;
    }
    Ok(mod_file)
}

fn write_file(path: &Path, code: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, code).with_context(|| format!("could not write {}", path.display()))
}

/// The directory where Rust looks for the submodules of the module in the file `path`.
fn submodule_dir(path: &Path) -> PathBuf {
    match path.file_stem().and_then(|stem| stem.to_str()) {
        Some("mod") => path.parent().unwrap_or(Path::new("")).to_path_buf(),
        _ => path.with_extension(""),
    }
}

/// The `tables`, given by accessor, that the migration function in `code` never reads.
///
/// A function written for an earlier run doesn't know about the tables a later run adds,
/// and unlike a freshly generated one, it has no check that refuses to delete their rows.
/// This only looks for `dropped.<accessor>()` in Rust, and `dropped.<accessor>` or
/// `dropped["<accessor>"]` in TypeScript, so it can be wrong either way.
fn unread_tables<'a>(code: &str, tables: impl Iterator<Item = &'a str>, language: ModuleLanguage) -> Vec<&'a str> {
    tables
        .filter(|table| match language {
            ModuleLanguage::Rust => {
                !code.contains(&format!("dropped.{table}()")) && !code.contains(&format!("dropped.r#{table}()"))
            }
            _ => {
                let is_ident_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
                let member = format!("dropped.{table}");
                let read_as_member = code
                    .match_indices(&member)
                    .any(|(i, _)| !code[i + member.len()..].starts_with(is_ident_char));
                let read_by_key = [format!("dropped[\"{table}\"]"), format!("dropped['{table}']")]
                    .iter()
                    .any(|key| code.contains(key));
                !read_as_member && !read_by_key
            }
        })
        .collect()
}

/// The `index.ts` of a TypeScript module's migration directory, before any migrations are added.
///
/// The migrations add themselves to the list when they're imported, at the end of the file.
const TS_MIGRATIONS_INDEX: &str = r#"// The manual migrations of this module, written by `spacetime migrate generate`.
//
// Register them in the module's entry file, where `spacetimedb` is the schema it exports:
//
//     import { registerMigrations } from "./migration";
//     export const migrations = registerMigrations(spacetimedb);

import type { DroppedSchema, MigrationContext, ModuleExport, Schema } from "spacetimedb/server";

const migrations: {
  dropped: DroppedSchema<any>;
  migrate: (ctx: MigrationContext<any, any>) => void;
}[] = [];

/** Registers the migrations below with the module's schema. */
export function registerMigrations(spacetimedb: Schema<any>): ModuleExport {
  return spacetimedb.exportGroup(
    Object.fromEntries(
      migrations.map((m, i) => [`migration${i}`, spacetimedb.migration(m.dropped, m.migrate)])
    )
  );
}
"#;

/// Adds the migration in `<migration_dir>/<stem>.ts` to the `index.ts` of `migration_dir`,
/// unless it already is, creating the file if need be. Returns the file.
fn declare_ts_migration(migration_dir: &Path, stem: &str) -> anyhow::Result<PathBuf> {
    let index = migration_dir.join("index.ts");
    let mut code = match std::fs::read_to_string(&index) {
        Ok(code) => code,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TS_MIGRATIONS_INDEX.to_owned(),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", index.display())),
    };
    let path = format!("./{stem}");
    let imported = [format!("\"{path}\""), format!("'{path}'")]
        .iter()
        .any(|quoted| code.contains(quoted));
    if !imported {
        if !code.is_empty() && !code.ends_with('\n') {
            code.push('\n');
        }
        let ident = js_identifier(stem);
        code.push_str(&format!(
            "\nimport * as {ident} from \"{path}\";\nmigrations.push({ident});\n"
        ));
        write_file(&index, &code)?;
    }
    Ok(index)
}

/// `name` with the characters a JavaScript identifier can't have replaced by `_`.
fn js_identifier(name: &str) -> String {
    let mut ident: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '$' { c } else { '_' })
        .collect();
    if !ident.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$') {
        ident.insert(0, '_');
    }
    ident
}

/// The import specifier of `target`, a path without an extension, from a file in the directory `from`,
/// like `../index` or `./migration`. `None` if the two paths share no root.
fn relative_import(from: &Path, target: &Path) -> Option<String> {
    use std::path::Component;
    let from = std::path::absolute(from).ok()?;
    let target = std::path::absolute(target).ok()?;
    fn normal(path: &Path) -> Vec<Component<'_>> {
        let mut parts: Vec<Component> = vec![];
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir if matches!(parts.last(), Some(Component::Normal(_))) => {
                    parts.pop();
                }
                c => parts.push(c),
            }
        }
        parts
    }
    let (from, target) = (normal(&from), normal(&target));
    let common = from.iter().zip(&target).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return None;
    }
    let mut parts: Vec<String> = from[common..].iter().map(|_| "..".to_owned()).collect();
    parts.extend(
        target[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    let import = parts.join("/");
    Some(if import.starts_with("..") {
        import
    } else {
        format!("./{import}")
    })
}

/// The module to build: `--module-path`, else the configured module path of `database`,
/// else the default `spacetime publish` uses.
fn module_path(args: &ArgMatches, database: &str, no_config: bool) -> anyhow::Result<PathBuf> {
    if let Some(path) = args.get_one::<PathBuf>("module_path") {
        return Ok(path.clone());
    }
    if !no_config && let Some(loaded) = find_and_load_with_env(None)? {
        let configured = loaded
            .config
            .collect_all_targets_with_inheritance()
            .into_iter()
            .filter(|target| target.fields.get("database").and_then(|v| v.as_str()) == Some(database))
            .find_map(|target| Some(target.fields.get("module-path")?.as_str()?.to_owned()));
        if let Some(path) = configured {
            return Ok(loaded.config_dir.join(path));
        }
    }
    Ok(default_publish_module_path(&std::env::current_dir()?))
}

/// Where to write the migration's tables: `--out`, else what the user enters, defaulting to `default_path`.
///
/// Returns `None` if the user declines to overwrite an existing file.
fn choose_out_path(args: &ArgMatches, default_path: &Path, force: bool) -> anyhow::Result<Option<PathBuf>> {
    let path = if let Some(path) = args.get_one::<PathBuf>("out") {
        path.clone()
    } else if force || !std::io::stdin().is_terminal() {
        default_path.to_path_buf()
    } else {
        let default = display_relative(default_path);
        let entered: String = Input::with_theme(&ColorfulTheme::default())
            .with_prompt("Where should the migration's tables be written?")
            .default(default)
            .interact_text()?;
        PathBuf::from(entered)
    };

    // A tables file from an earlier run holds nothing of the user's, so it's replaced freely.
    let is_generated = std::fs::read_to_string(&path).is_ok_and(|code| code.starts_with(GENERATED_MIGRATION_MARKER));
    if path.exists() && !is_generated {
        // Anything else may be the user's own work, so never replace it without asking.
        if force || !std::io::stdin().is_terminal() {
            anyhow::bail!(
                "{} already exists. Delete it or pass --out to write the migration elsewhere.",
                path.display()
            );
        }
        if !YesOrNo::new(format!("{} already exists. Overwrite it?", path.display()))
            .force(false)
            .default(false)
            .prompt()?
        {
            return Ok(None);
        }
    }
    Ok(Some(path))
}

/// `path`, relative to the current directory if it's inside it.
fn display_relative(path: &Path) -> String {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(cwd).ok())
        .unwrap_or(path)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submodule_dir_follows_rust_module_layout() {
        assert_eq!(
            submodule_dir(Path::new("src/migration_ab.rs")),
            Path::new("src/migration_ab")
        );
        assert_eq!(
            submodule_dir(Path::new("src/migration_ab/mod.rs")),
            Path::new("src/migration_ab")
        );
    }

    #[test]
    fn declare_migration_adds_each_migration_once() {
        let src = tempfile::tempdir().unwrap();
        let mod_file = declare_migration(src.path(), "migration_ab").unwrap();
        assert_eq!(mod_file, src.path().join("migration/mod.rs"));
        declare_migration(src.path(), "migration_cd").unwrap();
        declare_migration(src.path(), "migration_ab").unwrap();
        let code = std::fs::read_to_string(&mod_file).unwrap();
        let mods: Vec<_> = code.lines().filter(|line| line.starts_with("mod ")).collect();
        assert_eq!(mods, ["mod migration_ab;", "mod migration_cd;"]);
    }

    /// A module that already has a `migration.rs` keeps its layout, and its contents.
    #[test]
    fn declare_migration_extends_an_existing_module_file() {
        let src = tempfile::tempdir().unwrap();
        let existing = src.path().join("migration.rs");
        std::fs::write(&existing, "pub mod helpers;").unwrap();
        assert_eq!(declare_migration(src.path(), "migration_ab").unwrap(), existing);
        assert_eq!(
            std::fs::read_to_string(&existing).unwrap(),
            "pub mod helpers;\nmod migration_ab;\n"
        );
        assert!(!src.path().join("migration/mod.rs").exists());
    }

    #[test]
    fn declares_mod_ignores_comments_and_other_modules() {
        assert!(declares_mod("pub(crate) mod migration;", "migration"));
        assert!(!declares_mod("// mod migration;", "migration"));
        assert!(!declares_mod("mod migration_ab;", "migration"));
    }

    #[test]
    fn unread_tables_are_those_the_function_never_mentions() {
        let code =
            "for row in ctx.dropped.apples().iter() {}\nctx.db.pears().insert(..);\nctx.dropped.r#type().count();";
        assert_eq!(
            unread_tables(code, ["apples", "pears", "type"].into_iter(), ModuleLanguage::Rust),
            ["pears"]
        );
    }

    #[test]
    fn unread_tables_in_typescript() {
        let code = "for (const row of ctx.dropped.apples.iter()) {}\n\
                    ctx.db.pears.insert(row);\n\
                    ctx.dropped.plums_old.count();\n\
                    ctx.dropped[\"my-figs\"].count();";
        assert_eq!(
            unread_tables(
                code,
                ["apples", "pears", "plums", "my-figs"].into_iter(),
                ModuleLanguage::Javascript
            ),
            ["pears", "plums"]
        );
    }

    #[test]
    fn declare_ts_migration_adds_each_migration_once() {
        let dir = tempfile::tempdir().unwrap();
        let index = declare_ts_migration(dir.path(), "migration_ab").unwrap();
        assert_eq!(index, dir.path().join("index.ts"));
        declare_ts_migration(dir.path(), "migration_cd").unwrap();
        declare_ts_migration(dir.path(), "migration_ab").unwrap();
        let code = std::fs::read_to_string(&index).unwrap();
        assert!(code.starts_with(TS_MIGRATIONS_INDEX));
        let added: Vec<_> = code[TS_MIGRATIONS_INDEX.len()..]
            .lines()
            .filter(|line| !line.is_empty())
            .collect();
        assert_eq!(
            added,
            [
                "import * as migration_ab from \"./migration_ab\";",
                "migrations.push(migration_ab);",
                "import * as migration_cd from \"./migration_cd\";",
                "migrations.push(migration_cd);",
            ]
        );
    }

    #[test]
    fn relative_import_walks_between_directories() {
        let root = std::env::current_dir().unwrap();
        let src = root.join("src");
        assert_eq!(
            relative_import(&src.join("migration/migration_ab"), &src.join("index")).as_deref(),
            Some("../../index")
        );
        assert_eq!(
            relative_import(&src, &src.join("migration")).as_deref(),
            Some("./migration")
        );
        assert_eq!(
            relative_import(&root.join("other/./x/.."), &src.join("index")).as_deref(),
            Some("../src/index")
        );
    }

    #[test]
    fn js_identifier_replaces_invalid_characters() {
        assert_eq!(js_identifier("migration_ab"), "migration_ab");
        assert_eq!(js_identifier("my-migration.v2"), "my_migration_v2");
        assert_eq!(js_identifier("2fast"), "_2fast");
    }
}
