use crate::bench::types::RunOutcome;
use crate::eval::{Lang, ScoreDetails};
use crate::llm::prompt::BuiltPrompt;
use crate::llm::segmentation::Segment;
use crate::llm::types::Vendor;
use crate::llm::{LlmProvider, ModelRoute};
use anyhow::{Context, Result};
use spacetimedb_data_structures::map::HashMap;
use std::path::Path;
use std::sync::LazyLock;

const MAX_CODE_CHARS: usize = 8_000;
const MAX_REASON_CHARS: usize = 5_000;

/// A failed task as the analysis sees it.
pub struct Failure {
    pub task: String,
    pub passed: u32,
    pub total: u32,
    pub scorers: HashMap<String, ScoreDetails>,
    pub output: Option<String>,
}

pub async fn run_analysis(
    outcomes: &[RunOutcome],
    lang: &str,
    mode: &str,
    model_name: &str,
    context: &str,
    bench_root: &Path,
    llm: &dyn LlmProvider,
) -> Result<Option<String>> {
    let failures: Vec<Failure> = outcomes
        .iter()
        .filter(|o| o.passed_tests < o.total_tests && o.llm_output.is_some())
        .map(|o| Failure {
            task: o.task.clone(),
            passed: o.passed_tests,
            total: o.total_tests,
            scorers: o.scorer_details.clone().unwrap_or_default(),
            output: o.llm_output.clone(),
        })
        .collect();

    if failures.is_empty() {
        return Ok(None);
    }

    let prompt = build_prompt(lang, mode, model_name, Some(context), bench_root, &failures);

    let route = analysis_route()?;

    let built = BuiltPrompt {
        system: Some(system_prompt()),
        static_prefix: None,
        segments: vec![Segment::new("user", prompt)],
        search_enabled: false,
    };

    let response = llm.generate(&route, &built).await?;
    Ok(Some(response.text))
}

/// The model that writes failure analyses. Override it with
/// `LLM_BENCHMARK_ANALYSIS_MODEL=provider:model`, the same form as `--models`.
pub fn analysis_route() -> Result<ModelRoute> {
    match std::env::var("LLM_BENCHMARK_ANALYSIS_MODEL") {
        Ok(value) if !value.trim().is_empty() => parse_analysis_model(&value),
        _ => Ok(ModelRoute::new(
            "Claude Opus 5.5",
            Vendor::Anthropic,
            "claude-opus-5-5",
            Some("anthropic/claude-opus-5.5"),
        )),
    }
}

fn parse_analysis_model(value: &str) -> Result<ModelRoute> {
    let (vendor, model) = value
        .trim()
        .split_once(':')
        .with_context(|| format!("LLM_BENCHMARK_ANALYSIS_MODEL must be provider:model, got '{value}'"))?;
    let vendor = Vendor::parse(vendor).with_context(|| format!("unknown analysis provider '{vendor}'"))?;
    let model = model.trim();
    anyhow::ensure!(
        !model.is_empty(),
        "LLM_BENCHMARK_ANALYSIS_MODEL has no model: '{value}'"
    );
    Ok(ModelRoute::new(model, vendor, model, None))
}

pub fn system_prompt() -> String {
    String::from(SYSTEM_PROMPT)
}

pub const SYSTEM_PROMPT: &str = "\
You turn LLM benchmark failures for SpacetimeDB into evidence-based, structured markdown. \
Each failure includes the errors from each failed scorer and the model's generated code, \
and when available the task prompt and the golden (correct) answer. \
Write in third person for a public benchmark page. Do not address the reader. \
Recommend repository changes only when the supplied evidence supports them.";

fn context_description(mode: &str) -> &'static str {
    match mode {
        "guidelines" => "the SpacetimeDB AI guidelines (concise cheat-sheets for code generation)",
        "docs" => "SpacetimeDB markdown documentation",
        "rustdoc_json" => "SpacetimeDB rustdoc JSON (auto-generated API reference)",
        "llms.md" => "the SpacetimeDB llms.md file",
        "no_context" | "none" | "no_guidelines" => "no documentation (testing base model knowledge only)",
        "search" => "web search results (no local docs)",
        _ => "unspecified context",
    }
}

fn has_context(mode: &str) -> bool {
    !matches!(mode, "no_context" | "none" | "no_guidelines" | "search")
}

fn context_name(mode: &str) -> &'static str {
    match mode {
        "guidelines" => "AI guidelines",
        "docs" => "documentation",
        "rustdoc_json" => "rustdoc",
        "llms.md" => "llms.md",
        _ => "context",
    }
}

/// Read `bench_root/<category>/<task_id>/<file>`.
fn read_task_file(bench_root: &Path, task_id: &str, file: &str) -> Option<String> {
    std::fs::read_dir(bench_root)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|cat| cat.path().join(task_id).join(file))
        .find(|path| path.is_file())
        .and_then(|path| std::fs::read_to_string(path).ok())
}

/// The scorer error from its first error line, in each `--- stderr ---` or `--- stdout ---` part,
/// so config, login and build progress before it are left out.
fn reason_excerpt(reason: &str) -> String {
    // Not after a hyphen: task names such as `t_102_caller_error_message` appear in database and config paths.
    static ERROR_LINE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)(^|[^\w-])error\b").unwrap());

    let mut lines: Vec<&str> = Vec::new();
    let mut in_error = false;
    for line in reason.lines() {
        if line.starts_with("--- ") && line.ends_with(" ---") {
            in_error = false;
            continue;
        }
        in_error |= ERROR_LINE.is_match(line);
        if in_error && !line.trim().is_empty() {
            lines.push(line);
        }
    }
    let excerpt = if lines.is_empty() {
        reason.to_string()
    } else {
        lines.join("\n")
    };
    truncate(&excerpt, MAX_REASON_CHARS).to_string()
}

/// `context` is `None` when the context the model was given is not available.
pub fn build_prompt(
    lang: &str,
    mode: &str,
    model_name: &str,
    context: Option<&str>,
    bench_root: &Path,
    failures: &[Failure],
) -> String {
    let lang_display = lang.parse().map_or(lang, |l: Lang| l.display_name());
    let extension = match lang {
        "rust" => "rs",
        "csharp" => "cs",
        "typescript" => "ts",
        _ => "",
    };

    let mut prompt = format!(
        "{model_name} was given {ctx} and asked to generate {lang_display} SpacetimeDB modules. \
         It failed {count} tasks.\n\n",
        ctx = context_description(mode),
        count = failures.len(),
    );

    let context = context.filter(|_| has_context(mode));
    if let Some(context) = context {
        prompt.push_str(&format!("### Context supplied to the model\n\n```\n{context}\n```\n\n"));
    }

    for f in failures.iter().take(15) {
        prompt.push_str(&format!("### {} ({}/{})\n", f.task, f.passed, f.total));

        if let Some(task) = read_task_file(bench_root, &f.task, &format!("tasks/{lang}.txt")) {
            prompt.push_str(&format!("Task:\n```\n{task}\n```\n"));
        }

        if let Some(setup) = read_task_file(bench_root, &f.task, &format!("setup/{lang}.{extension}")) {
            prompt.push_str(&format!("Existing module to update:\n```{lang}\n{setup}\n```\n"));
        }

        let reasons = extract_reasons(&f.scorers);
        if !reasons.is_empty() {
            prompt.push_str(&format!("Errors:\n```\n{}\n```\n", reasons.join("\n")));
        }

        if let Some(output) = &f.output {
            let code = crate::bench::templates::strip_code_fences(output);
            prompt.push_str(&format!(
                "Generated:\n```{lang}\n{}\n```\n",
                truncate(&code, MAX_CODE_CHARS)
            ));
        }

        if let Some(golden) = read_task_file(bench_root, &f.task, &format!("answers/{lang}.{extension}")) {
            prompt.push_str(&format!(
                "Expected:\n```{lang}\n{}\n```\n",
                truncate(&golden, MAX_CODE_CHARS)
            ));
        }

        prompt.push('\n');
    }

    if failures.len() > 15 {
        prompt.push_str(&format!("({} more failures not shown)\n\n", failures.len() - 15));
    }

    prompt.push_str(&analysis_instructions(mode, context.is_some()));
    prompt
}

fn analysis_instructions(mode: &str, context_supplied: bool) -> String {
    let context_gap_line = if has_context(mode) {
        let name = context_name(mode);
        if context_supplied {
            format!("- **{name} gap:** What is missing or unclear in the {name}, or `None`\n")
        } else {
            format!("- **{name} gap:** `Needs manual review`; the {name} was not supplied to this analysis\n")
        }
    } else {
        String::new()
    };
    let context_rule = if has_context(mode) && !context_supplied {
        "- Because the context was not supplied to this analysis, do not classify a group as `Skill problem` or `Documentation problem`.\n"
    } else {
        ""
    };

    format!(
        "\
---

Begin with this section:

## Recommended actions

List at most five distinct, repository-owned actions supported by the evidence. Use:

- **[Classification | Confidence] Short title** — Plain-language action. Evidence: task IDs.

If the failures are isolated model mistakes, provider failures, or otherwise do not justify a repository change, write:
`No repository changes recommended.`

Then group failures by root cause using this exact structure:

## Failure patterns

### [Pattern Name] (N tasks)

- **Classification:** One of `Eval problem`, `Skill problem`, `Documentation problem`, `API/ergonomics problem`, `Model limitation`, `Infrastructure/provider problem`, or `No action`
- **Confidence:** `High`, `Medium`, or `Low`
- **What the model wrote:** Relevant incorrect lines from the generated code
- **What was expected:** Relevant lines from the golden answer
- **What the error says:** The scorer error that identifies the problem
- **Why this happened:** The likely root cause
- **Suggested action:** A plain-language repository change, or `None`
- **Suggested area:** The likely repository area, or `None`
- **Affected tasks:** Task IDs
{context_gap_line}
Rules:
- Group tasks that fail for the same reason. Do not repeat the same analysis per task.
- Show only the relevant lines, not entire files.
- Skip provider errors (timeouts, 429s) with a brief note.
- Do not recommend changing an eval, skill, documentation, or API merely because one model made an isolated mistake.
- Do not invent evidence, repository paths, or implementation details that were not supplied.
- Prefer `Model limitation`, `Infrastructure/provider problem`, or `No action` when the evidence does not support a repository change.
- Classify a context gap as `Skill problem` or `Documentation problem` only when the supplied context directly supports that conclusion.
- `Eval problem`, `Skill problem`, `Documentation problem`, and `API/ergonomics problem` require a non-`None` suggested action and a matching entry under `Recommended actions`.
- When `Suggested action` is `None`, use `Model limitation`, `Infrastructure/provider problem`, or `No action`.
- Write `No repository changes recommended.` only when no failure group recommends a repository change.
{context_rule}\
"
    )
}

pub fn build_report(
    outcomes: &[RunOutcome],
    lang: &str,
    mode: &str,
    model_name: &str,
    analysis: Option<&str>,
) -> String {
    let passed_tasks = outcomes
        .iter()
        .filter(|outcome| outcome.total_tests > 0 && outcome.passed_tests == outcome.total_tests)
        .count();
    let total_tasks = outcomes.len();
    let passed_scorers: u32 = outcomes.iter().map(|outcome| outcome.passed_tests).sum();
    let total_scorers: u32 = outcomes.iter().map(|outcome| outcome.total_tests).sum();
    let failures_without_output: Vec<&str> = outcomes
        .iter()
        .filter(|outcome| outcome.passed_tests < outcome.total_tests && outcome.llm_output.is_none())
        .map(|outcome| outcome.task.as_str())
        .collect();
    let unavailable_output_section = if failures_without_output.is_empty() {
        None
    } else {
        let task_count = failures_without_output.len();
        let task_label = if task_count == 1 { "task" } else { "tasks" };
        let tasks = failures_without_output
            .iter()
            .map(|task| format!("`{task}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "\
### Model output unavailable ({task_count} {task_label})

- **Classification:** Infrastructure/provider problem
- **Tasks:** {tasks}
- **What happened:** The model request failed before producing output, so source-level failure analysis was not possible.
- **Suggested action:** Retry the affected tasks and inspect the benchmark logs if the failure persists."
        ))
    };

    let mut report = format!(
        "\
# LLM Benchmark Analysis

- Language: {lang}
- Mode: {mode}
- Model: {model_name}
- Tasks: {passed_tasks}/{total_tasks} ({task_percent:.1}%)
- Scorers: {passed_scorers}/{total_scorers} ({scorer_percent:.1}%)

",
        task_percent = percent(passed_tasks as u32, total_tasks as u32),
        scorer_percent = percent(passed_scorers, total_scorers),
    );

    match analysis {
        Some(analysis) => {
            report.push_str(analysis.trim());
            if let Some(section) = unavailable_output_section {
                report.push_str("\n\n");
                report.push_str(&section);
            }
        }
        None if unavailable_output_section.is_some() => {
            report.push_str(&format!(
                "\
## Recommended actions

No repository changes recommended.

## Failure patterns

{}",
                unavailable_output_section.unwrap()
            ));
        }
        None => report.push_str(
            "\
## Recommended actions

No repository changes recommended.

## Failure patterns

No failures detected.",
        ),
    }
    report.push('\n');
    report
}

fn percent(passed: u32, total: u32) -> f64 {
    if total == 0 {
        0.0
    } else {
        f64::from(passed) * 100.0 / f64::from(total)
    }
}

/// Each failed scorer's error, or the values it recorded when it failed without one.
fn extract_reasons(details: &HashMap<String, ScoreDetails>) -> Vec<String> {
    details
        .iter()
        .filter(|(_, score)| !score.pass)
        .map(|(name, score)| {
            let reason = match score.notes.get("error").and_then(|e| e.as_str()) {
                Some(error) => reason_excerpt(error),
                None => {
                    let mut notes = score.notes.clone();
                    if let Some(fields) = notes.as_object_mut() {
                        fields.retain(|_, value| !value.is_null());
                    }
                    truncate(&notes.to_string(), MAX_REASON_CHARS).to_string()
                }
            };
            format!("{name}: {reason}")
        })
        .collect()
}

fn truncate(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(task: &str, passed_tests: u32, total_tests: u32) -> RunOutcome {
        RunOutcome {
            hash: String::new(),
            task: task.to_string(),
            lang: "typescript".to_string(),
            golden_published: true,
            model_name: "test-model".to_string(),
            total_tests,
            passed_tests,
            llm_output: None,
            category: None,
            route_api_model: None,
            golden_db: None,
            llm_db: None,
            work_dir_golden: None,
            work_dir_llm: None,
            scorer_details: None,
            vendor: String::new(),
            input_tokens: None,
            output_tokens: None,
            generation_duration_ms: None,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn instructions_request_actionable_evidence_based_output() {
        let instructions = analysis_instructions("guidelines", false);

        assert!(instructions.contains("## Recommended actions"));
        assert!(instructions.contains("Eval problem"));
        assert!(instructions.contains("Skill problem"));
        assert!(instructions.contains("Model limitation"));
        assert!(instructions.contains("Do not invent evidence"));
        assert!(instructions.contains("AI guidelines gap"));
        assert!(instructions.contains("Needs manual review"));
        assert!(instructions.contains("do not classify a group as `Skill problem` or `Documentation problem`"));
    }

    #[test]
    fn no_context_does_not_request_a_context_gap() {
        let instructions = analysis_instructions("no_context", false);

        assert!(!instructions.contains("context gap:"));
        assert!(!instructions.contains("guidelines gap:"));
    }

    #[test]
    fn report_includes_task_and_scorer_pass_rates() {
        let outcomes = vec![outcome("t_001", 3, 3), outcome("t_002", 1, 2), outcome("t_003", 0, 0)];
        let report = build_report(
            &outcomes,
            "typescript",
            "guidelines",
            "test-model",
            Some("## Recommended actions\n\n- Fix the skill."),
        );

        assert!(report.contains("- Tasks: 1/3 (33.3%)"));
        assert!(report.contains("- Scorers: 4/5 (80.0%)"));
        assert!(report.contains("- Fix the skill."));
    }

    #[test]
    fn live_prompt_supplies_context_for_gap_analysis() {
        let failed = Failure {
            task: "t_001".to_string(),
            passed: 0,
            total: 1,
            scorers: HashMap::default(),
            output: None,
        };
        let context = "Use transactions for procedure writes.\n".repeat(2_000);
        let prompt = build_prompt(
            "typescript",
            "guidelines",
            "test-model",
            Some(&context),
            Path::new("missing-benchmark-root"),
            &[failed],
        );
        assert!(prompt.contains(&context));
        assert!(prompt.contains("What is missing or unclear in the AI guidelines"));
        assert!(!prompt.contains("AI guidelines was not supplied"));
    }

    #[test]
    fn passing_report_recommends_no_changes() {
        let report = build_report(
            &[outcome("t_001", 3, 3)],
            "typescript",
            "guidelines",
            "test-model",
            None,
        );

        assert!(report.contains("No repository changes recommended."));
        assert!(report.contains("No failures detected."));
    }

    #[test]
    fn failed_request_without_output_is_reported_as_infrastructure() {
        let report = build_report(
            &[outcome("t_001", 0, 1)],
            "typescript",
            "guidelines",
            "test-model",
            None,
        );

        assert!(report.contains("Model output unavailable (1 task)"));
        assert!(report.contains("Infrastructure/provider problem"));
        assert!(report.contains("`t_001`"));
        assert!(!report.contains("No failures detected."));
    }

    #[test]
    fn failed_request_without_output_is_added_to_model_analysis() {
        let mut generated_failure = outcome("t_001", 0, 1);
        generated_failure.llm_output = Some("generated source".to_string());
        let report = build_report(
            &[generated_failure, outcome("t_002", 0, 1)],
            "typescript",
            "guidelines",
            "test-model",
            Some("## Recommended actions\n\nNo repository changes recommended.\n\n## Failure patterns\n\n### Invalid API"),
        );

        assert!(report.contains("### Invalid API"));
        assert!(report.contains("Model output unavailable (1 task)"));
        assert!(report.contains("`t_002`"));
    }

    const PUBLISH_ERROR: &str = "spacetime publish failed (exit=1)\n--- stderr ---\n\
        Saving config to /tmp/stdb-llm-cli-1-reducers-t-102-caller-error-message/config/cli.toml.\n\
        \x20  Compiling thiserror v1.0.69\n\
        error[E0308]: mismatched types\n\
        \x20 --> src/lib.rs:58:68\n\
        \x20  | expected `i64`, found `u64`\n\
        \n\
        error[E0308]: mismatched types\n\
        error: could not compile `spacetime-module` due to 1 previous error\n\
        \n\
        --- stdout ---\n\
        Logged in with identity c200\n\
        Lib.cs(9,4): error CS1001: Identifier expected\n";

    #[test]
    fn reason_excerpt_keeps_errors_with_their_details() {
        assert_eq!(
            reason_excerpt(PUBLISH_ERROR),
            "error[E0308]: mismatched types\n\
             \x20 --> src/lib.rs:58:68\n\
             \x20  | expected `i64`, found `u64`\n\
             error[E0308]: mismatched types\n\
             error: could not compile `spacetime-module` due to 1 previous error\n\
             Lib.cs(9,4): error CS1001: Identifier expected"
        );
        assert_eq!(
            reason_excerpt(
                "Error: Errors occurred:\nname `foo` is used for multiple entities\n\ntable `bar` has no key\n\n"
            ),
            "Error: Errors occurred:\nname `foo` is used for multiple entities\ntable `bar` has no key"
        );
        assert_eq!(reason_excerpt("expected 3 rows, got 2"), "expected 3 rows, got 2");
    }

    #[test]
    fn prompt_shows_the_task_errors_and_the_code_that_was_compiled() {
        let bench_root = std::env::temp_dir().join(format!("llm-analysis-prompt-test-{}", std::process::id()));
        let tasks_dir = bench_root.join("basics/t_001/tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();
        std::fs::write(tasks_dir.join("rust.txt"), "Create a private table named order.").unwrap();
        let setup_dir = bench_root.join("basics/t_001/setup");
        std::fs::create_dir_all(&setup_dir).unwrap();
        std::fs::write(setup_dir.join("rust.rs"), "use spacetimedb::reducer;").unwrap();
        let publish_error = ScoreDetails {
            pass: false,
            partial: 0.0,
            notes: serde_json::json!({ "error": PUBLISH_ERROR }),
        };
        let row_count = ScoreDetails {
            pass: false,
            partial: 0.0,
            notes: serde_json::json!({
                "actual": 0,
                "expected": 1,
                "sql": "SELECT COUNT(*) FROM order",
                "golden_db": null,
            }),
        };
        let failed = Failure {
            task: "t_001".to_string(),
            passed: 1,
            total: 3,
            scorers: [
                ("publish_error".to_string(), publish_error),
                ("row_count".to_string(), row_count),
            ]
            .into_iter()
            .collect(),
            output: Some("```rust\nuse spacetimedb::table;\n```".to_string()),
        };
        let prompt = build_prompt("rust", "no_context", "test-model", None, &bench_root, &[failed]);
        std::fs::remove_dir_all(&bench_root).unwrap();

        assert!(
            prompt.contains("Task:\n```\nCreate a private table named order.\n```"),
            "{prompt}"
        );
        assert!(
            prompt.contains("Existing module to update:\n```rust\nuse spacetimedb::reducer;\n```"),
            "{prompt}"
        );
        assert!(prompt.contains("expected `i64`, found `u64`"), "{prompt}");
        assert!(
            prompt.contains(r#"row_count: {"actual":0,"expected":1,"sql":"SELECT COUNT(*) FROM order"}"#),
            "{prompt}"
        );
        assert!(
            prompt.contains("Generated:\n```rust\nuse spacetimedb::table;\n```"),
            "{prompt}"
        );
    }
}
