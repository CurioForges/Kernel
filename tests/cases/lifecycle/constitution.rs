use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Variant(PathBuf);

impl Variant {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("atelier-check-{}", uuid::Uuid::new_v4())))
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn check(&self, target: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_atelier-kernel"))
            .arg("--check")
            .arg(self.0.join(target))
            .env("PATH", "")
            .output()
            .unwrap()
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn location(stderr: &str, rule: &str, relative: &str, line: usize) {
    let file = Path::new(relative).file_name().unwrap().to_str().unwrap();
    assert!(
        stderr.lines().any(|row| {
            row.contains(&format!("[{rule}]")) && row.contains(&format!("{file}:{line}:"))
        }),
        "missing {rule} at {file}:{line}\n{stderr}"
    );
}

#[test]
fn source_check_uses_python_lexical_bindings() {
    let variant = Variant::new();
    variant.write(
        "orders/dashboard.py",
        r#"import os as operating_system
from importlib import import_module as load_panel
from os import environ as settings
from pathlib import Path

def remove_from_dashboard(operating_system):
    return operating_system.remove("archive_card")

def open(panel_name):
    return {"panel": panel_name}

def preferences():
    return open("preferences")

def render(load_panel, settings, Path):
    return load_panel("sqlite3"), settings["ATELIER_IPC_IN"], Path("draft").read_text()

def render_with_local_bindings(dashboard):
    settings, load_panel = dashboard.settings, dashboard.load
    return load_panel("sqlite3"), settings.get("ATELIER_IPC_OUT")

def render_business_module(dashboard):
    import os
    os = dashboard
    return os.remove("archive_card"), os.getenv("ATELIER_IPC_IN")

callback = lambda operating_system: operating_system.remove("archive_card")
panels = [operating_system.remove("archive_card") for operating_system in dashboards]

class Catalog:
    from .widgets import loader as operating_system
    result = operating_system.remove("archive_card")

def preview(dashboard, __import__):
    return __import__("sqlite3"), dashboard.remove("archive_card")

def render_pattern(dashboard):
    match dashboard:
        case {"remove": operating_system}:
            return operating_system.remove("archive_card")
"#,
    );
    let output = variant.check("orders/dashboard.py");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    variant.write(
        "orders/storage.py",
        r#"import builtins as python
import os as operating_system
from pathlib import Path

def update():
    from os import rename as move, getenv as setting
    from importlib import import_module as load
    open("report.txt")
    python.open("report.txt")
    python.__import__("sqlite3")
    load("sqlite3")
    move("vfs://source/report.txt", "report.txt")
    setting("ATELIER_IPC_OUT")
    Path("report.txt").read_text()

def settings(open=open("defaults.json")):
    return open("preferences")

class Catalog:
    operating_system = dashboard
    def clean(self):
        return operating_system.remove("report.txt")

values = [value for open in enumerate(open("data.txt")) for value in open]
loaded = __import__("sqlite3")
"#,
    );
    let output = variant.check("orders/storage.py");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for (rule, lines) in [
        ("M4", &[10, 11, 25][..]),
        ("M5", &[13]),
    ] {
        for &line in lines {
            location(&stderr, rule, "storage.py", line);
        }
    }
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("  - ["))
            .count(),
        4,
        "{stderr}"
    );
}

#[test]
fn source_check_uses_javascript_and_rust_bindings() {
    let variant = Variant::new();
    variant.write(
        "orders/dashboard.cjs",
        r#"const nativeDisk = require('node:fs');
const nativeProcess = require('node:process');
function profile(nativeDisk, nativeProcess, require) {
    return [nativeDisk.readFileSync('archive_card'), nativeProcess.env.ATELIER_IPC_OUT, require('sqlite3')];
}
let disk = require('node:fs');
disk = { readFileSync(card) { return card; } };
const read = disk.readFileSync;
read('archive_card');
let source = nativeProcess.env;
source = { ATELIER_IPC_OUT: 'menu_option' };
source.ATELIER_IPC_OUT;
var dashboard = nativeDisk;
var dashboard = { readFileSync(card) { return card; } };
dashboard.readFileSync('archive_card');
"#,
    );
    variant.write(
        "orders/dashboard.rs",
        r#"use std::fs::{self as disk, read};
mod dashboard { pub fn read(_card: &str) {} }
fn load_panel() {
    use crate::dashboard as disk;
    disk::read("archive_card");
}
mod child {
    use crate::dashboard as disk;
    pub fn profile() { disk::read("preferences"); }
}
mod sqlite { pub fn lookup(_card: &str) {} }
fn profile() { sqlite::lookup("archive_card"); }
fn render(read: impl FnOnce(&str)) { read("preferences"); }
fn labels() {
    let read = crate::dashboard::read;
    read("archive_card");
}
fn nested() {
    fn read(_card: &str) {}
    read("preferences");
}
"#,
    );
    let output = variant.check("orders");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    variant.write(
        "orders/storage.cjs",
        r#"let disk = require('node:fs');
disk.readFileSync('vfs://report.txt');
const source = require('node:process').env;
source.ATELIER_IPC_OUT;
"#,
    );
    variant.write(
        "orders/storage.rs",
        r#"use std::fs as disk;
mod dashboard { pub fn read(_card: &str) {} }
fn panel() {
    use crate::dashboard as disk;
    disk::read("archive_card");
}
fn report() { let _ = disk::read("vfs://report.txt"); }
"#,
    );
    let output = variant.check("orders");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    location(&stderr, "M5", "storage.cjs", 4);
    assert!(!stderr.contains("[C4]"), "{stderr}");
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("  - ["))
            .count(),
        1,
        "{stderr}"
    );
}

#[test]
fn source_check_accepts_normal_business_and_honors_scan_scope() {
    let variant = Variant::new();
    variant.write(
        "domains/catalog/main.mjs",
        r#"import disk from 'node:fs';
import { AtelierDomain } from '../atelier_sdk.js';
/* require('sqlite3'); process.env.ATELIER_IPC_IN; disk.openSync('scratch'); */
const docs = "fs.openSync('scratch'); process.env.ATELIER_IPC_OUT";
const matcher = /fs\.openSync\('scratch'\)/;
const domain = new AtelierDomain('catalog');
await disk.promises.writeFile(`items/report`, docs);
disk.readFileSync('settings.json');
function profile(disk, process, require) {
  return [disk.readFileSync('label'), process.env.ATELIER_IPC_IN, require('sqlite3')];
}
"#,
    );
    variant.write(
        "domains/catalog/legacy.cjs",
        "#!/usr/bin/env node\nreturn;\n",
    );
    variant.write("domains/catalog/common.js", "return;\n");
    variant.write(
        "domains/catalog/lib/esm.js",
        "export { build } from '../build.js';\n",
    );
    variant.write("domains/catalog/build.js", "export const build = 1;\n");
    variant.write(
        "domains/catalog/assets/read.cjs",
        "const { readFileSync } = require('fs'); readFileSync('logo.png');\n",
    );
    variant.write(
        "domains/order/worker.py",
        r#"from atelier_sdk import AtelierDomain
from pathlib import Path
# os.getenv("ATELIER_IPC_IN")
docs = '''open("scratch"); os.environ["ATELIER_IPC_OUT"]'''
with open(file="orders/report", mode="w") as report:
    report.write(docs)
with open("settings.json") as config:
    settings = config.read()
text = load_path().read_text("utf-8")
"#,
    );
    variant.write("domains/order/pkg/parse.py", "from .. import worker\n");
    variant.write(
        "domains/billing/src/main.rs",
        r#"use std::fs;
use atelier_sdk::AtelierDomain;
async fn record(domain: AtelierDomain) {
    let _ = domain.write_vfs("billing/report", b"data").await;
    let config = fs::read("settings.json");
    let _ = billing::File::open("monthly report");
}
"#,
    );

    for skipped in [
        "sdk",
        "tests",
        "dist",
        "target",
        "node_modules",
        "tmp",
        ".hidden",
    ] {
        variant.write(&format!("domains/catalog/{skipped}/bad.js"), "const = ;");
    }
    variant.write("domains/catalog/atelier_sdk.js", "const = ;");
    variant.write("domains/catalog/routes.spec.mjs", "const = ;");
    variant.write("domains/catalog/contract.ts", "const order: Order = ;");

    let output = variant.check("domains");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("files=9"), "{stdout}");
    assert!(stdout.contains("PASSED"), "{stdout}");
}

#[test]
fn source_check_reports_preserved_rules_and_literal_lines() {
    let variant = Variant::new();
    variant.write(
        "domains/catalog/handler.mjs",
        r#"import 'node:sqlite';
export { order } from '../other/private.js';
export * from './local/../../other/private.js';
const later = import(`../other/lazy.js`);
import { rename as move, writeFile } from 'node:fs/promises';
await writeFile(
  'orders.json', 'ordinary business data');
await move('vfs://incoming/order.json', 'orders.json');
const pipe = process.env['ATELIER_IPC_' + 'IN']; // computed at runtime
const source = process.env.ATELIER_IPC_OUT;
const { ATELIER_IPC_HANDLE_MODE: mode } = process.env;
delete process.env['ATELIER_IPC_PIPE'];
"#,
    );
    variant.write(
        "domains/catalog/native.cjs",
        r#"const db = require (
 'better-sqlite3'
);
const env = require('node:process').env;
const source = env['ATELIER_IPC_READ_FD'];
const fs = require('node:fs');
const asset = fs.readFileSync('logo.png');
const internal = module.require('../other/private.cjs');
"#,
    );
    variant.write(
        "domains/order/worker.py",
        r#"from ..billing import private
from sqlite3 import connect
import os
from pathlib import Path
key = os.environ[b"ATELIER_IPC_PIPE"]
os.putenv("ATELIER_IPC_HANDLE_MODE", "0")
with open(
    file="orders.json", mode="w"
) as report:
    report.write("order data")
Path("orders.json").read_text(encoding="utf-8")
os.rename("vfs://incoming/order.json", "orders.json")
from os import environ as settings, getenv as setting
pipe = settings["ATELIER_IPC_OUT"]
out = setting("ATELIER_IPC_READ_FD")
"#,
    );
    variant.write(
        "domains/order/asset.py",
        "import sqlite3\nopen('logo.png')\n",
    );
    variant.write(
        "domains/billing/src/main.rs",
        r#"use std::fs::{self as disk, File};
use rusqlite::Connection;
fn record() {
    let _ = env!("ATELIER_IPC_OUT", "missing endpoint");
    let _ = include_str!("../../other/private.txt",);
    let _ = disk::rename("in.json", "out.json");
    let _ = File::options().write(true).open("vfs://billing/report");
}
"#,
    );

    let output = variant.check("domains");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let expected = [
        ("handler.mjs", "M4", &[1, 2, 3, 4][..]),
        ("handler.mjs", "M5", &[10, 11, 12]),
        ("native.cjs", "M4", &[2, 8]),
        ("native.cjs", "M5", &[5]),
        ("worker.py", "M4", &[1, 2]),
        ("worker.py", "M5", &[5, 6, 14, 15]),
        ("asset.py", "M4", &[1]),
        ("main.rs", "M4", &[2, 5]),
        ("main.rs", "M5", &[4]),
    ];
    for (file, rule, lines) in expected {
        for line in lines {
            location(&stderr, rule, file, *line);
        }
    }
    assert!(!stderr.contains("[C4]"), "{stderr}");
    // Rust de-duplicates the two literal arguments on the same line.
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("  - ["))
            .count(),
        expected
            .iter()
            .map(|(_, _, lines)| lines.len())
            .sum::<usize>(),
        "{stderr}"
    );
}

#[test]
fn source_check_reports_parse_errors_in_all_supported_languages() {
    let variant = Variant::new();
    variant.write("domains/orders/broken.mjs", "// α\r\nconst value = ;\r\n");
    variant.write("domains/orders/broken.py", "# α\nreturn = 2\n");
    variant.write("domains/orders/broken.rs", "// α\nfn broken(\n");
    variant.write(
        "domains/orders/wrong_mode.cjs",
        "export const result = 2;\n",
    );

    variant.write("domains/orders/broken.go", "package orders\nfunc broken(\n");
    variant.write("domains/orders/broken.c", "int broken( {\n");
    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for (file, line) in [
        ("broken.mjs", 2),
        ("broken.py", 2),
        ("broken.rs", 2),
        ("wrong_mode.cjs", 1),
        ("broken.go", 2),
        ("broken.c", 1),
    ] {
        location(&stderr, "M6", file, line);
    }
    for language in ["JavaScript", "Python", "Rust", "Go", "C"] {
        assert!(
            stderr.contains(&format!("{language} parse error")),
            "{stderr}"
        );
    }
}

#[test]
fn source_check_go_c_uses_real_trees_and_domain_source_roots() {
    let variant = Variant::new();
    variant.write("domains/orders/go.mod", r#"module example.com/orders
go 1.23
require example.com/public v1.0.0
replace example.com/public => ../../shared
"#);
    variant.write("domains/other/go.mod", "module example.com/other\ngo 1.23\n");
    variant.write("domains/orders/internal/local.h", "int local(void);\n");
    variant.write("domains/other/private.h", "int private(void);\n");
    variant.write("shared/atelier.h", "int atelier_version(void);\n");
    variant.write("domains/orders/src/worker.go", r#"package worker
import (
    system "os"
    _ "example.com/orders/internal"
    _ "example.com/public"
)
func worker() {
    _ = system.Getenv("PATH")
    // system.Getenv("ATELIER_IPC_IN")
    _ = "ATELIER_IPC_OUT"
    _, _ = system.Open("relative/file")
}
func display(system interface{ Getenv(string) string }) {
    _ = system.Getenv("ATELIER_IPC_IN")
}
"#);
    variant.write("domains/orders/src/native.c", r#"#include "../internal/local.h"
#include "../../../shared/atelier.h"
#include <stdlib.h>
#include <stdio.h>
/* #include "../other/private.h" */
void process(void) {
    const char *text = "getenv(\"ATELIER_IPC_OUT\")";
    getenv("PATH");
    fopen("relative/file", "rb");
}
"#);
    variant.write("domains/orders/src/ignore_test.go", "not Go source");
    variant.write("domains/orders/tests/broken.c", "not C source");
    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("files=4"));

    variant.write("domains/orders/go.mod", r#"module example.com/orders
go 1.23
require example.com/other v1.0.0
replace example.com/alias => ../other
"#);
    variant.write("domains/orders/src/worker.go", r#"package worker
import (
    system "os"
    db "database/sql"
    _ "modernc.org/sqlite"
    _ "example.com/other/private"
    _ "example.com/alias/private"
)
func worker() {
    _ = system.Getenv(`ATELIER_IPC_OUT`)
    _, _ = db.Open("sqlite3", "kernel.db")
}
"#);
    variant.write("domains/orders/src/native.c", r#"#include "../../other/private.h"
#include <sqlite3.h>
#include <stdlib.h>
void process(void) {
    getenv("ATELIER_IPC_IN");
    sqlite3_open("kernel.db", 0);
    GetEnvironmentVariableW(L"ATELIER_IPC_OUT", 0, 0);
}
"#);
    variant.write("domains/orders/internal/private_access.h", "#include \"../../other/private.h\"\n");
    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(1), "{}", String::from_utf8_lossy(&output.stderr));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for (file, rule, lines) in [
        ("go.mod", "M4", &[3, 4][..]),
        ("worker.go", "M4", &[5, 6, 7, 11]),
        ("worker.go", "M5", &[10]),
        ("native.c", "M4", &[1, 2, 6]),
        ("native.c", "M5", &[5, 7]),
        ("private_access.h", "M4", &[1]),
    ] {
        for line in lines { location(&stderr, rule, file, *line); }
    }
    assert!(!stderr.contains("[C4]"), "{stderr}");
    assert_eq!(stderr.lines().filter(|line| line.starts_with("  - [")).count(), 13, "{stderr}");
}

#[test]
fn source_check_file_apis_have_no_c4_source_gate_in_five_languages() {
    let variant = Variant::new();
    variant.write("domains/demo/demo.py", "with open('vfs://file') as f: pass\n");
    variant.write("domains/demo/demo.mjs", "import fs from 'node:fs'; fs.readFileSync('vfs://file');\n");
    variant.write("domains/demo/demo.rs", "fn main(){ let _=std::fs::read(\"vfs://file\"); }");
    variant.write("domains/demo/demo.go", "package demo\nimport \"os\"\nfunc read(){ _,_ = os.Open(\"vfs://file\") }\n");
    variant.write("domains/demo/demo.c", "#include <stdio.h>\nvoid read(void) { fopen(\"vfs://file\", \"rb\"); }\n");
    let output = variant.check("domains/demo");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("files=5"));
}

#[test]
fn source_check_recognizes_current_public_abi_header_and_cgo_preamble() {
    let variant = Variant::new();
    variant.write("domains/orders/atelier.h", include_str!("../../../client/include/atelier.h"));
    variant.write("domains/other/private.h", "int private(void);\n");
    variant.write("domains/orders/native.go", r#"package orders
/*
#cgo CFLAGS: -I.
#include "atelier.h"
#include <stdlib.h>
*/
import "C"
func open() { _ = C.atelier_version() }
"#);
    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    variant.write("domains/orders/native.go", r#"package orders
/*
#cgo CFLAGS: -I.
#include "../other/private.h"
#include <sqlite3.h>
*/
import "C"
func open() {}
"#);
    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    location(&stderr, "M4", "native.go", 4);
    location(&stderr, "M4", "native.go", 5);
}
