//! SDK requirements apply to the client project containing the output directory.
use super::Language;
use colored::Colorize;
use semver::Version;
use serde_json::Value;
use std::path::{Path, PathBuf};

const NUGET_PACKAGES: [&str; 2] = ["SpacetimeDB.ClientSDK", "SpacetimeDB.ClientSDK.Godot"];
const CSHARP_MINIMUM: Version = Version::new(2, 17, 0);
const UNITY_PACKAGE: &str = "com.clockworklabs.spacetimedbsdk";
const UNITY_GIT: &str = "https://github.com/clockworklabs/com.clockworklabs.spacetimedbsdk.git";

/// Reject a known-old SDK. Return a warning when the version could not be verified.
pub(super) fn check(language: Language, output: &Path) -> anyhow::Result<Option<String>> {
    match language {
        Language::Csharp => check_csharp(output, &CSHARP_MINIMUM),
        _ => Ok(None),
    }
}

pub(super) fn print_warning(message: &str) {
    eprintln!(
        "\n{}\n{message}\n",
        "WARNING: Check your client SDK before using these bindings"
            .yellow()
            .bold()
    );
}

struct ClientProject {
    path: PathBuf,
    sdk: String,
    version: Option<Version>,
    kind: PackageKind,
}

enum PackageKind {
    Nuget,
    Unity,
    UnityOfficialGit,
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn unity_project(dir: &Path) -> Option<ClientProject> {
    let packages = dir.join("Packages");
    let path = packages.join("manifest.json");
    let manifest = json(&path)?;
    let requested = manifest["dependencies"][UNITY_PACKAGE].as_str();
    let official_git = requested
        .map(|url| url.split_once('#').map_or(url, |(repo, _)| repo))
        .is_some_and(|repo| repo.eq_ignore_ascii_case(UNITY_GIT));
    let release_tag = requested
        .filter(|_| official_git)
        .and_then(|url| url.split_once("#v"))
        .and_then(|(_, tag)| Version::parse(tag).ok());
    let local = requested
        .and_then(|s| s.strip_prefix("file:"))
        .map(|s| packages.join(s));
    let package_version = |p: PathBuf| {
        let package = json(&p.join("package.json"))?;
        (package["name"] == UNITY_PACKAGE)
            .then(|| Version::parse(package["version"].as_str()?).ok())
            .flatten()
    };
    let version = package_version(packages.join(UNITY_PACKAGE))
        .or_else(|| local.and_then(package_version))
        .or(release_tag)
        .or_else(|| requested.and_then(|s| Version::parse(s).ok()))
        .or_else(|| {
            let lock = json(&packages.join("packages-lock.json"))?;
            let entry = &lock["dependencies"][UNITY_PACKAGE];
            let resolved = entry["version"].as_str()?;
            if let Ok(version) = Version::parse(resolved) {
                return Some(version);
            }
            // A Git hash or branch in the manifest does not identify the package version.
            // Read the version Unity installed for that revision.
            let hash = entry["hash"].as_str()?;
            let cached = std::fs::read_dir(dir.join("Library/PackageCache")).ok()?;
            cached.flatten().find_map(|e| {
                let name = e.file_name();
                let (_, revision) = name
                    .to_str()?
                    .split_once('@')
                    .filter(|(name, _)| *name == UNITY_PACKAGE)?;
                (revision.len() >= 7 && hash.starts_with(revision))
                    .then(|| package_version(e.path()))
                    .flatten()
            })
        });
    Some(ClientProject {
        path,
        sdk: UNITY_PACKAGE.into(),
        version,
        kind: if official_git {
            PackageKind::UnityOfficialGit
        } else {
            PackageKind::Unity
        },
    })
}

// Without a restore, only trust unconditional references and simple target-framework
// conditions whose target is explicitly listed in the project. MSBuild can evaluate the rest.
fn declared_reference_applies(project: &xmltree::Element, conditions: &[&str]) -> bool {
    if conditions.is_empty() {
        return true;
    }
    project
        .children
        .iter()
        .filter_map(|node| node.as_element())
        .filter(|group| group.name == "PropertyGroup" && !group.attributes.contains_key("Condition"))
        .flat_map(|group| group.children.iter().filter_map(|node| node.as_element()))
        .filter(|prop| {
            matches!(prop.name.as_str(), "TargetFramework" | "TargetFrameworks")
                && !prop.attributes.contains_key("Condition")
        })
        .filter_map(|prop| prop.get_text())
        .any(|frameworks| {
            frameworks.split(';').any(|framework| {
                conditions.iter().all(|condition| {
                    let Some((left, right)) = condition.split_once("==") else {
                        return false;
                    };
                    left.trim().trim_matches('\'') == "$(TargetFramework)"
                        && right.trim().trim_matches('\'') == framework.trim()
                })
            })
        })
}

fn nuget_projects(path: &Path) -> Vec<ClientProject> {
    let Some(doc) = std::fs::File::open(path)
        .ok()
        .and_then(|f| xmltree::Element::parse(f).ok())
    else {
        return Vec::new();
    };
    let dir = path.parent().expect("project path has a parent");
    let is_godot = doc
        .attributes
        .get("Sdk")
        .is_some_and(|sdk| sdk.starts_with("Godot.NET.Sdk/"));
    let mut locations = ["obj/project.assets.json", ".godot/mono/temp/obj/project.assets.json"];
    if is_godot {
        locations.reverse();
    }
    let canonical_project = path.canonicalize().ok();
    let assets = locations
        .into_iter()
        .filter_map(|name| json(&dir.join(name)))
        .find(|assets| {
            assets
                .pointer("/project/restore/projectPath")
                .and_then(Value::as_str)
                .is_some_and(|owner| {
                    Path::new(owner) == path
                        || canonical_project
                            .as_deref()
                            .is_some_and(|p| Path::new(owner).canonicalize().ok().as_deref() == Some(p))
                })
        });
    let restored_targets = assets
        .as_ref()
        .and_then(|a| a["targets"].as_object())
        .is_some_and(|targets| !targets.is_empty());
    // The restore includes references from imported props and all target frameworks.
    let mut installed = Vec::new();
    if let Some(libraries) = assets.as_ref().and_then(|a| a["libraries"].as_object()) {
        for sdk in NUGET_PACKAGES {
            let oldest = libraries
                .keys()
                .filter_map(|key| {
                    let (name, version) = key.split_once('/')?;
                    name.eq_ignore_ascii_case(sdk)
                        .then(|| Version::parse(version).ok())
                        .flatten()
                })
                .min();
            if let Some(version) = oldest {
                installed.push(ClientProject {
                    path: path.to_owned(),
                    sdk: sdk.into(),
                    version: Some(version),
                    kind: PackageKind::Nuget,
                });
            }
        }
    }
    let mut packages = Vec::new();
    let references = doc
        .children
        .iter()
        .filter_map(|n| n.as_element())
        .filter(|e| e.name == "ItemGroup")
        .flat_map(|group| {
            group
                .children
                .iter()
                .filter_map(|n| n.as_element())
                .map(move |item| (group, item))
        })
        .filter(|(_, item)| item.name == "PackageReference");
    for (group, item) in references {
        let Some(sdk) = item.attributes.get("Include") else {
            continue;
        };
        if installed.iter().any(|p| p.sdk.eq_ignore_ascii_case(sdk))
            || !NUGET_PACKAGES.iter().any(|name| sdk.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let declared = item
            .attributes
            .get("Version")
            .cloned()
            .or_else(|| item.get_child("Version")?.get_text().map(|v| v.into_owned()));
        let conditions: Vec<_> = [group, item]
            .into_iter()
            .filter_map(|element| element.attributes.get("Condition").map(String::as_str))
            .collect();
        // A conditional reference absent from the restore did not apply to any restored target.
        if !conditions.is_empty() && restored_targets {
            continue;
        }
        let version = declared
            .filter(|_| declared_reference_applies(&doc, &conditions))
            .and_then(|v| Version::parse(&v).ok());
        if !packages
            .iter()
            .any(|p: &ClientProject| p.sdk.eq_ignore_ascii_case(sdk) && p.version == version)
        {
            packages.push(ClientProject {
                path: path.to_owned(),
                sdk: sdk.clone(),
                version,
                kind: PackageKind::Nuget,
            });
        }
    }
    packages.extend(installed);
    packages
}

fn check_csharp(output: &Path, minimum: &Version) -> anyhow::Result<Option<String>> {
    let output = std::path::absolute(output)?;
    for dir in output.ancestors().filter(|p| p.is_dir()) {
        let projects: Vec<_> = if let Some(unity) = unity_project(dir) {
            vec![unity]
        } else {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut paths: Vec<_> = entries
                .flatten()
                .map(|p| p.path())
                .filter(|p| p.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("csproj")))
                .collect();
            paths.sort();
            paths.iter().flat_map(|p| nuget_projects(p)).collect()
        };
        if projects.is_empty() {
            continue;
        }
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        for project in projects {
            let path = project.path.display();
            match project.version {
                Some(version) if version < *minimum => {
                    let action = match project.kind {
                        PackageKind::UnityOfficialGit => format!(
                            "Set {} in '{path}' to `{UNITY_GIT}#v{minimum}` and let Unity resolve the package",
                            project.sdk
                        ),
                        PackageKind::Unity => format!(
                            "Update {} in '{path}' to {minimum} or later and let Unity resolve the package",
                            project.sdk
                        ),
                        PackageKind::Nuget => format!(
                            "Run `dotnet add \"{path}\" package {} --version {minimum}`",
                            project.sdk
                        ),
                    };
                    errors.push(format!("Detected {} {version} in '{path}'. {action}.", project.sdk));
                }
                None => {
                    let inspect = if !matches!(project.kind, PackageKind::Nuget) {
                        format!("Check {} in Unity's Package Manager", project.sdk)
                    } else {
                        format!("Run `dotnet list \"{path}\" package` to check {}", project.sdk)
                    };
                    warnings.push(format!("Could not determine the SDK version in '{path}'. {inspect} and upgrade to {minimum} or later before using these bindings."));
                }
                Some(_) => {}
            }
        }
        if !errors.is_empty() {
            anyhow::bail!("Bindings generation stopped: C# SDK {minimum} or later is required.\n{}\nThen re-run the same generate command. Existing bindings have not been changed.", errors.join("\n"));
        }
        return Ok((!warnings.is_empty()).then(|| warnings.join("\n")));
    }
    Ok(Some(format!("C# bindings require SDK {minimum} or later. Could not find the client SDK for '{}'. Check the SpacetimeDB SDK reference in the client .csproj or Unity Packages/manifest.json before using these bindings.", output.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_old_nuget_and_recognizes_restored_version_for_a_range() {
        let root = tempfile::tempdir().unwrap();
        let csproj = root.path().join("Game.csproj");
        let output = root.path().join("not-yet-created/bindings");
        std::fs::write(&csproj, r#"<Project><ItemGroup><PackageReference Include="SpacetimeDB.ClientSDK.Godot" Version="2.16.0"/></ItemGroup></Project>"#).unwrap();
        let warning = check_csharp(&output, &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(
            warning.contains("2.16.0")
                && warning.contains("dotnet add")
                && warning.contains("package SpacetimeDB.ClientSDK.Godot")
        );
        std::fs::write(&csproj, r#"<Project><ItemGroup><PackageReference Include="SpacetimeDB.ClientSDK.Godot" Version="2.17.*"/></ItemGroup></Project>"#).unwrap();
        assert!(check_csharp(&output, &CSHARP_MINIMUM)
            .unwrap()
            .unwrap()
            .contains("dotnet list"));
        std::fs::create_dir(root.path().join("obj")).unwrap();
        let assets = serde_json::json!({"project":{"restore":{"projectPath":csproj}}, "libraries":{"SpacetimeDB.ClientSDK.Godot/2.17.1":{}}});
        std::fs::write(root.path().join("obj/project.assets.json"), assets.to_string()).unwrap();
        assert!(check_csharp(&output, &CSHARP_MINIMUM).unwrap().is_none());
    }
    #[test]
    fn rejects_an_old_sdk_on_any_target_framework() {
        let root = tempfile::tempdir().unwrap();
        let csproj = root.path().join("Multi.csproj");
        std::fs::write(&csproj, r#"<Project><PropertyGroup><TargetFrameworks>net10.0;net8.0</TargetFrameworks></PropertyGroup>
            <ItemGroup Condition="'$(TargetFramework)' == 'net10.0'"><PackageReference Include="SpacetimeDB.ClientSDK" Version="2.17.0"/></ItemGroup>
            <ItemGroup Condition="'$(TargetFramework)' == 'net8.0'"><PackageReference Include="SpacetimeDB.ClientSDK.Godot" Version="2.16.0"/></ItemGroup>
        </Project>"#).unwrap();
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains("SpacetimeDB.ClientSDK.Godot 2.16.0"));

        // The resolved versions can also differ across frameworks for a single package ID.
        std::fs::write(&csproj, r#"<Project><ItemGroup><PackageReference Include="SpacetimeDB.ClientSDK" Version="2.*"/></ItemGroup></Project>"#).unwrap();
        let assets = serde_json::json!({"project":{"restore":{"projectPath":csproj}}, "libraries":{
            "SpacetimeDB.ClientSDK/2.9.0":{}, "SpacetimeDB.ClientSDK/2.17.0":{}
        }});
        std::fs::create_dir(root.path().join("obj")).unwrap();
        std::fs::write(root.path().join("obj/project.assets.json"), assets.to_string()).unwrap();
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains("SpacetimeDB.ClientSDK 2.9.0"));
    }

    #[test]
    fn skips_conditional_references_absent_from_the_restore() {
        let root = tempfile::tempdir().unwrap();
        let csproj = root.path().join("Game.csproj");
        std::fs::write(&csproj, r#"<Project><ItemGroup>
            <PackageReference Include="SpacetimeDB.ClientSDK" Version="2.17.0"/>
            <PackageReference Condition="'$(UseGodot)' == 'true'" Include="SpacetimeDB.ClientSDK.Godot" Version="2.16.0"/>
        </ItemGroup></Project>"#).unwrap();
        assert!(check_csharp(root.path(), &CSHARP_MINIMUM).unwrap().is_some());
        let assets = serde_json::json!({"project":{"restore":{"projectPath":csproj}},
            "targets":{"net8.0":{"SpacetimeDB.ClientSDK/2.17.0":{}}}, "libraries":{"SpacetimeDB.ClientSDK/2.17.0":{}}
        });
        std::fs::create_dir(root.path().join("obj")).unwrap();
        std::fs::write(root.path().join("obj/project.assets.json"), assets.to_string()).unwrap();
        assert!(check_csharp(root.path(), &CSHARP_MINIMUM).unwrap().is_none());
    }

    #[test]
    fn checks_sdk_resolved_from_imported_project_settings() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("Client.csproj");
        std::fs::write(&project, "<Project/>").unwrap();
        let assets = serde_json::json!({"project":{"restore":{"projectPath":project}}, "libraries":{"SpacetimeDB.ClientSDK/2.16.0":{}}});
        std::fs::create_dir(root.path().join("obj")).unwrap();
        std::fs::write(root.path().join("obj/project.assets.json"), assets.to_string()).unwrap();
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains("SpacetimeDB.ClientSDK 2.16.0"));
    }

    #[test]
    fn checks_godot_sdk_in_its_default_restore_directory() {
        let root = tempfile::tempdir().unwrap();
        let csproj = root.path().join("Game.csproj");
        std::fs::write(&csproj, r#"<Project Sdk="Godot.NET.Sdk/4.6.2"><ItemGroup><PackageReference Include="SpacetimeDB.ClientSDK.Godot" Version="2.16.*"/></ItemGroup></Project>"#).unwrap();
        let obj = root.path().join(".godot/mono/temp/obj");
        std::fs::create_dir_all(&obj).unwrap();
        let assets = serde_json::json!({"project":{"restore":{"projectPath":csproj}}, "libraries":{"SpacetimeDB.ClientSDK.Godot/2.16.3":{}}});
        std::fs::write(obj.join("project.assets.json"), assets.to_string()).unwrap();
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains("SpacetimeDB.ClientSDK.Godot 2.16.3"));
    }

    #[test]
    fn unity_git_release_pins_work_before_package_restore() {
        let root = tempfile::tempdir().unwrap();
        let packages = root.path().join("Packages");
        std::fs::create_dir(&packages).unwrap();
        let set_git_ref = |revision: &str| {
            let manifest = serde_json::json!({"dependencies": { (UNITY_PACKAGE): format!("{UNITY_GIT}#{revision}") }});
            std::fs::write(packages.join("manifest.json"), manifest.to_string()).unwrap();
        };
        set_git_ref("v2.16.0");
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains(&format!("{UNITY_GIT}#v2.17.0")));
        set_git_ref("v2.17.0");
        assert!(check_csharp(root.path(), &CSHARP_MINIMUM).unwrap().is_none());

        set_git_ref("master");
        assert!(check_csharp(root.path(), &CSHARP_MINIMUM).unwrap().is_some());
        let lock = serde_json::json!({"dependencies": { (UNITY_PACKAGE): {"version":format!("{UNITY_GIT}#master"), "hash":"bd87650aa676eaad"} }});
        std::fs::write(packages.join("packages-lock.json"), lock.to_string()).unwrap();
        for (revision, version) in [("0000000", "2.17.0"), ("bd87650", "2.16.3")] {
            let cached = root
                .path()
                .join(format!("Library/PackageCache/{UNITY_PACKAGE}@{revision}"));
            std::fs::create_dir_all(&cached).unwrap();
            std::fs::write(
                cached.join("package.json"),
                serde_json::json!({"name":UNITY_PACKAGE, "version":version}).to_string(),
            )
            .unwrap();
        }
        let error = check_csharp(root.path(), &CSHARP_MINIMUM).unwrap_err().to_string();
        assert!(error.contains("2.16.3"));
    }

    #[test]
    fn finds_the_sdk_in_the_unity_manifest() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Packages");
        std::fs::create_dir(&dir).unwrap();
        let manifest = serde_json::json!({"dependencies": { (UNITY_PACKAGE): "2.16.0" }});
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let warning = check_csharp(&root.path().join("Assets/Scripts/Bindings"), &CSHARP_MINIMUM)
            .unwrap_err()
            .to_string();
        assert!(warning.contains("manifest.json") && warning.contains(UNITY_PACKAGE) && warning.contains("2.16.0"));
    }
}
