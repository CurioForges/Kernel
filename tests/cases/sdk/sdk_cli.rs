use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn cli(project: &Path, args: &[&str]) -> (std::process::ExitStatus, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["sdk"])
        .args(args)
        .arg("--project")
        .arg(project)
        .arg("--json")
        .output()
        .unwrap();
    let body = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}; {}", String::from_utf8_lossy(&output.stderr)));
    (output.status, body)
}

#[test]
fn sdk_help_never_uses_an_ancestor_venv() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".venv")).unwrap();
    let child = root.path().join("child");
    fs::create_dir(&child).unwrap();

    let (status, body) = cli(&child, &["status", "python"]);
    assert!(status.success(), "{body}");
    assert_eq!(body["sdks"][0]["state"], "tool_missing");
    let (status, body) = cli(&child, &["python", "--help", "AtelierDomain.send"]);
    assert_eq!(status.code(), Some(1));
    assert_eq!(body["error"]["code"], "tool_missing");
    assert_eq!(fs::read_dir(child).unwrap().count(), 0);
}

#[test]
fn sdk_install_rejects_other_versions_and_damaged_packages_before_project_mutation() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let artifacts = root.path().join("artifacts");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&artifacts).unwrap();
    let name = format!("atelier_sdk-{}-py3-none-any.whl", env!("CARGO_PKG_VERSION"));
    fs::write(artifacts.join(&name), "not a wheel").unwrap();
    fs::write(
        artifacts.join(format!("{name}.sha256")),
        format!("{}  {name}\n", "0".repeat(64)),
    )
    .unwrap();
    let (status, body) = cli(
        &project,
        &[
            "install",
            "python",
            "--artifacts",
            artifacts.to_str().unwrap(),
            "--offline",
        ],
    );
    assert_eq!(status.code(), Some(1));
    assert_eq!(body["error"]["code"], "integrity");
    assert_eq!(fs::read_dir(&project).unwrap().count(), 0);

    let (status, body) = cli(&project, &["install", "python", "--version", "0.0.9"]);
    assert_eq!(status.code(), Some(2));
    assert_eq!(body["error"]["code"], "usage");
    assert_eq!(fs::read_dir(project).unwrap().count(), 0);
}
