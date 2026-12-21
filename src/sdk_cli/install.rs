use super::{
    Language, Options, Result, VERSION, distribution as dist, fail, process, project, toolchain,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn checked_directory(project: &Path, dir: &Path) -> Result<()> {
    if dir.exists() && !dunce::canonicalize(dir)?.starts_with(project) {
        return Err(fail(
            "project_boundary",
            format!("{} resolves outside the project", dir.display()),
        ));
    }
    Ok(())
}

fn toml(path: &Path) -> Result<toml::Value> {
    Ok(fs::read_to_string(path)?.parse()?)
}

fn metadata<'a>(header: &'a str, key: &str) -> Result<&'a str> {
    header
        .lines()
        .find_map(|line| line.strip_prefix(key).map(str::trim))
        .ok_or_else(|| fail("invalid_package", format!("Wheel has no {key} field")))
}

fn python(opts: &Options, wheel: &Path, cache: &Path) -> Result<()> {
    let header = dist::wheel_metadata(wheel)?;
    if metadata(&header, "Name:")? != "atelier-sdk" {
        return Err(fail("invalid_package", "Wheel is not atelier-sdk"));
    }
    project::check_version(
        &Value::from(metadata(&header, "Version:")?),
        Language::Python,
    )?;
    let sdk_requires = metadata(&header, "Requires-Python:")?;
    let config = opts.project.join("pyproject.toml");
    let env = project::python_env(opts);
    if opts.env.is_none() {
        checked_directory(&opts.project, &env)?;
    }
    let exe = project::python(opts);
    let existing = exe.is_file();
    if opts.env.is_some() && !existing {
        return Err(fail(
            "tool_missing",
            "Explicit --env must contain an existing Python virtual environment",
        ));
    }
    if env.exists() && !existing {
        return Err(fail(
            "tool_missing",
            "Existing Python environment has no interpreter",
        ));
    }
    let manifest = if config.is_file() {
        toml(&config)?
    } else {
        toml::Value::Table(Default::default())
    };
    let project_requires = manifest
        .get("project")
        .and_then(|p| p.get("requires-python"))
        .and_then(|req| req.as_str())
        .unwrap_or_default();
    let mut requirements = vec![sdk_requires];
    if !project_requires.is_empty() {
        requirements.push(project_requires);
    }
    let pin_path = opts.project.join(".python-version");
    let pin = if opts.env.is_none() && !existing && pin_path.is_file() {
        let pin = fs::read_to_string(pin_path)?;
        let pin = pin.trim();
        let parts: Vec<_> = pin.split('.').collect();
        if !(2..=3).contains(&parts.len()) || parts.iter().any(|part| part.parse::<u32>().is_err())
        {
            return Err(fail(
                "runtime_incompatible",
                "Select a nonstandard Python using --env",
            ));
        }
        Some(if parts.len() == 2 {
            format!("=={pin}.*")
        } else {
            format!("=={pin}")
        })
    } else {
        None
    };
    if let Some(pin) = &pin {
        requirements.push(pin);
    }
    let requirement = requirements.join(",");
    let uv = toolchain::uv(opts)?;
    let uv_project = !existing
        || opts.project.join("uv.lock").is_file()
        || manifest
            .get("tool")
            .and_then(|tool| tool.get("uv"))
            .is_some();
    let interpreter = if existing {
        // uv performs its native PEP 440 check against this interpreter; the
        // selected project venv itself is never recreated.
        let actual =
            process::run(process::command(&exe, &opts.project).args(["-I", "-S", "--version"]))?;
        let actual = actual
            .trim()
            .strip_prefix("Python ")
            .unwrap_or(actual.trim());
        if opts
            .runtime
            .as_deref()
            .is_some_and(|expected| expected != actual)
        {
            return Err(fail(
                "runtime_incompatible",
                format!("Selected venv has Python {actual}"),
            ));
        }
        if !project_requires.is_empty() {
            let req = format!("cpython=={actual},{requirement}");
            let output = process::run(toolchain::uv_command(&uv, opts)?.args([
                "python",
                "list",
                "--all-versions",
                "--output-format",
                "json",
                &req,
            ]))?;
            let versions: Vec<Value> = serde_json::from_str(&output)?;
            if versions.is_empty() {
                return Err(fail(
                    "runtime_incompatible",
                    format!("Python {actual} does not satisfy {requirement}"),
                ));
            }
        }
        exe.clone()
    } else {
        toolchain::python_interpreter(opts, &uv, &requirement)?
    };
    if !existing {
        let mut cmd = toolchain::uv_command(&uv, opts)?;
        cmd.args(["venv", "--no-project", "--python"])
            .arg(&interpreter)
            .arg(&env);
        eprintln!("Creating project Python environment at {}", env.display());
        process::run(&mut cmd)?;
    }
    if uv_project && !config.is_file() {
        process::run(
            toolchain::uv_command(&uv, opts)?
                .args([
                    "init",
                    "--bare",
                    "--no-workspace",
                    "--no-pin-python",
                    "--python",
                ])
                .arg(&exe)
                .arg(&opts.project),
        )?;
    }
    let retained = project::retain_package(wheel, cache)?;
    if uv_project {
        let mut cmd = toolchain::uv_command(&uv, opts)?;
        cmd.args([
            "add",
            "--no-workspace",
            "--no-build",
            "--no-sync",
            "--python",
        ])
        .arg(&exe)
        .arg("--project")
        .arg(&opts.project)
        .arg(&retained);
        eprintln!("Locking Python SDK in {}", opts.project.display());
        process::run(&mut cmd)?;
    }
    let mut cmd = toolchain::uv_command(&uv, opts)?;
    cmd.args([
        "pip",
        "install",
        "--no-deps",
        "--no-build",
        "--no-index",
        "--python",
    ])
    .arg(&exe)
    .arg(&retained);
    process::run(&mut cmd)?;
    Ok(())
}

fn node(opts: &Options, archive: &Path, cache: &Path, stage: &Path) -> Result<PathBuf> {
    let unpack = stage.join("node-package");
    fs::create_dir(&unpack)?;
    dist::untar(archive, &unpack, false)?;
    let pkg = unpack.join("package");
    let manifest: Value = serde_json::from_slice(&fs::read(pkg.join("package.json"))?)?;
    if manifest["name"] != "atelier-sdk" || !pkg.join("describe.js").is_file() {
        return Err(fail(
            "unsupported_sdk",
            "Use the Node SDK distributed with this CLI build",
        ));
    }
    project::check_version(&manifest["version"], Language::Node)?;
    let sdk_engine = manifest["engines"]["node"]
        .as_str()
        .ok_or_else(|| fail("invalid_package", "Node SDK has no engines.node metadata"))?;
    let package = opts.project.join("package.json");
    let package_lock = opts.project.join("package-lock.json");
    if package_lock.is_file() {
        let lock: Value = serde_json::from_slice(&fs::read(&package_lock)?)?;
        project::check_version(
            &lock["packages"]["node_modules/atelier-sdk"]["version"],
            Language::Node,
        )?;
    }
    let engine = if package.is_file() {
        let project: Value = serde_json::from_slice(&fs::read(&package)?)?;
        project["engines"]["node"]
            .as_str()
            .unwrap_or("*")
            .to_owned()
    } else {
        "*".to_owned()
    };
    checked_directory(&opts.project, &opts.project.join("node_modules"))?;
    let node = toolchain::node(opts, sdk_engine, &engine)?;
    if !package.is_file() {
        process::run(toolchain::npm(&node, opts)?.args(["init", "--yes"]))?;
    }
    let retained = project::retain_package(archive, cache)?;
    let relative = retained
        .strip_prefix(&opts.project)
        .expect("project-local package");
    eprintln!("Installing Node SDK in {} with npm", opts.project.display());
    process::run(
        toolchain::npm(&node, opts)?
            .args(["install", "--save-exact", "--"])
            .arg(relative),
    )?;
    Ok(node)
}

fn rust(opts: &Options, archive: &Path, cache: &Path, stage: &Path) -> Result<PathBuf> {
    let unpack = stage.join("rust-package");
    fs::create_dir(&unpack)?;
    dist::untar(archive, &unpack, false)?;
    let root = unpack.join(format!("atelier-sdk-{VERSION}"));
    let manifest = toml(&root.join("Cargo.toml"))?;
    let package = &manifest["package"];
    if package["name"].as_str() != Some("atelier-sdk")
        || !atelier_sdk::source_matches(&root).unwrap_or(false)
    {
        return Err(fail(
            "source_mismatch",
            "Use the Rust SDK source archive distributed with this CLI build",
        ));
    }
    let version = package["version"]
        .as_str()
        .ok_or_else(|| fail("invalid_package", "Missing Rust SDK version"))?;
    project::check_version(&Value::from(version), Language::Rust)?;
    let minimum = package
        .get("rust-version")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| fail("invalid_package", "Missing Rust SDK rust-version"))?;
    let cargo = toolchain::rust(opts, minimum)?;
    let path = opts.project.join("Cargo.toml");
    if path.is_file() {
        let mut cmd = project::cargo_command(&cargo, opts);
        cmd.args([
            "locate-project",
            "--workspace",
            "--message-format",
            "plain",
            "--manifest-path",
        ])
        .arg(&path);
        let workspace = PathBuf::from(process::run(&mut cmd)?.trim());
        if workspace != path {
            return Err(fail(
                "workspace",
                format!(
                    "Select the Cargo workspace explicitly with --project {}",
                    workspace.parent().unwrap().display()
                ),
            ));
        }
        if toml(&path)?.get("workspace").is_some() && toml(&path)?.get("package").is_none() {
            return Err(fail(
                "workspace",
                "Select a workspace root that contains the target package",
            ));
        }
    } else {
        // cargo init can enroll a new project in an ancestor workspace.
        for dir in opts.project.ancestors().skip(1) {
            let manifest = dir.join("Cargo.toml");
            if manifest.is_file() && toml(&manifest)?.get("workspace").is_some() {
                return Err(fail(
                    "workspace",
                    format!(
                        "Refusing cargo init inside ancestor workspace {}",
                        dir.display()
                    ),
                ));
            }
        }
    }
    toolchain::linker(opts, &cargo, stage)?;
    if !path.is_file() {
        process::run(
            project::cargo_command(&cargo, opts)
                .args(["init", "--bin", "--vcs", "none"])
                .arg(&opts.project),
        )?;
    }
    fs::create_dir_all(cache)?;
    let retained = cache.join(root.file_name().unwrap());
    checked_directory(&opts.project, &retained)?;
    if retained.exists() {
        if !atelier_sdk::source_matches(&retained).unwrap_or(false) {
            return Err(fail(
                "source_mismatch",
                format!(
                    "Existing project SDK source differs at {}",
                    retained.display()
                ),
            ));
        }
    } else {
        fs::rename(root, &retained)?;
    }
    let mut cmd = project::cargo_command(&cargo, opts);
    cmd.args(["add", "--path"])
        .arg(&retained)
        .arg("--manifest-path")
        .arg(&path);
    if opts.offline {
        cmd.arg("--offline");
    }
    eprintln!(
        "Installing Rust SDK in {} with Cargo (registry dependencies may require crates.io)",
        opts.project.display()
    );
    process::run(&mut cmd)?;
    Ok(cargo)
}

pub fn install(opts: &Options, lang: Language) -> Result<Value> {
    let current = project::inspect(opts, lang, None, false)?;
    project::check_version(&current["version"], lang)?;
    if lang == Language::Node && current["state"] == "tool_missing" {
        let manifest = opts.project.join("node_modules/atelier-sdk/package.json");
        if manifest.is_file() {
            let installed: Value = serde_json::from_slice(&fs::read(manifest)?)?;
            project::check_version(&installed["version"], lang)?;
        }
    }
    match current["state"].as_str() {
        Some("ready") => {
            if let Some(runtime) = &opts.runtime {
                let actual = current["runtime_version"].as_str().unwrap_or_default();
                let actual = if lang == Language::Rust {
                    actual.split_whitespace().nth(1).unwrap_or(actual)
                } else {
                    actual
                };
                if actual != runtime {
                    return Err(fail(
                        "runtime_incompatible",
                        format!(
                            "Installed SDK uses runtime {actual}; select a compatible environment explicitly"
                        ),
                    ));
                }
            }
            return Ok(current);
        }
        Some("source_mismatch" | "help_unavailable") => {
            return Err(fail(
                "source_mismatch",
                "Existing SDK is from a different build. Change the project dependency explicitly.",
            ));
        }
        _ => {}
    }
    // Refuse redirected project paths before giving control to a package manager.
    for name in [
        ".atelier",
        ".atelier/sdk",
        "pyproject.toml",
        "uv.lock",
        "package.json",
        "package-lock.json",
        "Cargo.toml",
        "Cargo.lock",
    ] {
        checked_directory(&opts.project, &opts.project.join(name))?;
    }
    let stage = dist::temporary(&opts.project)?;
    let package = dist::artifact(opts, lang, stage.path())?;
    let cache = opts.project.join(".atelier/sdk");
    let selected = match lang {
        Language::Python => {
            python(opts, &package, &cache)?;
            None
        }
        Language::Node => Some(node(opts, &package, &cache, stage.path())?),
        Language::Rust => Some(rust(opts, &package, &cache, stage.path())?),
    };
    let installed = Options {
        env: selected.or_else(|| opts.env.clone()),
        ..opts.clone()
    };
    let status = project::inspect(&installed, lang, None, false)?;
    if status["state"] != "ready" {
        return Err(fail(
            "install_incomplete",
            format!("Native tool completed but SDK is not ready: {status}"),
        ));
    }
    Ok(status)
}
