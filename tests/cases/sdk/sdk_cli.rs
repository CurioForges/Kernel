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
fn node_help_describes_timeout_units_and_wait_lifetimes() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("node_modules/atelier-sdk");
    fs::create_dir_all(&package).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/nodejs");
    for file in ["package.json", "index.js", "index.d.ts", "describe.js"] {
        fs::copy(source.join(file), package.join(file)).unwrap();
    }

    let read_doc = |symbol| {
        let (status, body) = cli(root.path(), &["node", "--help", symbol]);
        assert!(status.success(), "{body}");
        assert_eq!(body["entries"][0]["name"], symbol);
        body["entries"][0]["documentation"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let send = read_doc("AtelierDomain.send");
    assert!(
        send.contains("timeout 单位为秒") && send.contains("无本地截止时间"),
        "{send}"
    );
    assert!(
        send.contains("{ timeout: 5 }") && !send.contains("5000"),
        "{send}"
    );

    let request = read_doc("AtelierDomain.request");
    assert!(
        request.contains("applies separately") && request.contains("releases its result slot"),
        "{request}"
    );
    let result = read_doc("AtelierDomain.waitResult");
    assert!(result.contains("available for a later wait"), "{result}");
    let results = read_doc("AtelierDomain.waitResults");
    assert!(
        results.contains("for each wait") && results.contains("does not cancel other waits"),
        "{results}"
    );
    for doc in [&request, &result, &results] {
        assert!(
            doc.contains("in seconds") && doc.contains("no local deadline"),
            "{doc}"
        );
    }
}

#[test]
fn node_status_requires_the_public_help_export() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("node_modules/atelier-sdk");
    fs::create_dir_all(&package).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/nodejs/package.json"),
        package.join("package.json"),
    )
    .unwrap();
    fs::write(
        package.join("describe.js"),
        "module.exports = function describe() {};",
    )
    .unwrap();
    fs::write(package.join("index.js"), "module.exports = {};").unwrap();

    let (status, body) = cli(root.path(), &["status", "node"]);
    assert!(status.success(), "{body}");
    assert_eq!(body["sdks"][0]["state"], "help_unavailable");
    assert_eq!(body["sdks"][0]["help_available"], false);
    let (status, body) = cli(root.path(), &["node", "--help"]);
    assert_eq!(status.code(), Some(1));
    assert_eq!(body["error"]["code"], "help_unavailable");
}

#[test]
fn python_status_requires_the_public_help_export() {
    let root = tempfile::tempdir().unwrap();
    let venv = root.path().join(".venv");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let created = Command::new(python)
        .args(["-I", "-m", "venv", "--without-pip"])
        .arg(&venv)
        .output()
        .unwrap();
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let executable = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    let found = Command::new(venv.join(executable))
        .args([
            "-I",
            "-c",
            "import sysconfig; print(sysconfig.get_path('purelib'))",
        ])
        .output()
        .unwrap();
    assert!(
        found.status.success(),
        "{}",
        String::from_utf8_lossy(&found.stderr)
    );
    let site = Path::new(std::str::from_utf8(&found.stdout).unwrap().trim());
    let package = site.join("atelier_sdk");
    let version = env!("CARGO_PKG_VERSION");
    let metadata = site.join(format!("atelier_sdk-{version}.dist-info"));
    fs::create_dir_all(&package).unwrap();
    fs::create_dir_all(&metadata).unwrap();
    fs::write(
        metadata.join("METADATA"),
        format!("Name: atelier-sdk\nVersion: {version}\n"),
    )
    .unwrap();
    fs::write(
        package.join("_describe.py"),
        "def describe(symbol=None): pass\n",
    )
    .unwrap();
    fs::write(package.join("__init__.py"), "# No public describe export\n").unwrap();

    let (status, body) = cli(root.path(), &["status", "python"]);
    assert!(status.success(), "{body}");
    assert_eq!(body["sdks"][0]["state"], "help_unavailable");
    assert_eq!(body["sdks"][0]["help_available"], false);
    let (status, body) = cli(root.path(), &["python", "--help"]);
    assert_eq!(status.code(), Some(1));
    assert_eq!(body["error"]["code"], "help_unavailable");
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
