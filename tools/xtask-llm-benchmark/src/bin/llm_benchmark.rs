#![allow(clippy::disallowed_macros, clippy::type_complexity, clippy::enum_variant_names)]

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use futures::{FutureExt, StreamExt};
use spacetimedb_data_structures::map::{HashCollectionExt as _, HashMap, HashSet};
use spacetimedb_guard::SpacetimeDbGuard;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tokio::runtime::Runtime;
use xtask_llm_benchmark::api::{ApiClient, StoredFingerprints};
use xtask_llm_benchmark::bench::fingerprint::{call_fingerprints, task_fingerprints};
use xtask_llm_benchmark::bench::runner::{
    build_goldens_only_for_lang, delete_databases, run_model_batch, select_tasks, validate_goldens_for_lang,
};
use xtask_llm_benchmark::bench::types::{BenchRunContext, RouteRun, RunConfig, RunOutcome};
use xtask_llm_benchmark::bench::TaskPaths;
use xtask_llm_benchmark::bench::{bench_route_concurrency, task_slug};
use xtask_llm_benchmark::context::constants::ALL_MODES;
use xtask_llm_benchmark::context::{build_context, compute_processed_context_hash};
use xtask_llm_benchmark::eval::Lang;
use xtask_llm_benchmark::llm::types::Vendor;
use xtask_llm_benchmark::llm::{
    default_model_routes, make_provider_from_env, LlmProvider, ModelRoute, ReasoningEffort,
};

#[derive(Clone, Debug)]
struct ModelGroup {
    vendor: Vendor,
    models: Vec<String>,
}

impl std::str::FromStr for ModelGroup {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let s = s.trim();
        let (prov_str, models_str) = s
            .split_once(':')
            .ok_or_else(|| format!("expected provider:model[,model...], got '{s}'"))?;

        let vendor =
            Vendor::parse(prov_str.trim()).ok_or_else(|| format!("unknown provider: '{}'", prov_str.trim()))?;

        let mut models: Vec<String> = Vec::new();
        for m in models_str.split(',').map(|m| m.trim()).filter(|m| !m.is_empty()) {
            if m.contains(':') {
                return Err(format!(
                    "model name '{m}' contains ':'. Did you mean to pass another group? \
             Use: --models openai:gpt-5 google:gemini-2.5-pro"
                ));
            }
            models.push(m.to_ascii_lowercase());
        }

        if models.is_empty() {
            return Err(format!("empty model list for provider '{}'", prov_str.trim()));
        }

        Ok(Self { vendor, models })
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "llm",
    about = "LLM benchmark runner",
    arg_required_else_help = true,
    after_help = "Notes:\n  • Anthropic ids: claude-sonnet-4-5, claude-sonnet-4, claude-3-7-sonnet-latest, claude-3-5-sonnet-latest\n  • Base URLs must not include /v1; models must be valid for the chosen provider.\n"
)]
struct Cli {
    /// Reasoning effort used for every model request
    #[arg(long, value_enum, default_value_t = ReasoningEffort::Medium, global = true)]
    reasoning: ReasoningEffort,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum ModelSource {
    Static,
    Remote,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Run benchmarks / build goldens / compute hashes.
    Run(RunArgs),

    /// Run AI analysis on existing benchmark failures from the database.
    Analyze(AnalyzeArgs),
}

#[derive(Args, Debug, Clone)]
struct RunArgs {
    /// Comma-separated list of modes (default: all modes)
    #[arg(long, value_delimiter = ',')]
    modes: Option<Vec<String>>,

    /// Language to benchmark
    #[arg(long, default_value = "rust")]
    lang: Lang,

    /// Only compute/print docs hash; do not run tasks
    #[arg(long, conflicts_with = "goldens_only")]
    hash_only: bool,

    /// Build/publish and self-score goldens (skip LLM calls)
    #[arg(long, conflicts_with = "hash_only")]
    goldens_only: bool,

    /// Run only tasks whose latest uploaded result has another fingerprint or none.
    /// With --hash-only, print what would run.
    #[arg(long, conflicts_with = "goldens_only")]
    skip_unchanged: bool,

    /// Comma separated or space separated list of benchmark categories (e.g. basic,schema)
    #[arg(long, num_args = 1.., value_delimiter = ',')]
    categories: Option<Vec<String>>,

    /// Comma separated or space separated list like 0,2,5 and/or task ids like t_001
    #[arg(long, num_args = 1.., value_delimiter = ',')]
    tasks: Option<Vec<String>>,

    /// Comma separated or space separated list of providers to include (e.g. openai,anthropic)
    #[arg(long, num_args = 1.., value_delimiter = ',')]
    providers: Option<Vec<VendorArg>>,

    /// Model groups, repeatable. Each group is provider:model[,model...]
    /// You can pass multiple groups after one `--models`, or repeat `--models`.
    ///
    /// Examples:
    ///   --models openai:gpt-5,gpt-4.1,o4-mini google:gemini-2.5-pro
    ///   --models "anthropic:Claude 4.5 Sonnet"
    ///   --models "anthropic:Claude 4.5 Sonnet" --models openai:gpt-5
    #[arg(long, num_args = 1..)]
    models: Option<Vec<ModelGroup>>,

    /// Where to resolve models when --models is not provided
    #[arg(long, value_enum, default_value_t = ModelSource::Static)]
    model_source: ModelSource,

    /// Run benchmarks without uploading results
    #[arg(long)]
    dry_run: bool,

    /// Skip uploading the benchmark task catalog
    #[arg(long)]
    skip_task_catalog_upload: bool,

    /// When used with --dry-run, also generate local markdown analysis files
    #[arg(long, requires = "dry_run")]
    local_analysis: bool,

    #[arg(skip)]
    route_overrides: Option<Vec<ModelRoute>>,
}

#[derive(Args, Debug, Clone)]
struct AnalyzeArgs {
    /// Filter by language (e.g. rust, csharp, typescript)
    #[arg(long)]
    lang: Option<String>,

    /// Filter by mode (e.g. guidelines, no_context, docs)
    #[arg(long)]
    mode: Option<String>,

    /// Filter by model name (e.g. "Claude Sonnet 4.6")
    #[arg(long)]
    model: Option<String>,

    /// Run date (YYYY-MM-DD). If omitted, lists available dates.
    #[arg(long, requires = "model")]
    date: Option<String>,

    /// Print analysis to stdout instead of uploading
    #[arg(long)]
    dry_run: bool,
}

/// Local wrapper so we can parse Vendor without orphan-rule issues.
#[derive(Clone, Debug)]
struct VendorArg(pub Vendor);

impl FromStr for VendorArg {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Vendor::parse(s.trim())
            .map(VendorArg)
            .ok_or_else(|| format!("unknown provider: {}", s.trim()))
    }
}

/// Load `.env` from workspace root (repo) first, then current directory.
/// Uses from_path_override so .env always wins over existing env vars.
/// Runs once at startup; each new process loads .env fresh (no in-process reload).
fn load_dotenv() {
    let workspace_env = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map(|p| p.join(".env"))
        .filter(|p| p.is_file());
    let cwd_env = std::env::current_dir()
        .ok()
        .map(|c| c.join(".env"))
        .filter(|p| p.is_file());
    let path = workspace_env.or(cwd_env);
    if let Some(p) = path {
        match dotenvy::from_path_override(&p) {
            Ok(()) => eprintln!("[env] loaded .env from {}", p.display()),
            Err(e) => eprintln!("[env] failed to load .env from {}: {}", p.display(), e),
        }
    } else {
        eprintln!("[env] no .env found (tried workspace root and cwd)");
    }
}

fn main() -> Result<()> {
    // Load .env from current directory or workspace root so API keys and settings are available.
    load_dotenv();

    let cli = Cli::parse();

    match cli.command {
        Commands::Run(args) => cmd_run(args, cli.reasoning),
        Commands::Analyze(args) => cmd_analyze(args, cli.reasoning),
    }
}

/* ------------------------------ run ------------------------------ */

fn cmd_run(args: RunArgs, reasoning: ReasoningEffort) -> Result<()> {
    run_benchmarks(args, reasoning)?;
    Ok(())
}

fn run_benchmarks(args: RunArgs, reasoning: ReasoningEffort) -> Result<()> {
    let dry_run = args.dry_run;
    let local_analysis = args.local_analysis;
    let dry_run_id = dry_run.then(|| {
        format!(
            "{}-{}-{}",
            chrono::Utc::now().format("%Y-%m-%d_%H%M%S_%3f"),
            args.lang.as_str(),
            std::process::id()
        )
    });
    let should_fetch_remote_routes = should_fetch_remote_routes(&args);

    let needs_api_client = should_fetch_remote_routes || !dry_run || args.skip_unchanged;
    let api_client = if needs_api_client {
        ApiClient::from_env().context("failed to initialize API client")?
    } else {
        None
    };
    let upload_client = if dry_run { None } else { api_client.clone() };
    // A dry run reads stored results to skip unchanged ones, and never uploads.
    let site_client = if args.skip_unchanged {
        api_client.clone()
    } else {
        upload_client.clone()
    };

    if upload_client.is_none() && !dry_run {
        eprintln!("[warn] LLM_BENCHMARK_UPLOAD_URL not set; results will not be uploaded");
    }

    let mut config = RunConfig {
        modes: args.modes,
        hash_only: args.hash_only,
        goldens_only: args.goldens_only,
        lang: args.lang,
        providers_filter: args.providers.map(|v| v.into_iter().map(|vv| vv.0).collect()),
        selectors: args.tasks.as_ref().map(|v| v.to_vec()),
        skip_unchanged: args.skip_unchanged,
        categories: categories_to_set(args.categories),
        model_filter: model_filter_from_groups(args.models),
        host: None,
        api_client: site_client,
        dry_run,
        local_analysis,
        dry_run_id: dry_run_id.clone(),
        route_overrides: args.route_overrides,
    };

    if should_fetch_remote_routes {
        let api = api_client
            .as_ref()
            .context("LLM_BENCHMARK_UPLOAD_URL required when --model-source remote is used")?;
        config.route_overrides = Some(api.fetch_model_routes()?);
    }

    let bench_root = find_bench_root();

    if !args.skip_task_catalog_upload
        && !args.hash_only
        && !args.goldens_only
        && let Some(ref api) = upload_client
    {
        // The website shows results only for tasks in its catalog.
        api.upload_task_catalog(&bench_root)
            .context("uploading the task catalog")?;
    }

    let isolated_csharp = config.lang == Lang::CSharp && !config.goldens_only;
    let initialized = initialize_runtime(config.hash_only || isolated_csharp)?;
    let mut guard = initialized.guard;
    // Drop the runtime first: finish blocking scoring/cleanup before stopping the server.
    let runtime = initialized.runtime;
    save_server_diagnostics(guard.as_mut(), "start", None);

    config.host = guard.as_ref().map(|g| g.host_url.clone());

    config.selectors = apply_category_filter(&bench_root, config.categories.as_ref(), config.selectors.as_deref())?;

    let selectors: Option<Vec<String>> = config.selectors.clone();
    let selectors_ref: Option<&[String]> = selectors.as_deref();

    let modes = config
        .modes
        .clone()
        .unwrap_or_else(|| ALL_MODES.iter().map(|s| s.to_string()).collect());

    if config.goldens_only {
        let rt = runtime.as_ref().expect("runtime required for --goldens-only");
        let result = rt.block_on(validate_goldens_for_lang(
            config.host.clone(),
            &bench_root,
            config.lang,
            selectors_ref,
        ));
        save_server_diagnostics(guard.as_mut(), "end", None);
        result?;
        println!("[{}] goldens-only validation complete", config.lang.as_str());
        return Ok(());
    }

    let llm_provider = if !config.goldens_only && (!config.hash_only || config.skip_unchanged) {
        Some(make_provider_from_env(reasoning)?)
    } else {
        None
    };

    let mut all_outcomes: Vec<RunOutcome> = Vec::new();
    let mut mode_failures = Vec::new();

    for mode in modes {
        let result = run_mode_benchmarks(
            &mode,
            config.lang,
            &config,
            &bench_root,
            runtime.as_ref(),
            llm_provider.as_ref(),
        );
        let status = match result {
            Ok((outcomes, status)) => {
                all_outcomes.extend(outcomes);
                status
            }
            Err(error) => Err(error),
        };
        if let Err(error) = status {
            report_server_status(guard.as_mut(), None);
            mode_failures.push(format!("{mode}: {error:#}"));
        }
    }

    save_server_diagnostics(guard.as_mut(), "end", None);

    // Write local run log on --dry-run so results aren't lost
    if dry_run && !all_outcomes.is_empty() {
        let runs_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runs");
        let _ = fs::create_dir_all(&runs_dir);
        let run_id = dry_run_id.as_deref().unwrap_or("dry-run");
        let log_path = runs_dir.join(format!("run-{run_id}.json"));
        match serde_json::to_string_pretty(&all_outcomes) {
            Ok(json) => {
                if let Err(e) = fs::write(&log_path, json) {
                    eprintln!("[warn] failed to write run log: {e}");
                } else {
                    println!("Run log: {}", log_path.display());
                }
            }
            Err(e) => eprintln!("[warn] failed to serialize run log: {e}"),
        }
    }

    anyhow::ensure!(
        mode_failures.is_empty(),
        "benchmark modes failed:\n{}",
        mode_failures.join("\n")
    );
    Ok(())
}

fn report_server_status(guard: Option<&mut SpacetimeDbGuard>, scope: Option<&str>) {
    let Some(guard) = guard else {
        return;
    };
    save_server_diagnostics(Some(guard), "failure", scope);
    match guard.child.try_wait() {
        Ok(Some(status)) => eprintln!("[server] local SpacetimeDB exited unexpectedly: {status}"),
        Ok(None) => eprintln!("[server] local SpacetimeDB is still running after benchmark failure"),
        Err(error) => eprintln!("[server] failed to read local SpacetimeDB exit status: {error}"),
    }
}

// Capture before Drop kills the server, so cleanup cannot be mistaken for the cause.
fn save_server_diagnostics(guard: Option<&mut SpacetimeDbGuard>, phase: &str, scope: Option<&str>) {
    let (Some(guard), Some(dir)) = (guard, std::env::var_os("LLM_BENCHMARK_DIAGNOSTICS_DIR")) else {
        return;
    };
    let result = (|| -> Result<()> {
        let mut dir = PathBuf::from(dir);
        if let Some(scope) = scope {
            dir.push(scope);
        }
        fs::create_dir_all(&dir)?;
        let pid = guard.child.id();
        let mut resources = format!(
            "time={:?}\npid={pid}\nstatus={:?}\n",
            std::time::SystemTime::now(),
            guard.child.try_wait()
        );
        for path in [
            "/proc/meminfo".to_owned(),
            "/proc/pressure/memory".to_owned(),
            "/proc/pressure/cpu".to_owned(),
            "/proc/pressure/io".to_owned(),
            format!("/proc/{pid}/status"),
            format!("/proc/{pid}/stat"),
            format!("/proc/{pid}/io"),
            format!("/proc/{pid}/limits"),
            format!("/proc/{pid}/cgroup"),
        ] {
            append_resource(&mut resources, Path::new(&path));
        }
        // On cgroup v2, collect the server's group and its parents (limits can be inherited).
        // The child may already be dead. The harness shares its cgroup in CI.
        if let Ok(groups) =
            fs::read_to_string(format!("/proc/{pid}/cgroup")).or_else(|_| fs::read_to_string("/proc/self/cgroup"))
            && let Some(group) = groups.lines().find_map(|line| line.strip_prefix("0::/"))
        {
            let root = Path::new("/sys/fs/cgroup");
            let mut path = root.join(group);
            while path.starts_with(root) {
                for file in [
                    "memory.current",
                    "memory.peak",
                    "memory.max",
                    "memory.events",
                    "cpu.stat",
                ] {
                    append_resource(&mut resources, &path.join(file));
                }
                if !path.pop() {
                    break;
                }
            }
        }
        fs::write(dir.join(format!("resources-{phase}.txt")), resources)?;
        let logs = guard
            .logs
            .lock()
            .map_err(|_| anyhow::anyhow!("server log lock poisoned"))?;
        fs::write(dir.join("server.log"), logs.as_bytes())?;
        Ok(())
    })();
    if let Err(error) = result {
        eprintln!("[warn] failed to save server diagnostics: {error:#}");
    }
}

fn append_resource(output: &mut String, path: &Path) {
    output.push_str(&format!("\n--- {} ---\n", path.display()));
    match fs::read_to_string(path) {
        Ok(contents) => output.push_str(&contents),
        Err(error) => output.push_str(&format!("unavailable: {error}\n")),
    }
}

/* ------------------------------ analyze ------------------------------ */

fn cmd_analyze(args: AnalyzeArgs, reasoning: ReasoningEffort) -> Result<()> {
    let api = ApiClient::from_env()
        .context("failed to initialize API client")?
        .context("LLM_BENCHMARK_UPLOAD_URL required for analyze")?;

    // If no date specified, list available dates and exit
    if args.date.is_none() {
        let dates = api.fetch_run_dates(args.lang.as_deref(), args.mode.as_deref())?;
        if dates.is_empty() {
            println!("No run dates found.");
        } else {
            println!("Available run dates:");
            for d in &dates {
                println!("  {}", d);
            }
            println!("\nUse --date YYYY-MM-DD to analyze a specific run.");
        }
        return Ok(());
    }

    let run_date = args.date.as_deref().unwrap();

    // Fetch failures from the API
    let failures = api.fetch_failures(
        args.lang.as_deref(),
        args.mode.as_deref(),
        args.model.as_deref(),
        Some(run_date),
    )?;

    if failures.is_empty() {
        println!("No failures found for date {}.", run_date);
        return Ok(());
    }

    // Group failures by (lang, mode, model)
    let mut groups: std::collections::BTreeMap<(String, String, String), Vec<&serde_json::Value>> =
        std::collections::BTreeMap::new();
    for f in &failures {
        let lang = f["lang"].as_str().unwrap_or("unknown").to_string();
        let mode = f["mode"].as_str().unwrap_or("unknown").to_string();
        let model = f["modelName"].as_str().unwrap_or("unknown").to_string();
        groups.entry((lang, mode, model)).or_default().push(f);
    }

    println!(
        "Found {} failures across {} (lang, mode, model) groups for date {}",
        failures.len(),
        groups.len(),
        run_date
    );

    // Initialize LLM provider for analysis
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let provider = make_provider_from_env(reasoning)?;

    let analysis_route = xtask_llm_benchmark::bench::analysis::analysis_route()?;

    for ((lang, mode, model), group_failures) in &groups {
        println!(
            "\nAnalyzing {}/{}/{} ({} failures)...",
            lang,
            mode,
            model,
            group_failures.len()
        );

        // Build prompt from the JSON failure data
        let prompt = build_analysis_prompt_from_json(lang, mode, model, group_failures);

        let built = xtask_llm_benchmark::llm::prompt::BuiltPrompt {
            system: Some(xtask_llm_benchmark::bench::analysis::system_prompt()),
            static_prefix: None,
            segments: vec![xtask_llm_benchmark::llm::segmentation::Segment::new("user", prompt)],
            search_enabled: false,
        };

        let analysis = runtime.block_on(provider.generate(&analysis_route, &built))?.text;

        if args.dry_run {
            // Save locally
            let runs_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("runs");
            let _ = fs::create_dir_all(&runs_dir);
            let safe_model = model.replace([' ', '/'], "_");
            let path = runs_dir.join(format!("analysis-{lang}-{mode}-{safe_model}-{run_date}.md"));
            if let Err(e) = fs::write(&path, &analysis) {
                eprintln!("[warn] failed to write analysis: {e}");
            } else {
                println!("Analysis written to: {}", path.display());
            }
        } else {
            api.upload_analysis(lang, mode, model, &analysis, run_date)?;
        }
    }

    println!("\nDone.");
    Ok(())
}

fn build_analysis_prompt_from_json(lang: &str, mode: &str, model: &str, failures: &[&serde_json::Value]) -> String {
    // Reuse the shared prompt builder for the intro + instructions,
    // but we need to build the failure list from JSON values instead of RunOutcome.
    use xtask_llm_benchmark::bench::analysis::analysis_instructions;

    // Reuse the same context description logic as bench::analysis
    let lang_display = match lang {
        "rust" => "Rust",
        "csharp" => "C#",
        "typescript" => "TypeScript",
        _ => lang,
    };

    let ctx_desc = match mode {
        "guidelines" => "the SpacetimeDB AI guidelines (concise cheat-sheets for code generation)",
        "docs" => "SpacetimeDB markdown documentation",
        "rustdoc_json" => "SpacetimeDB rustdoc JSON (auto-generated API reference)",
        "llms.md" => "the SpacetimeDB llms.md file",
        "no_context" | "none" | "no_guidelines" => "no documentation (testing base model knowledge only)",
        "search" => "web search results (no local docs)",
        _ => "unspecified context",
    };

    let mut prompt = format!(
        "{model} was given {ctx_desc} and asked to generate {lang_display} SpacetimeDB modules. \
         It failed {count} tasks.\n\n",
        count = failures.len(),
    );

    for f in failures.iter().take(15) {
        let task_id = f["taskId"].as_str().unwrap_or("?");
        let passed = f["passedTests"].as_u64().unwrap_or(0);
        let total = f["totalTests"].as_u64().unwrap_or(0);

        prompt.push_str(&format!("### {} ({}/{})\n", task_id, passed, total));

        if let Some(details) = f["scorerDetails"].as_object() {
            let reasons: Vec<String> = details
                .iter()
                .filter_map(|(name, score)| {
                    if score["pass"].as_bool() == Some(true) {
                        return None;
                    }
                    let notes = &score["notes"];
                    let error = notes["error"]
                        .as_str()
                        .or_else(|| notes["stderr"].as_str())
                        .or_else(|| notes["diff"].as_str())
                        .unwrap_or("failed");
                    Some(format!("{}: {}", name, &error[..error.len().min(150)]))
                })
                .collect();
            if !reasons.is_empty() {
                prompt.push_str(&format!("Error: {}\n", reasons.join("; ")));
            }
        }

        if let Some(output) = f["llmOutput"].as_str() {
            let truncated = match output.char_indices().nth(1500) {
                Some((i, _)) => &output[..i],
                None => output,
            };
            prompt.push_str(&format!("```{}\n{}\n```\n", lang, truncated));
        }
        prompt.push('\n');
    }

    if failures.len() > 15 {
        prompt.push_str(&format!("({} more failures not shown)\n\n", failures.len() - 15));
    }

    prompt.push_str(&analysis_instructions(mode));
    prompt
}

fn model_filter_from_groups(groups: Option<Vec<ModelGroup>>) -> Option<HashMap<Vendor, HashSet<String>>> {
    let groups = groups?;
    let mut out: HashMap<Vendor, HashSet<String>> = HashMap::new();

    for g in groups {
        out.entry(g.vendor).or_default().extend(g.models);
    }
    Some(out)
}

/* --------------------------- helpers --------------------------- */

fn short_hash(s: &str) -> &str {
    &s[..s.len().min(12)]
}

fn should_fetch_remote_routes(args: &RunArgs) -> bool {
    args.model_source == ModelSource::Remote
        && args.models.is_none()
        && args.route_overrides.is_none()
        && (!args.hash_only || args.skip_unchanged)
        && !args.goldens_only
}

/// Run benchmarks for a single mode.
fn run_mode_benchmarks(
    mode: &str,
    lang: Lang,
    config: &RunConfig,
    bench_root: &Path,
    runtime: Option<&Runtime>,
    llm_provider: Option<&Arc<dyn LlmProvider>>,
) -> Result<(Vec<RunOutcome>, Result<()>)> {
    let lang_str = lang.as_str();
    let context = build_context(mode, Some(lang))?;
    // Use processed context hash so each lang/mode combination has its own unique hash
    let hash = compute_processed_context_hash(mode, lang)
        .with_context(|| format!("compute processed context hash for `{mode}`/{}", lang_str))?;

    println!("{:<12} [{:<10}] hash: {}", mode, lang_str, short_hash(&hash));

    if config.hash_only && !config.skip_unchanged {
        return Ok((Vec::new(), Ok(())));
    }

    // Run benchmarks for all matching routes
    let routes = filter_routes(config);

    if routes.is_empty() {
        println!("{:<12} [{:<10}] no matching models to run", mode, lang_str);
        return Ok((Vec::new(), Ok(())));
    }

    let llm_provider = llm_provider.expect("llm provider required for normal runs");
    let tasks = select_tasks(bench_root, config.selectors.as_deref())?;
    let fingerprints = task_fingerprints(bench_root, &tasks, lang, mode, &context)?;
    let stored = stored_fingerprints(config, lang, mode)?;
    let total = routes.len() * tasks.len();
    let mut plans = Vec::new();
    for route in routes {
        let stored = stored.get(&route.model_id()).cloned().unwrap_or_default();
        // An unresolvable route runs everything and fails alone at preflight.
        let call_id = llm_provider.call_id(&route, mode == "search").unwrap_or_else(|e| {
            eprintln!("[warn] {}: {e:#}; all its tasks count as changed", route.display_name);
            format!("unresolved: {e}")
        });
        let fingerprints = call_fingerprints(&fingerprints, &call_id);
        let run = if config.skip_unchanged {
            changed_tasks(&tasks, &fingerprints, &stored)
        } else {
            tasks.clone()
        };
        println!(
            "   ↳ {}: {}/{} tasks to run",
            route.display_name,
            run.len(),
            tasks.len()
        );
        if !run.is_empty() {
            plans.push(RoutePlan {
                route,
                tasks: run,
                fingerprints,
                stored,
            });
        }
    }
    if config.hash_only {
        return Ok((Vec::new(), Ok(())));
    }
    if plans.is_empty() {
        write_rerun_counts(config, lang, mode, 0, total)?;
        return Ok((Vec::new(), Ok(())));
    }

    let (route_runs, status) = if lang == Lang::CSharp {
        // C# batches run sequentially with fresh server state to bound cross-model memory growth.
        let runs = plans.iter().enumerate().map(|(index, plan)| {
            let route = &plan.route;
            let tag = xtask_llm_benchmark::bench::run_scope_tag(mode, route.vendor.slug(), &route.api_model);
            let scope = format!("csharp-{index}-{tag}");
            let failed = |runs: &Vec<RouteRun>| runs.iter().any(|run| run.error.is_some());
            with_isolated_server(&scope, failed, |host| async {
                let mut config = config.clone();
                config.host = Some(host);
                let (runs, status) = run_many_routes_for_mode(
                    bench_root,
                    mode,
                    &hash,
                    &context,
                    lang,
                    &config,
                    llm_provider.as_ref(),
                    std::slice::from_ref(plan),
                )
                .await;
                status?;
                Ok(runs)
            })
            .with_context(|| format!("model {}:{}", route.vendor.slug(), route.api_model))
        });
        collect_sequential_model_runs(runs)
    } else {
        runtime
            .expect("runtime required for normal runs")
            .block_on(run_many_routes_for_mode(
                bench_root,
                mode,
                &hash,
                &context,
                lang,
                config,
                llm_provider.as_ref(),
                &plans,
            ))
    };

    // Print summary sorted by pass rate descending
    let mut summary: Vec<(&str, u32, u32, f32)> = route_runs
        .iter()
        .map(|rr| {
            let total: u32 = rr.outcomes.iter().map(|o| o.total_tests).sum();
            let passed: u32 = rr.outcomes.iter().map(|o| o.passed_tests).sum();
            let pct = if total == 0 {
                0.0
            } else {
                (passed as f32 / total as f32) * 100.0
            };
            (rr.route_name.as_str(), passed, total, pct)
        })
        .collect();
    summary.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap_or(std::cmp::Ordering::Equal));
    for (name, passed, total, pct) in &summary {
        println!("   ↳ {}: {}/{} passed ({:.1}%)", name, passed, total, pct);
    }

    let mut failures: Vec<String> = route_runs.iter().filter_map(|rr| rr.error.clone()).collect();
    failures.extend(status.err().map(|error| format!("{error:#}")));
    let status = if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(failures.join("\n")))
    };
    let all_outcomes: Vec<RunOutcome> = route_runs.into_iter().flat_map(|rr| rr.outcomes).collect();
    write_rerun_counts(config, lang, mode, all_outcomes.len(), total)?;
    Ok((all_outcomes, status))
}

/// Read by the llm-benchmark-summary CI command.
fn write_rerun_counts(config: &RunConfig, lang: Lang, mode: &str, ran: usize, total: usize) -> Result<()> {
    let Some(dir) = std::env::var_os("LLM_BENCHMARK_REPORT_DIR").filter(|dir| !dir.is_empty() && config.skip_unchanged)
    else {
        return Ok(());
    };
    fs::create_dir_all(&dir)?;
    fs::write(
        Path::new(&dir).join(format!("rerun-{}-{mode}.json", lang.as_str())),
        serde_json::json!({"ran": ran, "total": total}).to_string(),
    )?;
    Ok(())
}

/// Routes to run: when `model_filter` is set (from --models), only routes whose vendor and
/// model are in that filter are included; vendors not in the filter are excluded.
///
/// When explicit `openrouter:vendor/model` entries are passed they won't appear in
/// `default_model_routes`, so we synthesize ad-hoc routes for them here.
fn filter_routes(config: &RunConfig) -> Vec<ModelRoute> {
    let base_routes: Vec<ModelRoute> = config
        .route_overrides
        .clone()
        .unwrap_or_else(|| default_model_routes().to_vec());

    let mut routes: Vec<ModelRoute> = base_routes
        .iter()
        .filter(|r| config.providers_filter.as_ref().is_none_or(|f| f.contains(&r.vendor)))
        .filter(|r| match &config.model_filter {
            None => true,
            Some(allowed_by_vendor) => match allowed_by_vendor.get(&r.vendor) {
                None => false,
                Some(allowed) => {
                    let api = r.api_model.to_ascii_lowercase();
                    let dn = r.display_name.to_ascii_lowercase();
                    let or_id = r.openrouter_model.as_ref().map(|m| m.to_ascii_lowercase());
                    allowed.contains(&api)
                        || allowed.contains(&dn)
                        || or_id.as_ref().map(|m| allowed.contains(m)).unwrap_or(false)
                }
            },
        })
        .cloned()
        .collect();

    // Synthesize ad-hoc routes for any vendor:model that isn't in the static list.
    // This lets callers pass arbitrary model IDs (e.g. new models, openrouter paths)
    // without having to add them to default_model_routes() first.
    if let Some(mf) = &config.model_filter {
        for (vendor, model_ids) in mf {
            for model_id in model_ids {
                let already_matched = routes.iter().any(|r| {
                    r.vendor == *vendor
                        && (r.api_model == model_id.as_str()
                            || r.display_name.to_ascii_lowercase() == model_id.as_str()
                            || r.openrouter_model.as_deref() == Some(model_id.as_str()))
                });
                if !already_matched {
                    routes.push(ModelRoute::new(model_id, *vendor, model_id, None));
                }
            }
        }
    }

    routes
}

struct RoutePlan {
    route: ModelRoute,
    tasks: Vec<TaskPaths>,
    fingerprints: HashMap<String, String>,
    stored: HashMap<String, Option<String>>,
}

fn changed_tasks(
    tasks: &[TaskPaths],
    fingerprints: &HashMap<String, String>,
    stored: &HashMap<String, Option<String>>,
) -> Vec<TaskPaths> {
    tasks
        .iter()
        .filter(|task| {
            let id = task_slug(&task.root);
            stored.get(&id).and_then(Option::as_ref) != fingerprints.get(&id)
        })
        .cloned()
        .collect()
}

/// Needed to upload a partial batch, and by `--skip-unchanged`.
fn stored_fingerprints(config: &RunConfig, lang: Lang, mode: &str) -> Result<StoredFingerprints> {
    let Some(api) = config.api_client.as_ref() else {
        anyhow::ensure!(
            !config.skip_unchanged,
            "--skip-unchanged needs LLM_BENCHMARK_UPLOAD_URL"
        );
        return Ok(StoredFingerprints::new());
    };
    match api.fetch_fingerprints(lang.as_str(), mode) {
        Ok(stored) => Ok(stored),
        Err(error) if !config.skip_unchanged => {
            eprintln!("[warn] {error:#}; a batch with unfinished tasks will not upload");
            Ok(StoredFingerprints::new())
        }
        Err(error) => Err(error),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_many_routes_for_mode(
    bench_root: &Path,
    mode: &str,
    hash: &str,
    context: &str,
    lang: Lang,
    config: &RunConfig,
    llm: &dyn LlmProvider,
    plans: &[RoutePlan],
) -> (Vec<RouteRun>, Result<()>) {
    let rbuf = bench_route_concurrency();
    let host = config.host.clone();
    let api_client = config.api_client.clone();
    let dry_run = config.dry_run;
    let local_analysis = config.local_analysis;
    let dry_run_id = config.dry_run_id.clone();

    let runs = futures::stream::iter(plans.iter().map(|plan| {
        let route = &plan.route;
        let host = host.clone();
        let api_client = api_client.clone();
        let dry_run_id = dry_run_id.clone();

        async move {
            println!("\u{2192} running {}", route.display_name);
            llm.preflight_route(route, mode == "search")
                .await
                .context("LLM provider preflight failed before model batch")?;

            let golden_scope = xtask_llm_benchmark::bench::run_scope_tag(mode, route.vendor.slug(), &route.api_model);
            let golden_databases = if lang == Lang::CSharp {
                Vec::new() // C# references are owned and deleted by each active task.
            } else {
                build_goldens_only_for_lang(host.clone(), bench_root, lang, &plan.tasks, &golden_scope).await?
            };

            let per = BenchRunContext {
                bench_root,
                mode,
                hash,
                route,
                context,
                llm,
                lang,
                tasks: &plan.tasks,
                fingerprints: &plan.fingerprints,
                stored: &plan.stored,
                host,
                api_client,
                dry_run,
                local_analysis,
                dry_run_id,
            };

            let run_result = run_model_batch(&per).await;
            let cleanup_result = delete_databases(golden_databases).await;
            let (outcomes, error) = add_cleanup_error(run_result, cleanup_result)?;

            Ok::<_, anyhow::Error>(RouteRun {
                route_name: route.display_name.to_string(),
                api_model: route.api_model.to_string(),
                outcomes,
                error: error.map(|error| {
                    let error = format!("model {}:{}: {error:#}", route.vendor.slug(), route.api_model);
                    eprintln!("[runner] model batch failed: {error}");
                    error
                }),
            })
        }
        .map(move |result| result.with_context(|| format!("model {}:{}", route.vendor.slug(), route.api_model)))
    }))
    .buffer_unordered(rbuf);
    collect_model_runs(runs).await
}

/// A failed cleanup fails the job but keeps the batch's outcomes, which may already be uploaded.
fn add_cleanup_error(
    batch: Result<(Vec<RunOutcome>, Option<anyhow::Error>)>,
    cleanup: Result<()>,
) -> Result<(Vec<RunOutcome>, Option<anyhow::Error>)> {
    let Err(cleanup) = cleanup else {
        return batch;
    };
    let also = format!("also failed to delete golden databases: {cleanup:#}");
    match batch {
        Ok((outcomes, None)) => Ok((outcomes, Some(cleanup.context("failed to delete golden databases")))),
        Ok((outcomes, Some(error))) => Ok((outcomes, Some(error.context(also)))),
        Err(error) => Err(error.context(also)),
    }
}

/// A rejected batch must not cancel independent models or make the job look successful.
async fn collect_model_runs<T>(runs: impl futures::Stream<Item = Result<T>>) -> (Vec<T>, Result<()>) {
    futures::pin_mut!(runs);
    let mut completed = Vec::new();
    let mut failures = Vec::new();
    while let Some(result) = runs.next().await {
        match result {
            Ok(run) => completed.push(run),
            Err(error) => {
                eprintln!("[runner] model batch failed: {error:#}");
                failures.push(format!("{error:#}"));
            }
        }
    }
    (completed, model_batch_status(failures))
}

fn model_batch_status(failures: Vec<String>) -> Result<()> {
    if failures.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "{} model batches failed:\n{}",
            failures.len(),
            failures.join("\n")
        ))
    }
}

// Consume every lazy batch, including those after a failure, without starting servers concurrently.
fn collect_sequential_model_runs<T>(runs: impl Iterator<Item = Result<Vec<T>>>) -> (Vec<T>, Result<()>) {
    let mut completed = Vec::new();
    let mut failures = Vec::new();
    for result in runs {
        match result {
            Ok(runs) => completed.extend(runs),
            Err(error) => failures.push(format!("{error:#}")),
        }
    }
    (completed, model_batch_status(failures))
}

fn categories_to_set(v: Option<Vec<String>>) -> Option<HashSet<String>> {
    let v = v?;
    let set: HashSet<String> = v
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    (!set.is_empty()).then_some(set)
}

pub struct RuntimeInit {
    pub runtime: Option<Runtime>,
    pub guard: Option<SpacetimeDbGuard>,
}

fn initialize_runtime(skip_runtime: bool) -> Result<RuntimeInit> {
    if skip_runtime {
        return Ok(RuntimeInit {
            runtime: None,
            guard: None,
        });
    }

    // Use locally built SpacetimeDB so server supports spacetime:sys@2.0 (required by local TypeScript SDK).
    // The guard panics when the server fails to start; catch it so one C# model's server cannot end the whole job.
    let spacetime = std::panic::catch_unwind(SpacetimeDbGuard::spawn_in_temp_data_dir)
        .map_err(|_| anyhow::anyhow!("start local benchmark server"))?;

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;

    Ok(RuntimeInit {
        runtime: Some(runtime),
        guard: Some(spacetime),
    })
}

/// Own the runtime and server together so even failed batches drain blocking work before shutdown.
fn with_isolated_server<T, F>(scope: &str, failed: impl FnOnce(&T) -> bool, run: impl FnOnce(String) -> F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    let initialized = initialize_runtime(false)?;
    let mut guard = initialized.guard;
    let runtime = initialized.runtime.expect("isolated batch requires a runtime");
    let host = guard
        .as_ref()
        .expect("isolated batch requires a server")
        .host_url
        .clone();
    println!("[server] starting isolated batch {scope} at {host}");
    save_server_diagnostics(guard.as_mut(), "start", Some(scope));
    let result = runtime.block_on(async {
        let period = std::time::Duration::from_secs(60);
        let mut samples = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        samples.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let work = run(host);
        tokio::pin!(work);
        let mut sample = 0;
        loop {
            tokio::select! {
                result = &mut work => break result,
                _ = samples.tick() => {
                    sample += 1;
                    save_server_diagnostics(guard.as_mut(), &format!("sample-{sample}"), Some(scope));
                }
            }
        }
    });
    if result.as_ref().map_or(true, failed) {
        report_server_status(guard.as_mut(), Some(scope));
    }
    drop(runtime);
    save_server_diagnostics(guard.as_mut(), "end", Some(scope));
    // The guard now stops the server and removes this batch's temporary database directory.
    result
}

fn find_bench_root() -> PathBuf {
    let start = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for dir in start.ancestors() {
        let cand = dir.join("src").join("benchmarks");
        if cand.is_dir() {
            return cand;
        }
    }
    start.join("src").join("benchmarks")
}

fn collect_task_names_in_categories(bench_root: &Path, cats: &HashSet<String>) -> Result<HashSet<String>> {
    let mut tasks = HashSet::new();
    for c in cats {
        let dir = bench_root.join(c);
        if !dir.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&dir).with_context(|| format!("read_dir {}", dir.display()))? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            tasks.insert(entry.file_name().to_string_lossy().to_ascii_lowercase());
        }
    }
    Ok(tasks)
}

fn task_selector_matches_any(selector: &str, allowed_tasks: &HashSet<String>) -> bool {
    allowed_tasks.iter().any(|task| task.starts_with(selector))
}

fn normalize_task_filter_selector(raw: &str) -> Result<String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        anyhow::bail!("empty task selector");
    }
    if let Some(rest) = s.strip_prefix("t_") {
        if rest.chars().all(|c| c.is_ascii_digit()) {
            let n: u32 = rest.parse()?;
            return Ok(format!("t_{:03}", n));
        }
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit())
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Ok(s);
        }
        anyhow::bail!("invalid task selector: {raw}");
    }
    if s.chars().all(|c| c.is_ascii_digit()) {
        let n: u32 = s.parse()?;
        return Ok(format!("t_{:03}", n));
    }
    anyhow::bail!("invalid task selector: {raw}")
}

fn apply_category_filter(
    bench_root: &Path,
    categories: Option<&HashSet<String>>,
    selectors: Option<&[String]>,
) -> Result<Option<Vec<String>>> {
    match categories {
        None => {
            // No category filter; keep selectors as-is
            Ok(selectors.map(|s| s.to_vec()))
        }
        Some(cats) => {
            let allowed = collect_task_names_in_categories(bench_root, cats)?;
            let mut out: Vec<String> = match selectors {
                Some(user) => {
                    let mut selected = Vec::new();
                    for selector in user {
                        let normalized = normalize_task_filter_selector(selector)?;
                        if task_selector_matches_any(&normalized, &allowed) {
                            selected.push(normalized);
                        }
                    }
                    selected
                }
                None => {
                    let mut v: Vec<String> = allowed.into_iter().collect();
                    v.sort_unstable();
                    v
                }
            };
            out.sort();
            out.dedup();
            if out.is_empty() {
                anyhow::bail!("no tasks matched category/task filters");
            }
            Ok(Some(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "starts two local servers; requires built CLI and standalone binaries, no LLM calls"]
    fn isolated_server_stops_after_failure_and_success() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let drained = Arc::new(AtomicBool::new(false));
        let mut hosts = Vec::new();
        for fail in [true, false] {
            let worker_drained = drained.clone();
            let scope = if fail {
                "isolation-test-failure"
            } else {
                "isolation-test-success"
            };
            let never = |_: &()| false;
            let result = with_isolated_server(scope, never, |host| {
                hosts.push(host.clone());
                async move {
                    reqwest::Client::new()
                        .get(format!("{host}/v1/ping"))
                        .send()
                        .await?
                        .error_for_status()?;
                    tokio::task::spawn_blocking(move || {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        let server_alive = reqwest::blocking::Client::builder()
                            .timeout(std::time::Duration::from_secs(2))
                            .build()
                            .unwrap()
                            .get(format!("{host}/v1/ping"))
                            .send()
                            .is_ok_and(|response| response.status().is_success());
                        worker_drained.store(server_alive, Ordering::SeqCst);
                    });
                    anyhow::ensure!(!fail, "injected batch failure");
                    Ok(())
                }
            });
            if fail {
                assert_eq!(result.unwrap_err().to_string(), "injected batch failure");
            } else {
                result.unwrap();
            }
            assert!(
                drained.load(Ordering::SeqCst),
                "blocking work must finish before server shutdown"
            );
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(2))
                .build()
                .unwrap();
            assert!(client.get(format!("{}/v1/ping", hosts.last().unwrap())).send().is_err());
            drained.store(false, Ordering::SeqCst);
        }
    }

    #[test]
    fn resource_diagnostics_include_contents_and_missing_file_errors() {
        let mut output = String::new();
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        append_resource(&mut output, &manifest);
        assert!(output.contains("[package]"));
        append_resource(&mut output, &manifest.join("missing"));
        assert!(output.contains("unavailable:"));
    }

    #[test]
    fn cleanup_failure_keeps_the_outcomes_and_every_error() {
        let outcome: RunOutcome = serde_json::from_value(serde_json::json!({
            "hash": "test", "task": "t_001", "lang": "rust", "model_name": "test",
            "golden_published": true, "passed_tests": 1, "total_tests": 1
        }))
        .unwrap();
        let cleanup = || Err(anyhow::anyhow!("delete timed out"));

        let (kept, error) = add_cleanup_error(Ok((vec![outcome.clone()], None)), cleanup()).unwrap();
        assert_eq!(kept.len(), 1);
        assert!(format!("{:#}", error.unwrap()).contains("delete timed out"));

        let unfinished = Some(anyhow::anyhow!("1 tasks unfinished"));
        let (kept, error) = add_cleanup_error(Ok((vec![outcome], unfinished)), cleanup()).unwrap();
        assert_eq!(kept.len(), 1);
        let error = format!("{:#}", error.unwrap());
        assert!(
            error.contains("delete timed out") && error.contains("1 tasks unfinished"),
            "{error}"
        );

        let error = add_cleanup_error(Err(anyhow::anyhow!("refused")), cleanup()).unwrap_err();
        let error = format!("{error:#}");
        assert!(
            error.contains("delete timed out") && error.contains("refused"),
            "{error}"
        );
    }

    #[test]
    fn failed_sequential_model_keeps_later_results_and_failure_status() {
        let mut attempted = Vec::new();
        let runs = ["failed", "healthy", "last"].into_iter().map(|model| {
            attempted.push(model);
            anyhow::ensure!(model != "failed", "injected batch failure");
            Ok(vec![model])
        });
        let (completed, status) = collect_sequential_model_runs(runs);
        assert_eq!(attempted, ["failed", "healthy", "last"]);
        assert_eq!(completed, ["healthy", "last"]);
        assert!(status.unwrap_err().to_string().contains("injected batch failure"));

        let (completed, status) = collect_sequential_model_runs([Ok(vec!["healthy"])].into_iter());
        assert_eq!(completed, ["healthy"]);
        assert!(status.is_ok());
    }

    #[test]
    fn changed_tasks_skips_only_results_with_the_same_fingerprint() {
        let task = |id: &str| TaskPaths {
            root: PathBuf::from("basics").join(id),
            answers_csharp: PathBuf::new(),
            answers_rust: PathBuf::new(),
            answers_typescript: PathBuf::new(),
        };
        let tasks = ["t_001", "t_002", "t_003", "t_004"].map(task);
        let fingerprints = tasks.iter().map(|t| (task_slug(&t.root), "now".to_string())).collect();
        let stored = HashMap::from_iter([
            ("t_001".to_string(), Some("now".to_string())),
            ("t_002".to_string(), Some("before".to_string())),
            ("t_003".to_string(), None),
        ]);

        let ids: Vec<String> = changed_tasks(&tasks, &fingerprints, &stored)
            .iter()
            .map(|t| task_slug(&t.root))
            .collect();
        assert_eq!(ids, ["t_002", "t_003", "t_004"]);
    }

    fn base_run_args() -> RunArgs {
        RunArgs {
            modes: None,
            lang: Lang::Rust,
            hash_only: false,
            goldens_only: false,
            skip_unchanged: false,
            categories: None,
            tasks: None,
            providers: None,
            models: None,
            model_source: ModelSource::Static,
            dry_run: false,
            skip_task_catalog_upload: false,
            local_analysis: false,
            route_overrides: None,
        }
    }

    fn base_config(route_overrides: Option<Vec<ModelRoute>>) -> RunConfig {
        RunConfig {
            modes: None,
            hash_only: false,
            goldens_only: false,
            lang: Lang::Rust,
            providers_filter: None,
            selectors: None,
            skip_unchanged: false,
            categories: None,
            model_filter: None,
            host: None,
            api_client: None,
            dry_run: false,
            local_analysis: false,
            dry_run_id: None,
            route_overrides,
        }
    }

    #[test]
    fn dry_run_can_skip_unchanged() {
        assert!(Cli::try_parse_from(["llm", "run", "--dry-run", "--skip-unchanged"]).is_ok());
    }

    #[test]
    fn reasoning_defaults_to_medium_and_accepts_an_override() {
        let default = Cli::try_parse_from(["llm", "run", "--hash-only"]).unwrap();
        assert_eq!(default.reasoning, ReasoningEffort::Medium);

        let overridden = Cli::try_parse_from(["llm", "run", "--hash-only", "--reasoning", "high"]).unwrap();
        assert_eq!(overridden.reasoning, ReasoningEffort::High);
    }

    #[tokio::test]
    async fn failed_model_does_not_skip_later_models_or_report_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let completed = AtomicUsize::new(0);
        let runs = futures::stream::iter(["broken", "healthy", "also-broken"].into_iter().map(|model| {
            let completed = &completed;
            async move {
                completed.fetch_add(1, Ordering::SeqCst);
                if model == "healthy" {
                    Ok(model)
                } else {
                    anyhow::bail!("{model}: provider error")
                }
            }
        }))
        .buffer_unordered(1);
        let (successful, status) = collect_model_runs(runs).await;
        assert_eq!(successful, ["healthy"]);
        let error = status.unwrap_err().to_string();
        assert_eq!(completed.load(Ordering::SeqCst), 3);
        assert!(error.contains("broken") && error.contains("also-broken"), "{error}");
        let (valid, status) = collect_model_runs(futures::stream::iter([Ok("first"), Ok("second")])).await;
        status.unwrap();
        assert_eq!(valid, ["first", "second"]);
    }

    #[test]
    fn task_catalog_upload_can_be_skipped() {
        let cli = Cli::try_parse_from(["llm", "run", "--hash-only", "--skip-task-catalog-upload"]).unwrap();
        let Commands::Run(args) = cli.command else {
            panic!("expected run command");
        };
        assert!(args.skip_task_catalog_upload);
    }

    #[test]
    fn explicit_models_bypass_remote_model_source() {
        let mut args = base_run_args();
        args.model_source = ModelSource::Remote;
        assert!(should_fetch_remote_routes(&args));

        args.models = Some(vec![ModelGroup {
            vendor: Vendor::OpenAi,
            models: vec!["gpt-test".to_string()],
        }]);
        assert!(!should_fetch_remote_routes(&args));

        args.dry_run = true;
        assert!(!should_fetch_remote_routes(&args));
    }

    #[test]
    fn filter_routes_uses_remote_route_override() {
        let remote_route = ModelRoute::new(
            "Remote Model",
            Vendor::OpenRouter,
            "openai/remote-model",
            Some("openai/remote-model"),
        );
        let config = base_config(Some(vec![remote_route]));

        let routes = filter_routes(&config);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].display_name, "Remote Model");
        assert_eq!(routes[0].api_model, "openai/remote-model");
    }

    #[test]
    fn filter_routes_does_not_synthesize_duplicate_for_display_name_match() {
        let remote_route = ModelRoute::new(
            "DeepSeek V4 Flash",
            Vendor::DeepSeek,
            "deepseek-v4-flash",
            Some("deepseek/deepseek-v4-flash"),
        );
        let mut config = base_config(Some(vec![remote_route]));
        let mut allowed = HashSet::new();
        allowed.insert("deepseek v4 flash".to_string());
        let mut filter = HashMap::new();
        filter.insert(Vendor::DeepSeek, allowed);
        config.model_filter = Some(filter);

        let routes = filter_routes(&config);
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].display_name, "DeepSeek V4 Flash");
        assert_eq!(routes[0].api_model, "deepseek-v4-flash");
    }

    #[test]
    fn category_filter_accepts_full_task_ids() {
        let root = std::env::temp_dir().join(format!(
            "llm-benchmark-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(root.join("basics").join("t_001_basic_tables")).unwrap();
        fs::create_dir_all(root.join("schema").join("t_012_product_type")).unwrap();

        let mut categories = HashSet::new();
        categories.insert("basics".to_string());
        let selectors = vec!["t_001_basic_tables".to_string(), "t_012_product_type".to_string()];

        let filtered = apply_category_filter(&root, Some(&categories), Some(&selectors)).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(filtered, Some(vec!["t_001_basic_tables".to_string()]));
    }
}
