#![warn(clippy::uninlined_format_args)]

use anyhow::Context;
use clap::parser::ValueSource;
use clap::Arg;
use clap::ArgAction::{Set, SetTrue};
use fs_err as fs;
use spacetimedb_codegen::{
    generate, generate_receiver_bindings, private_table_names, CodegenOptions, CodegenVisibility, Csharp,
    ImportExtension, Lang, OutputFile, ReceiverLanguage, Rust, TypeScript, UnrealCpp, AUTO_GENERATED_PREFIX,
};
use spacetimedb_lib::de::serde::DeserializeWrapper;
use spacetimedb_lib::RawModuleDef;
use spacetimedb_schema;
use spacetimedb_schema::def::ModuleDef;
use std::path::{Path, PathBuf};

use crate::api::{ClientApi, Connection};
use crate::common_args::parse_optional_dotnet_version;
use crate::spacetime_config::{
    find_and_load_with_env, CommandConfig, CommandSchema, CommandSchemaBuilder, Key, LoadedConfig, SpacetimeConfig,
};
use crate::tasks::csharp::dotnet_format;
use crate::tasks::rust::rustfmt;
use crate::util::{auth_header_from_saved_token, database_identity, detect_module_language, ModuleLanguage, YesOrNo};
use crate::Config;
use crate::{build, common_args};
use clap::builder::PossibleValue;
use convert_case::{Case, Casing};

use std::collections::{BTreeSet, HashMap};
use std::io::Read;

/// Build the CommandSchema for generate command configuration.
///
/// This schema is used to validate and merge values from both the config file
/// and CLI arguments, with CLI arguments taking precedence over config values.
fn build_generate_config_schema(command: &clap::Command) -> Result<CommandSchema, anyhow::Error> {
    CommandSchemaBuilder::new()
        .key(
            Key::new("language")
                .from_clap("lang")
                .required()
                .generate_entry_specific(),
        )
        .key(Key::new("out_dir").generate_entry_specific())
        .key(Key::new("uproject_dir").generate_entry_specific())
        .key(Key::new("module_path").module_specific())
        .key(Key::new("wasm_file").module_specific())
        .key(Key::new("js_file").module_specific())
        .key(Key::new("namespace").generate_entry_specific())
        .key(Key::new("unreal_module_name").generate_entry_specific())
        .key(Key::new("module_prefix").generate_entry_specific())
        .key(Key::new("import_extension").generate_entry_specific())
        .key(Key::new("build_options").module_specific())
        .key(Key::new("dotnet_version").module_specific())
        .key(Key::new("include_private"))
        .key(Key::new("bindings").generate_entry_specific())
        .key(Key::new("dependency_name").config_only().generate_entry_specific())
        .key(Key::new("sender_module_path").config_only().generate_entry_specific())
        .key(Key::new("published_database").config_only().generate_entry_specific())
        .key(Key::new("published_server").config_only().generate_entry_specific())
        .exclude("json_module")
        .exclude("force")
        .exclude("no_config")
        .exclude("env")
        .exclude("database")
        .build(command)
        .map_err(Into::into)
}

/// Get filtered generate configs based on CLI arguments.
///
/// Uses the database-centric model: collects all targets with inheritance,
/// filters by database name (glob), then collects generate entries from matched targets.
/// Deduplicates by (canonical_module_path, serialized_generate_entry).
fn get_filtered_generate_configs<'a>(
    spacetime_config: &SpacetimeConfig,
    command: &clap::Command,
    schema: &'a CommandSchema,
    args: &'a clap::ArgMatches,
) -> Result<Vec<CommandConfig<'a>>, anyhow::Error> {
    // Get all database targets from config with parent→child inheritance
    let all_targets = spacetime_config.collect_all_targets_with_inheritance();

    if all_targets.is_empty() {
        return Ok(vec![]);
    }

    // Filter by database name pattern (glob) if provided via CLI
    let filtered_targets = if let Some(cli_database) = args.get_one::<String>("database") {
        let pattern =
            glob::Pattern::new(cli_database).with_context(|| format!("Invalid glob pattern: {cli_database}"))?;

        let matched: Vec<_> = all_targets
            .iter()
            .filter(|target| {
                target
                    .fields
                    .get("database")
                    .and_then(|v| v.as_str())
                    .is_some_and(|db| pattern.matches(db))
            })
            .collect();

        if matched.is_empty() {
            anyhow::bail!(
                "No database target matches '{}'. Available databases: {}",
                cli_database,
                all_targets
                    .iter()
                    .filter_map(|t| t.fields.get("database").and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }

        matched
    } else {
        all_targets.iter().collect()
    };

    // Collect generate entries from matched targets, inheriting entity fields.
    // Also synthesize module-binding entries for receiver dependencies.
    // Deduplicate by (module_path, serialized_generate_entry).
    let mut seen = std::collections::HashSet::new();
    let mut generate_configs = Vec::new();

    for target in &filtered_targets {
        let module_path = target.fields.get("module-path").and_then(|v| v.as_str()).unwrap_or("");
        let entries = target
            .generate
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .cloned()
            .chain(dependency_generate_entries(target, &all_targets)?);

        for entry in entries {
            // Deduplicate: same module path + same generate entry config = generate once.
            let dedup_key = format!("{}:{}", module_path, serde_json::to_string(&entry).unwrap_or_default());
            if !seen.insert(dedup_key) {
                continue;
            }

            // Merge entity-level fields (module-path, etc.) with the generate entry.
            let mut merged = entry;
            // Inherit module-path from the target entity if the entry has no source of its own.
            if !has_module_source(&merged)
                && let Some(mp) = target.fields.get("module-path")
            {
                merged.insert("module-path".to_string(), mp.clone());
            }

            let command_config = CommandConfig::new(schema, merged, args)?;
            // Receiver language and output defaults will be resolved from the sender.
            if command_config.get_one::<BindingKind>("bindings")? != Some(BindingKind::Module) {
                command_config.validate()?;
            }
            generate_configs.push(command_config);
        }
    }

    if generate_configs.is_empty() {
        return Ok(vec![]);
    }

    // Validate generate-entry-specific flags when multiple entries
    schema.validate_no_generate_entry_specific_cli_args(command, args, generate_configs.len())?;

    // Also validate module-specific flags
    schema.validate_no_module_specific_cli_args_for_multiple_targets(
        command,
        args,
        generate_configs.len(),
        "generating for multiple targets",
        "Please specify a database name to select a single target, or remove these arguments.",
    )?;

    Ok(generate_configs)
}

pub(super) fn dependency_generate_entries(
    target: &crate::spacetime_config::FlatTarget,
    all_targets: &[crate::spacetime_config::FlatTarget],
) -> anyhow::Result<Vec<HashMap<String, serde_json::Value>>> {
    let Some(dependencies) = target.fields.get("dependencies") else {
        return Ok(vec![]);
    };
    let dependencies = dependencies
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("`dependencies` must be an array"))?;
    let sender_module_path = target
        .fields
        .get("module-path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("database dependencies require the sender to define `module-path`"))?;

    let mut names = BTreeSet::new();
    dependencies
        .iter()
        .map(|dependency| {
            if let Some(name) = dependency.get("name").and_then(|name| name.as_str()) {
                anyhow::ensure!(
                    names.insert(name),
                    "duplicate dependency name {name:?} in module {sender_module_path:?}"
                );
            }
            dependency_generate_entry(dependency, sender_module_path, all_targets)
        })
        .collect()
}

fn has_module_source(fields: &HashMap<String, serde_json::Value>) -> bool {
    [
        "module-path",
        "bin-path",
        "js-path",
        "wasm-file",
        "js-file",
        "published-database",
    ]
    .iter()
    .any(|key| fields.contains_key(*key))
}

fn get_module_source(fields: &HashMap<String, serde_json::Value>) -> Option<(&str, serde_json::Value)> {
    ["module-path", "bin-path", "js-path"]
        .into_iter()
        .find_map(|key| fields.get(key).cloned().map(|value| (key, value)))
}

/// Reject paths and other invalid identifiers before resolving sources or writing files.
fn validate_dependency_name(name: &str) -> anyhow::Result<()> {
    spacetimedb_schema::identifier::validate_identifier(name)
        .with_context(|| format!("invalid dependency name {name:?}"))
}

/// The C# namespace when none is configured. Module bindings get one namespace per dependency,
/// so two receivers' types never collide.
fn default_csharp_namespace(bindings: BindingKind, dependency_name: Option<&str>) -> String {
    match (bindings, dependency_name) {
        (BindingKind::Client, _) => "SpacetimeDB.Types".to_owned(),
        (BindingKind::Module, None) => "RemoteBindings".to_owned(),
        (BindingKind::Module, Some(name)) => format!("RemoteBindings.{}", name.to_case(Case::Pascal)),
    }
}

/// The C# source generator names `System.*` and `SpacetimeDB.*` types, and the bindings' own types,
/// by their full names without `global::`. Inside the bindings' namespace, a later part with one of
/// those first names would hide them, so `RemoteBindings.System` breaks the generated serializers.
fn validate_module_bindings_namespace(namespace: &str) -> anyhow::Result<()> {
    let mut parts = namespace.split('.');
    let first = parts.next().unwrap_or_default();
    if let Some(part) = parts.find(|part| ["System", "SpacetimeDB", first].contains(part)) {
        anyhow::bail!(
            "C# namespace `{namespace}` can't have a later part named `{part}`: it would hide the `{part}` namespace from generated code. Set another namespace with `namespace` in spacetime.json, or with `--namespace`"
        );
    }
    Ok(())
}

fn dependency_generate_entry(
    dependency: &serde_json::Value,
    sender_module_path: &str,
    all_targets: &[crate::spacetime_config::FlatTarget],
) -> anyhow::Result<HashMap<String, serde_json::Value>> {
    let dependency = dependency
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("dependency entries must be objects"))?;
    let name = dependency
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("dependency entries require `name`"))?;
    validate_dependency_name(name)?;

    let (source, build_options, dotnet_version) = if let Some(server) = dependency.get("server") {
        // `server` always selects a published database, even if a target in this config has the same name.
        let server = server
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("dependency `{name}`: `server` must be a string"))?;
        // A published database is not built, so the keys that locate or build a module don't apply.
        for key in ["module-path", "build-options", "dotnet-version"] {
            anyhow::ensure!(
                !dependency.contains_key(key),
                "dependency `{name}` sets both `server` and `{key}`; `server` names the server of a published `database`"
            );
        }
        let database = dependency
            .get("database")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("dependency `{name}` sets `server` but no `database`"))?;
        (
            vec![
                ("published-database", serde_json::json!(database)),
                ("published-server", serde_json::json!(server)),
            ],
            None,
            None,
        )
    } else if let Some(path) = dependency.get("module-path") {
        (
            vec![("module-path", path.clone())],
            dependency.get("build-options"),
            dependency.get("dotnet-version"),
        )
    } else if let Some(database) = dependency.get("database").and_then(|v| v.as_str()) {
        let receiver = all_targets
            .iter()
            .find(|target| target.fields.get("database").and_then(|v| v.as_str()) == Some(database))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "dependency `{name}` refers to database `{database}`, which is not defined in this spacetime.json. \
                     To use a database that is already published, also set `server`."
                )
            })?;
        let (key, value) = get_module_source(&receiver.fields).ok_or_else(|| {
            anyhow::anyhow!(
                "dependency `{name}` refers to database `{database}`, but that database has no module source"
            )
        })?;
        // Generate's config keys differ from the publish target's source keys.
        let key = match key {
            "bin-path" => "wasm-file",
            "js-path" => "js-file",
            key => key,
        };
        (
            vec![(key, value)],
            receiver.fields.get("build-options"),
            receiver.fields.get("dotnet-version"),
        )
    } else {
        anyhow::bail!("dependency `{name}` requires `database` or `module-path`");
    };

    let mut entry = HashMap::from([
        ("sender-module-path".to_string(), serde_json::json!(sender_module_path)),
        ("bindings".to_string(), serde_json::json!("module")),
        ("dependency-name".to_string(), serde_json::json!(name)),
    ]);
    entry.extend(source.into_iter().map(|(key, value)| (key.to_string(), value)));
    for (key, value) in [
        ("out-dir", dependency.get("out-dir")),
        ("namespace", dependency.get("namespace")),
        ("build-options", build_options),
        ("dotnet-version", dotnet_version),
    ] {
        if let Some(value) = value {
            entry.insert(key.to_string(), value.clone());
        }
    }
    Ok(entry)
}

pub fn cli() -> clap::Command {
    clap::Command::new("generate")
        .about("Generate client files for a spacetime module.")
        .override_usage("generate [DATABASE] --lang <LANG> [--module-path <DIR> | --bin-path <PATH> | --js-path <PATH>] [--out-dir <DIR> | --uproject-dir <DIR>] [--unreal-module-name <MODULE_NAME>] [OPTIONS]")
        .arg(
            Arg::new("database")
                .help("Database name or glob pattern to filter which databases to generate for"),
        )
        .arg(
            Arg::new("wasm_file")
                .value_parser(clap::value_parser!(PathBuf))
                .long("bin-path")
                .short('b')
                .group("source")
                .conflicts_with("module_path")
                .conflicts_with("build_options")
                .help("The system path (absolute or relative) to the compiled wasm binary we should inspect"),
        )
        .arg(
            Arg::new("js_file")
                .value_parser(clap::value_parser!(PathBuf))
                .long("js-path")
                .short('j')
                .group("source")
                .conflicts_with("module_path")
                .conflicts_with("build_options")
                .help("The system path (absolute or relative) to the bundled javascript file we should inspect"),
        )
        .arg(
            Arg::new("module_path")
                .value_parser(clap::value_parser!(PathBuf))
                .long("module-path")
                .short('p')
                .group("source")
                .help("The system path (absolute or relative) to the module project. Defaults to spacetimedb/ subdirectory, then current directory."),
        )
        .arg(
            Arg::new("json_module")
                .hide(true)
                .num_args(0..=1)
                .value_parser(clap::value_parser!(PathBuf))
                .long("module-def")
                .group("source")
                .help("Generate from a ModuleDef encoded as json"),
        )
        .arg(
            Arg::new("out_dir")
                .value_parser(clap::value_parser!(PathBuf))
                .long("out-dir")
                .short('o')
                .help("The system path (absolute or relative) to the generate output directory"),
        )
        .arg(
            Arg::new("uproject_dir")
                .value_parser(clap::value_parser!(PathBuf))
                .long("uproject-dir")
                .help("Path to the Unreal project directory, replaces --out-dir for Unreal generation (only used with --lang unrealcpp)")
        )
        .arg(
            Arg::new("namespace")
                .long("namespace")
                .help("The namespace that should be used (only used with --lang csharp). Defaults to SpacetimeDB.Types for client bindings, and for module bindings to RemoteBindings followed by the dependency name in PascalCase"),
        )
        .arg(
            Arg::new("unreal_module_name")
                .long("unreal-module-name")
                .alias("module-name")
                .help("The module name that should be used for DLL export macros (required for lang unrealcpp)")
        )
        .arg(
            Arg::new("module_prefix")
                .long("module-prefix")
                .help("The module prefix to use for generated types (only used with --lang unrealcpp)")
        )
        .arg(
            Arg::new("import_extension")
                .long("import-extension")
                .value_parser(["none", "js", "ts"])
                .help("The extension TypeScript bindings add to their imports of each other: `none` (the default) for bundlers, `js` for `moduleResolution: \"nodenext\"`, `ts` for runtimes that run TypeScript directly (only used with --lang typescript)"),
        )
        .arg(
            Arg::new("lang")
                .long("lang")
                .short('l')
                .value_parser(clap::value_parser!(Language))
                .help("The language to generate"),
        )
        .arg(
            Arg::new("bindings")
                .long("bindings")
                .value_parser(clap::value_parser!(BindingKind))
                .default_value("client")
                .help("The kind of bindings to generate (client applications or inter-database module calls)"),
        )
        .arg(
            Arg::new("build_options")
                .long("build-options")
                .alias("build-opts")
                .action(Set)
                .default_value("")
                .help("Options to pass to the build command, for example --build-options='--lint-dir='"),
        )
        .arg(
            common_args::dotnet_version()
                .conflicts_with("wasm_file")
                .conflicts_with("js_file"),
        )
        .arg(
            Arg::new("include_private")
                .long("include-private")
                .action(SetTrue)
                .default_value("false")
                .help("Include private tables and functions in generated code (types are always included)."),
        )
        .arg(common_args::yes())
        .arg(
            Arg::new("no_config")
                .long("no-config")
                .action(SetTrue)
                .help("Ignore spacetime.json configuration")
        )
        .arg(
            Arg::new("env")
                .long("env")
                .value_name("ENV")
                .action(Set)
                .help("Environment name for config file layering (e.g., dev, staging)")
        )
        .after_help("Run `spacetime help generate` for more detailed information.")
}

pub async fn exec(config: Config, args: &clap::ArgMatches) -> anyhow::Result<()> {
    exec_ex(config, args, extract_descriptions, false, None).await
}

#[derive(Debug, Clone)]
pub struct GenerateRunConfig {
    pub project_path: PathBuf,
    pub wasm_file: Option<PathBuf>,
    pub js_file: Option<PathBuf>,
    pub lang: Language,
    pub namespace: String,
    pub module_name: Option<String>,
    pub module_prefix: Option<String>,
    pub build_options: String,
    pub dotnet_version: Option<u8>,
    pub out_dir: PathBuf,
    pub include_private: bool,
    pub import_extension: Option<ImportExtension>,
    pub bindings: BindingKind,
    pub dependency_name: Option<String>,
    /// Fetch the schema of this published database instead of reading or building a module.
    pub published: Option<PublishedDatabase>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PublishedDatabase {
    pub database: String,
    pub server: String,
}

fn prepare_generate_run_configs<'a>(
    generate_configs: Vec<CommandConfig<'a>>,
    _using_config: bool,
    config_dir: Option<&Path>,
) -> anyhow::Result<Vec<GenerateRunConfig>> {
    let mut runs = Vec::with_capacity(generate_configs.len());

    for command_config in generate_configs {
        let bindings = command_config.get_one::<BindingKind>("bindings")?.unwrap_or_default();
        let project_path = command_config
            .get_resolved_path("module_path", config_dir)?
            .unwrap_or_else(|| {
                config_dir
                    .map(|d| d.join("spacetimedb"))
                    .unwrap_or_else(|| PathBuf::from("spacetimedb"))
            });

        let wasm_file = command_config.get_resolved_path("wasm_file", config_dir)?;
        let js_file = command_config.get_resolved_path("js_file", config_dir)?;
        let sender_module_path = command_config.get_resolved_path("sender_module_path", config_dir)?;
        let dependency_name = command_config.get_one::<String>("dependency_name")?;
        if let Some(name) = &dependency_name {
            validate_dependency_name(name)?;
        }
        let published = match (
            command_config.get_one::<String>("published_database")?,
            command_config.get_one::<String>("published_server")?,
        ) {
            (Some(database), Some(server)) => Some(PublishedDatabase { database, server }),
            (None, None) => None,
            _ => anyhow::bail!("`published-database` and `published-server` must be set together"),
        };
        let requested_lang = command_config.get_one::<Language>("language")?;
        let namespace = command_config.get_one::<String>("namespace")?;
        let module_name = command_config.get_one::<String>("unreal_module_name")?;
        let module_prefix = command_config.get_one::<String>("module_prefix")?;
        let build_options = command_config
            .get_one::<String>("build_options")?
            .unwrap_or_else(String::new);
        let dotnet_version = if command_config.is_from_cli("dotnet_version") {
            command_config.get_one::<u8>("dotnet_version")?
        } else {
            let dotnet_version = command_config.get_one::<String>("dotnet_version")?;
            parse_optional_dotnet_version(dotnet_version.as_deref())?
        };

        if bindings == BindingKind::Module && requested_lang == Some(Language::UnrealCpp) {
            anyhow::bail!("Unreal C++ is a client binding target; use --lang cpp for module bindings");
        }
        if bindings == BindingKind::Client && requested_lang == Some(Language::Cpp) {
            anyhow::bail!("--lang cpp requires --bindings module; use --lang unrealcpp for Unreal client bindings");
        }

        // Validate Unreal-specific args first to preserve focused errors for this mode.
        if requested_lang == Some(Language::UnrealCpp) {
            if command_config.get_one::<PathBuf>("uproject_dir")?.is_none() {
                return Err(anyhow::anyhow!("--uproject-dir is required for --lang unrealcpp"));
            }
            if module_name.is_none() {
                return Err(anyhow::anyhow!("--unreal-module-name is required for --lang unrealcpp"));
            }
        }

        // A published database's schema comes from its server, so a module source would be ignored.
        if let Some(PublishedDatabase { database, .. }) = &published {
            anyhow::ensure!(
                wasm_file.is_none() && js_file.is_none() && !command_config.is_from_cli("module_path"),
                "`{database}` is a published database, so its schema is fetched from its server; \
                 --module-path, --bin-path and --js-path can't be used with it"
            );
        }

        // Validate module source path for source-based generation.
        if published.is_none() && wasm_file.is_none() && js_file.is_none() && !project_path.is_dir() {
            anyhow::bail!(
                "Could not find module source at '{}'. \
                 If this is not correct, pass --module-path or add module-path in spacetime.json. \
                 You can also pass --bin-path/--js-path to generate without building from source.",
                project_path.display()
            );
        }

        let lang = match requested_lang {
            Some(lang) => lang,
            None if bindings == BindingKind::Module => {
                let sender_dir = sender_module_path
                    .as_deref()
                    .unwrap_or(config_dir.unwrap_or_else(|| Path::new(".")));
                match detect_module_language(sender_dir)? {
                    ModuleLanguage::Rust => Language::Rust,
                    ModuleLanguage::Javascript => Language::TypeScript,
                    ModuleLanguage::Csharp => Language::Csharp,
                    ModuleLanguage::Cpp => Language::Cpp,
                }
            }
            None => {
                let client_project_dir = config_dir.unwrap_or_else(|| Path::new("."));
                let detected = detect_default_language(client_project_dir)?;
                println!(
                    "Detected client language '{}' from '{}'. If this is not correct, pass --lang or add a generate target in spacetime.json.",
                    language_cli_name(detected),
                    client_project_dir.display()
                );
                detected
            }
        };

        // A `--namespace` from the command line is rejected for other languages when the run starts.
        if let Some(name) = &dependency_name
            && namespace.is_some()
            && !command_config.is_from_cli("namespace")
            && lang != Language::Csharp
        {
            anyhow::bail!("dependency `{name}` sets `namespace`, which only C# modules support");
        }
        let namespace = namespace.unwrap_or_else(|| default_csharp_namespace(bindings, dependency_name.as_deref()));
        if lang == Language::Csharp && bindings == BindingKind::Module {
            validate_module_bindings_namespace(&namespace)?;
        }

        let out_dir = if bindings == BindingKind::Module {
            let default_dir = match lang {
                Language::Rust | Language::TypeScript => "src/remote_bindings",
                Language::Csharp | Language::Cpp => "remote_bindings",
                Language::UnrealCpp => unreachable!("Unreal module bindings rejected above"),
            };
            command_config
                .get_resolved_path("out_dir", config_dir)?
                .unwrap_or_else(|| {
                    sender_module_path
                        .as_deref()
                        .unwrap_or(config_dir.unwrap_or_else(|| Path::new(".")))
                        .join(default_dir)
                })
        } else {
            command_config
                .get_resolved_path("out_dir", config_dir)?
                .or_else(|| {
                    command_config
                        .get_resolved_path("uproject_dir", config_dir)
                        .ok()
                        .flatten()
                })
                .or_else(|| default_out_dir_for_language(lang).map(|p| config_dir.map(|d| d.join(&p)).unwrap_or(p)))
                .ok_or_else(|| anyhow::anyhow!("Either --out-dir or --uproject-dir is required"))?
        };

        let include_private = command_config.get_one::<bool>("include_private")?.unwrap_or(false);
        let import_extension = command_config
            .get_one::<String>("import_extension")?
            .map(|ext| match ext.as_str() {
                "none" => Ok(ImportExtension::None),
                "js" => Ok(ImportExtension::Js),
                "ts" => Ok(ImportExtension::Ts),
                other => Err(anyhow::anyhow!(
                    "Unknown import extension {other:?}: use none, js or ts"
                )),
            })
            .transpose()?;

        runs.push(GenerateRunConfig {
            project_path,
            wasm_file,
            js_file,
            lang,
            namespace,
            module_name,
            module_prefix,
            build_options,
            dotnet_version,
            out_dir,
            include_private,
            import_extension,
            bindings,
            dependency_name,
            published,
        });
    }

    Ok(runs)
}

fn detect_default_language(client_project_dir: &Path) -> anyhow::Result<Language> {
    if client_project_dir.join("package.json").exists() {
        return Ok(Language::TypeScript);
    }
    if client_project_dir.join("Cargo.toml").exists() {
        return Ok(Language::Rust);
    }
    if let Ok(entries) = fs::read_dir(client_project_dir)
        && entries
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|e| e == "csproj"))
    {
        return Ok(Language::Csharp);
    }

    anyhow::bail!(
        "Could not auto-detect client language from '{}'. \
         If this is not correct, pass --lang or add a generate target in spacetime.json.",
        client_project_dir.display()
    );
}

fn language_cli_name(lang: Language) -> &'static str {
    match lang {
        Language::Rust => "rust",
        Language::Csharp => "csharp",
        Language::TypeScript => "typescript",
        Language::UnrealCpp => "unrealcpp",
        Language::Cpp => "cpp",
    }
}

pub fn default_out_dir_for_language(lang: Language) -> Option<PathBuf> {
    match lang {
        Language::Rust | Language::TypeScript => Some(PathBuf::from("src/module_bindings")),
        Language::Csharp => Some(PathBuf::from("module_bindings")),
        Language::UnrealCpp | Language::Cpp => None,
    }
}

pub fn resolve_language(module_path: &Path, requested: Option<Language>) -> anyhow::Result<Language> {
    match requested {
        Some(lang) => Ok(lang),
        None => detect_default_language(module_path),
    }
}

pub fn build_generate_entry(
    module_path: Option<&Path>,
    language: Option<Language>,
    out_dir: Option<&Path>,
) -> HashMap<String, serde_json::Value> {
    let mut entry = HashMap::new();
    if let Some(lang) = language {
        entry.insert("language".to_string(), serde_json::json!(language_cli_name(lang)));
    }
    if let Some(path) = module_path {
        entry.insert("module-path".to_string(), serde_json::json!(path));
    }
    if let Some(path) = out_dir {
        entry.insert("out-dir".to_string(), serde_json::json!(path));
    }
    entry
}

fn generate_dependency_module_files(files: Vec<OutputFile>, dependency_name: &str) -> Vec<OutputFile> {
    files
        .into_iter()
        .map(|OutputFile { filename, code }| {
            let filename = format!("{dependency_name}/{filename}");
            OutputFile { filename, code }
        })
        .collect()
}

fn write_remote_bindings_mod(out_dir: &Path, dependency_name: &str) -> anyhow::Result<()> {
    fs::create_dir_all(out_dir)?;
    let path = out_dir.join("mod.rs");
    let module_decl = format!("pub mod {dependency_name};");

    let mut module_decls = if path.exists() {
        fs::read_to_string(&path)?
            .lines()
            .filter(|line| line.starts_with("pub mod "))
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    if !module_decls.iter().any(|line| line == &module_decl) {
        module_decls.push(module_decl);
        module_decls.sort();
    }

    let mut lines = vec![
        AUTO_GENERATED_PREFIX.to_string(),
        "// WILL NOT BE SAVED. MODIFY DEPENDENCIES IN SPACETIME.JSON INSTEAD.".to_string(),
        String::new(),
        "#![allow(unused, clippy::all)]".to_string(),
        String::new(),
    ];
    lines.extend(module_decls);

    let code = format!("{}\n", lines.join("\n"));
    if !path.exists() || fs::read_to_string(&path)? != code {
        println!("Writing file {}", path.display());
        fs::write(path, code)?;
    }
    Ok(())
}

/// How long to wait for a published database's identity and schema, so that an unreachable
/// server fails `generate` (and each `dev` rebuild) instead of stalling it.
const PUBLISHED_SCHEMA_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Fetch the schema of a published database from its server's `schema` endpoint.
///
/// The request is anonymous: the endpoint does not check ownership, and the saved login
/// token should not be sent to every server a dependency names.
async fn fetch_published_module_def(
    config: &Config,
    published: &PublishedDatabase,
    dependency_name: Option<&str>,
) -> anyhow::Result<ModuleDef> {
    let PublishedDatabase { database, server } = published;
    let label = dependency_name
        .map(|name| format!("dependency `{name}`: "))
        .unwrap_or_default();
    let host = config
        .get_host_url(Some(server))
        .with_context(|| format!("{label}unknown server `{server}`"))?;
    let fetch = async {
        let database_identity = database_identity(config, database, Some(server))
            .await
            .with_context(|| format!("{label}could not find database `{database}` on {host} (server `{server}`)"))?;
        println!("Fetching the schema of {database} ({database_identity}) from {host}");
        let api = ClientApi::new(Connection {
            host: host.clone(),
            database_identity,
            database: database.clone(),
            auth_header: auth_header_from_saved_token(config, true),
        });
        api.module_def()
            .await
            .with_context(|| format!("{label}could not fetch the schema of `{database}` from {host}"))
    };
    let module_def = tokio::time::timeout(PUBLISHED_SCHEMA_TIMEOUT, fetch)
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "{label}timed out after {}s fetching the schema of `{database}` from {host}",
                PUBLISHED_SCHEMA_TIMEOUT.as_secs()
            )
        })??;
    module_def
        .try_into()
        .with_context(|| format!("{label}the schema of `{database}` from {host} is invalid"))
}

pub async fn run_prepared_generate_configs(
    config: &Config,
    run_configs: Vec<GenerateRunConfig>,
    extract_descriptions: ExtractDescriptions,
    json_module: Option<Vec<PathBuf>>,
    force: bool,
    namespace_from_cli: bool,
) -> anyhow::Result<()> {
    for run in run_configs {
        let source = match &run.published {
            Some(PublishedDatabase { database, server }) => format!("database {database} on {server}"),
            None => format!("module {}", run.project_path.display()),
        };
        println!(
            "Generating {} {} bindings for {source}",
            run.lang.display_name(),
            run.bindings.display_name(),
        );

        if namespace_from_cli && run.lang != Language::Csharp {
            return Err(anyhow::anyhow!("--namespace is only supported with --lang csharp"));
        }
        if run.import_extension.is_some() && run.lang != Language::TypeScript {
            return Err(anyhow::anyhow!(
                "--import-extension is only supported with --lang typescript"
            ));
        }

        let module: ModuleDef = if let Some(paths) = &json_module {
            let DeserializeWrapper::<RawModuleDef>(module) = if let Some(path) = paths.first() {
                serde_json::from_slice(&fs::read(path)?)?
            } else {
                serde_json::from_reader(std::io::stdin().lock())?
            };
            module.try_into()?
        } else if let Some(published) = &run.published {
            fetch_published_module_def(config, published, run.dependency_name.as_deref()).await?
        } else {
            let path = if let Some(path) = &run.wasm_file {
                println!("Skipping build. Instead we are inspecting {}", path.display());
                path.clone()
            } else if let Some(path) = &run.js_file {
                println!("Skipping build. Instead we are inspecting {}", path.display());
                path.clone()
            } else {
                let (path, _) =
                    build::exec_with_argstring(&run.project_path, &run.build_options, false, run.dotnet_version)
                        .await?;
                path
            };
            let spinner = indicatif::ProgressBar::new_spinner();
            spinner.enable_steady_tick(std::time::Duration::from_millis(60));
            spinner.set_message(format!("Extracting schema from {}...", path.display()));
            extract_descriptions(&path).context("could not extract schema")?
        };

        let mut paths = BTreeSet::new();
        let private_tables = private_table_names(&module);
        if !private_tables.is_empty() && !run.include_private {
            println!("Skipping private tables during codegen: {}.", private_tables.join(", "));
        }
        let mut options = CodegenOptions::default();
        if run.include_private {
            options.visibility = CodegenVisibility::IncludePrivate;
        }

        let generated_files = if run.bindings == BindingKind::Module {
            let lang = match run.lang {
                Language::Rust => ReceiverLanguage::Rust,
                Language::TypeScript => ReceiverLanguage::TypeScript,
                Language::Csharp => ReceiverLanguage::Csharp {
                    namespace: &run.namespace,
                },
                Language::Cpp => ReceiverLanguage::Cpp,
                Language::UnrealCpp => anyhow::bail!("Unreal C++ is a client binding target"),
            };
            let files = generate_receiver_bindings(&module, lang, run.dependency_name.as_deref())?;
            if run.lang == Language::Rust
                && let Some(name) = &run.dependency_name
            {
                write_remote_bindings_mod(&run.out_dir, name)?;
            }

            if let Some(name) = &run.dependency_name {
                generate_dependency_module_files(files, name)
            } else {
                files
            }
        } else {
            let csharp_lang;
            let unreal_cpp_lang;
            let typescript_lang;
            let gen_lang = match run.lang {
                Language::Csharp => {
                    csharp_lang = Csharp {
                        namespace: &run.namespace,
                    };
                    &csharp_lang as &dyn Lang
                }
                Language::UnrealCpp => {
                    unreal_cpp_lang = UnrealCpp {
                        module_name: run.module_name.as_ref().unwrap(),
                        uproject_dir: &run.out_dir,
                        module_prefix: run.module_prefix.as_deref().unwrap_or(""),
                    };
                    &unreal_cpp_lang as &dyn Lang
                }
                Language::Rust => &Rust,
                Language::TypeScript => {
                    typescript_lang = TypeScript {
                        import_extension: run.import_extension.unwrap_or_default(),
                    };
                    &typescript_lang as &dyn Lang
                }
                Language::Cpp => {
                    anyhow::bail!("C++ client bindings are not supported; use --lang unrealcpp for Unreal")
                }
            };
            generate(&module, gen_lang, &options)
        };

        fs::create_dir_all(&run.out_dir)?;
        for OutputFile { filename, code } in generated_files {
            let fname = Path::new(&filename);
            if let Some(parent) = fname.parent().filter(|p| !p.as_os_str().is_empty()) {
                println!("Creating directory {}", run.out_dir.join(parent).display());
                fs::create_dir_all(run.out_dir.join(parent))?;
            }
            let path = run.out_dir.join(fname);
            if !path.exists() || fs::read_to_string(&path)? != code {
                println!("Writing file {}", path.display());
                fs::write(&path, code)?;
            }
            paths.insert(path);
        }

        let cleanup_root = match (run.bindings, &run.dependency_name, run.lang) {
            (BindingKind::Module, Some(name), _) => run.out_dir.join(name),
            (_, _, Language::UnrealCpp) => run.out_dir.join("Source").join(run.module_name.as_ref().unwrap()),
            _ => run.out_dir.clone(),
        };

        let mut auto_generated_buf: [u8; AUTO_GENERATED_PREFIX.len()] = [0; AUTO_GENERATED_PREFIX.len()];
        let files_to_delete = walkdir::WalkDir::new(&cleanup_root)
            .into_iter()
            .map(|entry_result| {
                let entry = entry_result?;
                if !entry.file_type().is_file() {
                    return Ok(None);
                }
                let path = entry.into_path();
                if paths.contains(&path) {
                    return Ok(None);
                }
                let mut file = fs::File::open(&path)?;
                Ok(match file.read_exact(&mut auto_generated_buf) {
                    Ok(()) => (auto_generated_buf == AUTO_GENERATED_PREFIX.as_bytes()).then_some(path),
                    Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => None,
                    Err(err) => return Err(err.into()),
                })
            })
            .filter_map(Result::transpose)
            .collect::<anyhow::Result<Vec<_>>>()?;

        if !files_to_delete.is_empty() {
            println!("The following files were not generated by this command and will be deleted:");
            for path in &files_to_delete {
                println!("  {}", path.to_str().unwrap());
            }

            if YesOrNo::new("Are you sure you want to delete these files?")
                .force(force)
                .default(false)
                .prompt()?
            {
                for path in files_to_delete {
                    fs::remove_file(path)?;
                }
                println!("Files deleted successfully.");
            } else {
                println!("Files not deleted.");
            }
        }

        if let Err(err) = run.lang.format_files(&run.out_dir, paths) {
            eprintln!("Could not format generated files: {err}");
        }

        println!("Generate finished successfully.");
    }

    Ok(())
}

/// Like `exec`, but lets you specify a custom a function to extract a schema from a file.
pub async fn exec_ex(
    config: Config,
    args: &clap::ArgMatches,
    extract_descriptions: ExtractDescriptions,
    quiet_config: bool,
    pre_loaded_config: Option<&LoadedConfig>,
) -> anyhow::Result<()> {
    // Build schema
    let cmd = cli();
    let schema = build_generate_config_schema(&cmd)?;

    let no_config = args.get_flag("no_config");
    let env = args.get_one::<String>("env").map(|s| s.as_str());

    // Get generate configs (from spacetime.json or empty)
    let owned_loaded;
    let loaded_config_ref = if no_config {
        None
    } else if let Some(pre) = pre_loaded_config {
        Some(pre)
    } else {
        owned_loaded = find_and_load_with_env(env)?;
        owned_loaded.as_ref().inspect(|loaded| {
            if !quiet_config {
                for path in &loaded.loaded_files {
                    println!("Using configuration from {}", path.display());
                }
            }
        })
    };
    let (using_config, generate_configs) = if let Some(loaded) = loaded_config_ref {
        let filtered = get_filtered_generate_configs(&loaded.config, &cmd, &schema, args)?;
        if filtered.is_empty() {
            (false, vec![CommandConfig::new(&schema, HashMap::new(), args)?])
        } else {
            (true, filtered)
        }
    } else {
        (false, vec![CommandConfig::new(&schema, HashMap::new(), args)?])
    };

    let config_dir = loaded_config_ref.map(|lc| lc.config_dir.as_path());
    let run_configs = prepare_generate_run_configs(generate_configs, using_config, config_dir)?;
    let json_module = args
        .get_many::<PathBuf>("json_module")
        .map(|vals| vals.cloned().collect::<Vec<_>>());
    let force = args.get_flag("force");
    let namespace_from_cli = args.value_source("namespace") == Some(ValueSource::CommandLine);

    run_prepared_generate_configs(
        &config,
        run_configs,
        extract_descriptions,
        json_module,
        force,
        namespace_from_cli,
    )
    .await
}

/// Execute generate from explicit entries without parsing generate CLI arguments
/// or loading any config files from disk.
pub async fn exec_from_entries(
    config: &Config,
    entries: Vec<HashMap<String, serde_json::Value>>,
    extract_descriptions: ExtractDescriptions,
    force: bool,
    config_dir: Option<&Path>,
) -> anyhow::Result<()> {
    let cmd = cli();
    let schema = build_generate_config_schema(&cmd)?;
    let empty_matches = cmd.get_matches_from(vec!["generate"]);

    let generate_configs: Vec<CommandConfig> = entries
        .into_iter()
        .map(|entry| {
            let command_config = CommandConfig::new(&schema, entry, &empty_matches)?;
            // Receiver language and output defaults will be resolved from the sender.
            if command_config.get_one::<BindingKind>("bindings")? != Some(BindingKind::Module) {
                command_config.validate()?;
            }
            Ok(command_config)
        })
        .collect::<Result<Vec<_>, anyhow::Error>>()?;

    let run_configs = prepare_generate_run_configs(generate_configs, true, config_dir)?;
    run_prepared_generate_configs(config, run_configs, extract_descriptions, None, force, false).await
}

#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BindingKind {
    #[default]
    Client,
    Module,
}

impl clap::ValueEnum for BindingKind {
    fn value_variants<'a>() -> &'a [Self] {
        &[Self::Client, Self::Module]
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(match self {
            Self::Client => PossibleValue::new("client"),
            Self::Module => PossibleValue::new("module"),
        })
    }
}

impl BindingKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            BindingKind::Client => "client",
            BindingKind::Module => "module",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Csharp,
    TypeScript,
    Rust,
    #[serde(alias = "c++", alias = "cxx")]
    Cpp,
    #[serde(alias = "uecpp", alias = "ue5cpp", alias = "unreal")]
    UnrealCpp,
}

impl clap::ValueEnum for Language {
    fn value_variants<'a>() -> &'a [Self] {
        &[Self::Csharp, Self::TypeScript, Self::Rust, Self::Cpp, Self::UnrealCpp]
    }
    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(match self {
            Self::Csharp => clap::builder::PossibleValue::new("csharp").aliases(["c#", "cs"]),
            Self::TypeScript => clap::builder::PossibleValue::new("typescript").aliases(["ts", "TS"]),
            Self::Rust => clap::builder::PossibleValue::new("rust").aliases(["rs", "RS"]),
            Self::Cpp => PossibleValue::new("cpp").aliases(["c++", "cxx"]),
            Self::UnrealCpp => PossibleValue::new("unrealcpp").aliases(["uecpp", "ue5cpp", "unreal"]),
        })
    }
}

impl Language {
    /// Returns the display name for the language
    pub fn display_name(&self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Csharp => "C#",
            Language::TypeScript => "TypeScript",
            Language::UnrealCpp => "Unreal C++",
            Language::Cpp => "C++",
        }
    }

    fn format_files(&self, project_dir: &Path, generated_files: BTreeSet<PathBuf>) -> anyhow::Result<()> {
        match self {
            Language::Rust => rustfmt(generated_files)?,
            Language::Csharp => dotnet_format(project_dir, generated_files)?,
            Language::TypeScript => {
                // TODO: implement formatting.
            }
            Language::UnrealCpp | Language::Cpp => {
                // TODO: implement formatting.
            }
        }

        Ok(())
    }
}

pub type ExtractDescriptions = fn(&Path) -> anyhow::Result<ModuleDef>;
pub fn extract_descriptions(wasm_file: &Path) -> anyhow::Result<ModuleDef> {
    crate::schema_extract::from_path(wasm_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spacetime_config::*;
    use std::collections::HashMap;

    /// Helper to build a SpacetimeConfig with generate entries (database-centric)
    fn make_gen_config(
        fields: HashMap<String, serde_json::Value>,
        generate: Vec<HashMap<String, serde_json::Value>>,
    ) -> SpacetimeConfig {
        SpacetimeConfig {
            generate: Some(generate),
            additional_fields: fields,
            ..Default::default()
        }
    }

    #[test]
    fn test_filter_by_database_name() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let mut db1_fields = HashMap::new();
        db1_fields.insert("database".to_string(), serde_json::json!("db1"));
        db1_fields.insert("module-path".to_string(), serde_json::json!("./module1"));

        let gen1 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out1"));
            m
        };

        let mut db2_fields = HashMap::new();
        db2_fields.insert("database".to_string(), serde_json::json!("db2"));
        db2_fields.insert("module-path".to_string(), serde_json::json!("./module2"));

        let gen2 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("typescript"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out2"));
            m
        };

        let spacetime_config = SpacetimeConfig {
            children: Some(vec![
                make_gen_config(db1_fields, vec![gen1]),
                make_gen_config(db2_fields, vec![gen2]),
            ]),
            ..Default::default()
        };

        // Filter by db1
        let matches = cmd.clone().get_matches_from(vec!["generate", "db1"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        assert_eq!(filtered.len(), 1, "Should only match db1's generate entry");
    }

    #[test]
    fn test_no_filter_returns_all_generate_entries() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let mut fields = HashMap::new();
        fields.insert("module-path".to_string(), serde_json::json!("./module"));

        let gen1 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out1"));
            m
        };
        let gen2 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("typescript"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out2"));
            m
        };

        let spacetime_config = make_gen_config(fields, vec![gen1, gen2]);

        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        assert_eq!(filtered.len(), 2);
    }

    #[test]
    fn test_generate_entry_inherits_module_path_from_parent() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let mut parent_fields = HashMap::new();
        parent_fields.insert("module-path".to_string(), serde_json::json!("./server"));

        let mut child_fields = HashMap::new();
        child_fields.insert("database".to_string(), serde_json::json!("my-db"));

        let r#gen = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out"));
            m
        };

        let spacetime_config = SpacetimeConfig {
            additional_fields: parent_fields,
            children: Some(vec![make_gen_config(child_fields, vec![r#gen])]),
            ..Default::default()
        };

        let matches = cmd.clone().get_matches_from(vec!["generate", "my-db"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        assert_eq!(filtered.len(), 1);
        // module_path should be inherited from parent
        assert_eq!(
            filtered[0].get_one::<PathBuf>("module_path").unwrap(),
            Some(PathBuf::from("./server"))
        );
    }

    #[test]
    fn test_generate_deduplication() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let r#gen = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("typescript"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out"));
            m
        };

        let mut parent_fields = HashMap::new();
        parent_fields.insert("module-path".to_string(), serde_json::json!("./server"));

        let spacetime_config = SpacetimeConfig {
            additional_fields: parent_fields,
            generate: Some(vec![r#gen]),
            children: Some(vec![
                {
                    let mut f = HashMap::new();
                    f.insert("database".to_string(), serde_json::json!("region-1"));
                    SpacetimeConfig {
                        additional_fields: f,
                        ..Default::default()
                    }
                },
                {
                    let mut f = HashMap::new();
                    f.insert("database".to_string(), serde_json::json!("region-2"));
                    SpacetimeConfig {
                        additional_fields: f,
                        ..Default::default()
                    }
                },
            ]),
            ..Default::default()
        };

        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        // Same module-path + same generate entry = deduplicated
        assert_eq!(
            filtered.len(),
            1,
            "Expected deduplication: same module + same generate config = generate once"
        );
    }

    #[test]
    fn test_dependencies_generate_module_bindings_entries() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let spacetime_config: SpacetimeConfig = json5::from_str(
            r#"{
                database: "game",
                "module-path": "./game",
                "build-options": "--sender-only",
                "dotnet-version": "8",
                dependencies: [
                    {
                        name: "inventory",
                        "module-path": "./inventory",
                        "build-options": "--features inventory",
                        "dotnet-version": "9",
                    },
                    {
                        name: "auth",
                        "module-path": "./auth",
                    },
                ],
                children: [
                    {
                        database: "game-world",
                        "module-path": "./game_world",
                        "build-options": "--features world",
                        "dotnet-version": "10",
                    },
                    {
                        database: "lobby",
                        "module-path": "./lobby",
                        dependencies: [
                            {
                                name: "game_world",
                                database: "game-world",
                            },
                            {
                                name: "auth",
                                "module-path": "./auth",
                                "out-dir": "./lobby/src/auth_bindings",
                            },
                        ],
                    },
                ],
            }"#,
        )
        .unwrap();

        // Selecting the root generates only its own dependencies.
        let matches = cmd.clone().get_matches_from(vec!["generate", "game"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();
        assert_eq!(filtered.len(), 2);
        assert_eq!(
            filtered[0].get_one::<String>("dependency_name").unwrap(),
            Some("inventory".to_string())
        );
        assert_eq!(
            filtered[0].get_one::<PathBuf>("module_path").unwrap(),
            Some(PathBuf::from("./inventory"))
        );
        assert_eq!(filtered[0].get_one::<PathBuf>("out_dir").unwrap(), None);
        assert_eq!(
            filtered[1].get_one::<String>("dependency_name").unwrap(),
            Some("auth".to_string())
        );
        assert_eq!(
            filtered[1].get_one::<PathBuf>("module_path").unwrap(),
            Some(PathBuf::from("./auth"))
        );
        assert_eq!(filtered[1].get_one::<PathBuf>("out_dir").unwrap(), None);

        assert_eq!(
            filtered[0].get_one::<String>("build_options").unwrap().as_deref(),
            Some("--features inventory")
        );
        assert_eq!(
            filtered[0].get_one::<String>("dotnet_version").unwrap().as_deref(),
            Some("9")
        );
        assert_eq!(filtered[1].get_one::<String>("build_options").unwrap(), None);
        assert_eq!(filtered[1].get_one::<String>("dotnet_version").unwrap(), None);
        assert_eq!(
            filtered[0].get_one::<PathBuf>("sender_module_path").unwrap(),
            Some(PathBuf::from("./game"))
        );

        // A child without dependencies does not inherit the root's dependencies.
        let matches = cmd.clone().get_matches_from(vec!["generate", "game-world"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();
        assert!(filtered.is_empty());

        // Selecting a child generates its dependencies, including its custom output directory.
        let matches = cmd.clone().get_matches_from(vec!["generate", "lobby"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();
        assert_eq!(filtered.len(), 2);
        assert_eq!(
            filtered[0].get_one::<String>("dependency_name").unwrap(),
            Some("game_world".to_string())
        );
        assert_eq!(
            filtered[0].get_one::<PathBuf>("module_path").unwrap(),
            Some(PathBuf::from("./game_world"))
        );
        assert_eq!(filtered[0].get_one::<PathBuf>("out_dir").unwrap(), None);
        assert_eq!(
            filtered[1].get_one::<String>("dependency_name").unwrap(),
            Some("auth".to_string())
        );
        assert_eq!(
            filtered[1].get_one::<PathBuf>("module_path").unwrap(),
            Some(PathBuf::from("./auth"))
        );
        assert_eq!(
            filtered[1].get_one::<PathBuf>("out_dir").unwrap(),
            Some(PathBuf::from("./lobby/src/auth_bindings"))
        );

        assert_eq!(
            filtered[0].get_one::<String>("build_options").unwrap().as_deref(),
            Some("--features world")
        );
        assert_eq!(
            filtered[0].get_one::<String>("dotnet_version").unwrap().as_deref(),
            Some("10")
        );
        assert_eq!(
            filtered[0].get_one::<PathBuf>("sender_module_path").unwrap(),
            Some(PathBuf::from("./lobby"))
        );

        // Generating all targets retains both outputs for the shared auth dependency.
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();
        assert_eq!(filtered.len(), 4);
        let auth_outputs = filtered
            .iter()
            .filter(|entry| entry.get_one::<String>("dependency_name").unwrap().as_deref() == Some("auth"))
            .map(|entry| entry.get_one::<PathBuf>("out_dir").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            auth_outputs,
            vec![None, Some(PathBuf::from("./lobby/src/auth_bindings"))]
        );
        for entry in filtered {
            assert_eq!(entry.get_one::<Language>("language").unwrap(), None);
            assert_eq!(
                entry.get_one::<BindingKind>("bindings").unwrap(),
                Some(BindingKind::Module)
            );
        }
    }

    #[test]
    fn test_generate_entry_specific_args_error_with_multiple_entries() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let mut fields = HashMap::new();
        fields.insert("module-path".to_string(), serde_json::json!("./module"));

        let gen1 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out1"));
            m
        };
        let gen2 = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("typescript"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out2"));
            m
        };

        let spacetime_config = make_gen_config(fields, vec![gen1, gen2]);

        let matches = cmd
            .clone()
            .get_matches_from(vec!["generate", "--out-dir", "/tmp/override"]);
        let err = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap_err();
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("--out-dir"),
            "Expected error to mention --out-dir, got: {err_msg}"
        );
    }

    // Language-Specific Validation Tests

    #[test]
    fn test_rust_defaults_out_dir() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "--lang", "rust"]);

        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(
            module_dir.join("Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );

        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], false, None).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].out_dir, PathBuf::from("src/module_bindings"));
    }

    #[test]
    fn test_module_path_defaults_to_spacetimedb() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd
            .clone()
            .get_matches_from(vec!["generate", "--lang", "rust", "--bin-path", "dummy.wasm"]);
        let command_config = CommandConfig::new(&schema, HashMap::new(), &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], false, None).unwrap();
        assert_eq!(runs[0].project_path, PathBuf::from("spacetimedb"));
    }

    #[tokio::test]
    async fn test_receiver_dependencies_prepare_options_and_generate_supported_languages() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "sender"]);
        for (manifest, lang, default_out_dir) in [
            ("Cargo.toml", Language::Rust, "src/remote_bindings"),
            ("package.json", Language::TypeScript, "src/remote_bindings"),
            ("Sender.csproj", Language::Csharp, "remote_bindings"),
            ("CMakeLists.txt", Language::Cpp, "remote_bindings"),
        ] {
            let temp = tempfile::TempDir::new().unwrap();
            let sender = temp.path().join("sender");
            fs::create_dir_all(&sender).unwrap();
            fs::write(sender.join(manifest), "").unwrap();
            // The client project has a different language from most senders.
            fs::write(temp.path().join("package.json"), "{}").unwrap();
            let config: SpacetimeConfig = serde_json::from_value(serde_json::json!({
                "database": "sender",
                "module-path": "sender",
                "dependencies": [{ "name": "receiver", "database": "receiver-db" }],
                "children": [{
                    "database": "receiver-db",
                    "bin-path": "receiver.wasm",
                    "build-options": "--features receiver",
                    "dotnet-version": "10"
                }]
            }))
            .unwrap();
            let configs = get_filtered_generate_configs(&config, &cmd, &schema, &matches).unwrap();
            let runs = prepare_generate_run_configs(configs, true, Some(temp.path())).unwrap();
            assert_eq!(runs.len(), 1);
            let run = &runs[0];
            assert_eq!(run.bindings, BindingKind::Module);
            assert_eq!(run.lang, lang);
            assert_eq!(run.dependency_name.as_deref(), Some("receiver"));
            assert_eq!(
                run.wasm_file.as_deref(),
                Some(temp.path().join("receiver.wasm").as_path())
            );
            assert_eq!(run.build_options, "--features receiver");
            assert_eq!(run.dotnet_version, Some(10));
            assert_eq!(run.out_dir, sender.join(default_out_dir));
            let out_dir = run.out_dir.clone();

            use spacetimedb_paths::FromPathUnchecked;
            let cli_config = Config::new_with_localhost(spacetimedb_paths::cli::CliTomlPath::from_path_unchecked(
                temp.path().join("cli.toml"),
            ));
            let result = run_prepared_generate_configs(
                &cli_config,
                runs,
                |path| {
                    assert!(path.is_absolute());
                    assert_eq!(path.file_name().unwrap(), "receiver.wasm");
                    Ok(spacetimedb_lib::db::raw_def::v10::RawModuleDefV10::default()
                        .try_into()
                        .unwrap())
                },
                None,
                false,
                false,
            )
            .await;
            if lang == Language::Rust {
                result.unwrap();
                assert!(out_dir.join("mod.rs").exists());
                assert!(out_dir.join("receiver/mod.rs").exists());
            } else if lang == Language::TypeScript {
                result.unwrap();
                assert!(out_dir.join("receiver/index.ts").exists());
                assert!(!out_dir.join("receiver/package.json").exists());
            } else if lang == Language::Csharp {
                result.unwrap();
                let identity = fs::read_to_string(out_dir.join("receiver/Identity.g.cs")).unwrap();
                assert!(identity.contains("namespace RemoteBindings.Receiver"));
            } else if lang == Language::Cpp {
                result.unwrap();
                let header = fs::read_to_string(out_dir.join("receiver/bindings.h")).unwrap();
                assert!(header.contains("namespace receiver {"));
            } else {
                unreachable!("no receiver bindings test for {}", lang.display_name());
            }
        }
    }

    #[test]
    fn test_dependency_with_server_uses_published_database() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "sender"]);
        let temp = tempfile::TempDir::new().unwrap();
        let sender = temp.path().join("sender");
        fs::create_dir_all(&sender).unwrap();
        fs::create_dir_all(temp.path().join("auth")).unwrap();
        fs::write(sender.join("Cargo.toml"), "").unwrap();
        let config: SpacetimeConfig = serde_json::from_value(serde_json::json!({
            "database": "sender",
            "module-path": "sender",
            "dependencies": [
                // `server` selects the published database even though a local target has its name.
                { "name": "published_auth", "database": "auth-db", "server": "maincloud", "out-dir": "sender/gen" },
                { "name": "local_auth", "database": "auth-db" }
            ],
            "children": [{ "database": "auth-db", "module-path": "auth" }]
        }))
        .unwrap();
        let configs = get_filtered_generate_configs(&config, &cmd, &schema, &matches).unwrap();
        let runs = prepare_generate_run_configs(configs, true, Some(temp.path())).unwrap();
        assert_eq!(runs.len(), 2);
        let run = |name: &str| {
            runs.iter()
                .find(|run| run.dependency_name.as_deref() == Some(name))
                .unwrap()
        };

        let published = run("published_auth");
        assert_eq!(
            published.published,
            Some(PublishedDatabase {
                database: "auth-db".into(),
                server: "maincloud".into(),
            })
        );
        assert_eq!(published.wasm_file, None);
        assert_eq!(published.js_file, None);
        assert_eq!(published.lang, Language::Rust);
        assert_eq!(published.out_dir, temp.path().join("sender/gen"));

        let local = run("local_auth");
        assert_eq!(local.published, None);
        assert_eq!(local.project_path, temp.path().join("auth"));
    }

    #[test]
    fn test_dependency_server_errors() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "sender"]);
        let error = |dependency: serde_json::Value| {
            let config: SpacetimeConfig = serde_json::from_value(serde_json::json!({
                "database": "sender",
                "module-path": "sender",
                "dependencies": [dependency],
            }))
            .unwrap();
            get_filtered_generate_configs(&config, &cmd, &schema, &matches)
                .expect_err("dependency should be rejected")
                .to_string()
        };
        assert_eq!(
            error(serde_json::json!({ "name": "auth", "server": "local" })),
            "dependency `auth` sets `server` but no `database`"
        );
        assert_eq!(
            error(serde_json::json!({ "name": "auth", "database": "auth-db", "server": "local", "module-path": "auth" })),
            "dependency `auth` sets both `server` and `module-path`; `server` names the server of a published `database`"
        );
        for (key, value) in [
            ("build-options", serde_json::json!("--release")),
            ("dotnet-version", serde_json::json!(8)),
        ] {
            let mut dependency = serde_json::json!({ "name": "auth", "database": "auth-db", "server": "local" });
            dependency[key] = value;
            assert_eq!(
                error(dependency),
                format!(
                    "dependency `auth` sets both `server` and `{key}`; `server` names the server of a published `database`"
                )
            );
        }
        assert_eq!(
            error(serde_json::json!({ "name": "auth", "database": "auth-db", "server": 3000 })),
            "dependency `auth`: `server` must be a string"
        );
        // Without `server`, a database must be a target in this config.
        assert!(error(serde_json::json!({ "name": "auth", "database": "auth-db" }))
            .contains("which is not defined in this spacetime.json. To use a database that is already published, also set `server`."));
    }

    #[test]
    fn test_published_dependency_rejects_module_source_from_cli() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let temp = tempfile::TempDir::new().unwrap();
        let sender = temp.path().join("sender");
        fs::create_dir_all(&sender).unwrap();
        fs::write(sender.join("Cargo.toml"), "").unwrap();
        let config: SpacetimeConfig = serde_json::from_value(serde_json::json!({
            "database": "sender",
            "module-path": "sender",
            "dependencies": [{ "name": "auth", "database": "auth-db", "server": "maincloud" }]
        }))
        .unwrap();
        for source in [
            ["--bin-path", "receiver.wasm"],
            ["--js-path", "receiver.js"],
            ["--module-path", "receiver"],
        ] {
            let matches = cmd
                .clone()
                .get_matches_from(["generate", "sender"].into_iter().chain(source));
            let configs = get_filtered_generate_configs(&config, &cmd, &schema, &matches).unwrap();
            let error = prepare_generate_run_configs(configs, true, Some(temp.path()))
                .expect_err("a module source should be rejected for a published database")
                .to_string();
            assert_eq!(
                error,
                "`auth-db` is a published database, so its schema is fetched from its server; \
                 --module-path, --bin-path and --js-path can't be used with it",
                "{source:?}"
            );
        }
    }

    #[test]
    fn test_direct_module_generation_preserves_explicit_options() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        for language in ["rust", "typescript", "csharp", "cpp"] {
            let args = cmd.clone().get_matches_from([
                "generate",
                "--bindings",
                "module",
                "--lang",
                language,
                "--bin-path",
                "receiver.wasm",
                "--out-dir",
                "bindings",
            ]);
            let config = CommandConfig::new(&schema, HashMap::new(), &args).unwrap();
            let runs = prepare_generate_run_configs(vec![config], false, None).unwrap();
            assert_eq!(language_cli_name(runs[0].lang), language);
            assert_eq!(runs[0].dependency_name, None);
            assert_eq!(runs[0].wasm_file, Some(PathBuf::from("receiver.wasm")));
            assert_eq!(runs[0].out_dir, PathBuf::from("bindings"));
        }
    }

    #[test]
    fn test_csharp_namespace_defaults_depend_on_bindings() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let namespace = |extra: &[&str]| {
            let args = cmd.clone().get_matches_from(
                [
                    "generate",
                    "--lang",
                    "csharp",
                    "--bin-path",
                    "module.wasm",
                    "--out-dir",
                    "out",
                ]
                .iter()
                .chain(extra),
            );
            let config = CommandConfig::new(&schema, HashMap::new(), &args).unwrap();
            prepare_generate_run_configs(vec![config], false, None).unwrap()[0]
                .namespace
                .clone()
        };
        assert_eq!(namespace(&[]), "SpacetimeDB.Types");
        assert_eq!(namespace(&["--bindings", "module"]), "RemoteBindings");
    }

    #[test]
    fn test_dependency_namespace_defaults_to_dependency_name_and_can_be_overridden() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "sender"]);
        let prepare = |manifest: &str, namespace: Option<&str>| {
            let temp = tempfile::TempDir::new().unwrap();
            let sender = temp.path().join("sender");
            fs::create_dir_all(&sender).unwrap();
            fs::write(sender.join(manifest), "").unwrap();
            let mut dependency = serde_json::json!({ "name": "game_world", "database": "receiver-db" });
            if let Some(namespace) = namespace {
                dependency["namespace"] = serde_json::json!(namespace);
            }
            let config: SpacetimeConfig = serde_json::from_value(serde_json::json!({
                "database": "sender",
                "module-path": "sender",
                "dependencies": [dependency],
                "children": [{ "database": "receiver-db", "bin-path": "receiver.wasm" }]
            }))
            .unwrap();
            let configs = get_filtered_generate_configs(&config, &cmd, &schema, &matches).unwrap();
            prepare_generate_run_configs(configs, true, Some(temp.path())).map(|runs| runs[0].namespace.clone())
        };
        assert_eq!(prepare("Sender.csproj", None).unwrap(), "RemoteBindings.GameWorld");
        assert_eq!(prepare("Sender.csproj", Some("Gw.Bindings")).unwrap(), "Gw.Bindings");
        // A dependency named `system` would default to this one.
        assert!(prepare("Sender.csproj", Some("RemoteBindings.System"))
            .unwrap_err()
            .to_string()
            .contains("can't have a later part named `System`"));
        assert_eq!(
            prepare("Cargo.toml", Some("Gw.Bindings")).unwrap_err().to_string(),
            "dependency `game_world` sets `namespace`, which only C# modules support"
        );
    }

    #[test]
    fn test_defaults_resolve_relative_to_config_dir_when_config_exists() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "--lang", "rust"]);

        let config_dir = tempfile::TempDir::new().unwrap();
        let module_dir = config_dir.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(
            module_dir.join("Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let command_config = CommandConfig::new(&schema, HashMap::new(), &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], true, Some(config_dir.path())).unwrap();

        assert_eq!(runs[0].project_path, module_dir);
        assert_eq!(runs[0].out_dir, config_dir.path().join("src/module_bindings"));
    }

    #[test]
    fn test_cli_relative_out_dir_is_not_rebased_to_config_dir() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let config_dir = tempfile::TempDir::new().unwrap();
        let module_dir = config_dir.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(
            module_dir.join("Cargo.toml"),
            "[package]\nname = \"m\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let matches =
            cmd.clone()
                .get_matches_from(vec!["generate", "--lang", "rust", "--out-dir", "src/module_bindings"]);
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );

        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], true, Some(config_dir.path())).unwrap();

        assert_eq!(runs[0].out_dir, PathBuf::from("src/module_bindings"));
    }

    #[test]
    fn test_typescript_defaults_out_dir() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "--lang", "typescript"]);
        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );
        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], false, None).unwrap();
        assert_eq!(runs[0].out_dir, PathBuf::from("src/module_bindings"));
    }

    #[test]
    fn test_csharp_defaults_out_dir() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate", "--lang", "csharp"]);
        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );
        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], false, None).unwrap();
        assert_eq!(runs[0].out_dir, PathBuf::from("module_bindings"));
    }

    #[test]
    fn test_detect_typescript_language_from_client_project() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(temp.path().join("package.json"), "{\"name\":\"client\"}").unwrap();
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );
        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], true, Some(temp.path())).unwrap();
        assert_eq!(runs[0].lang, Language::TypeScript);
        assert_eq!(runs[0].out_dir, temp.path().join("src/module_bindings"));
    }

    #[test]
    fn test_detect_csharp_language_from_client_project() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        std::fs::write(temp.path().join("Client.csproj"), "<Project/>").unwrap();
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );
        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let runs = prepare_generate_run_configs(vec![command_config], true, Some(temp.path())).unwrap();
        assert_eq!(runs[0].lang, Language::Csharp);
        assert_eq!(runs[0].out_dir, temp.path().join("module_bindings"));
    }

    #[test]
    fn test_error_when_default_module_path_missing_and_lang_not_set() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let command_config = CommandConfig::new(&schema, HashMap::new(), &matches).unwrap();
        let err = prepare_generate_run_configs(vec![command_config], false, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Could not find module source at 'spacetimedb'"));
        assert!(msg.contains("--module-path"));
        assert!(msg.contains("spacetime.json"));
    }

    #[test]
    fn test_error_when_client_language_cannot_be_detected() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let temp = tempfile::TempDir::new().unwrap();
        let module_dir = temp.path().join("spacetimedb");
        std::fs::create_dir_all(&module_dir).unwrap();
        let mut cfg = HashMap::new();
        cfg.insert(
            "module-path".to_string(),
            serde_json::Value::String(module_dir.display().to_string()),
        );
        let command_config = CommandConfig::new(&schema, cfg, &matches).unwrap();
        let err = prepare_generate_run_configs(vec![command_config], true, Some(temp.path())).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("Could not auto-detect client language"));
        assert!(msg.contains("--lang"));
        assert!(msg.contains("spacetime.json"));
    }

    #[tokio::test]
    async fn test_unrealcpp_requires_uproject_dir_and_unreal_module_name() {
        use crate::config::Config;
        use spacetimedb_paths::cli::CliTomlPath;
        use spacetimedb_paths::FromPathUnchecked;

        let cmd = cli();
        let config = Config::new_with_localhost(CliTomlPath::from_path_unchecked("/tmp/test-config.toml"));

        // Test missing --uproject-dir (use alias --module-name for backwards compat)
        let matches =
            cmd.clone()
                .get_matches_from(vec!["generate", "--lang", "unrealcpp", "--module-name", "MyModule"]);
        let result = exec(config.clone(), &matches).await;

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("--uproject-dir") || err_msg.contains("--out-dir"),
            "Expected error about missing --uproject-dir or --out-dir, got: {err_msg}",
        );

        // Test missing --unreal-module-name
        let matches =
            cmd.clone()
                .get_matches_from(vec!["generate", "--lang", "unrealcpp", "--uproject-dir", "/tmp/out"]);
        let result = exec(config, &matches).await;

        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("--unreal-module-name is required for --lang unrealcpp"),
            "Expected error about missing --unreal-module-name, got: {err_msg}"
        );
    }

    #[test]
    fn test_validation_considers_both_cli_and_config() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        // Config provides uproject_dir
        let mut config = HashMap::new();
        config.insert(
            "language".to_string(),
            serde_json::Value::String("unrealcpp".to_string()),
        );
        config.insert(
            "uproject_dir".to_string(),
            serde_json::Value::String("/config/path".to_string()),
        );

        // CLI provides unreal_module_name (via alias --module-name)
        let matches =
            cmd.clone()
                .get_matches_from(vec!["generate", "--lang", "unrealcpp", "--module-name", "MyModule"]);

        let command_config = CommandConfig::new(&schema, config, &matches).unwrap();

        let uproject_dir = command_config.get_one::<PathBuf>("uproject_dir").unwrap();
        let module_name = command_config.get_one::<String>("unreal_module_name").unwrap();

        assert_eq!(uproject_dir, Some(PathBuf::from("/config/path")));
        assert_eq!(module_name, Some("MyModule".to_string()));
    }

    #[test]
    fn test_generate_cli_parses_dotnet_version_as_supported_sdk_major() {
        let matches = cli()
            .try_get_matches_from(["generate", "--dotnet-version", "10"])
            .unwrap();

        assert_eq!(matches.get_one::<u8>("dotnet_version").copied(), Some(10));
    }

    #[test]
    fn test_generate_cli_rejects_unsupported_dotnet_version() {
        assert!(cli()
            .try_get_matches_from(["generate", "--dotnet-version", "9"])
            .is_err());
    }

    #[test]
    fn test_generate_dedup_with_inherited_generate_from_parent() {
        // Two sibling databases inheriting the same generate + same module-path from parent
        // should deduplicate to a single generate entry
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let r#gen = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("typescript"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/bindings"));
            m
        };

        let mut parent_fields = HashMap::new();
        parent_fields.insert("module-path".to_string(), serde_json::json!("./server"));

        let spacetime_config = SpacetimeConfig {
            additional_fields: parent_fields,
            generate: Some(vec![r#gen]),
            children: Some(vec![
                {
                    let mut f = HashMap::new();
                    f.insert("database".to_string(), serde_json::json!("region-1"));
                    SpacetimeConfig {
                        additional_fields: f,
                        ..Default::default()
                    }
                },
                {
                    let mut f = HashMap::new();
                    f.insert("database".to_string(), serde_json::json!("region-2"));
                    SpacetimeConfig {
                        additional_fields: f,
                        ..Default::default()
                    }
                },
            ]),
            ..Default::default()
        };

        // No filter — all 3 targets (parent + 2 children) share same module-path + same generate
        let matches = cmd.clone().get_matches_from(vec!["generate"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        // Should be deduplicated to 1 entry since all have same (module_path, generate_entry)
        assert_eq!(
            filtered.len(),
            1,
            "Inherited generate entries with same module-path should be deduplicated"
        );
    }

    #[test]
    fn test_generate_glob_filter_matches_pattern() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let r#gen = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out"));
            m
        };

        let spacetime_config = SpacetimeConfig {
            children: Some(vec![
                make_gen_config(
                    {
                        let mut m = HashMap::new();
                        m.insert("database".to_string(), serde_json::json!("region-1"));
                        m.insert("module-path".to_string(), serde_json::json!("./m1"));
                        m
                    },
                    vec![r#gen.clone()],
                ),
                make_gen_config(
                    {
                        let mut m = HashMap::new();
                        m.insert("database".to_string(), serde_json::json!("region-2"));
                        m.insert("module-path".to_string(), serde_json::json!("./m2"));
                        m
                    },
                    vec![r#gen.clone()],
                ),
                make_gen_config(
                    {
                        let mut m = HashMap::new();
                        m.insert("database".to_string(), serde_json::json!("global"));
                        m.insert("module-path".to_string(), serde_json::json!("./m3"));
                        m
                    },
                    vec![r#gen],
                ),
            ]),
            ..Default::default()
        };

        // Glob: region-* should match region-1 and region-2 but not global
        let matches = cmd.clone().get_matches_from(vec!["generate", "region-*"]);
        let filtered = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches).unwrap();

        // region-1 and region-2 have different module-paths, so no dedup → 2 entries
        assert_eq!(filtered.len(), 2);
    }

    #[test]
    fn test_generate_error_when_glob_matches_nothing() {
        let cmd = cli();
        let schema = build_generate_config_schema(&cmd).unwrap();

        let r#gen = {
            let mut m = HashMap::new();
            m.insert("language".to_string(), serde_json::json!("rust"));
            m.insert("out_dir".to_string(), serde_json::json!("/tmp/out"));
            m
        };

        let spacetime_config = make_gen_config(
            {
                let mut m = HashMap::new();
                m.insert("database".to_string(), serde_json::json!("my-db"));
                m.insert("module-path".to_string(), serde_json::json!("./server"));
                m
            },
            vec![r#gen],
        );

        let matches = cmd.clone().get_matches_from(vec!["generate", "nonexistent-*"]);
        let result = get_filtered_generate_configs(&spacetime_config, &cmd, &schema, &matches);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("No database target matches"),
            "Error should mention no match, got: {err_msg}"
        );
    }

    #[test]
    fn test_language_serde_deserialize_all_variants() {
        // Verify all Language variants deserialize correctly from config JSON strings.
        // This catches drift between the serde and clap ValueEnum impls.
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("csharp".into())).unwrap(),
            Language::Csharp
        );
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("typescript".into())).unwrap(),
            Language::TypeScript
        );
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("rust".into())).unwrap(),
            Language::Rust
        );
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("unrealcpp".into())).unwrap(),
            Language::UnrealCpp
        );

        // Aliases
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("uecpp".into())).unwrap(),
            Language::UnrealCpp
        );
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("ue5cpp".into())).unwrap(),
            Language::UnrealCpp
        );
        assert_eq!(
            serde_json::from_value::<Language>(serde_json::Value::String("unreal".into())).unwrap(),
            Language::UnrealCpp
        );

        // Invalid language should error
        assert!(serde_json::from_value::<Language>(serde_json::Value::String("java".into())).is_err());
    }
}
