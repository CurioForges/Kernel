use super::{Action, Language, Options, Result, VERSION, fail, process, toolchain};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn python_env(opts: &Options) -> PathBuf {
    opts.env
        .clone()
        .unwrap_or_else(|| opts.project.join(".venv"))
}

pub fn python(opts: &Options) -> PathBuf {
    let env = python_env(opts);
    if cfg!(windows) {
        process::executable(&env.join("Scripts"), "python")
    } else {
        process::executable(&env.join("bin"), "python")
    }
}

pub fn cargo_command(executable: &Path, opts: &Options) -> Command {
    let mut cmd = process::command(executable, &opts.project);
    if let Some(home) = toolchain::rust_home(executable) {
        cmd.env("RUSTUP_HOME", home.join("rustup"))
            .env("CARGO_HOME", home.join("cargo"));
    }
    cmd
}

fn rust_probe(opts: &Options, cargo: &Path, action: Action) -> Result<Value> {
    let mut result = json!({"runtime_version": toolchain::cargo_version(opts, cargo)?});
    let manifest = opts.project.join("Cargo.toml");
    if !manifest.is_file() {
        return Ok(result);
    }
    let mut command = cargo_command(cargo, opts);
    command
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--locked",
            "--no-deps",
        ])
        .arg("--manifest-path")
        .arg(&manifest);
    let local: Value = serde_json::from_str(&process::run(&mut command)?)?;
    let root = local["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| {
            p["manifest_path"]
                .as_str()
                .is_some_and(|m| Path::new(m) == manifest)
        })
        .ok_or_else(|| {
            fail(
                "workspace",
                "Select a Cargo package rather than a virtual workspace",
            )
        })?;
    if !root["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|d| d["name"] == "atelier-sdk")
    {
        return Ok(result);
    }
    let mut cmd = cargo_command(cargo, opts);
    cmd.args(["metadata", "--format-version", "1", "--locked"])
        .arg("--manifest-path")
        .arg(&manifest);
    if action != Action::Install || opts.offline {
        cmd.arg("--offline");
    }
    let metadata: Value = serde_json::from_str(&process::run(&mut cmd)?)?;
    let graph = &metadata["resolve"]["nodes"];
    let node = graph
        .as_array()
        .into_iter()
        .flatten()
        .find(|n| n["id"] == root["id"])
        .ok_or_else(|| {
            fail(
                "resolve_failed",
                "Target package is absent from the Cargo resolve graph",
            )
        })?;
    let packages = metadata["packages"]
        .as_array()
        .expect("Cargo metadata packages");
    let mut resolved = node["deps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| {
            packages
                .iter()
                .find(|package| package["id"] == d["pkg"] && package["name"] == "atelier-sdk")
        });
    let sdk = resolved.next().ok_or_else(|| {
        fail(
            "resolve_failed",
            "Cargo has no active direct Atelier SDK dependency",
        )
    })?;
    if resolved.any(|p| p["id"] != sdk["id"]) {
        return Err(fail(
            "version_mismatch",
            "Cargo resolves more than one direct Atelier SDK source",
        ));
    }
    let location = Path::new(sdk["manifest_path"].as_str().expect("Cargo SDK manifest"))
        .parent()
        .unwrap();
    result["version"] = sdk["version"].clone();
    result["location"] = json!(location);
    result["source_matches"] =
        json!(sdk["version"] == VERSION && atelier_sdk::source_matches(location).unwrap_or(false));
    result["help_available"] = result["source_matches"].clone();
    Ok(result)
}

pub fn check_version(version: &Value, language: Language) -> Result<()> {
    if !version.is_null() && version != VERSION {
        return Err(fail(
            "version_mismatch",
            format!(
                "Project {} SDK is {version}; this kernel requires exactly {VERSION}. Change the project dependency explicitly.",
                language.name()
            ),
        ));
    }
    Ok(())
}

pub fn inspect(
    opts: &Options,
    lang: Language,
    symbol: Option<&str>,
    action: Action,
) -> Result<Value> {
    let help = action == Action::Help;
    let tool = match lang {
        Language::Python => python(opts).is_file().then(|| python(opts)),
        _ => toolchain::lookup(opts, lang)?,
    };
    let mode = if help { "help" } else { "status" };
    let mut data = if let Some(exe) = &tool {
        match lang {
            Language::Python => {
                let root = dunce::canonicalize(python_env(opts))?;
                if opts.env.is_none() && !root.starts_with(&opts.project) {
                    return Err(fail(
                        "project_boundary",
                        "Default Python environment resolves outside the project",
                    ));
                }
                let mut cmd = process::command(exe, &opts.project);
                cmd.args(["-I", "-B", "-S", "-c", include_str!("python_probe.py")])
                    .arg(root)
                    .args([VERSION, mode, symbol.unwrap_or_default()]);
                serde_json::from_str(&process::run(&mut cmd)?)?
            }
            Language::Node => {
                let mut cmd = process::command(exe, &opts.project);
                cmd.args(["-e", include_str!("node_probe.js"), "--"])
                    .arg(&opts.project)
                    .args([VERSION, mode, symbol.unwrap_or_default()]);
                serde_json::from_str(&process::run(&mut cmd)?)?
            }
            Language::Rust => rust_probe(opts, exe, action)?,
        }
    } else {
        json!({})
    };
    let state = if tool.is_none() {
        "tool_missing"
    } else if data["version"].is_null() {
        "sdk_missing"
    } else if data["version"] != VERSION {
        "version_mismatch"
    } else if data["source_matches"] == false {
        "source_mismatch"
    } else if data["help_available"] != true {
        "help_unavailable"
    } else {
        "ready"
    };
    if help {
        check_version(&data["version"], lang)?;
        match state {
            "ready" if lang == Language::Rust => {
                return atelier_sdk::describe(symbol).map_err(|e| fail("unknown_symbol", e));
            }
            "ready" if data["unknown_symbol"] == true => {
                return Err(fail(
                    "unknown_symbol",
                    format!("Unknown SDK symbol: {}", symbol.unwrap_or_default()),
                ));
            }
            "ready"
                if data["description"]["version"] == VERSION
                    && data["description"]["language"] == lang.name() =>
            {
                return Ok(data["description"].take());
            }
            "ready" => {
                return Err(fail(
                    "invalid_description",
                    "SDK self-description has inconsistent language or version",
                ));
            }
            "source_mismatch" => {
                return Err(fail(
                    state,
                    "Resolved Cargo SDK source differs from the Rust SDK linked to this kernel",
                ));
            }
            "help_unavailable" => {
                return Err(fail(
                    state,
                    "The installed SDK does not expose self-description",
                ));
            }
            _ => {
                return Err(fail(
                    state,
                    format!("Run atelier-kernel sdk install {}", lang.name()),
                ));
            }
        }
    }
    data["state"] = json!(state);
    data["language"] = json!(lang.name());
    data["toolchain"] = json!(tool);
    data["help_available"] = json!(state == "ready");
    Ok(data)
}

pub fn retain_package(package: &Path, cache: &Path) -> Result<PathBuf> {
    fs::create_dir_all(cache)?;
    let target = cache.join(package.file_name().unwrap());
    if target.is_file() {
        if fs::read(&target)? != fs::read(package)? {
            return Err(fail(
                "source_mismatch",
                format!("Existing project package differs: {}", target.display()),
            ));
        }
    } else {
        fs::rename(package, &target)?;
    }
    Ok(target)
}
