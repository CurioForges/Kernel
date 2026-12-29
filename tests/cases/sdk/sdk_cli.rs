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

fn install_node_sources(project: &Path) {
    let package = project.join("node_modules/atelier-sdk");
    fs::create_dir_all(&package).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/nodejs");
    for file in ["package.json", "index.js", "index.d.ts", "describe.js"] {
        fs::copy(source.join(file), package.join(file)).unwrap();
    }
}

#[test]
fn node_help_describes_timeout_units_and_wait_lifetimes() {
    let root = tempfile::tempdir().unwrap();
    install_node_sources(root.path());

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
fn node_help_explains_storage_overloads_and_supervisor_updates() {
    let root = tempfile::tempdir().unwrap();
    install_node_sources(root.path());
    let (status, body) = cli(
        root.path(),
        &["node", "--help", "AtelierDomain.storageQuery"],
    );
    assert!(status.success(), "{body}");
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3, "{body}");
    for (entry, field) in entries[..2].iter().zip(["count", "exists"]) {
        let doc = entry["documentation"].as_str().unwrap();
        assert!(doc.contains(&format!("{{ domain, {field} }}")), "{doc}");
        assert!(
            doc.contains("does not add a default")
                && doc.contains("limit, page, order_by and cursor"),
            "{doc}"
        );
    }
    let list = entries[2]["documentation"].as_str().unwrap();
    assert!(
        list.contains("limit=500") && list.contains("next_cursor"),
        "{list}"
    );

    let (status, body) = cli(
        root.path(),
        &["node", "--help", "AtelierDomain.supervisorUpdate"],
    );
    assert!(status.success(), "{body}");
    let update = body["entries"][0]["documentation"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for fact in [
        "supplied spec",
        "domain_id and command",
        "uses the saved spec",
        "ready and committed",
        "forwarded as probe_handler",
        "ignored by the kernel",
        "preserves the active process",
    ] {
        assert!(update.contains(fact), "{update}");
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

fn python_sdk_location(project: &Path) -> std::path::PathBuf {
    let venv = project.join(".venv");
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
    package
}

#[test]
fn python_help_explains_storage_defaults_and_aggregate_shape() {
    let root = tempfile::tempdir().unwrap();
    let package = python_sdk_location(root.path());
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/python/atelier_sdk");
    for file in ["__init__.py", "_describe.py", "_ipc.py"] {
        fs::copy(source.join(file), package.join(file)).unwrap();
    }
    let (status, body) = cli(
        root.path(),
        &["python", "--help", "AtelierDomain.storage_query"],
    );
    assert!(status.success(), "{body}");
    let doc = body["entries"][0]["documentation"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for fact in [
        "default to limit=500",
        "does not add a default limit",
        "Omit limit, page, order_by and cursor",
        "the domain and the requested field",
        "invalid_storage_query",
    ] {
        assert!(doc.contains(fact), "{doc}");
    }
}

#[test]
fn rust_description_attributes_the_storage_default_to_the_kernel() {
    let body = atelier_sdk::describe(Some("AtelierDomain::storage_query")).unwrap();
    let doc = body["entries"][0]["documentation"].as_str().unwrap();
    assert!(doc.contains("forwards params as supplied"), "{doc}");
    assert!(doc.contains("kernel defaults to limit=500"), "{doc}");
    assert!(
        doc.contains("Omit limit, page, order_by and cursor"),
        "{doc}"
    );
}

#[test]
fn python_status_requires_the_public_help_export() {
    let root = tempfile::tempdir().unwrap();
    let package = python_sdk_location(root.path());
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

#[test]
fn association_help_exposes_ready_results_and_the_unbounded_member_schema() {
    let node = tempfile::tempdir().unwrap();
    install_node_sources(node.path());
    let (status, help) = cli(node.path(), &["node", "--help", "AtelierDomain.onReadyResult"]);
    assert!(status.success(), "{help}");
    assert!(help["entries"][0]["signature"].as_str().unwrap().contains("ReadyAssociationResult"));
    let (status, help) = cli(node.path(), &["node", "--help", "StorageAssociationDeclaration"]);
    assert!(status.success(), "{help}");
    let declaration = help["entries"][0]["signature"].as_str().unwrap();
    for key in ["group_id", "record_id", "path"] {
        assert!(declaration.contains(key));
    }
    assert!(!declaration.contains("members"));

    let python = tempfile::tempdir().unwrap();
    let package = python_sdk_location(python.path());
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("sdk/python/atelier_sdk");
    for file in ["__init__.py", "_describe.py", "_ipc.py"] {
        fs::copy(source.join(file), package.join(file)).unwrap();
    }
    let (status, help) = cli(python.path(), &["python", "--help", "AtelierDomain.on_ready_result"]);
    assert!(status.success(), "{help}");
    assert!(help["entries"][0]["documentation"].as_str().unwrap().contains("without blocking startup"));
    let rust = atelier_sdk::describe(Some("AtelierDomain::on_ready_result")).unwrap();
    assert!(rust["entries"][0]["documentation"].as_str().unwrap().contains("without blocking startup"));

    let output = Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["handlers", "--builtin", "--target", "kernel.storage", "--json"])
        .output().unwrap();
    assert!(output.status.success());
    let help: Value = serde_json::from_slice(&output.stdout).unwrap();
    let schema = help.to_string();
    assert!(schema.contains("StorageAssociationQuery"));
    assert!(!schema.contains("initialize_associations"));
    assert!(!schema.contains("maxProperties"));
    let query = help["data"]["handlers"][0]["contract"]["messages"].as_array().unwrap()
        .iter().find(|message| message["message_type"] == "StorageAssociationQuery").unwrap();
    assert!(query["params_schema"].get("required").is_none());
    assert_eq!(query["params_schema"]["additionalProperties"], false);
    let results = &query["result_schema"]["oneOf"];
    assert_eq!(results[0]["required"], serde_json::json!(["group_id", "state", "revision", "members"]));
    assert_eq!(results[1]["required"], serde_json::json!(["groups"]));
    assert_eq!(results[1]["properties"]["groups"]["items"], results[0]);
    assert!(results[1]["properties"]["groups"].get("maxItems").is_none());
    let output = Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
        .args(["handlers", "--builtin", "--target", "kernel.events", "--json"])
        .output().unwrap();
    assert!(output.status.success());
    let help: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(help.to_string().contains("snapshot_failed"));
}
