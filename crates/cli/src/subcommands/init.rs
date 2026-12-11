use crate::detect::{find_executable, has_package_manager};
use crate::Config;
use anyhow::anyhow;
use anyhow::Context;
use clap::{Arg, ArgMatches};
use colored::Colorize;
use convert_case::{Case, Casing};
use dialoguer::{theme::ColorfulTheme, Confirm, FuzzySelect, Input, Select};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::json;
use spacetimedb_client_api_messages::name::parse_database_name;
use spacetimedb_data_structures::map::{HashCollectionExt as _, HashMap};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use toml_edit::{value, DocumentMut, Item};

use crate::common_args;
use crate::spacetime_config::{PackageManager, SpacetimeConfig, CONFIG_FILENAME};
use crate::subcommands::login::{spacetimedb_login_and_save, DEFAULT_AUTH_HOST};

mod embedded {
    use spacetimedb_data_structures::map::HashCollectionExt as _;
    include!(concat!(env!("OUT_DIR"), "/embedded_templates.rs"));
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TemplateDefinition {
    pub id: String,
    pub description: String,
    pub server_source: String,
    pub client_source: String,
    #[serde(default)]
    pub server_lang: Option<String>,
    #[serde(default)]
    pub client_lang: Option<String>,
    #[serde(default)]
    pub client_framework: Option<String>,
    /// The dependencies of each TypeScript package that pnpm may run build scripts for.
    #[serde(default)]
    pub pnpm_allow_builds: Option<PnpmAllowBuilds>,
}

/// The dependencies pnpm may run build scripts for, in the client's package
/// (the project root) and in the server module's (`spacetimedb/`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PnpmAllowBuilds {
    #[serde(default)]
    pub client: Vec<String>,
    #[serde(default)]
    pub server: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct TemplatesList {
    templates: Vec<TemplateDefinition>,
}

#[derive(Default, Deserialize)]
struct TemplateFileMetadata {
    // Paths are relative to this template and include all descendants of a directory.
    #[serde(default)]
    file_requirements: HashMap<String, TemplateFileRequirements>,
}

#[derive(Deserialize)]
struct TemplateFileRequirements {
    min_dotnet_version: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateType {
    Builtin,
    GitHub,
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerLanguage {
    Rust,
    Csharp,
    TypeScript,
    Cpp,
}

impl ServerLanguage {
    fn as_str(&self) -> &'static str {
        match self {
            ServerLanguage::Rust => "rust",
            ServerLanguage::Csharp => "csharp",
            ServerLanguage::TypeScript => "typescript",
            ServerLanguage::Cpp => "cpp",
        }
    }

    fn from_str(s: &str) -> anyhow::Result<Option<Self>> {
        match s.to_lowercase().as_str() {
            "rust" => Ok(Some(ServerLanguage::Rust)),
            "csharp" | "c#" => Ok(Some(ServerLanguage::Csharp)),
            "typescript" => Ok(Some(ServerLanguage::TypeScript)),
            "cpp" | "c++" | "cxx" => Ok(Some(ServerLanguage::Cpp)),
            _ => Err(anyhow!("Unknown server language: {}", s)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientLanguage {
    Rust,
    Csharp,
    TypeScript,
}

impl ClientLanguage {
    fn as_str(&self) -> &'static str {
        match self {
            ClientLanguage::Rust => "rust",
            ClientLanguage::Csharp => "csharp",
            ClientLanguage::TypeScript => "typescript",
        }
    }

    fn from_str(s: &str) -> anyhow::Result<Option<Self>> {
        match s.to_lowercase().as_str() {
            "rust" => Ok(Some(ClientLanguage::Rust)),
            "csharp" | "c#" => Ok(Some(ClientLanguage::Csharp)),
            "typescript" => Ok(Some(ClientLanguage::TypeScript)),
            _ => Err(anyhow!("Unknown client language: {}", s)),
        }
    }
}

pub struct TemplateConfig {
    pub project_name: String,
    pub project_path: PathBuf,
    pub template_type: TemplateType,
    pub server_lang: Option<ServerLanguage>,
    pub client_lang: Option<ClientLanguage>,
    pub github_repo: Option<String>,
    pub template_def: Option<TemplateDefinition>,
    pub use_local: bool,
    pub native_aot: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InitOptions {
    pub project_path: Option<PathBuf>,
    pub project_name: Option<String>,
    pub project_name_default: Option<String>,
    pub database_name_default: Option<String>,
    pub server_only: bool,
    pub lang: Option<String>,
    pub template: Option<String>,
    pub local: bool,
    pub non_interactive: bool,
    /// When true, suppress the "Next steps" message after init (e.g. when called from `spacetime dev`).
    pub skip_next_steps: bool,
    /// When true, configure C# projects for NativeAOT-LLVM compilation.
    pub native_aot: bool,
    /// Explicit .NET major version override (e.g. 8 or 10). When set, skips auto-detection.
    pub dotnet_version: Option<u8>,
}

impl InitOptions {
    pub fn from_args(args: &ArgMatches) -> anyhow::Result<Self> {
        Ok(Self {
            project_path: args.get_one::<PathBuf>("project-path").cloned(),
            project_name: args.get_one::<String>("project-name").cloned(),
            project_name_default: None,
            database_name_default: None,
            server_only: args.get_flag("server-only"),
            lang: args.get_one::<String>("lang").cloned(),
            template: args.get_one::<String>("template").cloned(),
            local: args.get_flag("local"),
            non_interactive: args.get_flag("non-interactive"),
            skip_next_steps: false,
            native_aot: args.get_flag("native-aot"),
            dotnet_version: args.get_one::<u8>("dotnet_version").copied(),
        })
    }
}

pub fn cli() -> clap::Command {
    clap::Command::new("init")
        .about("Initializes a new spacetime project.")
        .arg(
            Arg::new("project-path")
                .long("project-path")
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Directory where the project will be created (defaults to `./<PROJECT_NAME>`)"),
        )
        .arg(Arg::new("project-name").value_name("PROJECT_NAME").help("Project name"))
        .arg(
            Arg::new("server-only")
                .long("server-only")
                .help("Initialize server only from the template (no client)")
                .action(clap::ArgAction::SetTrue),
        )
        .arg(Arg::new("lang").long("lang").value_name("LANG").help(
            "Server language: rust, csharp, typescript, cpp (it can only be used when --template is not specified)",
        ))
        .arg(
            Arg::new("template")
                .short('t')
                .long("template")
                .value_name("TEMPLATE")
                .num_args(0..=1)
                .default_missing_value("")
                .help("Template ID or GitHub repository (owner/repo or URL)"),
        )
        .arg(
            Arg::new("local")
                .long("local")
                .action(clap::ArgAction::SetTrue)
                .help("Use local deployment instead of Maincloud"),
        )
        .arg(
            Arg::new("non-interactive")
                .long("non-interactive")
                .action(clap::ArgAction::SetTrue)
                .help("Run in non-interactive mode"),
        )
        .arg(
            Arg::new("native-aot")
                .long("native-aot")
                .action(clap::ArgAction::SetTrue)
                .help("Configure C# project for NativeAOT-LLVM compilation (experimental; supported on Windows, and on Linux with .NET 10)"),
        )
        .arg(
            common_args::dotnet_version().help("Target .NET SDK major version for C# projects (e.g. 8 or 10). Defaults to 10 except on macOS or when only .NET 8 is installed."),
        )
}

pub async fn fetch_templates_list() -> anyhow::Result<Vec<TemplateDefinition>> {
    let content = embedded::get_templates_json();
    let templates_list: TemplatesList = serde_json::from_str(content).context("Failed to parse templates list JSON")?;

    Ok(templates_list.templates)
}

async fn print_templates_list() -> anyhow::Result<()> {
    let templates = fetch_templates_list().await?;

    println!("{}", "Available templates:".bold());
    for template in &templates {
        println!("  {} - {}", template.id, template.description);
    }
    println!("\nCreate a project: spacetime init --template <id>");
    println!("Browse all templates: {}", "https://spacetimedb.com/templates".cyan());

    Ok(())
}

pub async fn check_and_prompt_login(config: &mut Config) -> anyhow::Result<bool> {
    if config.spacetimedb_token().is_some() {
        println!("{}", "You are logged in to SpacetimeDB.".green());
        return Ok(true);
    }

    println!("{}", "You are not logged in to SpacetimeDB.".yellow());

    let theme = ColorfulTheme::default();
    let should_login = Confirm::with_theme(&theme)
        .with_prompt("Would you like to log in? (required for Maincloud deployment)")
        .default(true)
        .interact()?;

    if should_login {
        let host = Url::parse(DEFAULT_AUTH_HOST)?;
        spacetimedb_login_and_save(config, &host, false, true).await?;
        println!("{}", "Successfully logged in!".green());
        Ok(true)
    } else {
        println!("{}", "Continuing with local deployment.".yellow());
        Ok(false)
    }
}

fn slugify(name: &str) -> String {
    name.to_case(Case::Kebab)
}

async fn get_project_name(options: &InitOptions, is_interactive: bool) -> anyhow::Result<String> {
    if let Some(name) = &options.project_name {
        if is_interactive {
            println!("{} {}", "Project name:".bold(), name);
        }
        return Ok(name.clone());
    }

    if !is_interactive {
        anyhow::bail!("PROJECT_NAME is required in non-interactive mode");
    }

    let default_project_name = options
        .project_name_default
        .clone()
        .unwrap_or_else(|| "my-spacetime-app".to_string());

    let theme = ColorfulTheme::default();
    let name = Input::with_theme(&theme)
        .with_prompt("Project name")
        .default(default_project_name)
        .validate_with(|input: &String| -> Result<(), String> {
            if input.trim().is_empty() {
                return Err("Project name cannot be empty".to_string());
            }
            Ok(())
        })
        .interact_text()?
        .trim()
        .to_string();

    Ok(name)
}

async fn get_project_path(
    options: &InitOptions,
    project_name: &str,
    is_interactive: bool,
    is_server_only: bool,
) -> anyhow::Result<PathBuf> {
    if let Some(path) = &options.project_path {
        if is_interactive {
            println!("{} {}", "Project path:".bold(), path.display());
        }
        return Ok(path.clone());
    }

    if !is_interactive {
        return Ok(PathBuf::from(slugify(project_name)));
    }

    let theme = ColorfulTheme::default();
    let path_str = Input::with_theme(&theme)
        .with_prompt("Project path")
        .default(format!("./{}", slugify(project_name)))
        .validate_with(|input: &String| -> Result<(), String> {
            if input.trim().is_empty() {
                return Err("Project path cannot be empty".to_string());
            }

            let path = Path::new(input);
            if path.exists() {
                if !path.is_dir() {
                    return Err(format!("A file exists at '{}'. Please choose a different path.", input));
                }
                match std::fs::read_dir(path) {
                    Ok(entries) => {
                        // If server-only, allow non-empty directories (client files won't be created)
                        // but only if the `spacetimedb` subdirectory does not already exist
                        let entries_vec = entries.collect::<Vec<_>>();
                        if is_server_only
                            && !entries_vec.iter().any(|e| match e {
                                Ok(dir_entry) => dir_entry.file_name() == "spacetimedb",
                                Err(_) => false,
                            })
                        {
                            return Ok(());
                        }
                        if entries_vec.iter().filter(|e| e.is_ok()).count() > 0 {
                            return Err(format!(
                                "Directory '{}' already exists and is not empty. Please choose a different path.",
                                input
                            ));
                        }
                    }
                    Err(_) => {
                        return Err(format!(
                            "Cannot access directory '{}'. Please choose a different path.",
                            input
                        ));
                    }
                }
            }
            Ok(())
        })
        .interact_text()?
        .trim()
        .to_string();

    Ok(PathBuf::from(path_str))
}

fn create_template_config_from_template_str(
    project_name: String,
    project_path: PathBuf,
    template_str: &str,
    templates: &[TemplateDefinition],
) -> anyhow::Result<TemplateConfig> {
    if let Some(template) = templates.iter().find(|t| t.id == template_str) {
        // Builtin template
        Ok(TemplateConfig {
            project_name,
            project_path,
            template_type: TemplateType::Builtin,
            server_lang: parse_server_lang(&template.server_lang)?,
            client_lang: parse_client_lang(&template.client_lang)?,
            github_repo: None,
            template_def: Some(template.clone()),
            use_local: true,
            native_aot: false,
        })
    } else {
        // GitHub template
        Ok(TemplateConfig {
            project_name,
            project_path,
            template_type: TemplateType::GitHub,
            server_lang: None,
            client_lang: None,
            github_repo: Some(template_str.to_string()),
            template_def: None,
            use_local: true,
            native_aot: false,
        })
    }
}

#[cfg(windows)]
fn run_pm(pm: PackageManager, args: &[&str], cwd: &Path) -> std::io::Result<std::process::ExitStatus> {
    // Use cmd to resolve .cmd/.bat/.exe shims properly on Windows
    std::process::Command::new("cmd")
        .arg("/C")
        .arg(pm.to_string())
        .args(args)
        .current_dir(cwd)
        .status()
}

#[cfg(not(windows))]
fn run_pm(pm: PackageManager, args: &[&str], cwd: &Path) -> std::io::Result<std::process::ExitStatus> {
    std::process::Command::new(pm.to_string())
        .args(args)
        .current_dir(cwd)
        .status()
}

pub fn prompt_for_typescript_package_manager() -> anyhow::Result<Option<PackageManager>> {
    println!(
        "\n{}",
        "TypeScript server requires dependencies to be installed before publishing.".yellow()
    );

    let theme = ColorfulTheme::default();
    let choices = vec!["npm", "pnpm", "yarn", "bun", "none"];

    loop {
        let selection = Select::with_theme(&theme)
            .with_prompt("Which package manager would you like to use?")
            .items(&choices)
            .default(0)
            .interact()?;

        let pm = match selection {
            0 => Some(PackageManager::Npm),
            1 => Some(PackageManager::Pnpm),
            2 => Some(PackageManager::Yarn),
            3 => Some(PackageManager::Bun),
            _ => None,
        };

        match pm {
            Some(pm) if !has_package_manager(pm) => {
                println!(
                    "{}",
                    format!(
                        "'{}' was not found on PATH. Please install it or choose a different package manager.",
                        pm
                    )
                    .yellow()
                );
            }
            _ => return Ok(pm),
        }
    }
}

const PNPM_WORKSPACE_FILENAME: &str = "pnpm-workspace.yaml";

/// Writes a `pnpm-workspace.yaml` that lets pnpm run the build scripts of
/// `allow_builds`, and no others.
///
/// pnpm 12 refuses to install a package whose dependencies have build scripts
/// nobody has approved (`ERR_PNPM_IGNORED_BUILDS`), and reads approvals only
/// from this file's `allowBuilds`. pnpm 10 just warns, and reads them from
/// `onlyBuiltDependencies` instead. Both accept the other's key, so both are
/// written. pnpm 12 warns about an approval that matches no dependency, so
/// each package gets only its own.
fn write_pnpm_allow_builds_if_missing(package_dir: &Path, allow_builds: &[String]) -> anyhow::Result<Option<PathBuf>> {
    let path = package_dir.join(PNPM_WORKSPACE_FILENAME);
    if path.exists() {
        return Ok(None);
    }

    // A JSON string is a valid YAML scalar, and quoting copes with scoped
    // names like `@parcel/watcher`, which can't start a plain YAML scalar.
    let names = allow_builds
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    let mut content = String::from("# The dependencies pnpm may run build scripts for.\n");
    if names.is_empty() {
        content.push_str("allowBuilds: {}\nonlyBuiltDependencies: []\n");
    } else {
        content.push_str("allowBuilds:\n");
        for name in &names {
            content.push_str(&format!("  {name}: true\n"));
        }
        content.push_str("onlyBuiltDependencies:\n");
        for name in &names {
            content.push_str(&format!("  - {name}\n"));
        }
    }
    std::fs::write(&path, content).with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(Some(path))
}

pub fn install_typescript_dependencies(
    package_dir: &Path,
    package_manager: Option<PackageManager>,
) -> anyhow::Result<()> {
    if let Some(pm) = package_manager {
        println!("Installing dependencies with {}...", pm);

        // Command arguments
        let mut args_map: HashMap<&str, Vec<&str>> = HashMap::new();
        args_map.insert("npm", vec!["install", "--no-fund", "--no-audit", "--loglevel=error"]);
        args_map.insert("yarn", vec!["install", "--no-fund"]);
        // `--ignore-workspace` stops a project created inside another pnpm
        // workspace from installing into it. It also makes pnpm ignore the
        // package's own `pnpm-workspace.yaml`, and with it the `allowBuilds`
        // there, so it's only passed to a package without one of its own.
        let pnpm_args = if package_dir.join(PNPM_WORKSPACE_FILENAME).exists() {
            vec!["install", "--config.ignore-scripts=false"]
        } else {
            vec!["install", "--ignore-workspace", "--config.ignore-scripts=false"]
        };
        args_map.insert("pnpm", pnpm_args);
        args_map.insert("bun", vec!["install"]);

        let args: &[&str] = args_map
            .get(pm.to_string().as_str())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // Run and stream output cross-platform
        let status = run_pm(pm, args, package_dir);

        match status {
            Ok(s) if s.success() => {
                println!("{}", "Dependencies installed successfully!".green());
            }
            Ok(s) => {
                eprintln!(
                    "{}",
                    format!("Installation failed (exit code {}).", s.code().unwrap_or(-1)).red()
                );
                println!(
                    "{}",
                    format!("Please run '{} install' manually in {}.", pm, package_dir.display()).yellow()
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!(
                    "{}",
                    format!("Failed to find '{}'. Is it installed and on PATH?", pm).red()
                );
                println!(
                    "{}",
                    format!("Please run '{} install' manually in {}.", pm, package_dir.display()).yellow()
                );
            }
            Err(e) => {
                eprintln!("{}", format!("Failed to execute {}: {}", pm, e).red());
                println!(
                    "{}",
                    format!("Please run '{} install' manually in {}.", pm, package_dir.display()).yellow()
                );
            }
        }
    } else {
        println!(
            "{}",
            format!(
                "You have chosen not to use a package manager. Please install dependencies manually in {}.",
                package_dir.display()
            )
            .yellow()
        );
    }

    Ok(())
}

pub async fn exec_with_options(config: &mut Config, options: &InitOptions) -> anyhow::Result<PathBuf> {
    let is_interactive = !options.non_interactive;

    let use_local = if options.local {
        true
    } else if is_interactive {
        !check_and_prompt_login(config).await?
    } else {
        // In non-interactive mode, default to local deployment if not logged in
        config.spacetimedb_token().is_none()
    };

    let is_server_only = options.server_only;

    let project_name = get_project_name(options, is_interactive).await?;
    let project_path = get_project_path(options, &project_name, is_interactive, is_server_only).await?;
    let local_database_name = get_local_database_name(options, &project_name, is_interactive)?;

    let mut template_config = if is_interactive {
        get_template_config_interactive(options, project_name, project_path.clone()).await?
    } else {
        get_template_config_non_interactive(options, project_name, project_path.clone()).await?
    };

    template_config.use_local = use_local;

    if options.dotnet_version.is_some() && template_config.server_lang != Some(ServerLanguage::Csharp) {
        anyhow::bail!("--dotnet-version is only supported for C# projects (--lang csharp)");
    }

    // For C# projects, resolve the target .NET version before scaffolding.
    let dotnet_major = if template_config.server_lang == Some(ServerLanguage::Csharp) {
        let dotnet_major = options.dotnet_version.unwrap_or_else(resolve_default_dotnet_major);
        println!("Targeting .NET SDK {dotnet_major}.");
        Some(dotnet_major)
    } else {
        None
    };

    // Add NativeAOT-LLVM project configuration for C# projects when:
    //   - --native-aot was explicitly specified, OR
    //   - .NET 10 was selected/detected as the target
    let needs_native_aot = if template_config.server_lang == Some(ServerLanguage::Csharp) {
        options.native_aot || dotnet_major == Some(10)
    } else {
        false
    };
    if needs_native_aot {
        common_args::ensure_nativeaot_supported_on_host(dotnet_major)?;
    }

    ensure_empty_directory(
        &template_config.project_name,
        &template_config.project_path,
        is_server_only,
    )?;
    init_from_template(
        &template_config,
        &template_config.project_path,
        is_server_only,
        &local_database_name,
        dotnet_major,
    )
    .await?;

    if needs_native_aot {
        let server_dir = template_config.project_path.join("spacetimedb");
        add_native_aot_packages_to_csproj(&server_dir, dotnet_major)?;
    }

    let default_server = config.default_server_name().unwrap_or("maincloud");
    if let Some(path) = create_default_spacetime_config_if_missing(&project_path, needs_native_aot, default_server)? {
        println!("{} Created {}", "✓".green(), path.display());
    }

    // Determine package manager for TypeScript projects
    let uses_typescript = template_config.server_lang == Some(ServerLanguage::TypeScript)
        || template_config.client_lang == Some(ClientLanguage::TypeScript);

    let package_manager = if uses_typescript && is_interactive {
        prompt_for_typescript_package_manager()?
    } else {
        None
    };

    // Written into every TypeScript package whichever package manager was chosen,
    // so that a later `pnpm install` works too, e.g. after `--non-interactive`
    // skipped the install. The server module needs its own file even when it
    // approves nothing: pnpm looks upwards for one, and pnpm 10, finding the
    // client's, would install the client instead.
    if let Some(allow) = template_config
        .template_def
        .as_ref()
        .and_then(|def| def.pnpm_allow_builds.as_ref())
    {
        let mut typescript_packages = Vec::new();
        if template_config.server_lang == Some(ServerLanguage::TypeScript) {
            typescript_packages.push((template_config.project_path.join("spacetimedb"), &allow.server));
        }
        if !is_server_only && template_config.client_lang == Some(ClientLanguage::TypeScript) {
            typescript_packages.push((template_config.project_path.clone(), &allow.client));
        }
        for (package_dir, allow_builds) in typescript_packages.iter().filter(|(dir, _)| dir.is_dir()) {
            if let Some(path) = write_pnpm_allow_builds_if_missing(package_dir, allow_builds)? {
                println!("{} Created {}", "✓".green(), path.display());
            }
        }
    }

    if template_config.server_lang == Some(ServerLanguage::TypeScript)
        && template_config.client_lang == Some(ClientLanguage::TypeScript)
    {
        // If server & client are TypeScript, handle dependency installation
        // NOTE: All server templates must have their server code in `spacetimedb/` directory
        // This is not a requirement in general, but is a requirement for all templates
        // i.e. `spacetime dev` is valid on non-templates.
        let client_dir = &template_config.project_path;
        let server_dir = client_dir.join("spacetimedb");
        install_typescript_dependencies(&server_dir, package_manager)?;
        install_typescript_dependencies(client_dir, package_manager)?;
    } else if template_config.client_lang == Some(ClientLanguage::TypeScript) {
        let client_dir = &template_config.project_path;
        install_typescript_dependencies(client_dir, package_manager)?;
    } else if template_config.server_lang == Some(ServerLanguage::TypeScript) {
        // NOTE: All server templates must have their server code in `spacetimedb/` directory
        // This is not a requirement in general, but is a requirement for all templates
        // i.e. `spacetime dev` is valid on non-templates.
        let server_dir = template_config.project_path.join("spacetimedb");
        install_typescript_dependencies(&server_dir, package_manager)?;
    }

    // Configure client dev command if a client is present
    if !is_server_only {
        let client_lang_str = template_config.client_lang.as_ref().map(|l| l.as_str());
        if let Some(path) = crate::spacetime_config::setup_for_project(&project_path, client_lang_str, package_manager)?
        {
            println!("{} Created {}", "✓".green(), path.display());
        }
    }

    if let Some(path) = create_local_spacetime_config_if_missing(&project_path, &local_database_name)? {
        println!("{} Created {}", "✓".green(), path.display());
    }

    if !options.skip_next_steps {
        print_next_steps(&template_config, &local_database_name, &project_path)?;
    }

    Ok(project_path)
}

fn get_local_database_name(options: &InitOptions, project_name: &str, is_interactive: bool) -> anyhow::Result<String> {
    let default_database = options
        .database_name_default
        .clone()
        .unwrap_or_else(|| format!("{project_name}-{}", random_suffix(5)));
    if !is_interactive {
        return Ok(default_database);
    }

    let theme = ColorfulTheme::default();
    let database_name = Input::with_theme(&theme)
        .with_prompt("Database name")
        .default(default_database)
        .validate_with(|input: &String| -> Result<(), String> {
            parse_database_name(input.trim()).map_err(|e| e.to_string())?;
            Ok(())
        })
        .interact_text()?
        .trim()
        .to_string();

    Ok(database_name)
}

fn create_default_spacetime_config_if_missing(
    project_path: &Path,
    native_aot: bool,
    default_server: &str,
) -> anyhow::Result<Option<PathBuf>> {
    let config_path = project_path.join(CONFIG_FILENAME);
    if config_path.exists() {
        return Ok(None);
    }

    let mut config = SpacetimeConfig::default();
    config
        .additional_fields
        .insert("server".to_string(), json!(default_server));

    if project_path.join("spacetimedb").is_dir() {
        config
            .additional_fields
            .insert("module-path".to_string(), json!("./spacetimedb"));
    }

    if native_aot {
        config.additional_fields.insert("native-aot".to_string(), json!(true));
    }

    Ok(Some(config.save_to_dir(project_path)?))
}

fn create_local_spacetime_config_if_missing(
    project_path: &Path,
    database_name: &str,
) -> anyhow::Result<Option<PathBuf>> {
    let main_config_path = project_path.join(CONFIG_FILENAME);
    if !main_config_path.exists() {
        return Ok(None);
    }

    let local_config_path = project_path.join("spacetime.local.json");
    if local_config_path.exists() {
        return Ok(None);
    }

    let mut local_config = SpacetimeConfig::default();
    local_config
        .additional_fields
        .insert("database".to_string(), json!(database_name));
    local_config.save(&local_config_path)?;

    Ok(Some(local_config_path))
}

fn random_suffix(len: usize) -> String {
    const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let pid = std::process::id() as u64;
    let mut state = now ^ (pid << 16);
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        // Simple xorshift to derive pseudo-random chars without extra deps.
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let idx = (state % ALNUM.len() as u64) as usize;
        out.push(ALNUM[idx] as char);
    }
    out
}

async fn get_template_config_non_interactive(
    options: &InitOptions,
    project_name: String,
    project_path: PathBuf,
) -> anyhow::Result<TemplateConfig> {
    // Check if template is provided
    if let Some(template_str) = options.template.as_ref() {
        // Check if it's a builtin template
        let templates = fetch_templates_list().await?;
        return create_template_config_from_template_str(project_name, project_path, template_str, &templates);
    }

    // No template - require at least one language option
    let server_lang_str = options.lang.clone();

    if server_lang_str.is_none() {
        anyhow::bail!("Either --template or --lang must be provided in non-interactive mode");
    }

    Ok(TemplateConfig {
        project_name,
        project_path,
        template_type: TemplateType::Empty,
        server_lang: parse_server_lang(&server_lang_str)?,
        client_lang: None,
        github_repo: None,
        template_def: None,
        use_local: true,
        native_aot: false,
    })
}

pub fn ensure_empty_directory(_project_name: &str, project_path: &Path, is_server_only: bool) -> anyhow::Result<()> {
    if project_path.exists() {
        if !project_path.is_dir() {
            anyhow::bail!(
                "Path {} exists but is not a directory. A new SpacetimeDB project must be initialized in an empty directory.",
                project_path.display()
            );
        }

        if std::fs::read_dir(project_path).unwrap().count() > 0 {
            if is_server_only {
                let server_dir = project_path.join("spacetimedb");
                if server_dir.exists() && std::fs::read_dir(server_dir).unwrap().count() > 0 {
                    anyhow::bail!(
                        "A SpacetimeDB module already exists in the target directory: {}",
                        project_path.display()
                    );
                }
            } else {
                anyhow::bail!(
                    "Cannot create new SpacetimeDB project in non-empty directory: {}",
                    project_path.display()
                );
            }
        }
    } else {
        fs::create_dir_all(project_path).context("Failed to create directory")?;
    }
    Ok(())
}

async fn get_template_config_interactive(
    options: &InitOptions,
    project_name: String,
    project_path: PathBuf,
) -> anyhow::Result<TemplateConfig> {
    let theme = ColorfulTheme::default();

    // Check if template is provided
    if let Some(template_str) = options.template.as_ref() {
        println!("{} {}", "Template:".bold(), template_str);

        let templates = fetch_templates_list().await?;
        return create_template_config_from_template_str(project_name, project_path, template_str, &templates);
    }

    let server_lang_arg = options.lang.as_ref();
    if server_lang_arg.is_some() {
        let server_lang = parse_server_lang(&server_lang_arg.cloned())?;
        if let Some(lang_str) = server_lang_arg {
            println!("{} {}", "Server language:".bold(), lang_str);
        }

        return Ok(TemplateConfig {
            project_name,
            project_path,
            template_type: TemplateType::Empty,
            server_lang,
            client_lang: None,
            github_repo: None,
            template_def: None,
            use_local: true,
            native_aot: false,
        });
    }

    // Fully interactive mode - prompt for template/language selection
    let templates = fetch_templates_list().await?;

    // First menu: all language combinations from templates + GitHub + None.
    let mut templates_by_lang: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, template) in templates.iter().enumerate() {
        let server_lang = template.server_lang.as_deref();
        let client_lang = template.client_framework.as_deref().or(template.client_lang.as_deref());
        let lang = if server_lang == client_lang {
            format_language_label(server_lang)
        } else {
            format!(
                "{}/{}",
                format_language_label(server_lang),
                format_language_label(client_lang),
            )
        };
        templates_by_lang.entry(lang).or_default().push(idx);
    }

    let lang_keys: Vec<String> = templates_by_lang.keys().cloned().collect();
    let mut lang_items: Vec<String> = templates_by_lang
        .iter()
        .map(|(lang, template_indices)| {
            let count = template_indices.len();
            let template_word = if count == 1 { "template" } else { "templates" };
            format!("{lang} ({count} {template_word})")
        })
        .collect();
    lang_items.push("Clone from GitHub (owner/repo or git URL)".to_string());
    lang_items.push("None".to_string());

    let github_clone_index = lang_keys.len();
    let none_index = lang_keys.len() + 1;
    loop {
        let client_selection = FuzzySelect::with_theme(&theme)
            .with_prompt("Select a language (type to filter)")
            .items(&lang_items)
            .default(0)
            .interact()?;

        if client_selection < lang_keys.len() {
            let selected_lang = &lang_keys[client_selection];
            let template_indices = templates_by_lang
                .get(selected_lang)
                .ok_or_else(|| anyhow::anyhow!("No templates found for selected language"))?;

            let template = if template_indices.len() > 1 {
                let template_items: Vec<String> = template_indices
                    .iter()
                    .map(|&idx| {
                        let template = &templates[idx];
                        format!("{} - {}", template.id, template.description)
                    })
                    .collect();

                let pair_prompt = format!("Templates available for {selected_lang} (type to filter, Esc to go back)");
                let template_selection = FuzzySelect::with_theme(&theme)
                    .with_prompt(&pair_prompt)
                    .items(&template_items)
                    .default(0)
                    .interact_opt()?;

                let Some(template_selection) = template_selection else {
                    continue;
                };

                &templates[template_indices[template_selection]]
            } else {
                &templates[template_indices[0]]
            };

            return Ok(TemplateConfig {
                project_name,
                project_path,
                template_type: TemplateType::Builtin,
                server_lang: parse_server_lang(&template.server_lang)?,
                client_lang: parse_client_lang(&template.client_lang)?,
                github_repo: None,
                template_def: Some(template.clone()),
                use_local: true,
                native_aot: false,
            });
        } else if client_selection == github_clone_index {
            return loop {
                let repo_input = Input::<String>::with_theme(&theme)
                    .with_prompt("GitHub repository (owner/repo) or git URL")
                    .interact_text()?
                    .trim()
                    .to_string();
                if repo_input.is_empty() {
                    eprintln!("{}", "Please enter a GitHub repository.".bold());
                    continue;
                }
                break create_template_config_from_template_str(
                    project_name.clone(),
                    project_path.clone(),
                    &repo_input,
                    &templates,
                );
            };
        } else if client_selection == none_index {
            // Ask for server language only
            let server_lang_choices = vec!["Rust", "C#", "TypeScript"];
            let server_selection = Select::with_theme(&theme)
                .with_prompt("Select server language")
                .items(&server_lang_choices)
                .default(0)
                .interact()?;

            let server_lang = match server_selection {
                0 => Some(ServerLanguage::Rust),
                1 => Some(ServerLanguage::Csharp),
                2 => Some(ServerLanguage::TypeScript),
                _ => unreachable!("Invalid server language selection"),
            };

            return Ok(TemplateConfig {
                project_name,
                project_path,
                template_type: TemplateType::Empty,
                server_lang,
                client_lang: None,
                github_repo: None,
                template_def: None,
                use_local: true,
                native_aot: false,
            });
        } else {
            unreachable!("Invalid selection index");
        }
    }
}

fn format_language_label(lang: Option<&str>) -> String {
    match lang {
        Some(value) if value.eq_ignore_ascii_case("rust") => "Rust".to_string(),
        Some(value) if value.eq_ignore_ascii_case("csharp") || value.eq_ignore_ascii_case("c#") => "C#".to_string(),
        Some(value) if value.eq_ignore_ascii_case("typescript") => "TypeScript".to_string(),
        Some(value) if value.eq_ignore_ascii_case("cpp") || value.eq_ignore_ascii_case("c++") => "C++".to_string(),
        Some(value) if !value.trim().is_empty() => value.to_string(),
        _ => "None".to_string(),
    }
}

fn clone_github_template(repo_input: &str, target: &Path, is_server_only: bool) -> anyhow::Result<()> {
    let is_git_url = |s: &str| {
        s.starts_with("git@") || s.starts_with("ssh://") || s.starts_with("http://") || s.starts_with("https://")
    };

    let repo_url = if is_git_url(repo_input) {
        repo_input.to_string()
    } else if repo_input.contains('/') {
        format!("https://github.com/{}", repo_input)
    } else {
        anyhow::bail!("Invalid repository format. Use 'owner/repo' or full git clone URL");
    };

    println!("  Cloning from {}...", repo_url);

    let temp_dir = tempfile::tempdir()?;

    let mut builder = git2::build::RepoBuilder::new();

    let mut fetch_options = git2::FetchOptions::new();
    let mut callbacks = git2::RemoteCallbacks::new();

    callbacks.credentials(|_url, username_from_url, allowed_types| {
        if allowed_types.contains(git2::CredentialType::SSH_KEY)
            && let Some(username) = username_from_url
        {
            return git2::Cred::ssh_key_from_agent(username);
        }
        if allowed_types.contains(git2::CredentialType::USER_PASS_PLAINTEXT) {
            return git2::Cred::userpass_plaintext("", "");
        }
        if allowed_types.contains(git2::CredentialType::DEFAULT) {
            return git2::Cred::default();
        }
        Err(git2::Error::from_str("no auth method available"))
    });

    fetch_options.remote_callbacks(callbacks);
    builder.fetch_options(fetch_options);

    builder
        .clone(&repo_url, temp_dir.path())
        .context("Failed to clone repository")?;

    if is_server_only {
        let server_subdir = temp_dir.path().join("spacetimedb");
        let server_subdir_target = target.join("spacetimedb");
        copy_dir_all(&server_subdir, &server_subdir_target)?;
    } else {
        copy_dir_all(temp_dir.path(), target)?;
    }

    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> anyhow::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        if entry.file_name() == ".git" {
            continue;
        }

        if ty.is_dir() {
            copy_dir_all(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn get_spacetimedb_typescript_version() -> &'static str {
    embedded::get_typescript_bindings_version()
}

fn to_major_minor_patch_wildcard(version: &str) -> String {
    let mut parts = version.split('.');
    let major = parts.next();
    let minor = parts.next();
    match (major, minor) {
        (Some(major), Some(minor)) if !major.is_empty() && !minor.is_empty() => format!("{major}.{minor}.*"),
        _ => version.to_string(),
    }
}

/// Templates keep a `generate` script that regenerates their checked-in
/// bindings with `cargo run -p gen-bindings`. That tool only exists inside the
/// SpacetimeDB repository, so in a user's project the script can only fail.
/// Users regenerate bindings with `spacetime generate` (or the template's
/// `spacetime:generate` script) instead.
const MONOREPO_ONLY_SCRIPT_MARKER: &str = "gen-bindings";

fn remove_monorepo_only_scripts(package: &mut serde_json::Value) {
    if let Some(scripts) = package.get_mut("scripts").and_then(|s| s.as_object_mut()) {
        scripts.retain(|_, command| {
            !command
                .as_str()
                .is_some_and(|command| command.contains(MONOREPO_ONLY_SCRIPT_MARKER))
        });
    }
}

fn update_package_json(dir: &Path, package_name: &str) -> anyhow::Result<()> {
    let package_path = dir.join("package.json");
    if !package_path.exists() {
        return Ok(());
    }

    let content = fs::read_to_string(&package_path)?;
    let mut package: serde_json::Value = serde_json::from_str(&content)?;

    package["name"] = json!(package_name);

    // Update spacetimedb version if it exists in dependencies
    if let Some(deps) = package.get_mut("dependencies")
        && deps.get("spacetimedb").is_some()
    {
        deps["spacetimedb"] = json!(to_major_minor_patch_wildcard(get_spacetimedb_typescript_version()));
    }

    remove_monorepo_only_scripts(&mut package);

    let updated_content = serde_json::to_string_pretty(&package)?;
    fs::write(package_path, updated_content)?;

    Ok(())
}

fn update_cargo_toml_name(dir: &Path, package_name: &str) -> anyhow::Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let patch_wildcard = to_major_minor_patch_wildcard(version);
    let cargo_path = dir.join("Cargo.toml");
    if !cargo_path.exists() {
        return Ok(());
    }

    let original = fs::read_to_string(&cargo_path)?;
    let mut doc: DocumentMut = original.parse()?;

    let safe_name = package_name
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' })
        .collect::<String>();

    if let Some(package_item) = doc.get_mut("package")
        && let Some(package_table) = package_item.as_table_mut()
    {
        package_table["name"] = value(safe_name);
        if let Some(edition_item) = package_table.get_mut("edition")
            && edition_uses_workspace(edition_item)
        {
            *edition_item = value(embedded::get_workspace_edition());
        }
    }

    update_cargo_dependency_tables(doc.as_table_mut(), &patch_wildcard);
    if let Some(targets) = doc.get_mut("target").and_then(Item::as_table_mut) {
        for (_, target) in targets.iter_mut() {
            if let Some(table) = target.as_table_mut() {
                update_cargo_dependency_tables(table, &patch_wildcard);
            }
        }
    }

    let updated = doc.to_string();
    if updated != original {
        fs::write(cargo_path, updated)?;
    }
    Ok(())
}

/// Resolve repository dependencies in each Cargo dependency kind.
fn update_cargo_dependency_tables(table: &mut toml_edit::Table, patch_wildcard: &str) {
    for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
        let Some(deps_table) = table.get_mut(kind).and_then(Item::as_table_mut) else {
            continue;
        };
        let keys: Vec<String> = deps_table.iter().map(|(k, _)| k.to_string()).collect();
        for key in keys {
            if let Some(dep_item) = deps_table.get_mut(&key)
                && dependency_uses_workspace(dep_item)
            {
                if has_path(dep_item) {
                    if key == "spacetimedb" {
                        if let Some(version) = embedded::get_workspace_dependency_version(&key) {
                            let patch_wildcard = to_major_minor_patch_wildcard(version);
                            set_dependency_version(dep_item, patch_wildcard.as_str(), true);
                        }
                    } else if key == "spacetimedb-sdk" {
                        set_dependency_version(dep_item, patch_wildcard, true);
                    }
                    continue;
                }

                if uses_workspace(dep_item)
                    && let Some(version) = embedded::get_workspace_dependency_version(&key)
                {
                    let version = if key == "spacetimedb" || key == "spacetimedb-sdk" {
                        to_major_minor_patch_wildcard(version)
                    } else {
                        version.to_string()
                    };
                    set_dependency_version(dep_item, version.as_str(), key == "spacetimedb");
                }
            }
        }
    }
}

pub fn update_csproj_server_to_nuget(dir: &Path) -> anyhow::Result<()> {
    if let Some(csproj_path) = find_first_csproj(dir)? {
        let original =
            fs::read_to_string(&csproj_path).with_context(|| format!("reading {}", csproj_path.display()))?;
        let updated = update_csproj_package_ref_to_nuget(
            &original,
            "SpacetimeDB.Runtime",
            &get_spacetimedb_csharp_runtime_version(),
        );
        write_if_changed(csproj_path, original, updated)?;
    }
    Ok(())
}

pub fn update_csproj_client_to_nuget(dir: &Path) -> anyhow::Result<()> {
    if let Some(csproj_path) = find_first_csproj(dir)? {
        let original =
            fs::read_to_string(&csproj_path).with_context(|| format!("reading {}", csproj_path.display()))?;
        let updated = update_csproj_package_ref_to_nuget(
            &original,
            "SpacetimeDB.ClientSDK",
            &get_spacetimedb_csharp_clientsdk_version(),
        );
        write_if_changed(csproj_path, original, updated)?;
    }
    Ok(())
}

// Helpers

fn write_if_changed(path: PathBuf, original: String, updated: String) -> anyhow::Result<()> {
    if updated != original {
        fs::write(&path, updated).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

fn find_first_csproj(dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    if !dir.is_dir() {
        return Ok(None);
    }
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        if p.extension().map(|e| e == "csproj").unwrap_or(false) {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

fn update_csproj_package_ref_to_nuget(original: &str, include: &str, version: &str) -> String {
    let updated = remove_project_reference_lines(original);
    upsert_package_reference_text(&updated, include, version)
}

fn remove_project_reference_lines(original: &str) -> String {
    let mut updated = original
        .lines()
        .filter(|line| !line.contains("<ProjectReference"))
        .collect::<Vec<_>>()
        .join("\n");
    if original.ends_with('\n') {
        updated.push('\n');
    }
    updated
}

fn upsert_package_reference_text(original: &str, include: &str, version: &str) -> String {
    let include_attr = format!(r#"Include="{include}""#);
    let mut found = false;
    let mut updated = original
        .lines()
        .map(|line| {
            if line.contains("<PackageReference") && line.contains(&include_attr) {
                found = true;
                set_package_reference_version(line, version)
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if original.ends_with('\n') {
        updated.push('\n');
    }

    if found {
        return updated;
    }

    let package_reference = format!(
        r#"  <ItemGroup>
    <PackageReference Include="{include}" Version="{version}" />
  </ItemGroup>
"#
    );
    if let Some(pos) = updated.rfind("</Project>") {
        let (before, after) = updated.split_at(pos);
        format!("{}{}{}", before.trim_end(), package_reference, after)
    } else {
        updated
    }
}

fn set_package_reference_version(line: &str, version: &str) -> String {
    let version_attr = Regex::new(r#"Version="[^"]*""#).expect("valid regex");
    if version_attr.is_match(line) {
        return version_attr
            .replace(line, format!(r#"Version="{version}""#).as_str())
            .into_owned();
    }

    if let Some(pos) = line.rfind("/>") {
        return format!("{} Version=\"{}\" {}", line[..pos].trim_end(), version, &line[pos..]);
    }
    if let Some(pos) = line.rfind('>') {
        return format!("{} Version=\"{}\"{}", &line[..pos], version, &line[pos..]);
    }
    line.to_string()
}

fn get_spacetimedb_csharp_runtime_version() -> String {
    to_major_minor_patch_wildcard(env!("CARGO_PKG_VERSION"))
}

fn get_spacetimedb_csharp_clientsdk_version() -> String {
    to_major_minor_patch_wildcard(env!("CARGO_PKG_VERSION"))
}

/// Writes a `.env.local` file that includes all common
/// frontend environment variable variants for SpacetimeDB.
fn write_typescript_client_env_file(client_dir: &Path, db_name: &str, use_local: bool) -> anyhow::Result<()> {
    let env_path = client_dir.join(".env.local");

    let host = if use_local {
        "ws://localhost:3000"
    } else {
        "wss://maincloud.spacetimedb.com"
    };

    // Framework-agnostic variants
    let env_content = format!(
        "\
# Generic / backend
SPACETIMEDB_DB_NAME={db_name}
SPACETIMEDB_HOST={host}

# Vite
VITE_SPACETIMEDB_DB_NAME={db_name}
VITE_SPACETIMEDB_HOST={host}

# Next.js
NEXT_PUBLIC_SPACETIMEDB_DB_NAME={db_name}
NEXT_PUBLIC_SPACETIMEDB_HOST={host}

# Create React App
REACT_APP_SPACETIMEDB_DB_NAME={db_name}
REACT_APP_SPACETIMEDB_HOST={host}

# Expo
EXPO_PUBLIC_SPACETIMEDB_DB_NAME={db_name}
EXPO_PUBLIC_SPACETIMEDB_HOST={host}

# SvelteKit
PUBLIC_SPACETIMEDB_DB_NAME={db_name}
PUBLIC_SPACETIMEDB_HOST={host}
"
    );

    fs::write(&env_path, env_content)?;

    println!("✅ Wrote environment configuration to {}", env_path.display());
    Ok(())
}

pub async fn init_from_template(
    config: &TemplateConfig,
    project_path: &Path,
    is_server_only: bool,
    database_name: &str,
    dotnet_major: Option<u8>,
) -> anyhow::Result<()> {
    println!("{}", "Initializing project from template...".cyan());

    match config.template_type {
        TemplateType::Builtin => init_builtin(config, project_path, is_server_only, database_name, dotnet_major)?,
        TemplateType::GitHub => init_github_template(config, project_path, is_server_only)?,
        TemplateType::Empty => init_empty(config, project_path, dotnet_major)?,
    }

    // Install AI assistant rules for multiple editors/tools
    install_ai_rules(config, project_path)?;

    println!("{}", "Project initialized successfully!".green());

    Ok(())
}

fn init_builtin(
    config: &TemplateConfig,
    project_path: &Path,
    is_server_only: bool,
    database_name: &str,
    dotnet_major: Option<u8>,
) -> anyhow::Result<()> {
    let template_def = config
        .template_def
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Template definition missing"))?;

    let template_files = embedded::get_template_files();
    let dotnet_major = (config.server_lang == Some(ServerLanguage::Csharp))
        .then(|| dotnet_major.unwrap_or_else(resolve_default_dotnet_major));

    if !is_server_only {
        println!(
            "Setting up client ({})...",
            config.client_lang.map(|l| l.as_str()).unwrap_or("none")
        );
        let client_source = &template_def.client_source;
        if let Some(files) = template_files.get(client_source.as_str()) {
            copy_embedded_files(files, project_path, dotnet_major)?;
        } else {
            anyhow::bail!("Client template not found: {}", client_source);
        }

        // Update client name
        match config.client_lang {
            Some(ClientLanguage::TypeScript) => {
                update_package_json(project_path, &config.project_name)?;
                write_typescript_client_env_file(project_path, database_name, config.use_local)?;
                println!(
                    "{}",
                    "Note: Run 'npm install' in the project directory to install dependencies".yellow()
                );
            }
            Some(ClientLanguage::Rust) => {
                update_cargo_toml_name(project_path, &config.project_name)?;
            }
            Some(ClientLanguage::Csharp) => {
                update_csproj_client_to_nuget(project_path)?;
            }
            None => {}
        }
    }

    println!(
        "Setting up server ({})...",
        config.server_lang.map(|l| l.as_str()).unwrap_or("none")
    );
    let server_dir = project_path.join("spacetimedb");
    let server_source = &template_def.server_source;
    if let Some(files) = template_files.get(server_source.as_str()) {
        copy_embedded_files(files, &server_dir, dotnet_major)?;
    } else {
        anyhow::bail!("Server template not found: {}", server_source);
    }

    // Update server name
    match config.server_lang {
        Some(ServerLanguage::TypeScript) => {
            update_package_json(&server_dir, &config.project_name)?;
        }
        Some(ServerLanguage::Rust) => {
            update_cargo_toml_name(&server_dir, &config.project_name)?;
        }
        Some(ServerLanguage::Csharp) => {
            update_csproj_server_to_nuget(&server_dir)?;
        }
        Some(ServerLanguage::Cpp) => {
            // No name update needed for C++ at the moment
        }
        None => {}
    }

    if config.server_lang == Some(ServerLanguage::Csharp) {
        configure_csharp_project_files(&server_dir, dotnet_major.unwrap_or_else(resolve_default_dotnet_major))?;
    }

    Ok(())
}

fn copy_embedded_files(files: &HashMap<&str, &str>, target_dir: &Path, dotnet_major: Option<u8>) -> anyhow::Result<()> {
    let metadata: TemplateFileMetadata = files
        .get(".template.json")
        .map(|content| serde_json::from_str(content))
        .transpose()
        .context("Invalid template file requirements")?
        .unwrap_or_default();
    for (file_path, content) in files {
        // Skip .template.json files - they're only for template metadata
        if file_path.ends_with(".template.json") {
            continue;
        }
        if metadata.file_requirements.iter().any(|(path, requirements)| {
            Path::new(file_path).starts_with(path)
                && !dotnet_major.is_some_and(|major| major >= requirements.min_dotnet_version)
        }) {
            continue;
        }

        let full_path = target_dir.join(file_path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if full_path.extension().is_some_and(|extension| extension == "csproj")
            && csproj_has_package_reference(content, "SpacetimeDB.Testing", None)
        {
            fs::write(
                &full_path,
                upsert_package_reference_text(
                    content,
                    "SpacetimeDB.Testing",
                    &get_spacetimedb_csharp_runtime_version(),
                ),
            )?;
        } else {
            fs::write(&full_path, content)?;
        }
    }
    Ok(())
}

fn init_github_template(config: &TemplateConfig, project_path: &Path, is_server_only: bool) -> anyhow::Result<()> {
    let repo = config.github_repo.as_ref().unwrap();
    clone_github_template(repo, project_path, is_server_only)?;

    let package_path = project_path.join("package.json");
    if package_path.exists() {
        let content = fs::read_to_string(&package_path)?;
        let mut package: serde_json::Value = serde_json::from_str(&content)?;
        package["name"] = json!(config.project_name.clone());
        let updated_content = serde_json::to_string_pretty(&package)?;
        fs::write(package_path, updated_content)?;
    }

    println!("{}", "Note: Custom templates require manual configuration.".yellow());

    Ok(())
}

fn init_empty(config: &TemplateConfig, project_path: &Path, dotnet_major: Option<u8>) -> anyhow::Result<()> {
    match config.server_lang {
        Some(ServerLanguage::Rust) => {
            println!("Setting up Rust server...");
            let server_dir = project_path.join("spacetimedb");
            init_empty_rust_server(&server_dir, &config.project_name)?;
        }
        Some(ServerLanguage::Csharp) => {
            println!("Setting up C# server...");
            let server_dir = project_path.join("spacetimedb");
            init_empty_csharp_server(&server_dir, &config.project_name, dotnet_major)?;
        }
        Some(ServerLanguage::TypeScript) => {
            println!("Setting up TypeScript server...");
            let server_dir = project_path.join("spacetimedb");
            init_empty_typescript_server(&server_dir, &config.project_name)?;
        }
        Some(ServerLanguage::Cpp) => {
            println!("Setting up C++ server...");
            let server_dir = project_path.join("spacetimedb");
            init_empty_cpp_server(&server_dir, &config.project_name)?;
        }
        None => {}
    }

    Ok(())
}

fn init_empty_rust_server(server_dir: &Path, project_name: &str) -> anyhow::Result<()> {
    init_rust_project(server_dir)?;
    update_cargo_toml_name(server_dir, project_name)?;
    Ok(())
}

fn init_empty_csharp_server(server_dir: &Path, _project_name: &str, dotnet_major: Option<u8>) -> anyhow::Result<()> {
    init_csharp_project(server_dir, dotnet_major)
}

fn init_empty_typescript_server(server_dir: &Path, project_name: &str) -> anyhow::Result<()> {
    init_typescript_project(server_dir)?;
    update_package_json(server_dir, project_name)?;
    Ok(())
}

fn init_empty_cpp_server(server_dir: &Path, _project_name: &str) -> anyhow::Result<()> {
    init_cpp_project(server_dir)
}

fn print_next_steps(config: &TemplateConfig, database_name: &str, _project_path: &Path) -> anyhow::Result<()> {
    println!();
    println!("{}", "Next steps:".bold());

    let rel_path = config
        .project_path
        .strip_prefix(std::env::current_dir()?)
        .unwrap_or(&config.project_path);

    if rel_path != Path::new(".") && rel_path != Path::new("") {
        println!("  cd {}", rel_path.display());
    }

    match (config.template_type, config.server_lang, config.client_lang) {
        (TemplateType::Builtin, Some(ServerLanguage::Rust), Some(ClientLanguage::Rust)) => {
            println!(
                "  spacetime publish --module-path spacetimedb {}{}",
                if config.use_local { "--server local " } else { "" },
                database_name
            );
            println!("  spacetime generate --lang rust --out-dir src/module_bindings --module-path spacetimedb");
            println!("  cargo run");
        }
        (TemplateType::Builtin, Some(ServerLanguage::TypeScript), Some(ClientLanguage::TypeScript)) => {
            println!("  npm install");
            println!(
                "  spacetime publish --module-path spacetimedb {}{}",
                if config.use_local { "--server local " } else { "" },
                database_name
            );
            println!("  spacetime generate --lang typescript --out-dir src/module_bindings --module-path spacetimedb");
            println!("  npm run dev");
        }
        (TemplateType::Builtin, Some(ServerLanguage::Csharp), Some(ClientLanguage::Csharp)) => {
            println!(
                "  spacetime publish --module-path spacetimedb {}{}",
                if config.use_local { "--server local " } else { "" },
                database_name
            );
            println!("  spacetime generate --lang csharp --out-dir module_bindings --module-path spacetimedb");
        }
        (TemplateType::Empty, _, Some(ClientLanguage::TypeScript)) => {
            println!("  npm install");
            if config.server_lang.is_some() {
                println!(
                    "  spacetime publish --module-path spacetimedb {}{}",
                    if config.use_local { "--server local " } else { "" },
                    database_name
                );
                println!(
                    "  spacetime generate --lang typescript --out-dir src/module_bindings --module-path spacetimedb"
                );
            }
            println!("  npm run dev");
        }
        (TemplateType::Empty, _, Some(ClientLanguage::Rust)) => {
            if config.server_lang.is_some() {
                println!(
                    "  spacetime publish --module-path spacetimedb {}{}",
                    if config.use_local { "--server local " } else { "" },
                    database_name
                );
                println!("  spacetime generate --lang rust --out-dir src/module_bindings --module-path spacetimedb");
            }
            println!("  cargo run");
        }
        (_, _, _) => {
            println!("  # Follow the template's README for setup instructions");
        }
    }

    println!();
    println!("Learn more: {}", "https://spacetimedb.com/docs".cyan());

    Ok(())
}

fn check_for_cargo() -> bool {
    match std::env::consts::OS {
        "linux" | "freebsd" | "netbsd" | "openbsd" | "solaris" | "macos" => {
            if find_executable("cargo").is_some() {
                return true;
            }
            println!("{}", "Warning: You have created a rust project, but you are missing cargo. You should install cargo with the following command:\n\n\tcurl https://sh.rustup.rs -sSf | sh\n".yellow());
        }
        "windows" => {
            if find_executable("cargo.exe").is_some() {
                return true;
            }
            println!("{}", "Warning: You have created a rust project, but you are missing `cargo`. Visit https://www.rust-lang.org/tools/install for installation instructions:\n\n\tYou have created a rust project, but you are missing cargo.\n".yellow());
        }
        unsupported_os => {
            println!("{}", format!("This OS may be unsupported: {unsupported_os}").yellow());
        }
    }
    false
}

pub(crate) fn resolve_default_dotnet_major() -> u8 {
    let installed_majors = installed_dotnet_sdk_majors();
    if let Some(reason) = dotnet8_default_reason(std::env::consts::OS, installed_majors.as_deref()) {
        match reason {
            Dotnet8DefaultReason::MacOsHost => println!(
                "{}",
                "Warning: NativeAOT-LLVM does not support macOS hosts, so this C# project will target .NET 8. .NET 8 support will be deprecated soon."
                    .yellow()
            ),
            Dotnet8DefaultReason::OnlySdkInstalled => println!(
                "{}",
                "Warning: Only the .NET 8 SDK is installed, so this C# project will target .NET 8. .NET 8 support will be deprecated soon; install .NET 10 to create new C# modules targeting .NET 10."
                    .yellow()
            ),
        }
        return 8;
    }

    10
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dotnet8DefaultReason {
    MacOsHost,
    OnlySdkInstalled,
}

fn dotnet8_default_reason(os: &str, majors: Option<&[u8]>) -> Option<Dotnet8DefaultReason> {
    if os == "macos" {
        return Some(Dotnet8DefaultReason::MacOsHost);
    }

    majors
        .is_some_and(|majors| majors == [8])
        .then_some(Dotnet8DefaultReason::OnlySdkInstalled)
}

fn installed_dotnet_sdk_majors() -> Option<Vec<u8>> {
    let dotnet = match std::env::consts::OS {
        "windows" => find_executable("dotnet.exe").or_else(|| find_executable("dotnet"))?,
        _ => find_executable("dotnet")?,
    };
    let output = std::process::Command::new(dotnet).arg("--list-sdks").output().ok()?;
    if !output.status.success() {
        return None;
    }

    let stdout = String::from_utf8(output.stdout).ok()?;
    let mut majors = stdout.lines().filter_map(parse_dotnet_sdk_major).collect::<Vec<_>>();
    majors.sort_unstable();
    majors.dedup();
    Some(majors)
}

fn parse_dotnet_sdk_major(line: &str) -> Option<u8> {
    line.split_whitespace().next()?.split('.').next()?.parse().ok()
}

fn check_for_dotnet() -> bool {
    use std::fmt::Write;

    let subpage = match std::env::consts::OS {
        "windows" => {
            if find_executable("dotnet.exe").is_some() {
                return true;
            }
            Some("windows")
        }
        os => {
            if find_executable("dotnet").is_some() {
                return true;
            }
            match os {
                "linux" | "macos" => Some(os),
                // can't give any hint for those other OS
                _ => None,
            }
        }
    };
    let mut msg = "Warning: You have created a C# project, but you are missing dotnet CLI.".to_owned();
    if let Some(subpage) = subpage {
        write!(
            msg,
            " Check out https://docs.microsoft.com/en-us/dotnet/core/install/{subpage}/ for installation instructions."
        )
        .unwrap();
    }
    println!("{}", msg.yellow());
    false
}

fn check_for_git() -> bool {
    match std::env::consts::OS {
        "linux" | "freebsd" | "netbsd" | "openbsd" | "solaris" => {
            if find_executable("git").is_some() {
                return true;
            }
            println!(
                "{}",
                "Warning: Git is not installed. You should install git using your package manager.\n".yellow()
            );
        }
        "macos" => {
            if find_executable("git").is_some() {
                return true;
            }
            println!(
                "{}",
                "Warning: Git is not installed. You can install git by invoking:\n\n\tgit --version\n".yellow()
            );
        }
        "windows" => {
            if find_executable("git.exe").is_some() {
                return true;
            }

            println!("{}", "Warning: You are missing git. You should install git from here:\n\n\thttps://git-scm.com/download/win\n".yellow());
        }
        unsupported_os => {
            println!("{}", format!("This OS may be unsupported: {unsupported_os}").yellow());
        }
    }
    false
}

pub async fn exec(mut config: Config, args: &ArgMatches) -> anyhow::Result<PathBuf> {
    let options = InitOptions::from_args(args)?;

    // --template without arg prints templates list and link to website
    if options.template.as_deref() == Some("") {
        print_templates_list().await?;
        return Ok(PathBuf::new());
    }

    let is_interactive = !options.non_interactive;
    let template = options.template.as_ref();
    let server_lang = options.lang.as_ref();
    let project_name_arg = options.project_name.as_ref();

    // Validate that template and lang options are not used together
    if template.is_some() && server_lang.is_some() {
        anyhow::bail!("Cannot specify both --template and --lang. Language is determined by the template.");
    }

    // Validate that --native-aot is only used with C# projects
    if options.native_aot {
        if let Some(lang) = server_lang
            && lang.to_lowercase() != "csharp"
            && lang.to_lowercase() != "c#"
        {
            anyhow::bail!("--native-aot is only supported for C# projects (--lang csharp)");
        }
        // Print warning about Windows-only support
        println!(
            "{}",
            "Note: NativeAOT-LLVM is experimental and building for this platform is currently only supported on Windows.".yellow()
        );
    }

    // Validate that --dotnet-version is only used with C# projects
    if options.dotnet_version.is_some()
        && let Some(lang) = server_lang
        && lang.to_lowercase() != "csharp"
        && lang.to_lowercase() != "c#"
    {
        anyhow::bail!("--dotnet-version is only supported for C# projects (--lang csharp)");
    }

    if !is_interactive {
        // In non-interactive mode, validate all required args are present
        if project_name_arg.is_none() {
            anyhow::bail!("PROJECT_NAME is required in non-interactive mode");
        }
        if template.is_none() && server_lang.is_none() {
            anyhow::bail!("Either --template or --lang must be provided in non-interactive mode");
        }
    }

    exec_with_options(&mut config, &options).await
}

pub fn init_rust_project(project_path: &Path) -> anyhow::Result<()> {
    let export_files = vec![
        (
            include_str!("../../../../templates/basic-rs/spacetimedb/Cargo.toml"),
            "Cargo.toml",
        ),
        (
            include_str!("../../../../templates/basic-rs/spacetimedb/src/lib.rs"),
            "src/lib.rs",
        ),
    ];

    for data_file in export_files {
        let path = project_path.join(data_file.1);
        create_directory(path.parent().unwrap())?;
        std::fs::write(path, data_file.0)?;
    }

    check_for_cargo();
    check_for_git();

    Ok(())
}

pub fn init_csharp_project(project_path: &Path, dotnet_major: Option<u8>) -> anyhow::Result<()> {
    check_for_dotnet();
    check_for_git();

    let dotnet_major = dotnet_major.unwrap_or_else(resolve_default_dotnet_major);

    let export_files = vec![
        (
            csharp_csproj_for_target(
                include_str!("../../../../templates/basic-cs/spacetimedb/StdbModule.csproj"),
                dotnet_major,
            )?,
            "StdbModule.csproj",
        ),
        (
            include_str!("../../../../templates/basic-cs/spacetimedb/Lib.cs").to_string(),
            "Lib.cs",
        ),
        (csharp_global_json(dotnet_major).to_string(), "global.json"),
    ];

    for data_file in export_files {
        let path = project_path.join(data_file.1);
        create_directory(path.parent().unwrap())?;
        std::fs::write(path, data_file.0)?;
    }

    Ok(())
}

fn csharp_global_json(dotnet_major: u8) -> &'static str {
    match dotnet_major {
        8 => "{\n  \"sdk\": {\n    \"version\": \"8.0.100\",\n    \"rollForward\": \"latestFeature\"\n  }\n}\n",
        10 => "{\n  \"sdk\": {\n    \"version\": \"10.0.100\",\n    \"rollForward\": \"latestMinor\"\n  }\n}\n",
        _ => unreachable!("unsupported .NET version should have been validated before init"),
    }
}

fn csharp_csproj_for_target(content: &str, dotnet_major: u8) -> anyhow::Result<String> {
    let target_framework = match dotnet_major {
        8 => "net8.0",
        10 => "net10.0",
        _ => unreachable!("unsupported .NET version should have been validated before init"),
    };
    let target_framework_property = format!("<TargetFramework>{target_framework}</TargetFramework>");
    if content.contains("<TargetFrameworks>net8.0;net10.0</TargetFrameworks>") {
        return Ok(content.replace(
            "<TargetFrameworks>net8.0;net10.0</TargetFrameworks>",
            &target_framework_property,
        ));
    }

    anyhow::bail!("Invalid C# template: missing net8.0/net10.0 TargetFrameworks property")
}

fn configure_csharp_project_files(project_path: &Path, dotnet_major: u8) -> anyhow::Result<()> {
    let global_json_path = project_path.join("global.json");
    std::fs::write(&global_json_path, csharp_global_json(dotnet_major))?;

    let csproj_path = project_path.join("StdbModule.csproj");
    let csproj = std::fs::read_to_string(&csproj_path)?;
    std::fs::write(&csproj_path, csharp_csproj_for_target(&csproj, dotnet_major)?)?;

    Ok(())
}

fn csproj_has_package_reference(content: &str, include: &str, version: Option<&str>) -> bool {
    fn element_has_package_reference(element: &xmltree::Element, include: &str, version: Option<&str>) -> bool {
        if element.name == "PackageReference"
            && element.attributes.get("Include").map(String::as_str) == Some(include)
            && version.is_none_or(|version| element.attributes.get("Version").map(String::as_str) == Some(version))
        {
            return true;
        }

        element.children.iter().any(|node| {
            let xmltree::XMLNode::Element(child) = node else {
                return false;
            };
            element_has_package_reference(child, include, version)
        })
    }

    xmltree::Element::parse(content.as_bytes())
        .map(|root| element_has_package_reference(&root, include, version))
        .unwrap_or(false)
}

/// Adds NativeAOT-LLVM project configuration to an existing C# .csproj file and creates NuGet.Config.
///
/// The configuration differs depending on the target .NET version:
///
/// **.NET 8 AOT** (`--native-aot`): Keeps `net8.0` TFM and adds explicit ILCompiler.LLVM 8.0.0-*
/// package references, gated on `SPACETIMEDB_WASM_AOT=1`.
///
/// **.NET 10 AOT**: The templates already reference ILCompiler.LLVM conditionally on
/// `RuntimeIdentifier=wasi-wasm`, so the project needs no further changes.
///
/// Both paths need a NuGet.Config with the dotnet-experimental feed for ILCompiler.LLVM resolution.
fn add_native_aot_packages_to_csproj(project_path: &Path, dotnet_major: Option<u8>) -> anyhow::Result<()> {
    let csproj_path = project_path.join("StdbModule.csproj");
    if !csproj_path.exists() {
        anyhow::bail!("Could not find StdbModule.csproj at {}", csproj_path.display());
    }

    let content = std::fs::read_to_string(&csproj_path)?;

    let new_content = if dotnet_major == Some(8) {
        let has_net8_native_aot_refs =
            csproj_has_package_reference(&content, "Microsoft.DotNet.ILCompiler.LLVM", Some("8.0.0-*"))
                && csproj_has_package_reference(
                    &content,
                    "runtime.$(NETCoreSdkPortableRuntimeIdentifier).Microsoft.DotNet.ILCompiler.LLVM",
                    Some("8.0.0-*"),
                );

        if has_net8_native_aot_refs {
            content
        } else {
            // .NET 8 AOT: keep net8.0 TFM, add explicit ILCompiler.LLVM package references.
            let native_aot_config = r#"
  <ItemGroup Condition="'$(SPACETIMEDB_WASM_AOT)' == '1'">
    <PackageReference Include="Microsoft.DotNet.ILCompiler.LLVM" Version="8.0.0-*" />
    <PackageReference Include="runtime.$(NETCoreSdkPortableRuntimeIdentifier).Microsoft.DotNet.ILCompiler.LLVM" Version="8.0.0-*" />
  </ItemGroup>
"#;
            if let Some(pos) = content.rfind("</Project>") {
                let (before, after) = content.split_at(pos);
                format!("{}{}{}", before.trim_end(), native_aot_config, after)
            } else {
                anyhow::bail!("Invalid .csproj file: missing </Project> tag");
            }
        }
    } else {
        content
    };

    std::fs::write(&csproj_path, new_content)?;
    println!(
        "{} Added NativeAOT-LLVM project configuration to {}",
        "✓".green(),
        csproj_path.display()
    );

    // Create NuGet.Config with the dotnet-experimental feed required for ILCompiler.LLVM packages
    let nuget_config_path = project_path.join("NuGet.Config");
    let nuget_config_content = r#"<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <packageSources>
    <clear />
    <add key="dotnet-experimental" value="https://pkgs.dev.azure.com/dnceng/public/_packaging/dotnet-experimental/nuget/v3/index.json" />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
  </packageSources>
  <packageSourceMapping>
    <!-- Experimental packages for NativeAOT-LLVM compilation -->
    <packageSource key="dotnet-experimental">
      <package pattern="Microsoft.DotNet.ILCompiler.LLVM" />
      <package pattern="runtime.*" />
    </packageSource>
    <!-- Fallback for other packages -->
    <packageSource key="nuget.org">
      <package pattern="*" />
    </packageSource>
  </packageSourceMapping>
</configuration>
"#;

    std::fs::write(&nuget_config_path, nuget_config_content)?;
    println!(
        "{} Created {} with dotnet-experimental feed",
        "✓".green(),
        nuget_config_path.display()
    );

    Ok(())
}

pub fn init_typescript_project(project_path: &Path) -> anyhow::Result<()> {
    let export_files = vec![
        (
            include_str!("../../../../templates/basic-ts/spacetimedb/package.json"),
            "package.json",
        ),
        (
            include_str!("../../../../templates/basic-ts/spacetimedb/tsconfig.json"),
            "tsconfig.json",
        ),
        (
            include_str!("../../../../templates/basic-ts/spacetimedb/src/index.ts"),
            "src/index.ts",
        ),
    ];

    check_for_git();

    for data_file in export_files {
        let path = project_path.join(data_file.1);
        create_directory(path.parent().unwrap())?;
        std::fs::write(path, data_file.0)?;
    }

    Ok(())
}

pub fn init_cpp_project(project_path: &Path) -> anyhow::Result<()> {
    let export_files = vec![
        (
            include_str!("../../../../templates/basic-cpp/spacetimedb/CMakeLists.txt"),
            "CMakeLists.txt",
        ),
        (
            include_str!("../../../../templates/basic-cpp/spacetimedb/src/lib.cpp"),
            "src/lib.cpp",
        ),
        (
            include_str!("../../../../templates/basic-cpp/spacetimedb/.gitignore"),
            ".gitignore",
        ),
    ];

    for data_file in export_files {
        let path = project_path.join(data_file.1);
        create_directory(path.parent().unwrap())?;
        std::fs::write(path, data_file.0)?;
    }

    check_for_emscripten_and_cmake();
    check_for_git();

    Ok(())
}

pub async fn exec_init_rust(args: &ArgMatches) -> anyhow::Result<()> {
    let project_path = args.get_one::<PathBuf>("project-path").unwrap();
    init_rust_project(project_path)?;

    println!(
        "{}",
        format!("Project successfully created at path: {}", project_path.display()).green()
    );

    Ok(())
}

pub async fn exec_init_csharp(args: &ArgMatches) -> anyhow::Result<()> {
    let project_path = args.get_one::<PathBuf>("project-path").unwrap();
    init_csharp_project(project_path, None)?;

    println!(
        "{}",
        format!("Project successfully created at path: {}", project_path.display()).green()
    );

    Ok(())
}

fn create_directory(path: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(path).context("Failed to create directory")
}

pub fn parse_server_lang(lang: &Option<String>) -> anyhow::Result<Option<ServerLanguage>> {
    match lang.as_deref() {
        Some(s) => Ok(ServerLanguage::from_str(s)?),
        None => Ok(None),
    }
}

pub fn parse_client_lang(lang: &Option<String>) -> anyhow::Result<Option<ClientLanguage>> {
    match lang.as_deref() {
        Some(s) => Ok(ClientLanguage::from_str(s)?),
        None => Ok(None),
    }
}

fn edition_uses_workspace(item: &Item) -> bool {
    match item {
        Item::Value(val) => val
            .as_inline_table()
            .map(|table| table.get("workspace").is_some())
            .unwrap_or(false),
        Item::Table(table) => table.get("workspace").is_some(),
        _ => false,
    }
}

fn dependency_uses_workspace(item: &Item) -> bool {
    uses_workspace(item) || has_path(item)
}

fn uses_workspace(item: &Item) -> bool {
    match item {
        Item::Value(val) => val
            .as_inline_table()
            .map(|table| table.get("workspace").is_some())
            .unwrap_or(false),
        Item::Table(table) => table.get("workspace").is_some(),
        _ => false,
    }
}

fn has_path(item: &Item) -> bool {
    match item {
        Item::Value(val) => val
            .as_inline_table()
            .map(|table| table.get("path").is_some())
            .unwrap_or(false),
        Item::Table(table) => table.get("path").is_some(),
        _ => false,
    }
}

fn set_dependency_version(item: &mut Item, version: &str, remove_path: bool) {
    if let Item::Value(val) = item
        && let Some(inline) = val.as_inline_table_mut()
    {
        inline.remove("workspace");
        if remove_path {
            inline.remove("path");
        }
        inline.insert("version", toml_edit::Value::from(version.to_string()));
        return;
    }

    if let Item::Table(table) = item {
        table.remove("workspace");
        if remove_path {
            table.remove("path");
        }
        table["version"] = value(version.to_string());
        return;
    }

    *item = value(version.to_string());
}

/// Install AI assistant rules for multiple editors/tools.
/// Reads from embedded skill files (skills/*/SKILL.md) and writes to:
/// - .cursor/rules/ (Cursor) — with .mdc frontmatter
/// - CLAUDE.md (Claude Code)
/// - AGENTS.md (Opencode)
/// - .windsurfrules (Windsurf)
/// - .github/copilot-instructions.md (VS Code Copilot)
fn install_ai_rules(config: &TemplateConfig, project_path: &Path) -> anyhow::Result<()> {
    // Collect relevant skills based on server and client languages
    let mut skills: Vec<(&str, &str)> = Vec::new();

    // Always include shared skills
    if let Some(content) = embedded::get_skill("concepts") {
        skills.push(("concepts", content));
    }
    if let Some(content) = embedded::get_skill("cli") {
        skills.push(("cli", content));
    }

    // Server language skill
    if let Some(server_lang) = config.server_lang {
        let name = match server_lang {
            ServerLanguage::Rust => "rust-server",
            ServerLanguage::TypeScript => "typescript-server",
            ServerLanguage::Csharp => "csharp-server",
            ServerLanguage::Cpp => "cpp-server",
        };
        if let Some(content) = embedded::get_skill(name) {
            skills.push((name, content));
        }
        // C++ server projects use Unreal as their client SDK
        if server_lang == ServerLanguage::Cpp
            && let Some(content) = embedded::get_skill("unreal")
        {
            skills.push(("unreal", content));
        }
    }

    // Client language skill(s)
    if let Some(client_lang) = config.client_lang {
        let names: &[&str] = match client_lang {
            ClientLanguage::Rust => &[], // no Rust client skill yet
            ClientLanguage::TypeScript => &["typescript-client"],
            ClientLanguage::Csharp => &["csharp-client", "unity"],
        };
        for name in names {
            if let Some(content) = embedded::get_skill(name) {
                skills.push((name, content));
            }
        }
    }

    // 1. Cursor: .cursor/rules/ directory with separate .mdc files
    let cursor_dir = project_path.join(".cursor/rules");
    fs::create_dir_all(&cursor_dir)?;
    for (name, content) in &skills {
        let mdc_content = skill_to_mdc(content);
        fs::write(cursor_dir.join(format!("{}.mdc", name)), &mdc_content)?;
    }

    // Build combined content for single-file AI assistants
    // Strip the YAML frontmatter from skills for non-Cursor tools
    let combined_content: String = skills
        .iter()
        .map(|(_, content)| strip_frontmatter(content))
        .collect::<Vec<_>>()
        .join("\n\n");

    // 2. Claude Code: CLAUDE.md
    fs::write(project_path.join("CLAUDE.md"), &combined_content)?;

    // 3. Opencode: AGENTS.md
    fs::write(project_path.join("AGENTS.md"), &combined_content)?;

    // 4. Windsurf: .windsurfrules
    fs::write(project_path.join(".windsurfrules"), &combined_content)?;

    // 5. VS Code Copilot: .github/copilot-instructions.md
    let github_dir = project_path.join(".github");
    fs::create_dir_all(&github_dir)?;
    fs::write(github_dir.join("copilot-instructions.md"), &combined_content)?;

    Ok(())
}

/// Convert a SKILL.md file to Cursor .mdc format.
/// Parses the SKILL.md frontmatter for cursor_globs and cursor_always_apply,
/// then generates Cursor-compatible frontmatter.
fn skill_to_mdc(content: &str) -> String {
    let (frontmatter, body) = split_frontmatter(content);

    // Parse cursor-specific fields from frontmatter
    let mut description = String::new();
    let mut cursor_globs = String::new();
    let mut cursor_always_apply = false;

    for line in frontmatter.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("description:") {
            description = val.trim().trim_matches('"').to_string();
        } else if let Some(val) = line.strip_prefix("cursor_globs:") {
            cursor_globs = val.trim().trim_matches('"').to_string();
        } else if let Some(val) = line.strip_prefix("cursor_always_apply:") {
            cursor_always_apply = val.trim() == "true";
        }
    }

    let mut mdc = String::new();
    mdc.push_str("---\n");
    if !description.is_empty() {
        mdc.push_str(&format!("description: \"{}\"\n", description));
    }
    if !cursor_globs.is_empty() {
        mdc.push_str(&format!("globs: {}\n", cursor_globs));
    }
    mdc.push_str(&format!("alwaysApply: {}\n", cursor_always_apply));
    mdc.push_str("---\n\n");
    mdc.push_str(body);
    mdc
}

/// Split content into (frontmatter, body). Frontmatter is the text between --- delimiters.
fn split_frontmatter(content: &str) -> (&str, &str) {
    if let Some(after_opening) = content.strip_prefix("---")
        && let Some(end_idx) = after_opening.find("\n---")
    {
        let frontmatter = &after_opening[..end_idx];
        let body = &after_opening[end_idx + 4..]; // 4 for \n---
        let body = body.trim_start_matches('\n');
        return (frontmatter, body);
    }
    ("", content)
}

/// Strip YAML frontmatter (the --- delimited section at the start)
fn strip_frontmatter(content: &str) -> &str {
    split_frontmatter(content).1
}

/// Check if Emscripten and CMake tooling are available in PATH.
///
/// On Windows, looks for emcc.bat and cmake.exe.
/// On Unix-like systems, looks for emcc and cmake.
///
/// Returns true if both tools are found, false otherwise with helpful warnings.
fn check_for_emscripten_and_cmake() -> bool {
    // Check for emcc with platform-specific extension
    #[cfg(windows)]
    let emcc_ok = find_executable("emcc.bat").is_some();
    #[cfg(not(windows))]
    let emcc_ok = find_executable("emcc").is_some();

    // Check for cmake with platform-specific extension
    #[cfg(windows)]
    let cmake_ok = find_executable("cmake.exe").is_some();
    #[cfg(not(windows))]
    let cmake_ok = find_executable("cmake").is_some();

    if emcc_ok && cmake_ok {
        return true;
    }

    // Print helpful warnings about missing tools
    println!(
        "{}",
        "Warning: You have created a C++ project, but you are missing emcc (Emscripten) or cmake.".yellow()
    );

    if !emcc_ok {
        println!(
            "{}",
            "Install Emscripten from: https://emscripten.org/docs/getting_started/downloads.html".yellow()
        );
        println!(
            "{}",
            "Note: After installing, activate the environment with: emsdk_env.bat (Windows) or source emsdk_env.sh (Unix)".yellow()
        );
    }

    if !cmake_ok {
        println!("{}", "Install CMake from: https://cmake.org/download/".yellow());
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli_patch_wildcard() -> String {
        to_major_minor_patch_wildcard(env!("CARGO_PKG_VERSION"))
    }

    fn dependency_version<'a>(doc: &'a DocumentMut, name: &str) -> Option<&'a str> {
        let dep = doc.get("dependencies")?.get(name)?;
        match dep {
            Item::Value(value) => value
                .as_inline_table()
                .and_then(|table| table.get("version"))
                .and_then(|value| value.as_str()),
            Item::Table(table) => table.get("version").and_then(|value| value.as_str()),
            _ => dep.as_str(),
        }
    }

    fn dependency_has_path(doc: &DocumentMut, name: &str) -> bool {
        let Some(dep) = doc.get("dependencies").and_then(|deps| deps.get(name)) else {
            return false;
        };
        has_path(dep)
    }

    #[test]
    fn test_to_major_minor_patch_wildcard() {
        assert_eq!(to_major_minor_patch_wildcard("2.4.1"), "2.4.*");
        assert_eq!(to_major_minor_patch_wildcard("2.4"), "2.4.*");
        assert_eq!(to_major_minor_patch_wildcard("not-semver"), "not-semver");
    }

    #[test]
    fn test_update_package_json_uses_major_minor_patch_wildcard() {
        let temp = tempfile::TempDir::new().unwrap();
        let package_json = temp.path().join("package.json");
        std::fs::write(
            &package_json,
            r#"{
  "name": "old-name",
  "dependencies": {
    "spacetimedb": "workspace:^"
  }
}"#,
        )
        .unwrap();

        update_package_json(temp.path(), "new-name").unwrap();

        let content = std::fs::read_to_string(package_json).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["name"], "new-name");
        assert_eq!(
            parsed["dependencies"]["spacetimedb"],
            to_major_minor_patch_wildcard(get_spacetimedb_typescript_version())
        );
    }

    #[test]
    fn test_update_package_json_removes_monorepo_only_scripts_from_every_template() {
        let mut templates_with_monorepo_scripts = 0;
        for (source, files) in embedded::get_template_files() {
            let Some(original) = files.get("package.json") else {
                continue;
            };
            let original: serde_json::Value = serde_json::from_str(original).unwrap();
            let original_scripts = original["scripts"].as_object().cloned().unwrap_or_default();
            if original_scripts
                .values()
                .any(|command| command.as_str().unwrap_or("").contains("gen-bindings"))
            {
                templates_with_monorepo_scripts += 1;
            }

            let temp = tempfile::TempDir::new().unwrap();
            let package_json = temp.path().join("package.json");
            std::fs::write(&package_json, serde_json::to_string(&original).unwrap()).unwrap();
            update_package_json(temp.path(), "my-app").unwrap();
            let updated: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&package_json).unwrap()).unwrap();
            let updated_scripts = updated["scripts"].as_object().cloned().unwrap_or_default();

            for (name, command) in &original_scripts {
                let command = command.as_str().unwrap_or("");
                if command.contains("gen-bindings") {
                    assert!(
                        !updated_scripts.contains_key(name),
                        "{source}: script `{name}` needs the SpacetimeDB repo but was kept"
                    );
                } else {
                    assert_eq!(
                        updated_scripts.get(name).and_then(|c| c.as_str()),
                        Some(command),
                        "{source}: script `{name}` should be kept unchanged"
                    );
                }
            }
        }
        // Guard against the marker going stale: if no template uses it any
        // more, this test no longer checks anything.
        assert!(
            templates_with_monorepo_scripts > 0,
            "no embedded template has a gen-bindings script; update MONOREPO_ONLY_SCRIPT_MARKER"
        );
    }

    #[test]
    fn test_update_package_json_keeps_package_without_scripts() {
        let temp = tempfile::TempDir::new().unwrap();
        let package_json = temp.path().join("package.json");
        std::fs::write(&package_json, r#"{ "name": "old-name" }"#).unwrap();

        update_package_json(temp.path(), "new-name").unwrap();

        let parsed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(package_json).unwrap()).unwrap();
        assert_eq!(parsed, serde_json::json!({ "name": "new-name" }));
    }

    #[test]
    fn test_update_cargo_toml_rewrites_spacetimedb_deps_to_patch_wildcards() {
        let temp = tempfile::TempDir::new().unwrap();
        let cargo_toml = temp.path().join("Cargo.toml");
        std::fs::write(
            &cargo_toml,
            r#"[package]
name = "old-name"
version = "0.1.0"
edition.workspace = true

[dependencies]
spacetimedb = { path = "../../../crates/bindings" }
spacetimedb-sdk = { path = "../../sdks/rust" }
bytes.workspace = true
"#,
        )
        .unwrap();

        update_cargo_toml_name(temp.path(), "new-name").unwrap();

        let content = std::fs::read_to_string(cargo_toml).unwrap();
        let doc: DocumentMut = content.parse().unwrap();
        assert_eq!(doc["package"]["name"].as_str(), Some("new_name"));
        assert_eq!(
            dependency_version(&doc, "spacetimedb"),
            Some(
                to_major_minor_patch_wildcard(embedded::get_workspace_dependency_version("spacetimedb").unwrap())
                    .as_str()
            )
        );
        assert!(!dependency_has_path(&doc, "spacetimedb"));
        assert_eq!(
            dependency_version(&doc, "spacetimedb-sdk"),
            Some(cli_patch_wildcard().as_str())
        );
        assert!(!dependency_has_path(&doc, "spacetimedb-sdk"));
        assert_eq!(
            dependency_version(&doc, "bytes"),
            embedded::get_workspace_dependency_version("bytes")
        );
    }

    #[test]
    fn test_update_csproj_to_nuget_uses_major_minor_patch_wildcard() {
        let temp = tempfile::TempDir::new().unwrap();
        let csproj = temp.path().join("StdbModule.csproj");
        std::fs::write(
            &csproj,
            r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup Condition="$(TargetFramework.StartsWith('net10.')) Or '$(SPACETIMEDB_WASM_AOT)' == '1'">
    <PublishTrimmed>true</PublishTrimmed>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="SpacetimeDB.Runtime" Version="workspace" />
    <ProjectReference Include="..\Runtime\Runtime.csproj" />
  </ItemGroup>
</Project>
"#,
        )
        .unwrap();

        update_csproj_server_to_nuget(temp.path()).unwrap();

        let content = std::fs::read_to_string(csproj).unwrap();
        assert!(content
            .contains("Condition=\"$(TargetFramework.StartsWith('net10.')) Or '$(SPACETIMEDB_WASM_AOT)' == '1'\""));
        assert!(!content.contains("&apos;"));
        let root = xmltree::Element::parse(content.as_bytes()).unwrap();
        let runtime_version = root.children.iter().find_map(|node| {
            let xmltree::XMLNode::Element(item_group) = node else {
                return None;
            };
            item_group.children.iter().find_map(|node| {
                let xmltree::XMLNode::Element(package_ref) = node else {
                    return None;
                };
                if package_ref.name == "PackageReference"
                    && package_ref.attributes.get("Include").map(String::as_str) == Some("SpacetimeDB.Runtime")
                {
                    package_ref.attributes.get("Version").map(String::as_str)
                } else {
                    None
                }
            })
        });
        assert_eq!(runtime_version, Some(cli_patch_wildcard().as_str()));
        assert!(!content.contains("ProjectReference"));
    }

    #[test]
    fn test_parse_dotnet_sdk_major() {
        assert_eq!(parse_dotnet_sdk_major("8.0.125 [/usr/lib64/dotnet/sdk]"), Some(8));
        assert_eq!(parse_dotnet_sdk_major("10.0.108 [/usr/lib64/dotnet/sdk]"), Some(10));
        assert_eq!(parse_dotnet_sdk_major("not-a-version [/usr/lib64/dotnet/sdk]"), None);
        assert_eq!(parse_dotnet_sdk_major(""), None);
    }

    #[test]
    fn test_dotnet_init_default_is_8_on_macos_or_when_it_is_the_only_sdk_major() {
        assert_eq!(
            dotnet8_default_reason("macos", Some(&[8, 10])),
            Some(Dotnet8DefaultReason::MacOsHost)
        );
        assert_eq!(
            dotnet8_default_reason("linux", Some(&[8])),
            Some(Dotnet8DefaultReason::OnlySdkInstalled)
        );
        assert_eq!(dotnet8_default_reason("linux", Some(&[])), None);
        assert_eq!(dotnet8_default_reason("linux", Some(&[10])), None);
        assert_eq!(dotnet8_default_reason("linux", Some(&[8, 10])), None);
        assert_eq!(dotnet8_default_reason("linux", None), None);
    }

    #[test]
    fn test_csharp_global_json_matches_selected_target() {
        assert!(csharp_global_json(8).contains("\"version\": \"8.0.100\""));
        assert!(csharp_global_json(8).contains("\"rollForward\": \"latestFeature\""));
        assert!(csharp_global_json(10).contains("\"version\": \"10.0.100\""));
        assert!(csharp_global_json(10).contains("\"rollForward\": \"latestMinor\""));
    }

    #[test]
    fn test_init_cli_parses_dotnet_version_as_supported_sdk_major() {
        let matches = cli().try_get_matches_from(["init", "--dotnet-version", "10"]).unwrap();
        let options = InitOptions::from_args(&matches).unwrap();

        assert_eq!(options.dotnet_version, Some(10));
    }

    #[test]
    fn test_init_cli_rejects_unsupported_dotnet_version() {
        assert!(cli().try_get_matches_from(["init", "--dotnet-version", "9"]).is_err());
    }

    #[test]
    fn test_csharp_csproj_for_target_uses_single_target_framework() {
        let template = include_str!("../../../../templates/basic-cs/spacetimedb/StdbModule.csproj");

        let net8 = csharp_csproj_for_target(template, 8).unwrap();
        assert!(net8.contains("<TargetFramework>net8.0</TargetFramework>"));
        assert!(!net8.contains("<TargetFrameworks"));

        let net10 = csharp_csproj_for_target(template, 10).unwrap();
        assert!(net10.contains("<TargetFramework>net10.0</TargetFramework>"));
        assert!(!net10.contains("<TargetFrameworks"));
    }

    #[test]
    fn test_chat_csharp_tests_only_for_net10() {
        let templates: TemplatesList = serde_json::from_str(embedded::get_templates_json()).unwrap();
        for major in [8, 10] {
            let temp = tempfile::TempDir::new().unwrap();
            let config = create_template_config_from_template_str(
                "chat".to_string(),
                temp.path().to_path_buf(),
                "chat-console-cs",
                &templates.templates,
            )
            .unwrap();
            init_builtin(&config, temp.path(), false, "chat", Some(major)).unwrap();
            let tests = temp.path().join("tests/Module.Tests.csproj");
            assert_eq!(tests.exists(), major == 10);
            if major == 10 {
                let project = fs::read_to_string(tests).unwrap();
                assert!(csproj_has_package_reference(
                    &project,
                    "SpacetimeDB.Testing",
                    Some(&get_spacetimedb_csharp_runtime_version()),
                ));
                assert!(project.contains("<ProjectReference Include=\"../spacetimedb/StdbModule.csproj\""));
            }
        }
    }

    #[test]
    fn test_template_file_requirements_apply_to_path_components() {
        let files = HashMap::from_iter([
            (
                ".template.json",
                r#"{"file_requirements":{"optional":{"min_dotnet_version":10}}}"#,
            ),
            ("optional/nested/example.txt", "conditional"),
            ("optional-other/example.txt", "unconditional"),
        ]);
        for (major, included) in [(None, false), (Some(11), true)] {
            let temp = tempfile::TempDir::new().unwrap();
            copy_embedded_files(&files, temp.path(), major).unwrap();
            assert_eq!(temp.path().join("optional/nested/example.txt").exists(), included);
            assert!(temp.path().join("optional-other/example.txt").exists());
        }
    }

    #[test]
    fn test_add_native_aot_packages_does_not_duplicate_template_refs() {
        for template in [
            include_str!("../../../../templates/basic-cs/spacetimedb/StdbModule.csproj"),
            include_str!("../../../../templates/chat-console-cs/spacetimedb/StdbModule.csproj"),
        ] {
            for dotnet_major in [8, 10] {
                let temp = tempfile::TempDir::new().unwrap();
                let csproj = temp.path().join("StdbModule.csproj");
                let expected = csharp_csproj_for_target(template, dotnet_major).unwrap();
                std::fs::write(&csproj, &expected).unwrap();

                add_native_aot_packages_to_csproj(temp.path(), Some(dotnet_major)).unwrap();

                assert_eq!(std::fs::read_to_string(csproj).unwrap(), expected);
            }
        }
    }

    #[test]
    fn test_create_default_spacetime_config_if_missing_creates_expected_config() {
        let temp = tempfile::TempDir::new().unwrap();
        let project_path = temp.path();
        std::fs::create_dir_all(project_path.join("spacetimedb")).unwrap();

        let created = create_default_spacetime_config_if_missing(project_path, false, "maincloud")
            .unwrap()
            .expect("expected config to be created");
        assert_eq!(created, project_path.join("spacetime.json"));

        let content = std::fs::read_to_string(&created).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert!(parsed.get("database").is_none());
        assert_eq!(parsed.get("server").and_then(|v| v.as_str()), Some("maincloud"));
        assert_eq!(
            parsed.get("module-path").and_then(|v| v.as_str()),
            Some("./spacetimedb")
        );
        assert!(parsed.get("native-aot").is_none());
    }

    #[test]
    fn test_write_pnpm_allow_builds_quotes_each_name() {
        let temp = tempfile::TempDir::new().unwrap();
        let allow = ["esbuild".to_string(), "@parcel/watcher".to_string()];

        let created = write_pnpm_allow_builds_if_missing(temp.path(), &allow)
            .unwrap()
            .expect("expected pnpm-workspace.yaml to be created");

        assert_eq!(created, temp.path().join("pnpm-workspace.yaml"));
        assert_eq!(
            std::fs::read_to_string(created).unwrap(),
            "# The dependencies pnpm may run build scripts for.\n\
             allowBuilds:\n  \"esbuild\": true\n  \"@parcel/watcher\": true\n\
             onlyBuiltDependencies:\n  - \"esbuild\"\n  - \"@parcel/watcher\"\n"
        );
    }

    #[test]
    fn test_write_pnpm_allow_builds_approves_nothing_for_an_empty_list() {
        let temp = tempfile::TempDir::new().unwrap();

        let created = write_pnpm_allow_builds_if_missing(temp.path(), &[])
            .unwrap()
            .expect("expected pnpm-workspace.yaml to be created");

        assert_eq!(
            std::fs::read_to_string(created).unwrap(),
            "# The dependencies pnpm may run build scripts for.\n\
             allowBuilds: {}\nonlyBuiltDependencies: []\n"
        );
    }

    #[test]
    fn test_write_pnpm_allow_builds_leaves_an_existing_file_alone() {
        let temp = tempfile::TempDir::new().unwrap();
        std::fs::write(temp.path().join("pnpm-workspace.yaml"), "packages: []\n").unwrap();
        assert!(
            write_pnpm_allow_builds_if_missing(temp.path(), &["esbuild".to_string()])
                .unwrap()
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(temp.path().join("pnpm-workspace.yaml")).unwrap(),
            "packages: []\n"
        );
    }

    #[test]
    fn test_create_default_spacetime_config_with_native_aot() {
        let temp = tempfile::TempDir::new().unwrap();
        let project_path = temp.path();
        std::fs::create_dir_all(project_path.join("spacetimedb")).unwrap();

        let created = create_default_spacetime_config_if_missing(project_path, true, "maincloud")
            .unwrap()
            .expect("expected config to be created");
        assert_eq!(created, project_path.join("spacetime.json"));

        let content = std::fs::read_to_string(&created).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed.get("native-aot").and_then(|v| v.as_bool()), Some(true));
    }

    #[test]
    fn test_create_local_spacetime_config_if_missing_creates_database_override() {
        let temp = tempfile::TempDir::new().unwrap();
        let project_path = temp.path();

        std::fs::write(project_path.join("spacetime.json"), "{}").unwrap();

        let created = create_local_spacetime_config_if_missing(project_path, "my-app-abc12")
            .unwrap()
            .expect("expected local config to be created");
        assert_eq!(created, project_path.join("spacetime.local.json"));

        let content = std::fs::read_to_string(&created).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();
        let db = parsed
            .get("database")
            .and_then(|v| v.as_str())
            .expect("database should be present");

        assert_eq!(db, "my-app-abc12");

        let obj = parsed.as_object().expect("local config should be a JSON object");
        assert_eq!(obj.len(), 1, "local config should only contain database");
    }

    #[test]
    fn test_get_local_database_name_uses_explicit_default_without_suffix() {
        let options = InitOptions {
            database_name_default: Some("my-explicit-db".to_string()),
            ..Default::default()
        };

        let db = get_local_database_name(&options, "my-project", false).unwrap();
        assert_eq!(db, "my-explicit-db");
    }

    #[test]
    fn test_init_builtin_typescript_client_env_uses_database_name() {
        let temp = tempfile::TempDir::new().unwrap();
        let project_path = temp.path();

        let templates: TemplatesList = serde_json::from_str(embedded::get_templates_json()).unwrap();
        let config = create_template_config_from_template_str(
            "my-app".to_string(),
            project_path.to_path_buf(),
            "react-ts",
            &templates.templates,
        )
        .unwrap();

        init_builtin(&config, project_path, false, "my-app-abc12", None).unwrap();

        let env = std::fs::read_to_string(project_path.join(".env.local")).unwrap();
        let db_names: Vec<&str> = env
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| key.ends_with("SPACETIMEDB_DB_NAME"))
            .map(|(_, value)| value)
            .collect();

        assert!(
            !db_names.is_empty(),
            ".env.local should contain DB_NAME entries:\n{env}"
        );
        assert!(
            db_names.iter().all(|name| *name == "my-app-abc12"),
            "every DB_NAME should be the database name, not the project name:\n{env}"
        );
    }
}
