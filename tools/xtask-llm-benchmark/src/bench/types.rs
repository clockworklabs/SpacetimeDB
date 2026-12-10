use crate::api::ApiClient;
use crate::eval::{Lang, ScoreDetails};
use crate::llm::types::Vendor;
use crate::llm::{LlmProvider, ModelRoute};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use spacetimedb_data_structures::map::{HashMap, HashSet};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

// -- Upload payload types (used by api::client to build POST /api/llm-benchmark-upload) --

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Results {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
    pub languages: Vec<LangEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LangEntry {
    pub lang: String,
    pub modes: Vec<ModeEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeEntry {
    pub mode: String,
    pub hash: Option<String>,
    pub models: Vec<ModelEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelEntry {
    pub name: String,
    pub route_api_model: Option<String>,
    pub tasks: BTreeMap<String, RunOutcome>,
}

/// Parameters for publishing a module (golden or LLM-generated).
pub struct PublishParams<'a> {
    pub lang: Lang,
    pub category: &'a str,
    pub task_id: &'a str,
    pub route_tag: &'a str,
    pub source_text: &'a str,
    pub db_name: String,
    pub host: Option<String>,
    pub clear_database: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RunOutcome {
    pub hash: String,
    /// See `bench::fingerprint`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    pub task: String,
    pub lang: String,
    pub golden_published: bool,
    pub model_name: String,
    pub total_tests: u32,
    pub passed_tests: u32,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_output: Option<String>,
    pub category: Option<String>,
    pub route_api_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub golden_db: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub llm_db: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_dir_golden: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_dir_llm: Option<String>,
    pub scorer_details: Option<HashMap<String, ScoreDetails>>,

    #[serde(default)]
    pub vendor: String,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation_duration_ms: Option<u64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

impl RunOutcome {
    /// Strip volatile fields that change every run (ports, paths)
    /// to reduce git diff noise when committing results.
    /// Timestamps (started_at, finished_at) are preserved for score history tracking.
    pub fn sanitize_for_commit(&mut self) {
        self.work_dir_golden = None;
        self.work_dir_llm = None;
        self.golden_db = None;
        self.llm_db = None;

        // Clear llm_output for passing tests (keep for failures for debugging)
        if self.passed_tests == self.total_tests && self.total_tests > 0 {
            self.llm_output = None;
        }

        // Strip volatile fields from scorer_details notes
        if let Some(ref mut details) = self.scorer_details {
            for score in details.values_mut() {
                if let Some(obj) = score.notes.as_object_mut() {
                    obj.remove("server");
                    obj.remove("golden_db");
                    obj.remove("llm_db");
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct TaskPaths {
    pub root: PathBuf,
    pub answers_csharp: PathBuf,
    pub answers_rust: PathBuf,
    pub answers_typescript: PathBuf,
}

pub struct RouteRun {
    pub route_name: String,
    pub api_model: String,
    pub outcomes: Vec<RunOutcome>,
}

#[derive(Debug, Error)]
pub enum RunOneError {
    #[error("{msg}")]
    Infrastructure {
        msg: String,
        llm_output: Option<String>,
        // Provider details stay in local evidence, not console messages.
        provider_error: Option<anyhow::Error>,
        completed_outcome: Option<Box<RunOutcome>>,
    },
    // Scores as a failure. Provider details stay in local evidence, not console messages.
    #[error("{error:#}")]
    Rejected {
        outcome: Box<RunOutcome>,
        error: anyhow::Error,
    },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub struct RunContext<'a> {
    pub lang_name: &'a str,
    pub lang: Lang,
    pub mode: &'a str,
    pub route: &'a ModelRoute,
    pub context: &'a str,
    pub hash: &'a str,
    pub llm: &'a dyn LlmProvider,
    pub host: Option<String>,
}

impl<'a> RunContext<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        lang_name: &'a str,
        lang: Lang,
        mode: &'a str,
        route: &'a ModelRoute,
        context: &'a str,
        hash: &'a str,
        llm: &'a dyn LlmProvider,
        host: Option<String>,
    ) -> Self {
        Self {
            lang_name,
            lang,
            mode,
            route,
            context,
            hash,
            llm,
            host,
        }
    }
}

pub struct BenchRunContext<'a> {
    pub bench_root: &'a Path,
    pub mode: &'a str,
    pub hash: &'a str,
    pub route: &'a ModelRoute,
    pub context: &'a str,
    pub llm: &'a dyn LlmProvider,
    pub lang: Lang,
    pub tasks: &'a [TaskPaths],
    /// Fingerprint per task id.
    pub fingerprints: &'a std::collections::HashMap<String, String>,
    /// Fingerprint of this model's latest stored result per task id.
    pub stored: &'a std::collections::HashMap<String, Option<String>>,
    pub host: Option<String>,
    pub api_client: Option<ApiClient>,
    pub dry_run: bool,
    pub local_analysis: bool,
    pub dry_run_id: Option<String>,
}

#[derive(Clone)]
pub struct RunConfig {
    pub modes: Option<Vec<String>>,
    pub hash_only: bool,
    pub goldens_only: bool,
    pub lang: Lang,
    pub providers_filter: Option<HashSet<Vendor>>,
    pub selectors: Option<Vec<String>>,
    /// Skip tasks whose stored result has the current fingerprint.
    pub skip_unchanged: bool,
    pub categories: Option<HashSet<String>>,
    pub model_filter: Option<HashMap<Vendor, HashSet<String>>>,
    pub host: Option<String>,
    /// API client for uploading results to the remote database
    pub api_client: Option<ApiClient>,
    /// API client for reading stored results, also set on dry runs
    pub lookup_client: Option<ApiClient>,
    /// When true, run benchmarks but don't upload results
    pub dry_run: bool,
    /// When true, generate analysis markdown locally during dry runs
    pub local_analysis: bool,
    /// Shared identifier used to group dry-run artifacts
    pub dry_run_id: Option<String>,
    /// Website-provided route list used instead of static default_model_routes()
    pub route_overrides: Option<Vec<ModelRoute>>,
}
