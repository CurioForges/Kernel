use super::{Language, Options, Result, distribution as dist, fail, process, project};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn home() -> Result<PathBuf> {
    if let Some(path) = env::var_os("ATELIER_SDK_HOME") {
        return Ok(std::path::absolute(path)?);
    }
    let directory = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    };
    directory
        .map(|path| path.join("atelier-sdk"))
        .ok_or_else(|| fail("tool_missing", "Cannot determine user toolchain directory"))
}

fn node_path(dir: &Path) -> PathBuf {
    let bin = if cfg!(windows) {
        dir.to_path_buf()
    } else {
        dir.join("bin")
    };
    process::executable(&bin, "node")
}

fn rust_path(dir: &Path) -> PathBuf {
    process::executable(&dir.join("cargo/bin"), "cargo")
}

pub fn rust_home(executable: &Path) -> Option<PathBuf> {
    let root = executable.parent()?.parent()?.parent()?;
    (root.parent()? == home().ok()?.join("rust")).then(|| root.to_path_buf())
}

fn managed(name: &str, path: impl Fn(&Path) -> PathBuf) -> Result<Option<PathBuf>> {
    let dir = home()?.join(name);
    let version = match fs::read_to_string(dir.join("selected")) {
        Ok(value) => value.trim().to_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !version.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(fail("tool_failed", "Invalid managed toolchain selection"));
    }
    let executable = path(&dir.join(version));
    Ok(executable.is_file().then_some(executable))
}

pub fn lookup(opts: &Options, lang: Language) -> Result<Option<PathBuf>> {
    if let Some(path) = &opts.env {
        if !path.is_file() {
            return Err(fail(
                "tool_missing",
                format!("Executable not found: {}", path.display()),
            ));
        }
        return Ok(Some(path.clone()));
    }
    match lang {
        Language::Node => Ok(process::find("node").or(managed("node", node_path)?)),
        Language::Rust => Ok(process::find("cargo").or(managed("rust", rust_path)?)),
        Language::Python => unreachable!("Python is selected by project environment"),
    }
}

fn config(name: &str) -> &str {
    dist::setting(&dist::CONFIG["tools"][name])
}

fn no_downloads(opts: &Options, tool: &str) -> Result<()> {
    if opts.offline {
        Err(fail(
            "tool_missing",
            format!("{tool} is unavailable in offline mode"),
        ))
    } else {
        Ok(())
    }
}

pub fn uv_command(uv: &Path, opts: &Options) -> Result<Command> {
    let dir = home()?;
    let mut cmd = process::command(uv, &opts.project);
    cmd.args(["--no-config", "--no-progress"])
        .env("UV_PYTHON_DOWNLOADS", "never")
        .env("UV_CACHE_DIR", dir.join("uv-cache"))
        .env("UV_PYTHON_INSTALL_DIR", dir.join("python"));
    if opts.offline {
        cmd.arg("--offline");
    }
    Ok(cmd)
}

pub fn uv(opts: &Options) -> Result<PathBuf> {
    if let Some(exe) = process::find("uv").or(managed("uv", |dir| process::executable(dir, "uv"))?)
    {
        return Ok(exe);
    }
    no_downloads(opts, "uv")?;
    let (platform, _, extension) = dist::platform()?;
    let dir = home()?.join("uv");
    fs::create_dir_all(&dir)?;
    let url = config("uv_release");
    let release: Value = serde_json::from_str(&dist::get(&dir, url)?)?;
    let version = release["tag_name"]
        .as_str()
        .ok_or_else(|| fail("download", "No stable uv version in official metadata"))?;
    let archive = format!("uv-{platform}.{extension}");
    let asset = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|asset| asset["name"] == archive)
        .ok_or_else(|| fail("unsupported_platform", format!("No uv asset {archive}")))?;
    let source = asset["browser_download_url"]
        .as_str()
        .ok_or_else(|| fail("download", "Missing uv asset URL"))?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .ok_or_else(|| fail("integrity", "Missing official uv asset digest"))?;
    let target = dir.join(version);
    let executable = process::executable(&target, "uv");
    if !executable.is_file() {
        eprintln!(
            "Installing uv {version} from {source} into {}",
            target.display()
        );
        let stage = dist::temporary(&dir)?;
        let download = stage.path().join(archive);
        dist::download(&dir, source, &download, digest)?;
        let unpack = stage.path().join("unpack");
        fs::create_dir(&unpack)?;
        if extension == "zip" {
            dist::unzip(&download, &unpack)?;
        } else {
            dist::untar(&download, &unpack, false)?;
        }
        let nested = unpack.join(format!("uv-{platform}"));
        let unpack = if nested.is_dir() { nested } else { unpack };
        process::run(process::command(&process::executable(&unpack, "uv"), &dir).arg("--version"))?;
        fs::rename(unpack, &target)?;
    }
    fs::write(dir.join("selected"), version)?;
    Ok(executable)
}

pub fn python_interpreter(opts: &Options, uv: &Path, requirement: &str) -> Result<PathBuf> {
    let request = if let Some(version) = &opts.runtime {
        if requirement.is_empty() {
            format!("=={version}")
        } else {
            format!("=={version},{requirement}")
        }
    } else {
        requirement.to_owned()
    };
    let request = format!("cpython{request}");
    let find = |managed| -> Result<String> {
        let mut cmd = uv_command(uv, opts)?;
        cmd.args(["python", "find", "--no-project", &request]);
        if managed {
            cmd.arg("--managed-python");
        }
        process::run(&mut cmd)
    };
    // An offline request may reuse an already installed compatible interpreter.
    // Online, select the newest stable candidate in uv's official inventory.
    if opts.offline {
        return Ok(PathBuf::from(find(false)?.trim()));
    }
    let mut cmd = uv_command(uv, opts)?;
    cmd.args([
        "python",
        "list",
        "--only-downloads",
        "--all-versions",
        "--output-format",
        "json",
        &request,
    ]);
    let list: Vec<Value> = serde_json::from_str(&process::run(&mut cmd)?)?;
    let chosen = list
        .iter()
        .find(|row| {
            row["implementation"] == "cpython"
                && row["variant"] == "default"
                && row["version"].as_str().is_some_and(stable_version)
        })
        .ok_or_else(|| {
            fail(
                "runtime_incompatible",
                format!("No compatible stable Python for {request}"),
            )
        })?;
    let version = chosen["version"].as_str().unwrap();
    let url = chosen["url"]
        .as_str()
        .ok_or_else(|| fail("download", "Missing Python source URL"))?;
    let request = format!("cpython@{version}");
    let mut cmd = uv_command(uv, opts)?;
    cmd.args([
        "python",
        "list",
        "--only-installed",
        "--managed-python",
        "--output-format",
        "json",
        &request,
    ]);
    let installed: Vec<Value> = serde_json::from_str(&process::run(&mut cmd)?)?;
    if installed.is_empty() {
        eprintln!(
            "Installing Python {version} from {url} into {}",
            home()?.join("python").display()
        );
        let mut cmd = uv_command(uv, opts)?;
        cmd.args(["python", "install", "--no-bin", &request])
            .env("UV_PYTHON_DOWNLOADS", "manual");
        process::run(&mut cmd)?;
    }
    let mut cmd = uv_command(uv, opts)?;
    cmd.args([
        "python",
        "find",
        "--no-project",
        "--managed-python",
        &request,
    ]);
    Ok(PathBuf::from(process::run(&mut cmd)?.trim()))
}

fn stable_version(version: &str) -> bool {
    version.split('.').count() == 3 && version.split('.').all(|p| p.parse::<u32>().is_ok())
}

pub fn npm_cli(node: &Path) -> Result<PathBuf> {
    let bin = node.parent().unwrap();
    let real = dunce::canonicalize(node)?;
    let real_bin = real.parent().unwrap();
    let direct = bin.join("node_modules/npm/bin/npm-cli.js");
    let lib = real_bin.join("../lib/node_modules/npm/bin/npm-cli.js");
    let npm = bin.join("npm");
    for path in [direct, lib, npm] {
        if let Ok(resolved) = dunce::canonicalize(path)
            && resolved.extension().is_some_and(|ext| ext == "js")
        {
            return Ok(resolved);
        }
    }
    Err(fail(
        "tool_missing",
        format!("Cannot find official npm CLI for {}", node.display()),
    ))
}

pub fn npm(node: &Path, opts: &Options) -> Result<Command> {
    let mut cmd = process::command(node, &opts.project);
    cmd.arg(npm_cli(node)?)
        .arg("--prefix")
        .arg(&opts.project)
        .args([
            "--workspaces=false",
            "--ignore-scripts",
            "--engine-strict",
            "--no-audit",
            "--no-fund",
            "--no-progress",
            "--no-global",
            "--package-lock",
        ]);
    if opts.offline {
        cmd.arg("--offline");
    }
    Ok(cmd)
}

fn node_versions(
    node: &Path,
    opts: &Options,
    versions: &[String],
    constraints: &[&str],
) -> Result<Option<String>> {
    let npm = npm_cli(node)?;
    let script = "const m=require('node:module').createRequire(process.argv[1])('semver'); \
        const [v,c]=JSON.parse(process.argv[2]); \
        process.stdout.write(JSON.stringify(v.find(x=>c.every(r=>m.satisfies(x,r)))??null))";
    let mut cmd = process::command(node, &opts.project);
    cmd.args(["-e", script, "--"])
        .arg(npm)
        .arg(serde_json::to_string(&(versions, constraints))?);
    Ok(serde_json::from_str(&process::run(&mut cmd)?)?)
}

fn install_node(version: &str, dir: &Path) -> Result<PathBuf> {
    let (_, platform, extension) = dist::platform()?;
    let target = dir.join(version);
    let node = node_path(&target);
    if node.is_file() {
        return Ok(node);
    }
    let name = format!("node-v{version}-{platform}");
    let file = format!("{name}.{extension}");
    let url = config("node_release").replace("{version}", version);
    eprintln!(
        "Installing Node.js {version} and npm from {url} into {}",
        target.display()
    );
    let sums = dist::get(dir, &format!("{url}/{}", config("node_checksums")))?;
    let stage = dist::temporary(dir)?;
    let archive = stage.path().join(&file);
    dist::download(
        dir,
        &format!("{url}/{file}"),
        &archive,
        dist::checksum(&sums, &file)?,
    )?;
    let extracted = stage.path().join("extract");
    fs::create_dir(&extracted)?;
    if extension == "zip" {
        dist::unzip(&archive, &extracted)?;
    } else {
        dist::untar(&archive, &extracted, true)?;
    }
    let root = extracted.join(name);
    npm_cli(&node_path(&root))?;
    fs::rename(root, &target)?;
    Ok(node)
}

pub fn node(opts: &Options, sdk_engine: &str, project_engine: &str) -> Result<PathBuf> {
    let constraints = [sdk_engine, project_engine];
    let existing = lookup(opts, Language::Node)?;
    if let Some(exe) = &existing {
        let version = process::run(process::command(exe, &opts.project).arg("--version"))?;
        let version = version.trim().trim_start_matches('v').to_owned();
        if opts
            .runtime
            .as_ref()
            .is_none_or(|requested| requested == &version)
            && node_versions(exe, opts, &[version.clone()], &constraints)?.is_some()
        {
            return Ok(exe.clone());
        }
        if opts.env.is_some() || opts.runtime.is_none() {
            return Err(fail(
                "runtime_incompatible",
                format!(
                    "Node.js {version} does not meet {constraints:?}; select a compatible toolchain explicitly"
                ),
            ));
        }
    }
    no_downloads(opts, "Node.js")?;
    let dir = home()?.join("node");
    fs::create_dir_all(&dir)?;
    let releases: Vec<Value> = serde_json::from_str(&dist::get(&dir, config("node_index"))?)?;
    let candidates: Vec<String> = releases
        .iter()
        .filter_map(|r| {
            let version = r["version"].as_str()?.strip_prefix('v')?;
            (stable_version(version)
                && opts
                    .runtime
                    .as_deref()
                    .is_none_or(|requested| requested == version))
            .then(|| version.to_owned())
        })
        .collect();
    let first = candidates
        .first()
        .ok_or_else(|| fail("runtime_incompatible", "No matching stable Node.js release"))?;
    // Use npm's own semver evaluator even on hosts without Node installed.
    let evaluator = match existing {
        Some(exe) => exe,
        None => install_node(first, &dir)?,
    };
    let version = node_versions(&evaluator, opts, &candidates, &constraints)?.ok_or_else(|| {
        fail(
            "runtime_incompatible",
            format!("No stable Node.js matches {constraints:?}"),
        )
    })?;
    let node = install_node(&version, &dir)?;
    fs::write(dir.join("selected"), &version)?;
    Ok(node)
}

pub fn cargo_version(opts: &Options, cargo: &Path) -> Result<String> {
    let stdout = process::run(project::cargo_command(cargo, opts).arg("--version"))?;
    stdout
        .split_whitespace()
        .nth(1)
        .map(str::to_owned)
        .ok_or_else(|| fail("tool_failed", "Could not read Cargo toolchain version"))
}

pub fn rust(opts: &Options, minimum: &str) -> Result<PathBuf> {
    let compatible = |version: &str| -> Result<bool> {
        let actual = semver::Version::parse(version)?;
        let required = semver::Version::parse(&if minimum.split('.').count() == 2 {
            format!("{minimum}.0")
        } else {
            minimum.to_owned()
        })?;
        Ok(actual.pre.is_empty() && actual >= required)
    };
    if let Some(cargo) = lookup(opts, Language::Rust)? {
        let version = cargo_version(opts, &cargo)?;
        if compatible(&version)? && opts.runtime.as_ref().is_none_or(|v| v == &version) {
            return Ok(cargo);
        }
        if opts.env.is_some() || opts.runtime.is_none() {
            return Err(fail(
                "runtime_incompatible",
                format!(
                    "Cargo {version} is incompatible with requested toolchain or SDK minimum {minimum}"
                ),
            ));
        }
    }
    no_downloads(opts, "Rust")?;
    let (platform, _, _) = dist::platform()?;
    let dir = home()?.join("rust");
    fs::create_dir_all(&dir)?;
    let channel: toml::Value = toml::from_str(&dist::get(&dir, config("rust_channel"))?)?;
    let stable = channel["pkg"]["rust"]["version"]
        .as_str()
        .and_then(|s| s.split_whitespace().next())
        .ok_or_else(|| {
            fail(
                "download",
                "Official Rust channel did not identify the stable version",
            )
        })?;
    let version = opts.runtime.as_deref().unwrap_or(stable);
    if !compatible(version)? || semver::Version::parse(version)? > semver::Version::parse(stable)? {
        return Err(fail(
            "runtime_incompatible",
            format!("Rust {version} does not satisfy the SDK minimum {minimum} or is not stable"),
        ));
    }
    let target = dir.join(version);
    let cargo = rust_path(&target);
    if !cargo.is_file() {
        let release: toml::Value = toml::from_str(&dist::get(&dir, config("rustup_release"))?)?;
        let rustup = release["version"]
            .as_str()
            .ok_or_else(|| fail("download", "Missing stable rustup version"))?;
        let url = config("rustup_archive")
            .replace("{version}", rustup)
            .replace("{target}", platform)
            .replace("{exe}", env::consts::EXE_SUFFIX);
        eprintln!(
            "Installing Rust {version} using rustup {rustup} from {url} into {}",
            target.display()
        );
        let sum = dist::get(&dir, &format!("{url}.sha256"))?;
        let stage = dist::temporary(&dir)?;
        let executable = process::executable(stage.path(), "rustup-init");
        dist::download(
            &dir,
            &url,
            &executable,
            sum.split_whitespace().next().unwrap_or_default(),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
        }
        let install = stage.path().join("install");
        let mut cmd = process::command(&executable, &dir);
        cmd.args([
            "-y",
            "--no-modify-path",
            "--profile",
            "minimal",
            "--default-toolchain",
            version,
        ])
        .env("RUSTUP_HOME", install.join("rustup"))
        .env("CARGO_HOME", install.join("cargo"))
        .env_remove("RUSTUP_DIST_SERVER")
        .env_remove("RUSTUP_UPDATE_ROOT");
        process::run(&mut cmd)?;
        fs::rename(install, &target)?;
    }
    fs::write(dir.join("selected"), version)?;
    Ok(cargo)
}

pub fn linker(opts: &Options, cargo: &Path, stage: &Path) -> Result<()> {
    let bin = cargo.parent().unwrap();
    let rustc = process::executable(bin, "rustc");
    let rustc = if rustc.is_file() {
        rustc
    } else {
        process::find("rustc")
            .ok_or_else(|| fail("tool_missing", "Cannot find rustc for the selected Cargo"))?
    };
    let source = stage.join("link.rs");
    fs::write(&source, "fn main() {}\n")?;
    let mut cmd = project::cargo_command(&rustc, opts);
    cmd.arg(&source)
        .arg("-o")
        .arg(process::executable(stage, "link"));
    process::run(&mut cmd).map_err(|error| fail("linker_failed", error.message))?;
    Ok(())
}
