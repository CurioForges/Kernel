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
        ("C4", &[12]),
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
        5,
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
    location(&stderr, "C4", "storage.cjs", 2);
    location(&stderr, "M5", "storage.cjs", 4);
    location(&stderr, "C4", "storage.rs", 7);
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("  - ["))
            .count(),
        3,
        "{stderr}"
    );
}

#[test]
fn source_check_resolves_rust_pattern_bindings_only_where_visible() {
    let variant = Variant::new();
    let dashboard = r#"#![allow(dead_code, unused_imports, non_upper_case_globals)]
use std::fs::remove_file as erase;

type Callback = fn(&str) -> bool;
fn confirm(card: &str) -> bool { !card.is_empty() }

fn dashboard(callback: Option<Callback>) {
    let on_click = |erase: fn(&str)| erase("archive-card");
    let _ = on_click;

    match callback {
        Some(erase) if erase("guard-card") => { erase("selected-card"); }
        _ => {}
    }

    for (erase, name) in callback.into_iter().map(|handler| (handler, "list-card")) {
        erase(name);
        erase("list-card");
    }

    if let Some(erase) = callback && erase("confirm-card") {
        erase("confirmed-card");
    }
    let mut pending = callback;
    while let Some(erase) = pending.take() && erase("pending-card") {
        erase("updated-card");
    }

    {
        const erase: Callback = confirm;
        erase("saved-card");
    }
    {
        static erase: Callback = confirm;
        erase("quick-action-card");
    }
}

struct Dashboard;
impl Dashboard {
    fn click(&self, (erase,): (Callback,)) { erase("archive-card"); }
}
trait DashboardEvents {
    fn click(&self, erase: Callback) { erase("menu-card"); }
}
"#;

    variant.write("orders/dashboard.rs", dashboard);
    let output = variant.check("orders/dashboard.rs");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let native = r#"#![allow(dead_code)]
use std::fs::remove_file as erase;
type Callback = fn(&str) -> bool;

fn report(callback: Option<Callback>) {
    let _ = |erase: Callback| erase("vfs://closure-action");
    let _ = erase("vfs://after-closure");

    match { let _ = erase("vfs://match-scrutinee"); callback } {
        Some(erase) if erase("vfs://match-guard") => { erase("vfs://match-action"); }
        _ => { let _ = erase("vfs://other-arm"); }
    }

    for erase in { let _ = erase("vfs://for-iterator"); callback.into_iter() } {
        erase("vfs://for-action");
    }
    if let Some(erase) = { let _ = erase("vfs://if-scrutinee"); callback } && erase("vfs://if-guard") {
        erase("vfs://if-action");
    } else {
        let _ = erase("vfs://else-action");
    }
    while let Some(erase) = { let _ = erase("vfs://while-scrutinee"); callback } && erase("vfs://while-guard") {
        erase("vfs://while-action");
        break;
    }
    let _ = erase("vfs://after-while");

    let Some(erase) = callback else { let _ = erase("vfs://let-else"); return; };
    erase("vfs://let-action");
    let _ = std::fs::remove_file("vfs://explicit-path");
}

struct Report;
impl Report {
    fn action(&self, erase: Callback) { erase("vfs://method-action"); }
    fn clean(&self) { let _ = erase("vfs://other-method"); }
}
"#;

    variant.write("orders/native.rs", native);
    let output = variant.check("orders/native.rs");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    let expected = [
        "after-closure",
        "match-scrutinee",
        "other-arm",
        "for-iterator",
        "if-scrutinee",
        "else-action",
        "while-scrutinee",
        "after-while",
        "let-else",
        "explicit-path",
        "other-method",
    ];
    for path in expected {
        let line = native.lines().position(|line| line.contains(path)).unwrap() + 1;
        location(&stderr, "C4", "native.rs", line);
    }
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("  - ["))
            .count(),
        expected.len(),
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
disk.readFileSync('settings.json'); // native-file: packaged static config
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
        "domains/catalog/.atelier-c4-native",
        "# packaged resources\nassets/**\n",
    );
    variant.write(
        "domains/order/worker.py",
        r#"from atelier_sdk import AtelierDomain
from pathlib import Path
# os.getenv("ATELIER_IPC_IN")
docs = '''open("scratch"); os.environ["ATELIER_IPC_OUT"]'''
with open(file="orders/report", mode="w") as report:
    report.write(docs)
with open("settings.json") as config:  # native-file: packaged static config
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
    let config = fs::read("settings.json"); // native-file: packaged static config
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
fn source_check_reports_rules_and_literal_lines_in_all_three_languages() {
    let variant = Variant::new();
    variant.write(
        "domains/catalog/handler.mjs",
        r#"import 'node:sqlite';
export { order } from '../other/private.js';
export * from './local/../../other/private.js';
const later = import(`../other/lazy.js`);
import { rename as move, writeFile } from 'node:fs/promises';
await writeFile(
  'orders.json', 'native-file: this is data');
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
const source = env['ATELIER_IPC_READ_FD']; // native-file: unrelated C4 declaration
const fs = require('node:fs');
const asset = fs.readFileSync('logo.png');
const internal = module.require('../other/private.cjs');
"#,
    );
    variant.write("domains/catalog/.atelier-c4-native", "native.cjs\n");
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
    report.write("native-file: order")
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
    variant.write("domains/order/.atelier-c4-native", "asset.py\n");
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
        ("handler.mjs", "C4", &[8]),
        ("handler.mjs", "M5", &[10, 11, 12]),
        ("native.cjs", "M4", &[2, 8]),
        ("native.cjs", "M5", &[5]),
        ("worker.py", "M4", &[1, 2]),
        ("worker.py", "M5", &[5, 6, 14, 15]),
        ("worker.py", "C4", &[12]),
        ("asset.py", "M4", &[1]),
        ("main.rs", "M4", &[2, 5]),
        ("main.rs", "M5", &[4]),
        ("main.rs", "C4", &[7]),
    ];
    for (file, rule, lines) in expected {
        for line in lines {
            location(&stderr, rule, file, *line);
        }
    }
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
fn source_check_reports_parse_errors_even_in_declared_native_files() {
    let variant = Variant::new();
    variant.write(
        "domains/orders/.atelier-c4-native",
        "broken.mjs\nbroken.py\n",
    );
    variant.write("domains/orders/broken.mjs", "// α\r\nconst value = ;\r\n");
    variant.write("domains/orders/broken.py", "# α\nreturn = 2\n");
    variant.write("domains/orders/broken.rs", "// α\nfn broken(\n");
    variant.write(
        "domains/orders/wrong_mode.cjs",
        "export const result = 2;\n",
    );

    let output = variant.check("domains/orders");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    for (file, line) in [
        ("broken.mjs", 2),
        ("broken.py", 2),
        ("broken.rs", 2),
        ("wrong_mode.cjs", 1),
    ] {
        location(&stderr, "M6", file, line);
    }
    for language in ["JavaScript", "Python", "Rust"] {
        assert!(
            stderr.contains(&format!("{language} parse error")),
            "{stderr}"
        );
    }
}
