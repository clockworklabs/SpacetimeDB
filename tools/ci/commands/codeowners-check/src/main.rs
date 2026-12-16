use anyhow::{anyhow, bail, Context, Result};
use ci_common::ensure_repo_root;
use clap::Parser;
use duct::cmd;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const REPO: &str = "clockworklabs/SpacetimeDB";

#[derive(Parser)]
#[command(about = "Checks that sensitive CODEOWNERS-controlled files have the required approvals.")]
struct Cli {
    /// Git ref to compare against, usually origin/<pull request base branch>.
    #[arg(long)]
    base_ref: String,

    /// Pull request number to inspect for approval state.
    #[arg(long)]
    pr_number: u64,
}

fn main() -> Result<()> {
    let args = Cli::parse();

    ensure_repo_root()?;

    fetch_base_ref(&args.base_ref)?;
    let review = ReviewStatus::fetch(args.pr_number)?;

    for path in changed_files(&args.base_ref)? {
        file_review_requirements(&args.base_ref, &path, &review)
            .with_context(|| format!("review requirements failed for {}", path.display()))?;
    }

    Ok(())
}

fn file_review_requirements(base_ref: &str, path: &Path, review: &ReviewStatus) -> Result<()> {
    if license::is_license(path) && !license::is_trivial_change(base_ref, path)? {
        review.require("cloutiertyler")?;
    }

    Ok(())
}

fn fetch_base_ref(base_ref: &str) -> Result<()> {
    let Some(ref_name) = base_ref.strip_prefix("origin/") else {
        return Ok(());
    };
    cmd!(
        "git",
        "fetch",
        "--no-tags",
        "origin",
        &format!("{ref_name}:refs/remotes/origin/{ref_name}")
    )
    .run()
    .with_context(|| format!("failed to fetch base ref {base_ref}"))?;
    Ok(())
}

fn changed_files(base_ref: &str) -> Result<Vec<PathBuf>> {
    let output = cmd!("git", "diff", "--name-only", &format!("{base_ref}...HEAD"))
        .read()
        .with_context(|| format!("failed to list changed files against {base_ref}"))?;
    Ok(output.lines().map(Path::new).map(Path::to_path_buf).collect())
}

/// Reads each reviewer's current opinion on a pull request.
///
/// `latestOpinionatedReviews` ignores comment-only reviews and dismissed ones. The REST `reviews`
/// list and GraphQL's `latestReviews` don't, so with those a comment after an approval hides it.
const REVIEW_STATUS_QUERY: &str = "
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      author { login }
      latestOpinionatedReviews(first: 100) {
        nodes {
          author { login }
          state
        }
      }
    }
  }
}";

struct ReviewStatus {
    pr_author: String,
    /// Each reviewer's current `APPROVED` or `CHANGES_REQUESTED` state.
    current_by_author: HashMap<String, String>,
}

impl ReviewStatus {
    fn fetch(pr_number: u64) -> Result<Self> {
        let (owner, name) = REPO.split_once('/').expect("REPO should be owner/name");
        let response = cmd!(
            "gh",
            "api",
            "graphql",
            "-f",
            &format!("query={REVIEW_STATUS_QUERY}"),
            "-f",
            &format!("owner={owner}"),
            "-f",
            &format!("name={name}"),
            "-F",
            &format!("number={pr_number}")
        )
        .read()
        .with_context(|| format!("failed to read reviews for PR #{pr_number}"))?;
        Self::from_response(&serde_json::from_str(&response)?)
    }

    fn from_response(response: &Value) -> Result<Self> {
        let pr = response
            .pointer("/data/repository/pullRequest")
            .ok_or_else(|| anyhow!("GitHub response had no pull request"))?;
        let pr_author = pr
            .pointer("/author/login")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("GitHub PR response had no author login"))?
            .to_string();
        let reviews = pr
            .pointer("/latestOpinionatedReviews/nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("GitHub PR response had no reviews array"))?;

        let mut current_by_author = HashMap::new();
        for review in reviews {
            let Some(login) = review.pointer("/author/login").and_then(Value::as_str) else {
                continue;
            };
            let Some(state) = review.get("state").and_then(Value::as_str) else {
                continue;
            };
            current_by_author.insert(login.to_string(), state.to_string());
        }

        Ok(Self {
            pr_author,
            current_by_author,
        })
    }

    fn require(&self, reviewer: &str) -> Result<()> {
        if self.pr_author == reviewer {
            return Ok(());
        }

        if self
            .current_by_author
            .get(reviewer)
            .is_some_and(|state| state == "APPROVED")
        {
            return Ok(());
        }

        bail!("needs approval from {reviewer}");
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;

    #[test]
    fn required_approver_can_author_the_pr() {
        let review = ReviewStatus {
            pr_author: "cloutiertyler".into(),
            current_by_author: HashMap::new(),
        };
        assert!(review.require("cloutiertyler").is_ok());
    }

    #[test]
    fn other_authors_still_need_the_required_approver() {
        let mut review = ReviewStatus {
            pr_author: "another-author".into(),
            current_by_author: HashMap::new(),
        };
        assert!(review.require("cloutiertyler").is_err());

        review
            .current_by_author
            .insert("cloutiertyler".into(), "APPROVED".into());
        assert!(review.require("cloutiertyler").is_ok());
    }

    #[test]
    fn reads_current_reviews_from_github_response() {
        let response = serde_json::json!({
            "data": { "repository": { "pullRequest": {
                "author": { "login": "another-author" },
                "latestOpinionatedReviews": { "nodes": [
                    { "author": { "login": "cloutiertyler" }, "state": "APPROVED" },
                    { "author": { "login": "jdetter" }, "state": "CHANGES_REQUESTED" },
                    { "author": null, "state": "APPROVED" },
                ] },
            } } }
        });

        let review = ReviewStatus::from_response(&response).unwrap();
        assert!(review.require("cloutiertyler").is_ok());
        assert!(review.require("jdetter").is_err());
        assert!(review.require("bfops").is_err());
    }
}

mod license {
    use anyhow::{Context, Result};
    use duct::cmd;
    use regex::Regex;
    use std::path::Path;
    use std::sync::OnceLock;

    pub(super) fn is_trivial_change(base_ref: &str, path: &Path) -> Result<bool> {
        let diff = cmd!(
            "git",
            "diff",
            "--unified=0",
            "--no-ext-diff",
            &format!("{base_ref}...HEAD"),
            "--",
            path
        )
        .read()
        .with_context(|| format!("failed to read diff for {}", path.display()))?;
        Ok(diff_only_changes_version_or_date(&diff))
    }

    pub(super) fn is_license(path: &Path) -> bool {
        let path_str = path.to_string_lossy();
        if path_str.starts_with("licenses/") {
            return true;
        }

        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.to_ascii_lowercase().starts_with("license"))
    }

    fn diff_only_changes_version_or_date(diff: &str) -> bool {
        let mut pending_removal: Option<&str> = None;
        let mut saw_change = false;

        for line in diff.lines() {
            if line.starts_with("diff --git ")
                || line.starts_with("index ")
                || line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("@@")
            {
                continue;
            }

            if let Some(removed) = line.strip_prefix('-') {
                if pending_removal.replace(removed).is_some() {
                    return false;
                }
                saw_change = true;
                continue;
            }

            if let Some(added) = line.strip_prefix('+') {
                let Some(removed) = pending_removal.take() else {
                    return false;
                };
                if !allowed_line_change(removed, added) {
                    return false;
                }
                saw_change = true;
                continue;
            }

            if pending_removal.is_some() {
                return false;
            }
        }

        pending_removal.is_none() && saw_change
    }

    fn allowed_line_change(old: &str, new: &str) -> bool {
        normalized_version_line(old) == normalized_version_line(new) && normalized_version_line(old) != old
            || normalized_change_date_line(old) == normalized_change_date_line(new)
                && normalized_change_date_line(old) != old
    }

    fn normalized_version_line(line: &str) -> String {
        static VERSION: OnceLock<Regex> = OnceLock::new();
        VERSION
            .get_or_init(|| Regex::new(r"\bSpacetimeDB \d+\.\d+\.\d+\b").unwrap())
            .replace_all(line, "SpacetimeDB <version>")
            .into_owned()
    }

    fn normalized_change_date_line(line: &str) -> String {
        static CHANGE_DATE: OnceLock<Regex> = OnceLock::new();
        CHANGE_DATE
            .get_or_init(|| Regex::new(r"\bChange Date:\s+\d{4}-\d{2}-\d{2}\b").unwrap())
            .replace_all(line, "Change Date: <date>")
            .into_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn allows_version_and_change_date_updates() {
            let diff = "\
diff --git a/LICENSE.txt b/LICENSE.txt
index 111..222 100644
--- a/LICENSE.txt
+++ b/LICENSE.txt
@@ -8 +8 @@ Licensor:             Clockwork Laboratories, Inc.
-Licensed Work:        SpacetimeDB 2.3.0
+Licensed Work:        SpacetimeDB 2.4.0
@@ -24 +24 @@ Additional Use Grant: You may make use of the Licensed Work provided your
-Change Date:          2031-05-26
+Change Date:          2031-06-01
";

            assert!(diff_only_changes_version_or_date(diff));
        }

        #[test]
        fn rejects_unpaired_license_addition() {
            let diff = "\
diff --git a/LICENSE.txt b/LICENSE.txt
--- a/LICENSE.txt
+++ b/LICENSE.txt
@@ -1,0 +2 @@
+New license term
";

            assert!(!diff_only_changes_version_or_date(diff));
        }

        #[test]
        fn rejects_entirely_added_license_file() {
            let diff = "\
diff --git a/licenses/new.txt b/licenses/new.txt
new file mode 100644
index 0000000..1111111
--- /dev/null
+++ b/licenses/new.txt
@@ -0,0 +1,3 @@
+Licensed Work:        SpacetimeDB 2.4.0
+Change Date:          2031-06-01
+New license term
";

            assert!(!diff_only_changes_version_or_date(diff));
        }

        #[test]
        fn rejects_entirely_removed_license_file() {
            let diff = "\
diff --git a/licenses/old.txt b/licenses/old.txt
deleted file mode 100644
index 1111111..0000000
--- a/licenses/old.txt
+++ /dev/null
@@ -1,3 +0,0 @@
-Licensed Work:        SpacetimeDB 2.3.0
-Change Date:          2031-05-26
-Old license term
";

            assert!(!diff_only_changes_version_or_date(diff));
        }

        #[test]
        fn rejects_non_version_license_edit() {
            let diff = "\
diff --git a/LICENSE.txt b/LICENSE.txt
--- a/LICENSE.txt
+++ b/LICENSE.txt
@@ -1 +1 @@
-Old license term
+New license term
";

            assert!(!diff_only_changes_version_or_date(diff));
        }

        #[test]
        fn detects_license_files() {
            assert!(is_license(Path::new("LICENSE.txt")));
            assert!(is_license(Path::new("crates/cli/LICENSE")));
            assert!(is_license(Path::new("licenses/BSL.txt")));
            assert!(!is_license(Path::new("crates/cli/Cargo.toml")));
        }
    }
}
