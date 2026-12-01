#![allow(clippy::disallowed_macros)]
//! Template tests - ensure all project templates can be initialized, built, and published.
//!
//! These tests verify that:
//! 1. `spacetime init --template <id>` successfully creates a project
//! 2. The server-side module can be published to a SpacetimeDB instance
//! 3. The client-side code compiles/type-checks successfully
//!
//! Templates are discovered dynamically by scanning the `templates/` directory for
//! subdirectories that contain a `.template.json` metadata file.

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::Value;
use spacetimedb_smoketests::{build_typescript_sdk, pnpm, random_string, workspace_root, Smoketest};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

// ============================================================================
// Template metadata
// ============================================================================

#[derive(Debug, Clone)]
struct Template {
    /// Directory name under `templates/`, used as the template id.
    id: String,
    /// The server language (e.g. "rust", "typescript", "csharp").
    server_lang: Option<String>,
    /// The client language (e.g. "rust", "typescript", "csharp").
    client_lang: Option<String>,
}

/// Discovers all templates by scanning `<workspace_root>/templates/`.
///
/// A directory is treated as a template if it contains a `.template.json` file
/// with (at minimum) a `server_lang` field - matching what `spacetime init
/// --template` expects.
fn get_templates() -> Vec<Template> {
    let templates_dir = workspace_root().join("templates");
    let mut templates = Vec::new();

    let entries = fs::read_dir(&templates_dir)
        .unwrap_or_else(|e| panic!("Failed to read templates directory {:?}: {}", templates_dir, e));

    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }

        let template_json = entry.path().join(".template.json");
        if !template_json.exists() {
            continue;
        }

        let content =
            fs::read_to_string(&template_json).unwrap_or_else(|e| panic!("Failed to read {:?}: {}", template_json, e));
        let meta: Value =
            serde_json::from_str(&content).unwrap_or_else(|e| panic!("Failed to parse {:?}: {}", template_json, e));

        templates.push(Template {
            id: entry.file_name().to_string_lossy().into_owned(),
            server_lang: meta["server_lang"].as_str().map(String::from),
            client_lang: meta["client_lang"].as_str().map(String::from),
        });
    }

    templates.sort_by(|a, b| a.id.cmp(&b.id));
    templates
}

/// Converts a filesystem path into a dependency path string suitable for
/// Cargo.toml/package.json entries.
///
/// On Windows, `canonicalize()` can return verbatim paths like `\\?\D:\...`.
/// Cargo path dependencies reject that as `//?/D:/...`, so strip `\\?\` first.
fn normalize_dependency_path(local_path: &Path) -> String {
    let abs_path = local_path.canonicalize().unwrap_or_else(|_| local_path.to_path_buf());
    let mut path_str = abs_path.to_string_lossy().into_owned();

    if let Some(stripped) = path_str.strip_prefix(r"\\?\") {
        path_str = stripped.to_string();
    }

    path_str.replace('\\', "/")
}

// ============================================================================
// Helpers
// ============================================================================

/// Runs `spacetime init --template <id>` into a fresh temp directory.
/// Returns `(tmpdir, project_path)` - caller must keep `tmpdir` alive.
fn init_template(test: &Smoketest, template_id: &str) -> Result<(TempDir, PathBuf)> {
    init_template_with_dotnet_version(test, template_id, None)
}

/// Runs `spacetime init --template <id> --dotnet-version <version>` into a fresh temp directory.
/// Returns `(tmpdir, project_path)` - caller must keep `tmpdir` alive.
fn init_template_with_dotnet_version(
    test: &Smoketest,
    template_id: &str,
    dotnet_version: Option<&str>,
) -> Result<(TempDir, PathBuf)> {
    let tmpdir = tempfile::tempdir().context("Failed to create temp dir")?;
    let project_name = format!("test-{}", template_id);
    let project_path = tmpdir.path().join(&project_name);

    let mut init_args: Vec<&str> = vec![
        "init",
        "--template",
        template_id,
        "--project-path",
        project_path.to_str().unwrap(),
        "--non-interactive",
        &project_name,
    ];
    if let Some(dotnet_version) = dotnet_version {
        init_args.extend(["--dotnet-version", dotnet_version]);
    }

    test.spacetime(&init_args)
        .with_context(|| format!("spacetime init --template {} failed", template_id))?;

    if !project_path.exists() {
        bail!("Project directory not created for template {}", template_id);
    }

    // Check the CLI output before local SDK overrides can hide invalid dependencies.
    // Motivated by #6298.
    assert_portable_rust_manifests(&project_path)?;

    Ok((tmpdir, project_path))
}

/// Validate generated client and server manifests before rewriting SDK dependencies.
fn assert_portable_rust_manifests(project_path: &Path) -> Result<()> {
    for relative_manifest in ["Cargo.toml", "spacetimedb/Cargo.toml"] {
        let manifest_path = project_path.join(relative_manifest);
        if manifest_path.exists() {
            assert_portable_rust_manifest(&manifest_path, project_path)?;
        }
    }
    Ok(())
}

fn assert_portable_rust_manifest(manifest_path: &Path, project_path: &Path) -> Result<()> {
    let project_root = project_path.canonicalize()?;
    let validate = || -> Result<()> {
        let content = fs::read_to_string(manifest_path)?;
        let manifest: toml::Value = content.parse()?;
        let check_sections = |table: &toml::Value, prefix: &str| -> Result<()> {
            for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
                let Some(dependencies) = table.get(kind).and_then(toml::Value::as_table) else {
                    continue;
                };
                for (name, dependency) in dependencies {
                    let context = format!("[{prefix}{kind}] dependency {name}");
                    if dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                        bail!("{context}: unresolved workspace inheritance");
                    }
                    if let Some(path) = dependency.get("path").and_then(toml::Value::as_str) {
                        let resolved = manifest_path
                            .parent()
                            .unwrap()
                            .join(path)
                            .canonicalize()
                            .with_context(|| format!("{context}: cannot resolve dependency path {path:?}"))?;
                        if !resolved.starts_with(&project_root) {
                            bail!("{context}: dependency path {path:?} escapes the generated project");
                        }
                    }
                }
            }
            Ok(())
        };
        check_sections(&manifest, "")?;
        if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
            for (selector, target) in targets {
                check_sections(target, &format!("target.{selector}."))?;
            }
        }
        Ok(())
    };
    validate().with_context(|| format!("Non-portable generated manifest {}", manifest_path.display()))?;
    Ok(())
}

#[test]
fn test_portable_rust_manifest_rejects_invalid_path() -> Result<()> {
    let project = tempfile::tempdir()?;
    let manifest_path = project.path().join("Cargo.toml");
    fs::write(
        &manifest_path,
        r#"[dev-dependencies]
spacetimedb = { path = "missing" }
"#,
    )?;

    let error = assert_portable_rust_manifest(&manifest_path, project.path()).unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains(r#"[dev-dependencies] dependency spacetimedb: cannot resolve dependency path "missing""#),
        "{message}"
    );
    Ok(())
}

/// Updates dependency entries in a `Cargo.toml` to use a local path.
fn update_cargo_toml_dependency(cargo_toml_path: &Path, package_name: &str, local_path: &Path) -> Result<()> {
    if !cargo_toml_path.exists() {
        return Ok(());
    }
    let content =
        fs::read_to_string(cargo_toml_path).with_context(|| format!("Failed to read {:?}", cargo_toml_path))?;
    let mut cargo_data: toml::Value = content
        .parse()
        .with_context(|| format!("Failed to parse {:?}", cargo_toml_path))?;

    // Use a normalized path string that is accepted by Cargo on all platforms.
    let path_str = normalize_dependency_path(local_path);
    for section in ["dependencies", "dev-dependencies"] {
        let Some(deps) = cargo_data.get_mut(section).and_then(toml::Value::as_table_mut) else {
            continue;
        };
        let Some(dependency) = deps.get_mut(package_name) else {
            continue;
        };

        let dependency = match dependency {
            toml::Value::Table(table) => table,
            dependency => {
                *dependency = toml::Value::Table(toml::value::Table::new());
                dependency.as_table_mut().unwrap()
            }
        };
        dependency.remove("workspace");
        dependency.remove("git");
        dependency.remove("branch");
        dependency.remove("tag");
        dependency.remove("rev");
        dependency.insert("path".to_string(), toml::Value::String(path_str.clone()));
    }

    let new_content =
        toml::to_string_pretty(&cargo_data).with_context(|| format!("Failed to serialize {:?}", cargo_toml_path))?;
    fs::write(cargo_toml_path, new_content).with_context(|| format!("Failed to write {:?}", cargo_toml_path))?;

    Ok(())
}

/// Updates a `dependencies` entry in a `package.json` to point to a local path.
fn update_package_json_dependency(package_json_path: &Path, package_name: &str, local_path: &Path) -> Result<()> {
    let content =
        fs::read_to_string(package_json_path).with_context(|| format!("Failed to read {:?}", package_json_path))?;
    let mut data: Value =
        serde_json::from_str(&content).with_context(|| format!("Failed to parse {:?}", package_json_path))?;

    let path_str = normalize_dependency_path(local_path);

    if let Some(deps) = data.get_mut("dependencies")
        && deps.get(package_name).is_some()
    {
        deps[package_name] = Value::String(path_str);
    }

    let new_content =
        serde_json::to_string_pretty(&data).with_context(|| format!("Failed to serialize {:?}", package_json_path))?;
    fs::write(package_json_path, new_content).with_context(|| format!("Failed to write {:?}", package_json_path))?;

    Ok(())
}

/// Runs pnpm with the given arguments in the given working directory.
fn run_pnpm(args: &[&str], cwd: &Path) -> Result<()> {
    pnpm(args, cwd)?;
    Ok(())
}

/// Runs dotnet with the given arguments in the given working directory.
fn run_dotnet(args: &[&str], cwd: &Path) -> Result<()> {
    let output = Command::new("dotnet")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("Failed to spawn dotnet {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "dotnet {} (in {:?}) failed:\nstdout: {}\nstderr: {}",
            args.join(" "),
            cwd,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// Best-effort debug logging for C# package resolution.
///
/// Prints:
/// - `dotnet restore` output for the server project (so assets are present)
/// - `dotnet list package --include-transitive` output for the server project
/// - NuGet restore sources from `obj/project.assets.json`
/// - Resolved `SpacetimeDB.*` libraries from `obj/project.assets.json`
fn debug_log_csharp_packages(server_path: &Path) {
    let csproj = fs::read_dir(server_path).ok().and_then(|entries| {
        entries
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|ext| ext == "csproj"))
    });

    if let Some(csproj) = csproj {
        let restore_args = vec!["restore", csproj.to_str().unwrap_or_default()];
        match Command::new("dotnet")
            .args(&restore_args)
            .current_dir(server_path)
            .output()
        {
            Ok(output) => {
                eprintln!(
                    "[TEMPLATES][C#] dotnet {} ({:?})\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
                    restore_args.join(" "),
                    csproj,
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Err(err) => {
                eprintln!(
                    "[TEMPLATES][C#] failed to run `dotnet restore` in {:?}: {}",
                    server_path, err
                );
            }
        }

        match Command::new("dotnet")
            .args([
                "list",
                csproj.to_str().unwrap_or_default(),
                "package",
                "--include-transitive",
            ])
            .current_dir(server_path)
            .output()
        {
            Ok(output) => {
                eprintln!(
                    "[TEMPLATES][C#] dotnet list package ({:?})\nstatus: {}\nstdout:\n{}\nstderr:\n{}",
                    csproj,
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Err(err) => {
                eprintln!(
                    "[TEMPLATES][C#] failed to run `dotnet list package` in {:?}: {}",
                    server_path, err
                );
            }
        }
    } else {
        eprintln!(
            "[TEMPLATES][C#] no .csproj found in {:?}; skipping package debug",
            server_path
        );
    }

    let assets_path = server_path.join("obj").join("project.assets.json");
    let assets = fs::read_to_string(&assets_path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());

    if let Some(assets) = assets {
        let package_folders = assets
            .get("packageFolders")
            .and_then(|p| p.as_object())
            .map(|obj| obj.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        eprintln!("[TEMPLATES][C#] packageFolders from {:?}:", assets_path);
        for folder in package_folders {
            eprintln!("  - {}", folder);
        }

        let sources = assets
            .get("project")
            .and_then(|p| p.get("restore"))
            .and_then(|r| r.get("sources"))
            .and_then(|s| s.as_object())
            .map(|obj| obj.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        eprintln!("[TEMPLATES][C#] restore sources from {:?}:", assets_path);
        for src in sources {
            eprintln!("  - {}", src);
        }

        let libs = assets
            .get("libraries")
            .and_then(|l| l.as_object())
            .map(|obj| {
                obj.keys()
                    .filter(|k| k.starts_with("SpacetimeDB."))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        eprintln!(
            "[TEMPLATES][C#] resolved SpacetimeDB.* libraries from {:?}:",
            assets_path
        );
        for lib in libs {
            eprintln!("  - {}", lib);
        }
    } else {
        eprintln!(
            "[TEMPLATES][C#] no readable/parseable {:?}; skipping assets debug",
            assets_path
        );
    }
}

/// Clears a package id from the global NuGet package cache to avoid stale
/// versions with identical semantic version numbers shadowing local packed
/// packages.
fn clear_cached_nuget_package(package_id: &str) -> Result<()> {
    let package_id = package_id.to_lowercase();

    let mut candidate_roots = Vec::new();
    if let Some(path) = env::var_os("NUGET_PACKAGES") {
        candidate_roots.push(PathBuf::from(path));
    }
    if let Some(home) = env::var_os("HOME") {
        candidate_roots.push(PathBuf::from(home).join(".nuget").join("packages"));
    }
    if let Some(userprofile) = env::var_os("USERPROFILE") {
        candidate_roots.push(PathBuf::from(userprofile).join(".nuget").join("packages"));
    }

    for root in candidate_roots {
        let package_dir = root.join(&package_id);
        if package_dir.exists() {
            eprintln!(
                "[TEMPLATES] Clearing NuGet cache for {} at {:?}",
                package_id, package_dir
            );
            fs::remove_dir_all(&package_dir)
                .with_context(|| format!("Failed to remove NuGet cache directory {:?}", package_dir))?;
        }
    }

    Ok(())
}

/// Reads `<Version>...</Version>` from a .csproj file.
fn read_csproj_version(csproj_path: &Path) -> Result<String> {
    let content = fs::read_to_string(csproj_path).with_context(|| format!("Failed to read {:?}", csproj_path))?;
    let version_re = Regex::new(r"(?s)<Version>\s*([^<\s]+)\s*</Version>").unwrap();
    let caps = version_re
        .captures(&content)
        .with_context(|| format!("No <Version> found in {:?}", csproj_path))?;
    Ok(caps.get(1).unwrap().as_str().to_string())
}

/// Pins `SpacetimeDB.Runtime` in the server project to the exact local runtime
/// package version, avoiding wildcard resolution drift to older published
/// versions.
fn pin_csharp_server_runtime_package_version(server_path: &Path) -> Result<()> {
    let runtime_csproj = workspace_root().join("crates/bindings-csharp/Runtime/Runtime.csproj");
    let runtime_version = read_csproj_version(&runtime_csproj)?;

    let csproj = fs::read_dir(server_path)
        .with_context(|| format!("Failed to read {:?}", server_path))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "csproj"))
        .with_context(|| format!("No .csproj found in {:?}", server_path))?;

    let content = fs::read_to_string(&csproj).with_context(|| format!("Failed to read {:?}", csproj))?;
    // Match PackageReference with Include+Version in either attribute order.
    let runtime_ref_re_a =
        Regex::new(r#"<PackageReference\b[^>]*\bInclude="SpacetimeDB\.Runtime"[^>]*\bVersion="([^"]+)"[^>]*/?>"#)
            .unwrap();
    let runtime_ref_re_b =
        Regex::new(r#"<PackageReference\b[^>]*\bVersion="([^"]+)"[^>]*\bInclude="SpacetimeDB\.Runtime"[^>]*/?>"#)
            .unwrap();

    if runtime_ref_re_a.is_match(&content) || runtime_ref_re_b.is_match(&content) {
        let updated = runtime_ref_re_a
            .replace_all(&content, |caps: &regex::Captures| {
                caps[0].replace(
                    &format!(r#"Version="{}""#, &caps[1]),
                    &format!(r#"Version="{}""#, runtime_version),
                )
            })
            .to_string();
        let new_content = runtime_ref_re_b
            .replace_all(&updated, |caps: &regex::Captures| {
                caps[0].replace(
                    &format!(r#"Version="{}""#, &caps[1]),
                    &format!(r#"Version="{}""#, runtime_version),
                )
            })
            .to_string();
        fs::write(&csproj, new_content).with_context(|| format!("Failed to write {:?}", csproj))?;
        eprintln!(
            "[TEMPLATES][C#] pinned SpacetimeDB.Runtime version in {:?} to {}",
            csproj, runtime_version
        );
    } else {
        eprintln!(
            "[TEMPLATES][C#] no SpacetimeDB.Runtime PackageReference found in {:?}; skipping runtime pin",
            csproj
        );
    }

    Ok(())
}

/// Pins/rewires the C# client SDK reference to the current local SDK.
fn pin_csharp_client_sdk_package_version(project_path: &Path) -> Result<()> {
    let client_csproj = project_path.join("client.csproj");
    if !client_csproj.exists() {
        return Ok(());
    }

    let client_sdk_csproj = workspace_root().join("sdks/csharp/SpacetimeDB.ClientSDK.csproj");
    let client_sdk_version = read_csproj_version(&client_sdk_csproj)?;
    let content = fs::read_to_string(&client_csproj).with_context(|| format!("Failed to read {:?}", client_csproj))?;

    let package_ref_re_a =
        Regex::new(r#"<PackageReference\b[^>]*\bInclude="SpacetimeDB\.ClientSDK"[^>]*\bVersion="([^"]+)"[^>]*/?>"#)
            .unwrap();
    let package_ref_re_b =
        Regex::new(r#"<PackageReference\b[^>]*\bVersion="([^"]+)"[^>]*\bInclude="SpacetimeDB\.ClientSDK"[^>]*/?>"#)
            .unwrap();
    let project_ref_re =
        Regex::new(r#"<ProjectReference\b[^>]*\bInclude="[^"]*SpacetimeDB\.ClientSDK\.csproj"[^>]*/?>"#).unwrap();

    let mut changed = false;
    let mut new_content = content.clone();

    if package_ref_re_a.is_match(&new_content) || package_ref_re_b.is_match(&new_content) {
        new_content = package_ref_re_a
            .replace_all(&new_content, |caps: &regex::Captures| {
                changed = true;
                caps[0].replace(
                    &format!(r#"Version="{}""#, &caps[1]),
                    &format!(r#"Version="{}""#, client_sdk_version),
                )
            })
            .to_string();
        new_content = package_ref_re_b
            .replace_all(&new_content, |caps: &regex::Captures| {
                changed = true;
                caps[0].replace(
                    &format!(r#"Version="{}""#, &caps[1]),
                    &format!(r#"Version="{}""#, client_sdk_version),
                )
            })
            .to_string();
    }

    if project_ref_re.is_match(&new_content) {
        let project_ref = format!(
            r#"<ProjectReference Include="{}" />"#,
            normalize_dependency_path(&client_sdk_csproj)
        );
        new_content = project_ref_re.replace_all(&new_content, project_ref).to_string();
        changed = true;
    }

    if changed {
        fs::write(&client_csproj, new_content).with_context(|| format!("Failed to write {:?}", client_csproj))?;
        eprintln!(
            "[TEMPLATES][C#] pinned client SDK reference in {:?} to version {}",
            client_csproj, client_sdk_version
        );
    } else {
        eprintln!(
            "[TEMPLATES][C#] no SpacetimeDB.ClientSDK reference found in {:?}; skipping client pin",
            client_csproj
        );
    }

    Ok(())
}

/// Points the `spacetimedb` entry in `package.json` at the local TypeScript
/// SDK and removes the template's lockfile so pnpm re-resolves dependencies.
fn setup_typescript_sdk_in_package_json(package_json_path: &Path) -> Result<()> {
    let sdk_path = workspace_root().join("crates/bindings-typescript");
    update_package_json_dependency(package_json_path, "spacetimedb", &sdk_path)?;
    inject_package_json_dependency(package_json_path, "spacetimedb")?;

    // Remove the template's lockfile; the dependency changed.
    let lockfile = package_json_path.parent().unwrap().join("pnpm-lock.yaml");
    if lockfile.exists() {
        fs::remove_file(&lockfile).context("Failed to remove pnpm-lock.yaml")?;
    }
    Ok(())
}

/// Marks a local-path dependency as injected (`dependenciesMeta.<name>.injected`).
///
/// By default pnpm symlinks a local directory dependency, so the SDK resolves
/// its own imports, including the type declarations of its optional framework
/// peers (vue, react, svelte, ...), from the monorepo's `node_modules` rather
/// than the project's. The project then sees two copies of, for example, Vue's
/// types, and Vue brands `Ref` with a `unique symbol`, so a `Ref` from one copy
/// isn't recognised by the other. Injecting copies the SDK into the project and
/// resolves its peers there, as installing the published package would.
fn inject_package_json_dependency(package_json_path: &Path, package_name: &str) -> Result<()> {
    let content =
        fs::read_to_string(package_json_path).with_context(|| format!("Failed to read {:?}", package_json_path))?;
    let mut data: Value =
        serde_json::from_str(&content).with_context(|| format!("Failed to parse {:?}", package_json_path))?;

    let has_dependency = data
        .get("dependencies")
        .is_some_and(|deps| deps.get(package_name).is_some());
    if !has_dependency {
        return Ok(());
    }
    let Some(package) = data.as_object_mut() else {
        bail!("{:?} is not a JSON object", package_json_path);
    };
    let meta = package
        .entry("dependenciesMeta")
        .or_insert_with(|| Value::Object(Default::default()));
    let Some(meta) = meta.as_object_mut() else {
        bail!("dependenciesMeta in {:?} is not a JSON object", package_json_path);
    };
    meta.insert(package_name.to_string(), serde_json::json!({ "injected": true }));

    let new_content =
        serde_json::to_string_pretty(&data).with_context(|| format!("Failed to serialize {:?}", package_json_path))?;
    fs::write(package_json_path, new_content).with_context(|| format!("Failed to write {:?}", package_json_path))?;
    Ok(())
}

/// Rewires the Rust server module's `spacetimedb` dependency to the local
/// `crates/bindings` path.
///
/// Templates contain a relative path (`../../../crates/bindings`) that is only
/// valid inside the repo's `templates/` tree.  After `spacetime init` copies
/// the template to a temp directory the relative path is wrong, so we replace
/// it with an absolute path.
fn setup_rust_server_sdk(server_path: &Path) -> Result<()> {
    let bindings_path = workspace_root().join("crates/bindings");
    update_cargo_toml_dependency(&server_path.join("Cargo.toml"), "spacetimedb", &bindings_path)
}

/// Rewires the Rust client's `spacetimedb-sdk` dependency to the local
/// `sdks/rust` path.
fn setup_rust_client_sdk(project_path: &Path) -> Result<()> {
    let sdk_path = workspace_root().join("sdks/rust");
    update_cargo_toml_dependency(&project_path.join("Cargo.toml"), "spacetimedb-sdk", &sdk_path)
}

/// Creates a local `nuget.config`, packs all required SpacetimeDB C# packages
/// from source, and registers them as local NuGet sources.
fn setup_csharp_nuget(project_path: &Path) -> Result<PathBuf> {
    eprintln!("[TEMPLATES] Setting up C# NuGet sources at {:?}", project_path);

    // NuGet can reuse stale packages from global cache even if we add local
    // package sources below. Remove the relevant package IDs so restore/publish
    // uses freshly packed local artifacts.
    for package in &[
        "SpacetimeDB.Runtime",
        "SpacetimeDB.BSATN.Runtime",
        "SpacetimeDB.Codegen",
        "SpacetimeDB.BSATN.Codegen",
        "SpacetimeDB.ClientSDK",
    ] {
        clear_cached_nuget_package(package)?;
    }

    let bindings = workspace_root().join("crates/bindings-csharp");
    let bsatn_runtime_output = bindings.join("BSATN.Runtime").join("bin").join("Release");
    let runtime_output = bindings.join("Runtime").join("bin").join("Release");
    let bsatn_codegen_output = bindings.join("BSATN.Codegen").join("bin").join("Release");
    let codegen_output = bindings.join("Codegen").join("bin").join("Release");
    let client_sdk = workspace_root().join("sdks/csharp");
    let client_sdk_output = client_sdk.join("bin~").join("Release");

    let nuget_config = project_path.join("nuget.config");
    if !nuget_config.exists() {
        fs::write(
            &nuget_config,
            format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<configuration>
  <packageSources>
    <clear />
    <add key="SpacetimeDB.BSATN.Runtime" value="{}" />
    <add key="SpacetimeDB.Runtime" value="{}" />
    <add key="SpacetimeDB.BSATN.Codegen" value="{}" />
    <add key="SpacetimeDB.Codegen" value="{}" />
    <add key="SpacetimeDB.ClientSDK" value="{}" />
    <add key="nuget.org" value="https://api.nuget.org/v3/index.json" />
    <add key="dotnet-experimental" value="https://pkgs.dev.azure.com/dnceng/public/_packaging/dotnet-experimental/nuget/v3/index.json" />
  </packageSources>
  <packageSourceMapping>
    <packageSource key="SpacetimeDB.BSATN.Runtime">
      <package pattern="SpacetimeDB.BSATN.Runtime" />
    </packageSource>
    <packageSource key="SpacetimeDB.Runtime">
      <package pattern="SpacetimeDB.Runtime" />
    </packageSource>
    <packageSource key="SpacetimeDB.BSATN.Codegen">
      <package pattern="SpacetimeDB.BSATN.Codegen" />
    </packageSource>
    <packageSource key="SpacetimeDB.Codegen">
      <package pattern="SpacetimeDB.Codegen" />
    </packageSource>
    <packageSource key="SpacetimeDB.ClientSDK">
      <package pattern="SpacetimeDB.ClientSDK" />
    </packageSource>
    <packageSource key="dotnet-experimental">
      <package pattern="Microsoft.DotNet.ILCompiler.LLVM" />
      <package pattern="runtime.*" />
    </packageSource>
    <packageSource key="nuget.org">
      <package pattern="*" />
    </packageSource>
  </packageSourceMapping>
</configuration>
"#,
                normalize_dependency_path(&bsatn_runtime_output),
                normalize_dependency_path(&runtime_output),
                normalize_dependency_path(&bsatn_codegen_output),
                normalize_dependency_path(&codegen_output),
                normalize_dependency_path(&client_sdk_output),
            ),
        )
        .context("Failed to write nuget.config")?;
    }

    for pkg in &["BSATN.Runtime", "Runtime", "BSATN.Codegen", "Codegen"] {
        run_dotnet(&["pack", "-c", "Release"], &bindings.join(pkg))?;
    }

    // Pack and register the client SDK (needed by client templates).
    let client_sdk_proj = client_sdk.join("SpacetimeDB.ClientSDK.csproj");
    run_dotnet(
        &[
            "pack",
            client_sdk_proj.to_str().unwrap(),
            "-c",
            "Release",
            "--configfile",
            nuget_config.to_str().unwrap(),
        ],
        project_path,
    )?;

    Ok(nuget_config)
}

/// Points the C++ template at the local workspace C++ bindings.
fn setup_cpp_server_sdk(server_path: &Path) -> Result<()> {
    let cmake_lists = server_path.join("CMakeLists.txt");
    let bindings_path = workspace_root().join("crates/bindings-cpp");
    let bindings_path_str = normalize_dependency_path(&bindings_path);

    let content = fs::read_to_string(&cmake_lists).with_context(|| format!("Failed to read {:?}", cmake_lists))?;

    let replacement = format!(
        r#"set(SPACETIMEDB_CPP_DIR "{}" CACHE PATH "Path to a local clone of SpacetimeDB C++ bindings (overrides FetchContent)")"#,
        bindings_path_str
    );

    let mut changed = false;
    let updated = content
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("set(SPACETIMEDB_CPP_DIR ") {
                changed = true;
                replacement.as_str()
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");

    if !changed {
        bail!(
            "Failed to configure C++ template smoketest: could not find SPACETIMEDB_CPP_DIR in {}",
            cmake_lists.display()
        );
    }

    fs::write(&cmake_lists, format!("{updated}\n")).with_context(|| format!("Failed to write {:?}", cmake_lists))?;

    Ok(())
}

// ============================================================================
// Per-language publish + client-test helpers
// ============================================================================

/// Publishes a Rust server module and verifies the Rust client builds.
fn test_rust_template(test: &Smoketest, template: &Template, project_path: &Path) -> Result<()> {
    let server_path = project_path.join("spacetimedb");
    setup_rust_server_sdk(&server_path)?;

    let domain = format!("test-{}-{}", template.id, random_string());
    test.spacetime(&[
        "publish",
        "--server",
        &test.server_url,
        "--yes",
        "--module-path",
        server_path.to_str().unwrap(),
        &domain,
    ])
    .with_context(|| format!("spacetime publish failed for Rust server in template {}", template.id))?;
    // Best-effort cleanup.
    let _ = test.spacetime(&["delete", "--server", &test.server_url, "--yes", &domain]);

    if template.client_lang.as_deref() == Some("rust") {
        setup_rust_client_sdk(project_path)?;
        let output = Command::new("cargo")
            .args(["build"])
            .current_dir(project_path)
            .output()
            .context("Failed to run cargo build")?;
        if !output.status.success() {
            bail!(
                "cargo build for {} client failed:\nstdout: {}\nstderr: {}",
                template.id,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    Ok(())
}

/// Publishes a TypeScript server module and verifies the TypeScript client builds.
fn test_typescript_template(test: &Smoketest, template: &Template, project_path: &Path) -> Result<()> {
    // Server
    let server_path = project_path.join("spacetimedb");
    setup_typescript_sdk_in_package_json(&server_path.join("package.json"))?;
    run_pnpm(&["install"], &server_path)?;

    let domain = format!("test-{}-{}", template.id, random_string());
    test.spacetime(&[
        "publish",
        "--server",
        &test.server_url,
        "--yes",
        "--module-path",
        server_path.to_str().unwrap(),
        &domain,
    ])
    .with_context(|| {
        format!(
            "spacetime publish failed for TypeScript server in template {}",
            template.id
        )
    })?;
    let _ = test.spacetime(&["delete", "--server", &test.server_url, "--yes", &domain]);

    // Client build and type-check (only if there's a client package.json in
    // the project root)
    let client_package_json = project_path.join("package.json");
    if client_package_json.exists() {
        setup_typescript_sdk_in_package_json(&client_package_json)?;
        run_pnpm(&["install"], project_path)?;

        let scripts = package_json_script_names(&client_package_json)?;
        let has_script = |name: &str| scripts.iter().any(|script| script == name);
        if !has_script("build") && !has_script("check") {
            bail!(
                "Template {} has a client but neither a `build` nor a `check` script, so nothing compiles it",
                template.id
            );
        }

        if has_script("build") {
            if let Some(reason) = typescript_client_build_known_failure(&template.id) {
                eprintln!(
                    "[TEMPLATES] Skipping client build for {}: known failure: {reason}",
                    template.id
                );
            } else {
                // The template's own `build` script. Some type-check as they
                // build (tsc -b, vue-tsc, ng build, next build); others only bundle.
                run_pnpm(&["run", "build"], project_path)
                    .with_context(|| format!("Client build failed for template {}", template.id))?;
            }
        }

        // A `check` script type-checks a client whose build doesn't: esbuild,
        // Vite and Bun strip types without checking them, and Deno runs
        // TypeScript directly.
        if has_script("check") {
            run_pnpm(&["run", "check"], project_path)
                .with_context(|| format!("Client type-check failed for template {}", template.id))?;
        }
    }
    Ok(())
}

/// Returns the names of the scripts in a `package.json`.
fn package_json_script_names(package_json_path: &Path) -> Result<Vec<String>> {
    let content =
        fs::read_to_string(package_json_path).with_context(|| format!("Failed to read {:?}", package_json_path))?;
    let data: Value =
        serde_json::from_str(&content).with_context(|| format!("Failed to parse {:?}", package_json_path))?;
    Ok(data["scripts"]
        .as_object()
        .map(|scripts| scripts.keys().cloned().collect())
        .unwrap_or_default())
}

/// TypeScript templates whose client `build` script currently fails, and why.
/// Remove an entry as soon as its template is fixed, so the build is checked again.
const TYPESCRIPT_CLIENT_BUILD_KNOWN_FAILURES: &[(&str, &str)] = &[(
    "bun-ts",
    "pnpm doesn't run the `bun` package's postinstall, so `bun build` can't start",
)];

fn typescript_client_build_known_failure(template_id: &str) -> Option<&'static str> {
    TYPESCRIPT_CLIENT_BUILD_KNOWN_FAILURES
        .iter()
        .find(|(id, _)| *id == template_id)
        .map(|(_, reason)| *reason)
}

#[test]
fn test_typescript_client_build_known_failures_name_real_templates() {
    let typescript_templates: Vec<String> = get_templates()
        .into_iter()
        .filter(|template| template.server_lang.as_deref() == Some("typescript"))
        .map(|template| template.id)
        .collect();
    for (id, _) in TYPESCRIPT_CLIENT_BUILD_KNOWN_FAILURES {
        assert!(
            typescript_templates.iter().any(|template| template == id),
            "known-failure entry {id} is not a TypeScript template; remove it"
        );
    }
}

/// Every TypeScript template with a client must have a `build` or `check` script
/// for the smoketest to run. Checked here too, so a new template without either
/// fails without needing a server.
#[test]
fn test_typescript_clients_have_build_or_check_script() {
    let missing: Vec<String> = get_templates()
        .into_iter()
        .filter(|template| template.server_lang.as_deref() == Some("typescript"))
        .filter(|template| {
            let package_json = workspace_root()
                .join("templates")
                .join(&template.id)
                .join("package.json");
            if !package_json.exists() {
                return false; // No client.
            }
            let scripts = package_json_script_names(&package_json).unwrap();
            !scripts.iter().any(|script| script == "build" || script == "check")
        })
        .map(|template| template.id)
        .collect();
    assert!(
        missing.is_empty(),
        "TypeScript templates whose client has neither a `build` nor a `check` script: {missing:?}"
    );
}

/// Publishes a C# server module and verifies the C# client builds.
fn test_csharp_template(test: &Smoketest, template: &Template) -> Result<()> {
    for dotnet_version in ["8", "10"] {
        let (_tmpdir, project_path) = init_template_with_dotnet_version(test, &template.id, Some(dotnet_version))?;
        test_csharp_template_for_dotnet_version(test, template, &project_path, dotnet_version)?;
    }

    Ok(())
}

fn test_csharp_template_for_dotnet_version(
    test: &Smoketest,
    template: &Template,
    project_path: &Path,
    dotnet_version: &str,
) -> Result<()> {
    // Use one nuget.config at the project root, shared between server and client.
    setup_csharp_nuget(project_path)?;

    let server_path = project_path.join("spacetimedb");
    pin_csharp_server_runtime_package_version(&server_path)?;
    // Copy nuget.config into the server directory so `spacetime publish` (which runs
    // `dotnet publish` from the server dir) can find the local package sources.
    // Overwrite any template-provided NuGet.Config; .NET 10 templates include one
    // for the experimental feed, but this test needs the local packed packages too.
    let root_nuget = project_path.join("nuget.config");
    let server_nuget = server_path.join("nuget.config");
    if root_nuget.exists() {
        fs::copy(&root_nuget, &server_nuget).context("Failed to copy nuget.config to server dir")?;
    }

    // Debug package resolution to diagnose CI/local NuGet source/version drift.
    debug_log_csharp_packages(&server_path);

    let domain = format!("test-{}-net{}-{}", template.id, dotnet_version, random_string());
    test.spacetime(&[
        "publish",
        "--server",
        &test.server_url,
        "--yes",
        "--module-path",
        server_path.to_str().unwrap(),
        "--dotnet-version",
        dotnet_version,
        &domain,
    ])
    .with_context(|| {
        format!(
            "spacetime publish failed for C# server in template {} with .NET {}",
            template.id, dotnet_version
        )
    })?;
    let _ = test.spacetime(&["delete", "--server", &test.server_url, "--yes", &domain]);

    if template.client_lang.as_deref() == Some("csharp") {
        pin_csharp_client_sdk_package_version(project_path)?;
        run_dotnet(&["build"], project_path)?;
    }
    Ok(())
}

/// Publishes a C++ server module and verifies the client builds.
fn test_cpp_template(test: &Smoketest, template: &Template, project_path: &Path) -> Result<()> {
    let server_path = project_path.join("spacetimedb");
    setup_cpp_server_sdk(&server_path)?;

    let domain = format!("test-{}-{}", template.id, random_string());
    test.spacetime(&[
        "publish",
        "--server",
        &test.server_url,
        "--yes",
        "--module-path",
        server_path.to_str().unwrap(),
        &domain,
    ])
    .with_context(|| format!("spacetime publish failed for C++ server in template {}", template.id))?;

    let _ = test.spacetime(&["delete", "--server", &test.server_url, "--yes", &domain]);

    if template.client_lang.as_deref() == Some("rust") {
        setup_rust_client_sdk(project_path)?;
        let output = Command::new("cargo")
            .args(["build"])
            .current_dir(project_path)
            .output()
            .context("Failed to run cargo build")?;

        if !output.status.success() {
            bail!(
                "cargo build for {} client failed:\nstdout: {}\nstderr: {}",
                template.id,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    } else if let Some(client_lang) = template.client_lang.as_deref() {
        bail!(
            "C++ template {} has unsupported client language `{}`",
            template.id,
            client_lang
        );
    }

    Ok(())
}

/// Runs the full init + publish + client-test cycle for a single template.
fn test_template(test: &Smoketest, template: &Template) -> Result<()> {
    eprintln!("[TEMPLATES] Testing template: {}", template.id);

    // While we support both .NET 8 and .NET 10, C# templates need a fresh init per
    // target so the generated global.json and single TargetFramework match the
    // publish target. Once .NET 8 is dropped, this can move back into the match
    // below and share the generic init path again.
    if template.server_lang.as_deref() == Some("csharp") {
        test_csharp_template(test, template)?;
        return Ok(());
    }

    let (_tmpdir, project_path) = init_template(test, &template.id)?;

    match template.server_lang.as_deref() {
        Some("rust") => test_rust_template(test, template, &project_path)?,
        Some("typescript") => test_typescript_template(test, template, &project_path)?,
        Some("csharp") => unreachable!("C# templates are handled before generic template init"),
        Some("cpp") => test_cpp_template(test, template, &project_path)?,
        Some(other) => {
            bail!(
                "[TEMPLATES] Skipping template {} with unsupported server language: {}",
                template.id,
                other
            );
        }
        None => {
            bail!("[TEMPLATES] Skipping template {} with no server language", template.id);
        }
    }

    Ok(())
}

// ============================================================================
// Test entry point
// ============================================================================

/// Runs the init + publish + client-test cycle for one registered template.
///
/// Each template is a separate Rust test so nextest can hash it independently
/// into a partition and report or rerun failures independently.
fn run_registered_template(template_id: &str) {
    let template = get_templates()
        .into_iter()
        .find(|template| template.id == template_id)
        .unwrap_or_else(|| panic!("Registered template not found: {template_id}"));

    match template.server_lang.as_deref() {
        Some("typescript") => {
            spacetimedb_smoketests::require_pnpm!();
            build_typescript_sdk().expect("Failed to build TypeScript SDK");
        }
        Some("csharp") => {
            spacetimedb_smoketests::require_dotnet!();
        }
        _ => {}
    }

    let test = Smoketest::builder().autopublish(false).build();
    test_template(&test, &template).unwrap_or_else(|error| panic!("Template {template_id} failed: {error:#}"));
}

macro_rules! template_tests {
    ($($test_name:ident => $template_id:literal),+ $(,)?) => {
        $(
            #[test]
            fn $test_name() {
                run_registered_template($template_id);
            }
        )+
    };
}

spacetimedb_smoketests::for_each_smoketest_template!(template_tests);
