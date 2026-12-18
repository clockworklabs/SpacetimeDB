use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::util::{self, ModuleLanguage};

use self::cpp::build_cpp;
use self::csharp::build_csharp;
use self::javascript::build_javascript;
use self::rust::build_rust;

use duct::cmd;

// TODO: Replace the returned `&'static str` with a copy of `HostType` from core.
pub fn build(
    project_path: &Path,
    lint_dir: Option<&Path>,
    build_debug: bool,
    features: Option<&std::ffi::OsString>,
    native_aot: bool,
    dotnet_version: Option<u8>,
) -> anyhow::Result<(PathBuf, HostType)> {
    let lang = util::detect_module_language(project_path)?;
    if features.is_some() && lang != ModuleLanguage::Rust {
        anyhow::bail!("The --features option is only supported for Rust modules.");
    }
    let output_path = match lang {
        ModuleLanguage::Rust => build_rust(project_path, features, lint_dir, build_debug),
        ModuleLanguage::Csharp => build_csharp(project_path, build_debug, native_aot, dotnet_version),
        ModuleLanguage::Javascript => build_javascript(project_path, build_debug),
        ModuleLanguage::Cpp => build_cpp(project_path, build_debug),
    }?;

    if lang == ModuleLanguage::Javascript {
        Ok((output_path, HostType::Js))
    } else if build_debug {
        Ok((output_path, HostType::Wasm))
    } else {
        // for release builds, optimize wasm modules with wasm-opt
        let mut wasm_path = output_path;
        eprintln!("Optimising module with wasm-opt...");
        let wasm_path_opt = wasm_path.with_extension("opt.wasm");
        match optimise_wasm(&wasm_path, &wasm_path_opt) {
            Ok(_) => wasm_path = wasm_path_opt,
            // Non-critical error for backward compatibility with users who don't have wasm-opt.
            Err(err) => {
                if err.kind() == std::io::ErrorKind::NotFound {
                    eprintln!("Could not find wasm-opt to optimise the module.");
                    eprintln!(
                        "For best performance install wasm-opt from https://github.com/WebAssembly/binaryen/releases."
                    );
                } else {
                    // If wasm-opt exists but failed for some reason, print the error but continue with unoptimised module.
                    // This is to reduce disruption in case we produce a module that wasm-opt can't handle like happened before.
                    eprintln!("Failed to optimise module with wasm-opt: {err}");
                }
                eprintln!("Continuing with unoptimised module.");
            }
        }
        Ok((wasm_path, HostType::Wasm))
    }
}

#[derive(Clone, Copy)]
pub enum HostType {
    Wasm,
    Js,
}

impl HostType {
    pub fn as_str(&self) -> &'static str {
        match self {
            HostType::Wasm => "Wasm",
            HostType::Js => "Js",
        }
    }
}

fn optimise_wasm(wasm_path: &Path, wasm_path_opt: &Path) -> std::io::Result<()> {
    let help = cmd!("wasm-opt", "--help").read()?;
    let mut args = vec![OsStr::new("-all"), OsStr::new("-g"), OsStr::new("-O2")];
    // Binaryen 132 added compact imports to `-all`, but our Wasm loader cannot
    // read that encoding. Older wasm-opt versions do not recognize this flag.
    if help.contains("--disable-compact-imports") {
        args.push(OsStr::new("--disable-compact-imports"));
    }
    args.extend([wasm_path.as_os_str(), OsStr::new("-o"), wasm_path_opt.as_os_str()]);
    cmd("wasm-opt", args).run()?;
    Ok(())
}

pub mod cpp;
pub mod csharp;
pub mod javascript;
pub mod rust;
