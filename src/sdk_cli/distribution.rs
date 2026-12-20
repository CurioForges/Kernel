use super::{Language, Options, Result, VERSION, fail, process};
use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

pub static CONFIG: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("distribution.json")).expect("embedded SDK distribution JSON")
});

pub fn setting(value: &Value) -> &str {
    value.as_str().expect("distribution JSON string")
}

pub fn platform() -> Result<(&'static str, &'static str, &'static str)> {
    let name = format!("{}-{}", env::consts::OS, env::consts::ARCH);
    let platform = CONFIG["platforms"][&name].as_array().ok_or_else(|| {
        fail(
            "unsupported_platform",
            format!("No SDK toolchain distribution for {name}"),
        )
    })?;
    Ok((
        setting(&platform[0]),
        setting(&platform[1]),
        setting(&platform[2]),
    ))
}

pub fn temporary(dir: &Path) -> Result<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix(".download-")
        .tempdir_in(dir)?)
}

fn curl(dir: &Path, url: &str) -> Result<std::process::Command> {
    let curl = process::find("curl")
        .ok_or_else(|| fail("tool_missing", "curl is required for official downloads"))?;
    let mut cmd = process::command(&curl, dir);
    cmd.args([
        "-q",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "15",
        "--max-time",
        "270",
        "--max-filesize",
        "536870912",
        url,
    ]);
    Ok(cmd)
}

pub fn get(dir: &Path, url: &str) -> Result<String> {
    process::run(&mut curl(dir, url)?)
}

pub fn download(dir: &Path, url: &str, target: &Path, digest: &str) -> Result<()> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(fail(
            "integrity",
            format!("Missing or malformed SHA-256 for {url}"),
        ));
    }
    process::run(curl(dir, url)?.arg("--output").arg(target))?;
    verify(target, digest)
}

fn verify(path: &Path, digest: &str) -> Result<()> {
    let mut hasher = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    if !format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(digest) {
        return Err(fail(
            "integrity",
            format!("SHA-256 mismatch for {}", path.display()),
        ));
    }
    Ok(())
}

pub fn checksum<'a>(contents: &'a str, name: &str) -> Result<&'a str> {
    contents
        .lines()
        .find_map(|line| {
            let (sum, file) = line.split_once(char::is_whitespace)?;
            (file.trim().trim_start_matches('*') == name).then_some(sum)
        })
        .ok_or_else(|| fail("integrity", format!("Missing SHA-256 for {name}")))
}

pub fn artifact(opts: &Options, lang: Language, stage: &Path) -> Result<PathBuf> {
    let sdk = &CONFIG["sdk"];
    let name = setting(&sdk[lang.name()]).replace("{version}", VERSION);
    let checksum_name = format!("{name}{}", setting(&sdk["checksum_suffix"]));
    let dest = stage.join(&name);
    let bundle = env::current_exe()?.parent().unwrap().join("sdk");
    let local = opts
        .artifacts
        .as_deref()
        .or_else(|| bundle.join(&name).is_file().then_some(bundle.as_path()));
    if let Some(local) = local {
        let source = local.join(&name);
        eprintln!("Using SDK package {}", source.display());
        fs::copy(source, &dest)?;
        if opts.artifacts.is_some() {
            let contents = fs::read_to_string(local.join(&checksum_name))?;
            verify(&dest, checksum(&contents, &name)?)?;
        }
        return Ok(dest);
    }
    if opts.offline {
        return Err(fail(
            "artifact_missing",
            format!("No local {name}; supply --artifacts DIR"),
        ));
    }
    let mut failure = None;
    for mirror in sdk["mirrors"].as_array().expect("SDK mirrors") {
        let base = setting(mirror).replace("{version}", VERSION);
        eprintln!("Downloading {name} from {base}");
        let result = (|| {
            let sums = get(stage, &format!("{base}/{checksum_name}"))?;
            download(
                stage,
                &format!("{base}/{name}"),
                &dest,
                checksum(&sums, &name)?,
            )
        })();
        match result {
            Ok(()) => return Ok(dest),
            Err(error) if error.code != "integrity" => failure = Some(error),
            Err(error) => return Err(error),
        }
    }
    Err(failure.unwrap_or_else(|| fail("artifact_missing", name)))
}

fn safe(path: &Path) -> Result<()> {
    if path.components().all(|c| matches!(c, Component::Normal(_))) {
        Ok(())
    } else {
        Err(fail(
            "integrity",
            format!("Unsafe archive path {}", path.display()),
        ))
    }
}

pub fn unzip(path: &Path, dest: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let member = entry
            .enclosed_name()
            .ok_or_else(|| fail("integrity", "Unsafe ZIP path"))?;
        safe(&member)?;
        let output = dest.join(member);
        if entry.is_dir() {
            fs::create_dir_all(output)?;
        } else {
            if entry.is_symlink() {
                return Err(fail("integrity", "Unexpected link in ZIP"));
            }
            fs::create_dir_all(output.parent().unwrap())?;
            io::copy(
                &mut entry,
                &mut fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(output)?,
            )?;
        }
    }
    Ok(())
}

pub fn untar(path: &Path, dest: &Path, skip_links: bool) -> Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(fs::File::open(path)?));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let member = entry.path()?;
        safe(&member)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() || kind.is_file() {
            if !entry.unpack_in(dest)? {
                return Err(fail(
                    "integrity",
                    "Archive path escapes extraction directory",
                ));
            }
        } else if !skip_links || !kind.is_symlink() {
            return Err(fail("integrity", "Unexpected archive entry type"));
        }
    }
    Ok(())
}

pub fn wheel_metadata(path: &Path) -> Result<String> {
    let mut archive = zip::ZipArchive::new(fs::File::open(path)?)?;
    let metadata = archive
        .file_names()
        .find(|name| name.ends_with(".dist-info/METADATA"))
        .ok_or_else(|| fail("invalid_package", "Wheel has no METADATA"))?
        .to_owned();
    if archive.by_name("atelier_sdk/_describe.py").is_err() {
        return Err(fail(
            "unsupported_sdk",
            "Wheel predates SDK self-description; use the SDK distributed with this CLI build",
        ));
    }
    let mut content = String::new();
    archive.by_name(&metadata)?.read_to_string(&mut content)?;
    Ok(content)
}
