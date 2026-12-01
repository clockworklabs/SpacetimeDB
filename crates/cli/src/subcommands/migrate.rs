//! `spacetime migrate`: tools for manual migrations.

use crate::api::ClientApi;
use crate::common_args;
use crate::config::Config;
use crate::spacetime_config::find_and_load_with_env;
use crate::subcommands::db_arg_resolution::{load_config_db_targets, resolve_database_arg};
use crate::subcommands::init::find_first_csproj;
use crate::subcommands::publish::default_publish_module_path;
use crate::subcommands::{build, generate};
use crate::util::{database_identity, detect_module_language, get_auth_header, ModuleLanguage, YesOrNo};
use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches};
use dialoguer::{theme::ColorfulTheme, Input};
use spacetimedb_codegen::csharp::{generate_migration_files, MigrationFile};
use spacetimedb_codegen::{DroppedSchema, Lang, Rust};
use spacetimedb_schema::def::ModuleDef;
use std::collections::BTreeSet;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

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
             For a Rust module, this is one file to add to the module. For a C# module, it's a \
             folder: `Dropped.g.cs` is rewritten every time, and `Migrate.cs` is only written if \
             it doesn't exist yet.",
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
                    "Where to write the migration, instead of asking. For a Rust module, a file, defaulting to \
                     `src/migration_<hash>.rs` in the module. For a C# module, a folder, defaulting to \
                     `Migrations/<hash>` in the module",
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
        let namespace = namespace
            .or_else(|| Some(format!("{}.Migrations", csharp_root_namespace(&module_path)?)))
            .unwrap_or_else(|| "Migrations".to_owned());
        let files = generate_migration_files(&dropped, &namespace);
        let folder = match args.get_one::<PathBuf>("out") {
            Some(folder) => folder.clone(),
            // `Migrations/<16 hex digits of the hash>`, where the files' names put them.
            None => module_path.join(Path::new(&files[0].file.filename).parent().unwrap()),
        };
        let written = write_csharp_migration(&folder, files)?;
        print_csharp_migration(&written);
        return Ok(());
    }

    let file = Rust.generate_migration(&dropped)?;

    let default_path = module_path.join("src").join(&file.filename);
    let Some(out_path) = choose_out_path(args, &default_path, force)? else {
        println!("Aborting");
        return Ok(());
    };
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out_path, file.code).with_context(|| format!("could not write {}", out_path.display()))?;

    let mod_name = out_path.file_stem().unwrap_or_default().to_string_lossy();
    println!("Wrote the migration to {}.", out_path.display());
    println!(
        "Add `mod {mod_name};` to your module, fill in its `migrate` function, \
         then publish the module to run it."
    );
    Ok(())
}

/// The module project's `RootNamespace`, as MSBuild evaluates it, if it's a valid C# namespace.
/// It defaults to the project's name, which may not be one (`sdk-test-cs`).
fn csharp_root_namespace(module_path: &Path) -> Option<String> {
    let csproj = find_first_csproj(module_path).ok()??;
    let output = duct::cmd!("dotnet", "msbuild", csproj, "-getProperty:RootNamespace")
        // `dotnet` picks its SDK from the `global.json` nearest the working directory.
        .dir(module_path)
        .stderr_null()
        .read()
        .ok()?;
    let root = output.trim();
    is_csharp_namespace(root).then(|| root.to_owned())
}

/// Whether `name` is dot-separated C# identifiers.
fn is_csharp_namespace(name: &str) -> bool {
    name.split('.').all(|identifier| {
        let mut chars = identifier.chars();
        chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
    })
}

/// What [`write_csharp_migration`] did.
struct WrittenCsharpMigration {
    /// The files that were written.
    written: Vec<PathBuf>,
    /// The user-owned files that already existed, and were left alone.
    kept: Vec<PathBuf>,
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
    // A kept `Migrate.cs` was written for the previous set of dropped tables.
    if !written.kept.is_empty() {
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

/// Where to write the migration: `--out`, else what the user enters, defaulting to `default_path`.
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
            .with_prompt("Where should the migration be written?")
            .default(default)
            .interact_text()?;
        PathBuf::from(entered)
    };

    if path.exists() {
        // An existing migration may have been filled in already, so never replace one without asking.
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
    use spacetimedb_codegen::OutputFile;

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

    /// Regenerating rewrites `Dropped.g.cs`, keeps the user's `Migrate.cs`, and reports the tables
    /// that `Migrate` now has to handle or no longer can.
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
        assert_eq!(second.added_tables, ["plums"]);
        assert_eq!(second.removed_tables, ["pears"]);
    }

    /// `RootNamespace` defaults to the project's name, which isn't always a valid namespace.
    #[test]
    fn csharp_root_namespaces() {
        assert!(is_csharp_namespace("StdbModule"));
        assert!(is_csharp_namespace("My.Module_2"));
        assert!(!is_csharp_namespace("sdk-test-cs"));
        assert!(!is_csharp_namespace("2Module"));
        assert!(!is_csharp_namespace(""));
    }
}
