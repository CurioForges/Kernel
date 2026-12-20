use super::{Result, fail};
use std::{
    env,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub fn executable(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}{}", env::consts::EXE_SUFFIX))
}

pub fn find(name: &str) -> Option<PathBuf> {
    env::var_os("PATH").and_then(|path| {
        env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| executable(&dir, name))
            .find(|exe| exe.is_file())
    })
}

pub fn command(exe: &Path, dir: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.current_dir(dir).stdin(Stdio::null());
    for name in [
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "PYTHONPATH",
        "PYTHONHOME",
        "NODE_PATH",
        "NODE_OPTIONS",
        "UV_PROJECT",
        "UV_PROJECT_ENVIRONMENT",
        "UV_PYTHON",
        "RUSTUP_TOOLCHAIN",
        "CARGO_TARGET_DIR",
    ] {
        cmd.env_remove(name);
    }
    cmd.env("RUSTUP_AUTO_INSTALL", "0");
    cmd
}

fn capture(mut stream: impl Read) -> io::Result<Vec<u8>> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let mut output = Vec::new();
    let count = (&mut stream)
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut output)?;
    if count > LIMIT {
        io::copy(&mut stream, &mut io::sink())?;
        return Err(io::Error::other("tool output exceeded 16 MiB"));
    }
    Ok(output)
}

pub fn run(cmd: &mut Command) -> Result<String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| fail("tool_failed", format!("{program}: {error}")))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let out = thread::spawn(move || capture(stdout));
    let err = thread::spawn(move || capture(stderr));
    let deadline = Instant::now() + Duration::from_secs(300);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(fail(
                "tool_timeout",
                format!("{program} exceeded 300 seconds"),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let stdout = out.join().expect("stdout reader")?;
    let stderr = err.join().expect("stderr reader")?;
    let diagnostic = String::from_utf8_lossy(&stderr);
    if !status.success() {
        return Err(fail(
            "tool_failed",
            format!(
                "{program} ({status}): {diagnostic}\n{}",
                String::from_utf8_lossy(&stdout)
            ),
        ));
    }
    if !diagnostic.trim().is_empty() {
        eprint!("{diagnostic}");
    }
    Ok(String::from_utf8(stdout)?)
}
