use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::services::ledger::{
    AUDIT_COLUMNS, AUDIT_TABLE, KERNEL_LEDGER_COLUMNS, KERNEL_LEDGER_TABLE,
};
use crate::services::storage::{DOMAIN_TABLE_COLUMNS, verify_sqlite_table_columns};
use crate::supervisor::{assembly, DomainProcessSpec};

#[path = "js_discipline.rs"]
mod js_discipline;
#[path = "python_discipline.rs"]
mod python_discipline;
#[path = "rust_discipline.rs"]
mod rust_discipline;

/// Single machine-constitution violation detected by `check_constitution`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstitutionViolation {
    /// Constitutional rule code (`"M1"`, `"M4"`, `"M5"`, `"M6"`, `"M7"`).
    pub rule: String,
    /// Relative or absolute file/table location where the violation occurred.
    pub location: String,
    /// Human-readable diagnostic description.
    pub detail: String,
}

impl std::fmt::Display for ConstitutionViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}: {}", self.rule, self.location, self.detail)
    }
}

/// Complete report returned by `check_constitution`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConstitutionReport {
    pub target: String,
    pub checked_configs: usize,
    pub checked_files: usize,
    pub checked_tables: usize,
    pub violations: Vec<ConstitutionViolation>,
}

impl ConstitutionReport {
    pub fn is_ok(&self) -> bool {
        self.violations.is_empty()
    }
}

/// Checks a source tree or a single domain process specification without starting an instance.
pub fn check_constitution(target: impl AsRef<Path>) -> ConstitutionReport {
    check_constitution_with_db(target, None)
}

pub fn check_constitution_with_db(
    target: impl AsRef<Path>,
    db: Option<&Path>,
) -> ConstitutionReport {
    let target_path = target.as_ref();
    let mut report = ConstitutionReport {
        target: target_path.display().to_string(),
        ..Default::default()
    };

    if !target_path.exists() {
        report.violations.push(ConstitutionViolation {
            rule: "M6".to_string(),
            location: target_path.display().to_string(),
            detail: "target path does not exist".to_string(),
        });
        return report;
    }

    let mut files_to_scan = BTreeSet::new();

    if target_path.is_file() {
        let is_json = target_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        if is_json {
            check_spec_file(target_path, &mut report, &mut files_to_scan);
        } else {
            files_to_scan.insert(target_path.to_path_buf());
        }
    } else if target_path.is_dir() {
        collect_domain_source_files(target_path, &mut files_to_scan);
    }

    for file_path in files_to_scan {
        scan_domain_source_file(&file_path, &mut report);
    }

    if let Some(db) = db.filter(|db| db.exists()) {
        check_sqlite_schema_drift(db, &mut report);
    }
    report
}

fn check_spec_file(
    path: &Path,
    report: &mut ConstitutionReport,
    files_to_scan: &mut BTreeSet<PathBuf>,
) {
    report.checked_configs += 1;
    let location = path.display().to_string();
    let spec = fs::read_to_string(path).ok()
        .and_then(|raw| serde_json::from_str::<DomainProcessSpec>(&raw).ok());
    let Some(spec) = spec else {
        report.violations.push(ConstitutionViolation {
            rule: "M6".into(), location, detail: "expected a readable domain process specification".into(),
        });
        return;
    };
    if let Err(detail) = spec.validate() {
        let rule = if detail.starts_with("[M1]") { "M1" } else { "M6" };
        report.violations.push(ConstitutionViolation { rule: rule.into(), location, detail });
        return;
    }
    let work_dir = Path::new(".");

        let mut skip_next = false;
        for arg in &spec.args {
            if skip_next {
                skip_next = false;
                continue;
            }
            // `--import <module>` / `--require <module>` 的值是模块标识符，不是入口脚本。
            if arg == "--import" || arg == "--require" || arg == "-r" || arg == "--loader" {
                skip_next = true;
                continue;
            }
            if arg.starts_with('-') {
                continue;
            }
            let is_script = arg.ends_with(".py")
                || arg.ends_with(".js")
                || arg.ends_with(".mjs")
                || arg.ends_with(".cjs")
                || arg.ends_with(".sh");
            if is_script {
                let script_path = if Path::new(arg).is_absolute() {
                    PathBuf::from(arg)
                } else {
                    work_dir.join(arg)
                };
                if !script_path.is_file() {
                    report.violations.push(ConstitutionViolation {
                        rule: "M6".to_string(),
                        location: format!("{} (domain '{}')", location, spec.domain_id),
                        detail: format!("entry script '{}' does not exist", script_path.display()),
                    });
                } else {
                    files_to_scan.insert(script_path);
                }
            }
        }
}

fn check_sqlite_schema_drift(db_path: &Path, report: &mut ConstitutionReport) {
    let conn = match Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => conn,
        Err(error) => {
            report.violations.push(ConstitutionViolation {
                rule: "M7".into(), location: db_path.display().to_string(), detail: error.to_string(),
            });
            return;
        }
    };
    let report_table = |table: &str, result: Result<(), crate::StorageError>| {
        report.checked_tables += 1;
        if let Err(error) = result {
            report.violations.push(ConstitutionViolation {
                rule: "M7".into(), location: format!("{}::{table}", db_path.display()),
                detail: error.to_string(),
            });
        }
        Ok(())
    };
    if let Err(error) = check_existing_sqlite_structure(&conn, report_table) {
        report.violations.push(ConstitutionViolation {
            rule: "M7".into(), location: db_path.display().to_string(), detail: error.to_string(),
        });
    }

    // M7 行级：坏行必须显式暴露，不能被静默重解释。
    // 启动路径只校验在途行；这里补上历史行，使 `--check` 成为唯一的全量校验入口，
    // 而日常启动不必遍历全部历史（C3:54：历史按需读取）。
    if let Err(err) = crate::services::ledger::verify_row_integrity(&conn) {
        report.violations.push(ConstitutionViolation {
            rule: "M7".to_string(),
            location: format!("{}::rows", db_path.display()),
            detail: err.to_string(),
        });
    }
    if let Err(error) = check_sharded_sqlite(db_path, true) {
        report.violations.push(ConstitutionViolation {
            rule: "M7".into(), location: db_path.display().to_string(), detail: error.to_string(),
        });
    }
}

pub(crate) fn check_sharded_sqlite(db_path: &Path, rows: bool) -> Result<(), crate::StorageError> {
    use crate::services::daily::{Files, service_dir};

    let inspect = |path: &Path, receipts: bool| -> Result<(), crate::StorageError> {
        let flags = if rows { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE };
        let db = Connection::open_with_flags(path, flags)?;
        if receipts {
            let present: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='audit')", [], |row| row.get(0),
            )?;
            if present {
                let mut columns = AUDIT_COLUMNS.to_vec();
                columns.push("settled_at");
                verify_sqlite_table_columns(&db, AUDIT_TABLE, &columns)?;
            }
        } else {
            check_existing_sqlite_structure(&db, |_, result| result)?;
        }
        if rows && receipts {
            crate::services::ledger::verify_row_integrity(&db)?;
        }
        Ok(())
    };

    for service in ["business", "logs", "receipts"] {
        let directory = service_dir(db_path, service);
        if !directory.try_exists()? {
            continue;
        }
        let files = Files::open(directory.clone())?;
        for &day in &files.days {
            inspect(&files.path(day)?, service == "receipts")?;
        }
        let catalog = match service {
            "business" => directory.join("permanent.sqlite"),
            "logs" => directory.join("history.sqlite"),
            _ => continue,
        };
        if catalog.try_exists()? {
            inspect(&catalog, false)?;
        }
        if service == "logs" {
            crate::services::logs::log_spool::check_existing_structure(&catalog)?;
        }
    }
    Ok(())
}

/// Shared M7 structure checks. Inspecting existing tables makes no logical writes.
pub(crate) fn check_existing_sqlite_structure(
    conn: &Connection,
    mut report: impl FnMut(&str, Result<(), crate::StorageError>) -> Result<(), crate::StorageError>,
) -> Result<(), crate::StorageError> {
    use crate::services::storage::associations;

    let exists = |table: &str| conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1 COLLATE NOCASE)",
        [table], |row| row.get::<_, bool>(0),
    );
    let known_tables = [
        (assembly::TABLE, assembly::COLUMNS),
        (AUDIT_TABLE, AUDIT_COLUMNS),
        ("kernel_outbox", crate::services::outbox::OUTBOX_COLUMNS),
        ("kernel_log_import", crate::services::logs::log_spool::CURSOR_COLUMNS),
        (crate::services::logs::logging::LOGS_TABLE, crate::services::logs::logging::LOG_COLUMNS),
        (KERNEL_LEDGER_TABLE, KERNEL_LEDGER_COLUMNS),
        ("storage_tmp", &["table_name", "record_id", "day", "activity"]),
    ];
    for (table, columns) in known_tables {
        if exists(table)? {
            report(table, verify_sqlite_table_columns(conn, table, columns))?;
        }
    }
    if associations::schema_present(conn)? {
        for (table, columns) in associations::TABLES {
            report(table, verify_sqlite_table_columns(conn, table, columns))?;
        }
    }

    let mut query = conn.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND lower(substr(name,1,6))='store_'")?;
    for table in query.query_map([], |row| row.get::<_, String>(0))? {
        let table = table?;
        if table.get(6..).is_some_and(DomainProcessSpec::valid_id) {
            report(&table, verify_sqlite_table_columns(conn, &table, DOMAIN_TABLE_COLUMNS))?;
        }
    }
    Ok(())
}

fn collect_domain_source_files(dir: &Path, out: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.')
            || matches!(
                name,
                "__pycache__" | "node_modules" | "target" | "dist" | "sdk" | "tests" | "tmp"
            )
        {
            continue;
        }
        if path.is_dir() {
            collect_domain_source_files(&path, out);
        } else if path.is_file() {
            if matches!(name, "atelier_sdk.py" | "atelier_sdk.js") {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if matches!(ext, "py" | "js" | "mjs" | "cjs" | "rs") {
                out.insert(path);
            }
        }
    }
}

fn find_domain_root(file_path: &Path) -> PathBuf {
    for ancestor in file_path.ancestors() {
        if let Some(parent) = ancestor.parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("domains") {
                return ancestor.to_path_buf();
            }
        }
    }
    // A standalone Rust domain can be checked outside a variant's domains/ tree.
    if file_path.extension().is_some_and(|ext| ext == "rs") {
        if let Some(crate_root) = file_path
            .ancestors()
            .skip(1)
            .find(|path| path.join("Cargo.toml").is_file())
        {
            return crate_root.to_path_buf();
        }
    }
    file_path.parent().unwrap_or(file_path).to_path_buf()
}

fn compute_directory_depth(file_path: &Path, domain_root: &Path) -> usize {
    if domain_root.is_file() {
        return 0;
    }
    let Some(file_dir) = file_path.parent() else {
        return 0;
    };
    if let Ok(rel) = file_dir.strip_prefix(domain_root) {
        rel.components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
            .count()
    } else {
        0
    }
}

/// 测试夹具 / 引擎内部工具：不是业务文件操作，不参与 C4 门禁。
fn is_test_source(path: &Path, file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if lower.starts_with("test_")
        || lower.ends_with("_test.py")
        || lower.ends_with(".test.mjs")
        || lower.ends_with(".test.js")
        || lower.ends_with(".spec.mjs")
        || lower.ends_with(".spec.js")
    {
        return true;
    }
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        s == "tests" || s == "test" || s == "cli_tests"
    })
}

/// 读取域根下的 `.atelier-c4-native` 声明式豁免清单（每行一个路径模式，`#` 注释）。
fn native_manifest(domain_root: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(domain_root.join(".atelier-c4-native")) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.trim_start_matches("./").to_string())
        .collect()
}

/// 支持 `dir/**`（目录前缀）、`*`（子串通配）与精确相对路径。
fn matches_native(pattern: &str, relative: &str) -> bool {
    if let Some(dir) = pattern.strip_suffix("/**") {
        return relative == dir || relative.starts_with(&format!("{dir}/"));
    }
    if pattern.contains('*') {
        let mut cursor = 0;
        for (index, part) in pattern.split('*').enumerate() {
            if part.is_empty() {
                continue;
            }
            let Some(found) = relative[cursor..].find(part) else {
                return false;
            };
            if index == 0 && found != 0 {
                return false;
            }
            cursor += found + part.len();
        }
        return true;
    }
    relative == pattern
}

fn scan_domain_source_file(path: &Path, report: &mut ConstitutionReport) {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if matches!(file_name, "atelier_sdk.py" | "atelier_sdk.js") {
        return;
    }
    // 测试夹具与引擎内部工具不是业务文件操作，不纳入 C4 静态门禁。
    if is_test_source(path, file_name) {
        return;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(ext, "py" | "js" | "mjs" | "cjs" | "rs") {
        return;
    }
    report.checked_files += 1;
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            report.source_issue(
                path,
                1,
                "M6",
                format!("could not read domain source: {error}"),
            );
            return;
        }
    };

    let domain_root = find_domain_root(path);
    let relative = path
        .strip_prefix(&domain_root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let native = native_manifest(&domain_root)
        .iter()
        .any(|pattern| matches_native(pattern, &relative));
    if ext == "rs" {
        rust_discipline::scan(path, &domain_root, &source, native, report);
        return;
    }

    let depth = compute_directory_depth(path, &domain_root);
    let mut check = SourceCheck::new(path, &source, native, report);
    match ext {
        "py" => python_discipline::scan(&mut check, depth),
        _ => js_discipline::scan(&mut check, depth, ext),
    }
}

impl ConstitutionReport {
    fn source_issue(&mut self, path: &Path, line: usize, rule: &str, detail: impl Into<String>) {
        self.violations.push(ConstitutionViolation {
            rule: rule.into(),
            location: format!("{}:{line}", path.display()),
            detail: detail.into(),
        });
    }
}

fn private_ipc_key(key: &str) -> bool {
    key.starts_with(IPC_KEY_PREFIX)
}

const IPC_KEY_PREFIX: &str = "ATELIER_IPC_";
const PRIVATE_IPC_DETAIL: &str =
    "dedicated IPC environment is SDK-private; use the AtelierDomain SDK";

struct SourceCheck<'a> {
    path: &'a Path,
    source: &'a str,
    report: &'a mut ConstitutionReport,
    line_starts: Vec<usize>,
    native_file: bool,
    native_lines: BTreeSet<usize>,
}

impl<'a> SourceCheck<'a> {
    fn new(
        path: &'a Path,
        source: &'a str,
        native_file: bool,
        report: &'a mut ConstitutionReport,
    ) -> Self {
        let bytes = source.as_bytes();
        let is_js = path.extension().is_some_and(|ext| ext != "py");
        let line_starts = std::iter::once(0)
            .chain(source.char_indices().filter_map(|(i, ch)| match ch {
                '\n' => Some(i + 1),
                '\r' if bytes.get(i + 1) != Some(&b'\n') => Some(i + 1),
                '\u{2028}' | '\u{2029}' if is_js => Some(i + ch.len_utf8()),
                _ => None,
            }))
            .collect();
        Self {
            path,
            source,
            report,
            line_starts,
            native_file,
            native_lines: BTreeSet::new(),
        }
    }

    fn line(&self, offset: u32) -> usize {
        self.line_starts
            .partition_point(|&start| start <= offset as usize)
    }

    fn native_comment(&mut self, start: u32, end: u32) {
        let first = self.line(start);
        let last = self.line(end);
        for line in first..=last {
            let from = self.line_starts[line - 1].max(start as usize);
            let to = self
                .line_starts
                .get(line)
                .copied()
                .unwrap_or(self.source.len())
                .min(end as usize);
            if self.source[from..to].contains("native-file:") {
                self.native_lines.insert(line);
            }
        }
    }

    fn issue(&mut self, offset: u32, rule: &str, detail: impl Into<String>) {
        self.report
            .source_issue(self.path, self.line(offset), rule, detail);
    }

    fn file_operation(&mut self, call: u32, argument: u32, operation: &str, path: &str) {
        if !self.native_file
            && !self.native_lines.contains(&self.line(call))
            && !self.native_lines.contains(&self.line(argument))
            && path.starts_with("vfs://")
        {
            self.issue(argument, "C4", format!(
                "file operation {operation} uses a removed vfs:// hook. Open the relative access_path or write a relative TMP"
            ));
        }
    }
}
