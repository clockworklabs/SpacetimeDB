//! `spacetime migrate`: tools for manual migrations.

use crate::api::ClientApi;
use crate::common_args;
use crate::config::Config;
use crate::spacetime_config::find_and_load_with_env;
use crate::subcommands::db_arg_resolution::{load_config_db_targets, resolve_database_arg};
use crate::subcommands::init::find_first_csproj;
use crate::subcommands::publish::default_publish_module_path;
use crate::subcommands::{build, generate};
use crate::util::{database_identity, detect_module_language, get_auth_header, IfLoggedOut, ModuleLanguage, YesOrNo};
use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches};
use dialoguer::{theme::ColorfulTheme, Input};
use spacetimedb_codegen::csharp::{
    generate_migration_files, is_csharp_namespace, MigrationFile, GENERATED_DROPPED_HEADER,
};
use spacetimedb_codegen::{DroppedSchema, Lang, Rust, GENERATED_MIGRATION_MARKER};
use spacetimedb_schema::def::ModuleDef;
use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// The module, and so the directory under `src`, that holds a module's migrations by default.
const MIGRATION_MOD: &str = "migration";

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
             code declaring the tables the new schema removes or changes incompatibly, along with a \
             function to fill in that migrates their rows. Publish the module with it to migrate the \
             database's data to the new schema.\n\n\
             For a Rust module, this is a file declaring the tables, to add to your module, with a \
             `migrate` function to fill in, in a `migrate.rs` submodule. For a C# module, it's a \
             folder: `Dropped.g.cs` declares the tables, and `Migrate.cs` holds the `Migrate` method \
             to fill in.\n\n\
             Run the command again after changing the module's schema further: it replaces the \
             declared tables, and leaves an existing `migrate.rs` or `Migrate.cs` as it is.",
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
                .help("Path to the Rust or C# module project. Defaults to the project's configured module path"),
        )
        .arg(
            Arg::new("wasm_file")
                .long("bin-path")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Read the new schema from this compiled module, instead of building the module"),
        )
        .arg(
            Arg::new("build_options")
                .long("build-options")
                .alias("build-opts")
                .action(ArgAction::Set)
                .default_value("")
                .conflicts_with("wasm_file")
                .help("Options to pass to the build command, for example --build-options='--lint-dir='"),
        )
        .arg(
            Arg::new("out")
                .long("out")
                .short('o')
                .value_parser(clap::value_parser!(PathBuf))
                .help(
                    "Where to write the migration, instead of asking. For a Rust module, the file declaring its \
                     tables, defaulting to `src/migration/migration_<hash>.rs` in the module; the `migrate` \
                     function goes in `migrate.rs`, in the directory of the same name. For a C# module, a \
                     folder, defaulting to `Migrations/<hash>` in the module",
                ),
        )
        .arg(Arg::new("namespace").long("namespace").help(
            "The C# namespace of the migration (C# modules only). Defaults to `migrations-namespace` \
                     in spacetime.json, else `<RootNamespace>.Migrations`, else `Migrations`",
        ))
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
    if !matches!(language, ModuleLanguage::Rust | ModuleLanguage::Csharp) {
        anyhow::bail!(
            "`{}` is not a Rust or C# module. Generating migrations is only supported for Rust and C# modules. \
             If this is not the right module, pass --module-path.",
            module_path.display()
        );
    }
    // A C# migration's namespace, if chosen explicitly. Checked now, before the slow steps.
    let mut namespace = args.get_one::<String>("namespace").cloned();
    if namespace.is_some() && language == ModuleLanguage::Rust {
        anyhow::bail!("--namespace is only supported for C# modules");
    }
    if namespace.is_none() && language == ModuleLanguage::Csharp {
        namespace = configured_field(&resolved.database, no_config, "migrations-namespace")?.map(|(_, ns)| ns);
    }
    if let Some(namespace) = &namespace
        && !is_csharp_namespace(namespace)
    {
        anyhow::bail!("`{namespace}` is not a valid C# namespace");
    }

    // The schema the database is running now...
    let api = ClientApi::new(crate::api::Connection {
        host: config.get_host_url(server)?,
        auth_header: get_auth_header(
            &mut config,
            anon_identity,
            IfLoggedOut::LogIn {
                server,
                interactive: !force,
            },
        )
        .await?,
        database_identity: database_identity(&config, &resolved.database, server).await?,
        database: resolved.database.clone(),
    });
    let (old, accessor_names) = api
        .module_def_with_accessor_names()
        .await
        .with_context(|| format!("could not get the schema of database `{}`", resolved.database))?;
    if !accessor_names {
        without_accessor_names(language)?;
    }
    let old: ModuleDef = old.try_into().context("the database's schema is invalid")?;

    // ...and the schema of the module that will replace it.
    let wasm_path = match args.get_one::<PathBuf>("wasm_file") {
        Some(path) => {
            println!("Skipping build. Instead we are inspecting {}", path.display());
            path.clone()
        }
        None => {
            let build_options = args.get_one::<String>("build_options").unwrap();
            build::exec_with_argstring(&module_path, build_options, false, None)
                .await?
                .0
        }
    };
    let new = generate::extract_descriptions(&wasm_path).context("could not extract the module's schema")?;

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
    if let ModuleLanguage::Csharp = language {
        // TODO: C# generates several files, which `Lang::generate_migration` can't return yet.
        // Once it can, generate through `Lang` for every language and drop this special case.
        // See `spacetimedb_codegen::csharp::generate_migration_files`.
        let namespace = namespace.unwrap_or_else(|| {
            let root = csharp_root_namespace(&module_path).unwrap_or_else(|e| {
                eprintln!(
                    "Warning: could not read the project's root namespace, so the migration will be in the \
                     namespace `Migrations`. Pass --namespace to choose another. {e:#}"
                );
                None
            });
            root.map_or_else(|| "Migrations".to_owned(), |root| format!("{root}.Migrations"))
        });
        let files = generate_migration_files(&dropped, &namespace);
        let folder = match args.get_one::<PathBuf>("out") {
            Some(folder) => folder.clone(),
            // `Migrations/<16 hex digits of the hash>`, where the files' names put them.
            None => module_path.join(Path::new(&files[0].file.filename).parent().unwrap()),
        };
        let generated = files
            .iter()
            .find(|file| !file.user_owned)
            .expect("a C# migration has a generated file");
        let generated = folder.join(Path::new(&generated.file.filename).file_name().unwrap());
        if !may_replace(&generated, GENERATED_DROPPED_HEADER, force)? {
            println!("Aborting");
            return Ok(());
        }
        let written = write_csharp_migration(&folder, files)?;
        print_csharp_migration(&written);
        return Ok(());
    }

    let files = Rust.generate_migration(&dropped)?;

    let src_dir = module_path.join("src");
    let migration_dir = src_dir.join(MIGRATION_MOD);
    let default_path = migration_dir.join(&files.dropped.filename);
    let Some(out_path) = choose_out_path(args, &default_path, force)? else {
        println!("Aborting");
        return Ok(());
    };
    // The tables file declares `mod migrate;`, so that's where Rust will look for the function.
    let submodule_dir = submodule_dir(&out_path);
    let migrate_path = submodule_dir.join("migrate.rs");

    write_file(&out_path, &files.dropped.code)?;
    println!("Wrote the dropped tables to {}.", out_path.display());

    if migrate_path.exists() {
        // The user may have filled this in already, which is the point of keeping it apart.
        println!("Left {} as it is.", migrate_path.display());
        let existing = std::fs::read_to_string(&migrate_path)
            .with_context(|| format!("could not read {}", migrate_path.display()))?;
        let unread = unread_tables(&existing, dropped.tables.iter().map(|t| &*t.accessor_name));
        if !unread.is_empty() {
            eprintln!(
                "Warning: it doesn't seem to read these dropped tables, whose rows are lost unless it copies them: {}",
                unread.join(", ")
            );
        }
    } else {
        write_file(&migrate_path, &files.migrate.code)?;
        println!("Wrote the migration function to {}.", migrate_path.display());
    }

    // In the default directory, the `migration` module is ours to keep up to date.
    // Anywhere else, the user chose the layout, so including the migration is up to them.
    let mod_name = submodule_dir.file_name().unwrap_or_default().to_string_lossy();
    let in_migration_dir = out_path
        .parent()
        .is_some_and(|parent| same_path(parent, &migration_dir));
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
    Ok(())
}

/// Handles a schema served without its column and index accessors, as older servers serve it.
/// C# fails: its dropped tables find the old indexes by names built from the column accessors,
/// so index lookups can fail when canonical names differ from accessors. Rust only warns.
fn without_accessor_names(language: ModuleLanguage) -> anyhow::Result<()> {
    if language == ModuleLanguage::Csharp {
        anyhow::bail!(
            "the server doesn't keep accessor names in the schema it serves, \
             and C# migrations need them to find the old tables' indexes. \
             Update the server to generate a migration for a C# module."
        );
    }
    eprintln!(
        "Warning: the server doesn't keep accessor names in the schema it serves, \
         so the migration will use the canonical names of the old tables' columns and indexes."
    );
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
/// This only looks for `dropped.<accessor>()`, so it can be wrong either way.
fn unread_tables<'a>(code: &str, tables: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    tables
        .filter(|table| {
            !code.contains(&format!("dropped.{table}()")) && !code.contains(&format!("dropped.r#{table}()"))
        })
        .collect()
}

/// The module project's `RootNamespace`, as MSBuild evaluates it, or `None` if it isn't a valid
/// C# namespace. It defaults to the project's name, which may not be one (`sdk-test-cs`).
fn csharp_root_namespace(module_path: &Path) -> anyhow::Result<Option<String>> {
    let csproj = find_first_csproj(module_path)?.context("the module has no .csproj file")?;
    // MSBuild runs in the module's directory, where a relative `module_path` wouldn't resolve.
    let csproj = csproj.file_name().expect("a .csproj file has a name");
    let output = duct::cmd!("dotnet", "msbuild", csproj, "-getProperty:RootNamespace")
        // `dotnet` picks its SDK from the `global.json` nearest the working directory.
        .dir(module_path)
        .stdout_capture()
        .stderr_capture()
        .unchecked()
        .run()
        .context("could not run `dotnet msbuild`")?;
    // MSBuild reports errors on stdout, and `dotnet` itself on stderr.
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("`dotnet msbuild` failed:\n{}", format!("{stdout}{stderr}").trim());
    }
    let root = stdout.trim();
    Ok(is_csharp_namespace(root).then(|| root.to_owned()))
}

/// What [`write_csharp_migration`] did.
struct WrittenCsharpMigration {
    /// The files that were written.
    written: Vec<PathBuf>,
    /// The user-owned files that already existed, and were left alone.
    kept: Vec<PathBuf>,
    /// Whether `Dropped.g.cs` changed since the previous run, or there's no previous one to compare.
    schema_changed: bool,
    /// Tables that the regenerated `Dropped.g.cs` declares and the previous one didn't.
    added_tables: Vec<String>,
    /// Tables that the previous `Dropped.g.cs` declared and the regenerated one doesn't.
    removed_tables: Vec<String>,
}

/// Writes a C# migration's files into `folder`.
///
/// Generated files are always overwritten, and user-owned files are only written if they don't exist,
/// since the user may have filled them in. Neither asks, so the command can run unattended.
fn write_csharp_migration(folder: &Path, files: Vec<MigrationFile>) -> anyhow::Result<WrittenCsharpMigration> {
    std::fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    let mut written = WrittenCsharpMigration {
        written: vec![],
        kept: vec![],
        schema_changed: true,
        added_tables: vec![],
        removed_tables: vec![],
    };
    for MigrationFile { file, user_owned } in files {
        let name = Path::new(&file.filename)
            .file_name()
            .expect("a C# migration's files have names");
        let path = folder.join(name);
        if user_owned && path.exists() {
            written.kept.push(path);
            continue;
        }
        if !user_owned && let Ok(previous) = std::fs::read_to_string(&path) {
            written.schema_changed = previous != file.code;
            let (old, new) = (declared_tables(&previous), declared_tables(&file.code));
            written.added_tables = new.difference(&old).cloned().collect();
            written.removed_tables = old.difference(&new).cloned().collect();
        }
        std::fs::write(&path, file.code).with_context(|| format!("could not write {}", path.display()))?;
        written.written.push(path);
    }
    Ok(written)
}

/// The accessors of the tables a generated `Dropped.g.cs` declares, read from its
/// `[SpacetimeDB.Table(Accessor = "…"` lines.
fn declared_tables(dropped: &str) -> BTreeSet<String> {
    dropped
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("[SpacetimeDB.Table(Accessor = \""))
        .filter_map(|rest| Some(rest.split_once('"')?.0.to_owned()))
        .collect()
}

fn print_csharp_migration(written: &WrittenCsharpMigration) {
    for path in &written.written {
        println!("Wrote {}.", path.display());
    }
    for path in &written.kept {
        println!("Kept {}, which already exists.", path.display());
    }
    // A kept `Migrate.cs` was written for the previous dropped tables.
    if !written.kept.is_empty() && written.schema_changed {
        eprintln!(
            "Warning: the dropped tables have changed since the last `spacetime migrate generate`. \
             Make sure `Migrate` covers the changes, or rows may be lost."
        );
        if !written.added_tables.is_empty() {
            println!(
                "The migration now also drops these tables. `Migrate` must copy their rows, or they're lost: {}",
                written.added_tables.join(", ")
            );
        }
        if !written.removed_tables.is_empty() {
            println!(
                "The migration no longer drops these tables. Remove them from `Migrate`: {}",
                written.removed_tables.join(", ")
            );
        }
    }
    println!(
        "The module compiles the migration with the rest of its code. Fill in `Migrate`, \
         then publish the module to run it."
    );
}

/// The module to build: `--module-path`, else the configured module path of `database`,
/// else the default `spacetime publish` uses.
fn module_path(args: &ArgMatches, database: &str, no_config: bool) -> anyhow::Result<PathBuf> {
    if let Some(path) = args.get_one::<PathBuf>("module_path") {
        return Ok(path.clone());
    }
    if let Some((config_dir, path)) = configured_field(database, no_config, "module-path")? {
        return Ok(config_dir.join(path));
    }
    Ok(default_publish_module_path(&std::env::current_dir()?))
}

/// The string `field` of `database`'s target in `spacetime.json`, with the config's directory.
fn configured_field(database: &str, no_config: bool, field: &str) -> anyhow::Result<Option<(PathBuf, String)>> {
    if no_config {
        return Ok(None);
    }
    let Some(loaded) = find_and_load_with_env(None)? else {
        return Ok(None);
    };
    let value = loaded
        .config
        .collect_all_targets_with_inheritance()
        .into_iter()
        .filter(|target| target.fields.get("database").and_then(|v| v.as_str()) == Some(database))
        .find_map(|target| Some(target.fields.get(field)?.as_str()?.to_owned()));
    Ok(value.map(|value| (loaded.config_dir, value)))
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

    Ok(may_replace(&path, GENERATED_MIGRATION_MARKER, force)?.then_some(path))
}

/// Whether the generated file at `path` may be written: it doesn't exist, it starts with `marker`
/// because an earlier run wrote it, or the user agrees to replace it.
///
/// Fails instead of asking with `--yes` or without a terminal.
fn may_replace(path: &Path, marker: &str, force: bool) -> anyhow::Result<bool> {
    // Line by line, since an editor or Git may have changed the file's line endings.
    fn starts_with_lines(code: &str, marker: &str) -> bool {
        let mut lines = code.lines();
        marker
            .lines()
            .all(|line| lines.next().is_some_and(|l| l.starts_with(line)))
    }

    // A file from an earlier run holds nothing of the user's, so it's replaced freely.
    let is_generated = std::fs::read_to_string(path).is_ok_and(|code| starts_with_lines(&code, marker));
    if !path.exists() || is_generated {
        return Ok(true);
    }
    // Anything else may be the user's own work, so never replace it without asking.
    if force || !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "{} already exists. Delete it or pass --out to write the migration elsewhere.",
            path.display()
        );
    }
    YesOrNo::new(format!("{} already exists. Overwrite it?", path.display()))
        .force(false)
        .default(false)
        .prompt()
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
    use spacetimedb_codegen::OutputFile;

    /// A generated file is only replaced if an earlier run wrote it. With `--yes`, anything else
    /// stops the command and is left as it is.
    #[test]
    fn may_replace_only_generated_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Dropped.g.cs");
        assert!(may_replace(&path, GENERATED_DROPPED_HEADER, true).unwrap());

        std::fs::write(&path, format!("{GENERATED_DROPPED_HEADER} DO NOT MODIFY IT.\n")).unwrap();
        assert!(may_replace(&path, GENERATED_DROPPED_HEADER, true).unwrap());
        let crlf = format!("{GENERATED_DROPPED_HEADER} DO NOT MODIFY IT.\n").replace('\n', "\r\n");
        std::fs::write(&path, crlf).unwrap();
        assert!(may_replace(&path, GENERATED_DROPPED_HEADER, true).unwrap());

        std::fs::write(&path, "// Someone else's file.\n").unwrap();
        let error = may_replace(&path, GENERATED_DROPPED_HEADER, true).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "// Someone else's file.\n");
    }

    #[test]
    fn schema_without_accessor_names_is_refused_for_csharp() {
        let error = without_accessor_names(ModuleLanguage::Csharp).unwrap_err();
        assert!(error.to_string().contains("Update the server"), "{error:#}");
        without_accessor_names(ModuleLanguage::Rust).unwrap();
    }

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
        assert_eq!(unread_tables(code, ["apples", "pears", "type"].into_iter()), ["pears"]);
    }

    /// A C# migration whose `Dropped.g.cs` declares `tables`, as the generator writes them.
    fn migration(tables: &[&str]) -> Vec<MigrationFile> {
        let dropped = tables
            .iter()
            .map(|table| format!("        [SpacetimeDB.Table(Accessor = \"{table}\")]\n"))
            .collect();
        vec![
            MigrationFile {
                file: OutputFile {
                    filename: "Migrations/0123456789abcdef/Dropped.g.cs".into(),
                    code: dropped,
                },
                user_owned: false,
            },
            MigrationFile {
                file: OutputFile {
                    filename: "Migrations/0123456789abcdef/Migrate.cs".into(),
                    code: "// stub".into(),
                },
                user_owned: true,
            },
        ]
    }

    /// Regenerating rewrites `Dropped.g.cs`, keeps the user's `Migrate.cs`, and reports whether the
    /// dropped tables changed, and which tables `Migrate` now has to handle or no longer can.
    #[test]
    fn regenerating_a_csharp_migration_keeps_migrate_cs() {
        let module = tempfile::tempdir().unwrap();
        let folder = module.path().join("Migrations/0123456789abcdef");
        let dropped = folder.join("Dropped.g.cs");
        let migrate = folder.join("Migrate.cs");

        let first = write_csharp_migration(&folder, migration(&["apples", "pears"])).unwrap();
        assert_eq!(first.written, [dropped.clone(), migrate.clone()]);
        assert!(first.kept.is_empty());
        assert_eq!(std::fs::read_to_string(&migrate).unwrap(), "// stub");

        std::fs::write(&migrate, "// filled in").unwrap();
        let second = write_csharp_migration(&folder, migration(&["apples", "plums"])).unwrap();
        assert_eq!(second.written, [dropped.as_path()]);
        assert_eq!(second.kept, [migrate.as_path()]);
        assert_eq!(std::fs::read_to_string(&migrate).unwrap(), "// filled in");
        assert_eq!(
            declared_tables(&std::fs::read_to_string(&dropped).unwrap()),
            BTreeSet::from(["apples".to_owned(), "plums".to_owned()])
        );
        assert!(second.schema_changed);
        assert_eq!(second.added_tables, ["plums"]);
        assert_eq!(second.removed_tables, ["pears"]);

        let unchanged = write_csharp_migration(&folder, migration(&["apples", "plums"])).unwrap();
        assert!(!unchanged.schema_changed);

        // A dropped table changes again, with the same tables dropped.
        let mut files = migration(&["apples", "plums"]);
        files[0].file.code.push_str("        public ulong Weight;\n");
        let changed = write_csharp_migration(&folder, files).unwrap();
        assert!(changed.schema_changed);
        assert!(changed.added_tables.is_empty() && changed.removed_tables.is_empty());
    }
}
