use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use super::causal::Period;
use super::history_groups::{self, LogGroupListing, LogGroupPage};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Duration;

use parking_lot::Mutex;
use rusqlite::Connection;
use serde::Serialize;

use crate::services::database::{DatabaseOwner, acquire_database_owner, acquire_writer};
use crate::services::storage::StorageError;
use crate::core::protocol::{LogRecord, ProgressState, now_secs_f64};

pub const LOGS_TABLE: &str = "hub_logs";
pub(crate) const LOG_COLUMNS: &[&str] = &[
    "id", "ts", "level", "layer", "component", "message", "phase", "source_domain",
    "lifecycle", "causal",
];

pub const LOG_PAGE_MAX_ROWS: usize = 2000;
pub const LOG_PAGE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Stateless history selector. Cursor IDs refer to one database and unchanged filters.
#[derive(Debug)]
pub struct LogQuery<'a> {
    pub limit: usize,
    pub before_id: Option<i64>,
    /// Select records without a retained causal group identity.
    pub ungrouped_only: bool,
    pub level: Option<&'a str>,
    pub layer: Option<&'a str>,
    pub component: Option<&'a str>,
    pub phase: Option<&'a str>,
    pub since_ts: Option<f64>,
    pub source_domain: Option<&'a str>,
    pub message_id: Option<&'a str>,
    pub logical_id: Option<&'a str>,
    pub period_instance: Option<i64>,
    pub source_route: Option<&'a str>,
    pub producer_route: Option<&'a str>,
    pub status: Option<&'a str>,
    pub source_generation: Option<i64>,
    pub producer_generation: Option<i64>,
    pub execution_generation: Option<i64>,
    pub until_ts: Option<f64>,
    pub operation_id: Option<&'a str>,
    /// 关键词：对 message 做大小写无关的包含匹配（%/_/\\ 自动转义）。
    pub keyword: Option<&'a str>,
}
impl Default for LogQuery<'_> {
    fn default() -> Self {
        Self {
            limit: 200,
            before_id: None,
            ungrouped_only: false,
            level: None,
            layer: None,
            component: None,
            phase: None,
            since_ts: None,
            source_domain: None,
            message_id: None,
            logical_id: None,
            period_instance: None,
            source_route: None,
            producer_route: None,
            status: None,
            source_generation: None,
            producer_generation: None,
            execution_generation: None,
            until_ts: None,
            operation_id: None,
            keyword: None,
        }
    }
}
impl<'a> LogQuery<'a> {
    pub fn from_params(params: &'a serde_json::Value) -> Result<Self, StorageError> {
        let invalid =
            |name| StorageError::InvalidLogQuery(format!("{name} must be a positive integer"));
        let limit = match params.get("limit") {
            None => 200,
            Some(value) => value
                .as_u64()
                .filter(|n| *n > 0)
                .ok_or_else(|| invalid("limit"))?
                .min(LOG_PAGE_MAX_ROWS as u64) as usize,
        };
        let before_id = match params.get("before_id") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(
                value
                    .as_i64()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| invalid("before_id"))?,
            ),
        };
        let since_ts = match params.get("since_ts") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(value.as_f64().filter(|n| n.is_finite()).ok_or_else(|| {
                StorageError::InvalidLogQuery("since_ts must be a finite number".into())
            })?),
        };
        let string = |name| match params.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value.as_str().filter(|text| !text.is_empty()).map(Some).ok_or_else(|| {
                StorageError::InvalidLogQuery(format!("{name} must be a nonempty string"))
            }),
        };
        let positive = |name| match params.get(name) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value.as_i64().filter(|id| *id > 0).map(Some).ok_or_else(|| invalid(name)),
        };
        let until_ts = match params.get("until_ts") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(value.as_f64().filter(|ts| ts.is_finite()).ok_or_else(|| {
                StorageError::InvalidLogQuery("until_ts must be a finite number".into())
            })?),
        };
        let ungrouped_only = match params.get("ungrouped_only") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| {
                StorageError::InvalidLogQuery("ungrouped_only must be a boolean".into())
            })?,
        };
        Ok(Self {
            ungrouped_only,
            message_id: string("message_id")?,
            logical_id: string("logical_id")?,
            period_instance: positive("period_instance")?,
            source_route: string("source_route")?,
            producer_route: string("producer_route")?,
            status: string("status")?,
            source_generation: positive("source_generation")?,
            producer_generation: positive("producer_generation")?,
            execution_generation: positive("execution_generation")?,
            until_ts,
            limit,
            before_id,
            since_ts,
            level: params.get("level").and_then(serde_json::Value::as_str),
            layer: params.get("layer").and_then(serde_json::Value::as_str),
            component: params.get("component").and_then(serde_json::Value::as_str),
            phase: params.get("phase").and_then(serde_json::Value::as_str),
            source_domain: params
                .get("domain_id")
                .or_else(|| params.get("domain"))
                .or_else(|| params.get("source_domain"))
                .and_then(serde_json::Value::as_str),
            operation_id: match params.get("operation_id") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(value.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
                    StorageError::InvalidLogQuery("operation_id must be a nonempty string".into())
                })?),
            },
            keyword: params
                .get("keyword")
                .or_else(|| params.get("query"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty()),
        })
    }

    pub(super) fn page_limit(&self) -> Result<usize, StorageError> {
        if self.limit == 0
            || self.before_id.is_some_and(|id| id <= 0)
            || self.since_ts.is_some_and(|ts| !ts.is_finite()) || self.until_ts.is_some_and(|ts| !ts.is_finite())
        {
            return Err(StorageError::InvalidLogQuery(
                "invalid limit, before_id or since_ts".into(),
            ));
        }
        Ok(self.limit.min(LOG_PAGE_MAX_ROWS))
    }

    pub(super) fn history_predicate(
        &self,
        retention: Option<f64>,
        group_id: Option<&str>,
    ) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
        let LogQuery {
            level,
            layer,
            component,
            phase,
            since_ts,
            source_domain,
            operation_id,
            keyword,
            message_id,
            logical_id,
            period_instance,
            source_route,
            producer_route,
            status,
            source_generation,
            producer_generation,
            execution_generation,
            until_ts,
            ..
        } = *self;
        let mut sql = String::from("1=1");
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(cutoff) = retention {
            sql.push_str(" AND ts > ?");
            params_vec.push(Box::new(cutoff));
        }
        if message_id.is_none() && logical_id.is_none() && period_instance.is_none()
            && source_route.is_none() && producer_route.is_none() && status.is_none()
            && source_generation.is_none() && producer_generation.is_none()
            && execution_generation.is_none()
        {
            sql.push_str(" AND (causal IS NULL OR json_extract(causal,'$.event') IN ('log','progress_terminal'))");
        }

        if let Some(lvl) = level {
            if !lvl.is_empty() {
                // 写入侧保留原始大小写（SDK 通常写 info/warn/error），筛选必须大小写无关；
                // 同时把 WARN 与 WARNING 视为同一级，与内核的级别权重表保持一致。
                let normalized = lvl.trim().to_lowercase();
                let aliases: Vec<String> = match normalized.as_str() {
                    "warning" | "warn" => vec!["warn".into(), "warning".into()],
                    other => vec![other.to_string()],
                };
                sql.push_str(" AND lower(level) IN (");
                for index in 0..aliases.len() {
                    if index > 0 {
                        sql.push(',');
                    }
                    sql.push('?');
                }
                sql.push(')');
                for alias in aliases {
                    params_vec.push(Box::new(alias));
                }
            }
        }
        if let Some(lyr) = layer {
            if !lyr.is_empty() {
                sql.push_str(" AND layer = ?");
                params_vec.push(Box::new(lyr.to_string()));
            }
        }
        if let Some(cmp) = component {
            if !cmp.is_empty() {
                sql.push_str(" AND component = ?");
                params_vec.push(Box::new(cmp.to_string()));
            }
        }
        if let Some(ph) = phase {
            if !ph.is_empty() {
                sql.push_str(" AND phase = ?");
                params_vec.push(Box::new(ph.to_string()));
            }
        }
        if let Some(word) = keyword {
            if !word.is_empty() {
                let escaped = word
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                sql.push_str(" AND message LIKE ? ESCAPE '\\'");
                params_vec.push(Box::new(format!("%{escaped}%")));
            }
        }
        if let Some(ts) = since_ts {
            sql.push_str(" AND ts >= ?");
            params_vec.push(Box::new(ts));
        }
        if let Some(domain) = source_domain {
            if !domain.is_empty() {
                sql.push_str(" AND (source_domain = ? OR component = ?)");
                params_vec.push(Box::new(domain.to_string()));
                params_vec.push(Box::new(domain.to_string()));
            }
        }

        if let Some(operation_id) = operation_id {
            sql.push_str(" AND lifecycle IS NOT NULL AND json_extract(lifecycle,'$.operation_id') = ?");
            params_vec.push(Box::new(operation_id.to_string()));
        }
        if let Some(ts) = until_ts {
            sql.push_str(" AND ts <= ?");
            params_vec.push(Box::new(ts));
        }
        if self.ungrouped_only {
            sql.push_str(" AND json_extract(causal,'$.group_id') IS NULL");
        }
        for (field, value) in [
            ("group_id", group_id), ("message_id", message_id), ("logical_id", logical_id),
            ("source_route", source_route), ("producer_route", producer_route), ("status", status),
        ] {
            if let Some(value) = value {
                sql.push_str(&format!(" AND causal IS NOT NULL AND json_extract(causal,'$.{field}') = ?"));
                params_vec.push(Box::new(value.to_owned()));
            }
        }
        for (field, value) in [
            ("period_instance", period_instance), ("source_generation", source_generation),
            ("producer_generation", producer_generation), ("execution_generation", execution_generation),
        ] {
            if let Some(value) = value {
                sql.push_str(&format!(" AND causal IS NOT NULL AND json_extract(causal,'$.{field}') = ?"));
                params_vec.push(Box::new(value));
            }
        }
        (sql, params_vec)
    }
}
#[derive(Debug, Default, Serialize)]
pub struct LogPage {
    pub logs: Vec<LogRecord>,
    pub total: usize,
    pub has_more: bool,
    pub next_before_id: Option<i64>,
}

/// Durable journal with asynchronous, bounded-batch import into `hub_logs`.
///
/// Follows the black-box logging guarantee:
/// - Acceptance waits for an independent journal commit, not the application's SQLite write lock.
/// - Records remain journaled until hub_logs and its import cursor commit together.
/// - Real-time subscriber drops never remove pending persistence records.
pub struct LogStore {
    tx: SyncSender<()>,
    spool: Arc<crate::services::logs::log_spool::LogSpool>,
    stop: Arc<AtomicBool>,
    writer_handle: Option<thread::JoinHandle<()>>,
    query_conn: Mutex<Connection>,
    query_gate: Option<Arc<Mutex<()>>>,
    daily: Option<Arc<Mutex<crate::services::daily::Files>>>,
    _owner: Option<Arc<DatabaseOwner>>,
}

impl LogStore {
    /// Initializes `LogStore` backed by a file path or in-memory SQLite.
    pub fn new(db_path: Option<&Path>) -> Result<Self, StorageError> {
        if let Some(path) = db_path {
            let (path, owner) = acquire_database_owner(path)?;
            let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            crate::diag::discipline::check_existing_sqlite_structure(&db, |_, result| result)?;
            super::log_spool::check_existing_structure(&path)?;
            return Self::open_checked(Some(&path), Some(Arc::new(owner)), false);
        }
        Self::open_checked(None, None, false)
    }

    fn open_checked(db_path: Option<&Path>, owner: Option<Arc<DatabaseOwner>>, daily: bool) -> Result<Self, StorageError> {
        let (conn_writer, conn_reader) = match db_path {
            Some(path) => {
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent)?;
                    }
                }
                let w = Connection::open(path)?;
                let r = Connection::open(path)?;
                let _writer = acquire_writer(owner.as_deref());
                w.execute_batch(if daily { "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;" }
                    else { "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;" })?;
                r.busy_timeout(Duration::from_secs(5))?;
                (w, r)
            }
            None => {
                let unique_id = uuid::Uuid::new_v4().simple();
                let uri = format!("file:hub_logs_{unique_id}?mode=memory&cache=shared");
                let w = Connection::open(&uri)?;
                let r = Connection::open(&uri)?;
                (w, r)
            }
        };

        let history = if daily {
            conn_writer.execute_batch("CREATE TABLE IF NOT EXISTS kernel_log_sequence(id INTEGER PRIMARY KEY CHECK(id=1), last_id INTEGER NOT NULL);
                INSERT OR IGNORE INTO kernel_log_sequence VALUES (1, 0);")?;
            use crate::services::daily::{Day, Files, RETENTION_MS};
            let files = Files::open(db_path.unwrap().parent().unwrap().to_owned())?;
            let cutoff_day = Day::at((now_secs_f64() * 1000.0) as i64 - RETENTION_MS);
            let _writer = acquire_writer(owner.as_deref());
            for &day in files.days.range(cutoff_day..) {
                let schema = day.schema();
                files.attach_read(&conn_writer, day)?;
                if Self::history_table_exists(&conn_writer, &schema)? {
                    history_groups::create_indexes(&conn_writer, &schema)?;
                }
                Files::detach(&conn_writer, day)?;
            }
            Some(Arc::new(Mutex::new(files)))
        } else {
            let _writer = acquire_writer(owner.as_deref());
            Self::create_history(&conn_writer, "main")?;
            None
        };

        let spool = super::log_spool::LogSpool::open(db_path, &conn_writer, owner.clone())?;
        let (tx, rx) = mpsc::sync_channel::<()>(1); // Wakeups only; never stores log payloads.
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_spool = spool.clone();
        // Shared-cache in-memory SQLite returns SQLITE_LOCKED rather than waiting on WAL.
        let query_gate = db_path.is_none().then(|| Arc::new(Mutex::new(())));
        let worker_gate = query_gate.clone();
        let worker_history = history.clone();
        let writer_handle = thread::Builder::new()
            .name("hub-logstore-writer".into())
            .spawn(move || {
                Self::writer_loop(conn_writer, rx, worker_stop, worker_spool, worker_gate, worker_history)
            })?;
        Ok(Self {
            tx,
            spool,
            stop,
            writer_handle: Some(writer_handle),
            query_conn: Mutex::new(conn_reader),
            query_gate,
            daily: history,
            _owner: owner,
        })
    }

    pub(super) fn create_history(conn: &Connection, schema: &str) -> Result<(), StorageError> {
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {schema}.{LOGS_TABLE} (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts REAL NOT NULL,
                level TEXT NOT NULL,
                layer TEXT DEFAULT '',
                component TEXT DEFAULT '',
                message TEXT NOT NULL,
                phase TEXT DEFAULT '',
                source_domain TEXT,
                lifecycle TEXT,
                causal TEXT
            );
            CREATE INDEX IF NOT EXISTS {schema}.idx_{LOGS_TABLE}_ts ON {LOGS_TABLE}(ts);
            CREATE INDEX IF NOT EXISTS {schema}.idx_{LOGS_TABLE}_level ON {LOGS_TABLE}(level);
            CREATE INDEX IF NOT EXISTS {schema}.idx_{LOGS_TABLE}_layer ON {LOGS_TABLE}(layer);
            CREATE INDEX IF NOT EXISTS {schema}.idx_hub_logs_operation
                 ON hub_logs(json_extract(lifecycle,'$.operation_id')) WHERE lifecycle IS NOT NULL;"
        );
        conn.execute_batch(&ddl)?;
        super::causal::create_indexes(conn, schema)?;
        history_groups::create_indexes(conn, schema)?;
        Ok(())
    }

    /// Accept a persistent record only after committing it to the independent disk journal.
    /// Direct store calls have no producing period and accept only ordinary history records.
    pub fn emit(&self, mut record: LogRecord) -> Result<(), StorageError> {
        if record.console_only || record.ephemeral {
            return Ok(());
        }
        self.emit_scoped(&mut record, None)
    }

    fn emit_scoped(&self, record: &mut LogRecord, period: Option<&Period>) -> Result<(), StorageError> {
        match self.spool.append(record, period) {
            Ok(true) => { let _ = self.tx.try_send(()); }
            Ok(false) => {}
            Err(error) => {
                self.spool.append_failed(&error);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Confirm that all records accepted before this call reached hub_logs, or report failure.
    pub fn flush(&self, timeout: Duration) -> Result<(), StorageError> {
        let _ = self.tx.try_send(());
        self.spool.flush(timeout)
    }

    pub fn persistence_error(&self) -> Option<String> {
        self.spool.error()
    }

    fn writer_loop(
        mut conn: Connection,
        rx: Receiver<()>,
        stop: Arc<AtomicBool>,
        spool: Arc<crate::services::logs::log_spool::LogSpool>,
        gate: Option<Arc<Mutex<()>>>,
        daily: Option<Arc<Mutex<crate::services::daily::Files>>>,
    ) {
        let mut sweep = std::time::Instant::now();
        loop {
            let result = {
                let _guard = gate.as_ref().map(|g| g.lock());
                let mut daily = daily.as_ref().map(|days| days.lock());
                if let Some(days) = daily.as_deref_mut() && std::time::Instant::now() >= sweep {
                    let cutoff = now_secs_f64() - crate::services::daily::RETENTION_MS as f64 / 1000.0;
                    if let Err(error) = Self::collect_expired(days, cutoff) {
                        spool.diagnostic(error);
                    }
                    sweep = std::time::Instant::now() + Duration::from_secs(60);
                }
                spool.import_into(&mut conn, daily.as_deref_mut())
            };
            match result {
                Ok(true) => continue,
                Ok(false) => {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                }
                Err(error) => {
                    spool.diagnostic(&error);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                }
            }
            // A failed transaction keeps the entire journal batch intact for retry/restart.
            let _ = rx.recv_timeout(Duration::from_millis(200));
        }
    }

    fn collect_expired(days: &mut crate::services::daily::Files, cutoff: f64) -> Result<(), StorageError> {
        days.sweep_history((cutoff * 1000.0).floor() as i64, |db| {
            if !Self::history_table_exists(db, "main")? {
                return Ok(false);
            }
            db.query_row("SELECT EXISTS(SELECT 1 FROM hub_logs WHERE ts>?1)", [cutoff], |row| row.get(0))
        })
    }

    fn history_table_exists(db: &Connection, schema: &str) -> rusqlite::Result<bool> {
        db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE type='table' AND name='{LOGS_TABLE}')"), [], |row| row.get(0))
    }

    /// Queries historical records from `hub_logs`.
    pub fn query(
        &self,
        limit: usize,
        level: Option<&str>,
        layer: Option<&str>,
        component: Option<&str>,
        phase: Option<&str>,
        since_ts: Option<f64>,
    ) -> Result<Vec<LogRecord>, StorageError> {
        self.query_with_domain(limit, level, layer, component, phase, since_ts, None)
    }

    /// Queries historical records from `hub_logs` with optional source_domain filter.
    pub fn query_with_domain(
        &self,
        limit: usize,
        level: Option<&str>,
        layer: Option<&str>,
        component: Option<&str>,
        phase: Option<&str>,
        since_ts: Option<f64>,
        source_domain: Option<&str>,
    ) -> Result<Vec<LogRecord>, StorageError> {
        Ok(self
            .query_page(&LogQuery {
                limit,
                level,
                layer,
                component,
                phase,
                since_ts,
                source_domain,
                ..LogQuery::default()
            })?
            .logs)
    }

    /// Reads a bounded, stable-ID page directly from SQLite. Does not flush or mix live copies.
    pub fn query_page(&self, query: &LogQuery<'_>) -> Result<LogPage, StorageError> {
        self.query_raw_page(query, None)
    }

    fn query_raw_page(
        &self,
        query: &LogQuery<'_>,
        group_id: Option<&str>,
    ) -> Result<LogPage, StorageError> {
        let limit = query.page_limit()?;
        self.with_history(query.until_ts, |db, tables, retention| {
            let source = history_source(tables);
            let (conditions, mut params_vec) = query.history_predicate(retention, group_id);
            let mut sql = format!("SELECT {} FROM {source} WHERE {conditions}", LOG_COLUMNS.join(", "));
            if let Some(id) = query.before_id {
                sql.push_str(" AND id < ?");
                params_vec.push(Box::new(id));
            }
            sql.push_str(" ORDER BY id DESC LIMIT ?");
            params_vec.push(Box::new((limit + 1) as i64));

            let mut stmt = db.prepare(&sql)?;
            let parameters: Vec<&dyn rusqlite::ToSql> = params_vec.iter().map(|b| b.as_ref()).collect();
            let rows = stmt.query_map(parameters.as_slice(), read_log)?;
            let (logs, has_more) = history_page(rows, limit, 256, |record| {
                format!("log record id={}", record.id.unwrap())
            })?;
            Ok(LogPage {
                total: logs.len(),
                next_before_id: if has_more { logs.last().and_then(|r| r.id) } else { None },
                logs,
                has_more,
            })
        })
    }

    pub(super) fn with_history<T: Default>(
        &self,
        until_ts: Option<f64>,
        read: impl FnOnce(&Connection, &[String], Option<f64>) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        use crate::services::daily::{Day, RETENTION_MS};
        let _guard = self.query_gate.as_ref().map(|g| g.lock());
        let conn = self.query_conn.lock();
        let days = self.daily.as_ref().map(|days| days.lock());
        let reader = days.as_ref().map(|_| Connection::open_in_memory()).transpose()?;
        let db = reader.as_ref().unwrap_or(&conn);
        let cutoff = now_secs_f64() - RETENTION_MS as f64 / 1000.0;
        let tables = if let Some(days) = &days {
            let mut tables = Vec::new();
            for &day in days.days.range(Day::at((cutoff * 1000.0) as i64)..) {
                if until_ts.is_some_and(|until| until < day.start() as f64 / 1000.0) {
                    break;
                }
                let schema = day.schema();
                days.attach_read(db, day)?;
                if Self::history_table_exists(db, &schema)? {
                    tables.push(format!("{schema}.{LOGS_TABLE}"));
                }
            }
            if tables.is_empty() {
                return Ok(T::default());
            }
            tables
        } else {
            vec![LOGS_TABLE.into()]
        };
        read(db, &tables, days.as_ref().map(|_| cutoff))
    }
}

pub(super) fn history_source(tables: &[String]) -> String {
    if let [table] = tables {
        return table.clone();
    }
    let arms: Vec<_> = tables.iter().map(|table| format!("SELECT * FROM {table}")).collect();
    format!("({})", arms.join(" UNION ALL "))
}

pub(super) fn read_log(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogRecord> {
    let lifecycle = row.get::<_, Option<String>>(8)?.map(|text| {
        serde_json::from_str(&text).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(error))
        })
    }).transpose()?;
    let causal = row.get::<_, Option<String>>(9)?.map(|text| {
        serde_json::from_str(&text).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(error))
        })
    }).transpose()?;
    let mut record = LogRecord {
        causal,
        lifecycle,
        source_domain: row.get(7)?,
        id: Some(row.get(0)?),
        ts: row.get(1)?,
        level: row.get(2)?,
        layer: row.get(3)?,
        component: row.get(4)?,
        message: row.get(5)?,
        phase: row.get(6)?,
        console_only: false,
        ephemeral: false,
        key: None,
        frac: None,
        waiting: false,
        done: false,
        state: None,
        source_instance: None,
    };
    super::log_spool::restore_terminal(&mut record).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(record)
}

pub(super) fn history_page<T: Serialize>(
    rows: impl Iterator<Item = rusqlite::Result<T>>,
    limit: usize,
    mut bytes: usize,
    identity: impl Fn(&T) -> String,
) -> Result<(Vec<T>, bool), StorageError> {
    let mut records = Vec::new();
    for row in rows {
        let record = row?;
        if records.len() == limit {
            return Ok((records, true));
        }
        let size = serde_json::to_vec(&record)?.len() + 1;
        if bytes + size > LOG_PAGE_MAX_BYTES {
            if records.is_empty() {
                return Err(StorageError::ResourceExhausted(format!(
                    "{} exceeds {} byte history page budget",
                    identity(&record),
                    LOG_PAGE_MAX_BYTES
                )));
            }
            return Ok((records, true));
        }
        bytes += size;
        records.push(record);
    }
    Ok((records, false))
}

impl Drop for LogStore {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tx.try_send(());
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/cases/logging/daily_history.rs"]
mod daily_history_tests;

/// Top-level Unified Kernel Logging Hub.
///
/// Coordinates:
/// - **Console**: Compact single-line colored output.
/// - **Fanout Stream**: Real-time log delivery to subscribers.
/// - **Ephemeral Telemetry**: In-memory active progress map for live progress bars.
/// - **Persistence**: `hub_logs` batch store.
pub struct KernelLogHub {
    store: Mutex<Option<Arc<LogStore>>>,
    path: Option<std::path::PathBuf>,
    missed: AtomicU64,
    failure: Mutex<Option<String>>,
    subscribers: Mutex<Vec<mpsc::Sender<LogRecord>>>,
    recent_logs: Mutex<Vec<LogRecord>>,
    active_progress: Mutex<HashMap<(String, String), LogRecord>>,
    console_enabled: AtomicBool,
    // The store joins its writer during drop, before this owner is released.
    _owner: Option<Arc<DatabaseOwner>>,
}

/// 级别以大写为规范形式：写入侧统一；查询侧仍保持大小写无关以兼容历史行。
fn normalize_level(level: &str) -> String {
    let trimmed = level.trim();
    if trimmed.is_empty() {
        "INFO".to_string()
    } else {
        trimmed.to_uppercase()
    }
}

impl KernelLogHub {
    pub fn new(db_path: Option<&Path>) -> Result<Self, StorageError> {
        Self::new_with_owner(db_path, None)
    }

    pub(crate) fn new_with_owner(
        db_path: Option<&Path>,
        owner: Option<Arc<DatabaseOwner>>,
    ) -> Result<Self, StorageError> {
        let daily = owner.is_some();
        let path = db_path.map(|path| if daily { crate::services::daily::service_dir(path, "logs").join("history.sqlite") } else { path.to_owned() });
        let initialization = if daily {
            LogStore::open_checked(path.as_deref(), None, true)
        } else {
            LogStore::new(db_path)
        };
        let (store, failure) = match initialization {
            Ok(store) => (Some(Arc::new(store)), None),
            Err(error) if owner.is_some() => {
                eprintln!("kernel log persistence initialization: {error}");
                (None, Some(error.to_string()))
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            store: Mutex::new(store),
            path,
            missed: AtomicU64::new(0),
            failure: Mutex::new(failure),
            subscribers: Mutex::new(Vec::new()),
            recent_logs: Mutex::new(Vec::new()),
            active_progress: Mutex::new(HashMap::new()),
            console_enabled: AtomicBool::new(true),
            _owner: owner,
        })
    }

    fn store(&self) -> Result<Arc<LogStore>, StorageError> {
        self.store.lock().clone().ok_or_else(|| StorageError::LogPersistence(
            self.failure.lock().clone().unwrap_or_else(|| "log store unavailable".into())
        ))
    }

    fn recover_store(&self) -> Result<Arc<LogStore>, StorageError> {
        let mut slot = self.store.lock();
        if let Some(store) = slot.as_ref() {
            return Ok(store.clone());
        }
        let store = Arc::new(LogStore::open_checked(self.path.as_deref(), None, self._owner.is_some())?);
        *slot = Some(store.clone());
        if self.failure.lock().take().is_some() {
            eprintln!("kernel log persistence initialization recovered");
        }
        Ok(store)
    }

    pub(crate) fn record_worker_failure(&self, error: String) {
        self.report_missed(0, error);
    }

    fn report_missed(&self, count: u64, error: String) {
        let total = self.missed.fetch_add(count, Ordering::Relaxed) + count;
        let mut current = self.failure.lock();
        if current.as_ref() != Some(&error) {
            eprintln!("kernel log persistence: {error}; records missed: {total}");
            *current = Some(error);
        }
    }

    pub(crate) fn missed(&self) -> u64 {
        self.missed.load(Ordering::Relaxed)
    }

    /// Sets whether console logging to stdout is enabled.
    pub fn set_console_enabled(&self, enabled: bool) {
        self.console_enabled.store(enabled, Ordering::SeqCst);
    }

    /// Subscribes to the real-time stream of all log events (both structured logs and ephemeral progress).
    pub fn subscribe(&self) -> Receiver<LogRecord> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.lock().push(tx);
        rx
    }

    /// Core relay entry point: reinjects a structured log record from remote child domains or internal kernel subsystems.
    /// Preserves complete field fidelity (level, layer, component, phase, key, frac, waiting, done).
    pub fn reinject(&self, record: LogRecord) {
        self.reinject_from(record, None);
    }

    /// Reinject a record with the owning process generation, used for crash/restart cleanup.
    pub fn reinject_from(&self, record: LogRecord, source_instance: Option<u64>) {
        self.reinject_scoped(record, source_instance, None);
    }

    pub(crate) fn reinject_scoped(&self, mut record: LogRecord, source_instance: Option<u64>, period: Option<&Period>) {
        record.source_instance = source_instance;
        // level 的规范形式是大写（与内核自身日志、查询筛选、控制台着色一致）。
        record.level = normalize_level(&record.level);
        if record.source_domain.is_none() {
            record.source_domain = Some("kernel".to_string());
        }
        if record.ts <= 0.0 {
            record.ts = now_secs_f64();
        }

        // 1. Console Output:
        // Ephemeral progress lines do NOT print to console (avoids flooding terminal).
        // console_only lines print ONLY to console.
        let diagnostic = record.causal.as_ref().is_none_or(|meta| meta["event"] == "log");
        if diagnostic && self.console_enabled.load(Ordering::Relaxed) && !record.ephemeral {
            println!("{}", Self::format_console(&record));
        }

        if record.console_only {
            return;
        }

        // 2. Track live progress. Only a keyed terminal with a verified period enters history.
        if record.ephemeral {
            let state = record.state.unwrap_or(if record.done {
                ProgressState::Completed
            } else {
                ProgressState::Running
            });
            record.state = Some(state);
            record.done = state != ProgressState::Running;
            if record.done {
                record.waiting = false;
            }
            if let Some(key) = &record.key {
                let key = (
                    record.source_domain.clone().unwrap_or_default(),
                    key.clone(),
                );
                let mut progress_map = self.active_progress.lock();
                if record.done {
                    progress_map.remove(&key);
                } else {
                    progress_map.insert(key.clone(), record.clone());
                }
            }
            if let Some(period) = period.filter(|_| record.done && record.key.is_some()) {
                self.persist(&mut record.clone(), Some(period));
            }
            self.broadcast(record);
            return;
        }

        // 3. Accept into the durable journal before announcing a persistent live record.
        if !self.persist(&mut record, period) {
            return;
        }
        {
            let mut recent = self.recent_logs.lock();
            if recent.len() >= 500 {
                recent.remove(0);
            }
            if serde_json::to_vec(&record).is_ok_and(|bytes| bytes.len() <= 65_536) {
                recent.push(record.clone());
            }
        }

        self.broadcast(record);
    }

    fn persist(&self, record: &mut LogRecord, period: Option<&Period>) -> bool {
        if let Err(error) = self.recover_store().and_then(|store| store.emit_scoped(record, period)) {
            self.report_missed(1, error.to_string());
            return false;
        }
        if self.failure.lock().take().is_some() {
            eprintln!("kernel log persistence recovered; records missed: {}", self.missed());
        }
        true
    }

    fn broadcast(&self, record: LogRecord) {
        let mut subs = self.subscribers.lock();
        subs.retain(|tx| tx.send(record.clone()).is_ok());
    }

    /// Returns a snapshot of currently active in-flight progress records.
    pub fn active_progress(&self) -> Vec<LogRecord> {
        self.active_progress.lock().values().cloned().collect()
    }

    /// Removes active progress emitted by one exact domain process generation.
    pub fn clear_instance_progress(&self, domain: &str, instance_id: u64) {
        let mut progress_map = self.active_progress.lock();
        progress_map.retain(|(source, _), record| {
            !(source == domain && record.source_instance == Some(instance_id))
        });
    }

    /// Removes active progress for a domain without a process generation (in-process domains).
    pub fn clear_domain_progress(&self, domain: &str) {
        let mut progress_map = self.active_progress.lock();
        progress_map.retain(|(source, _), _| source != domain);
    }

    /// Legacy live snapshot for the built-in console; never merged into persisted history pages.
    pub fn recent_logs(&self) -> Vec<LogRecord> {
        self.recent_logs.lock().clone()
    }

    /// Infrastructure health and any outstanding admission diagnostic.
    pub fn persistence_error(&self) -> Option<String> {
        let failure = self.failure.lock().clone();
        failure
            .or_else(|| self.store.lock().as_ref().and_then(|store| store.persistence_error()))
    }

    pub(crate) fn flush(&self, timeout: Duration) -> Result<(), StorageError> {
        self.store()?.flush(timeout)
    }

    /// Queries persisted logs from SQLite `hub_logs`.
    pub fn query_logs(
        &self,
        limit: usize,
        level: Option<&str>,
        layer: Option<&str>,
        component: Option<&str>,
        phase: Option<&str>,
        since_ts: Option<f64>,
    ) -> Result<Vec<LogRecord>, StorageError> {
        self.store()?
            .query(limit, level, layer, component, phase, since_ts)
    }

    /// Compatibility selector; only stable persisted records participate in history queries.
    pub fn query_logs_filtered(
        &self,
        limit: usize,
        level: Option<&str>,
        layer: Option<&str>,
        component: Option<&str>,
        phase: Option<&str>,
        since_ts: Option<f64>,
        source_domain: Option<&str>,
    ) -> Result<Vec<LogRecord>, StorageError> {
        self.store()?.query_with_domain(
            limit,
            level,
            layer,
            component,
            phase,
            since_ts,
            source_domain,
        )
    }

    pub(crate) fn unknown_period_ends(
        &self, page: &LogPage, kernel_instance: &str,
    ) -> Result<Vec<serde_json::Value>, StorageError> {
        // Only pre-migration history can contain period management records.
        let mut starts = page.logs.iter().filter_map(|r| r.causal.as_ref())
            .filter(|fact| fact["event"] == "period_start" && fact["kernel_instance"] != kernel_instance)
            .peekable();
        if starts.peek().is_none() {
            return Ok(Vec::new());
        }
        let store = self.store()?;
        let _in_memory = store.query_gate.as_ref().map(|gate| gate.lock());
        let db = store.query_conn.lock();
        let mut ends = db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM hub_logs
             WHERE causal IS NOT NULL AND json_extract(causal,'$.message_id')=?1
             AND json_extract(causal,'$.period_instance')=?2
             AND json_extract(causal,'$.event') IN ('period_finish','period_interrupted'))",
        )?;
        let mut unknown = Vec::new();
        for fact in starts {
            if let (Some(message), Some(period)) = (fact["message_id"].as_str(), fact["period_instance"].as_i64())
                && !ends.query_row(rusqlite::params![message, period], |row| row.get::<_, bool>(0))?
            {
                unknown.push(serde_json::json!({
                    "message_id":message,"period_instance":period,"evidence":"end_unknown",
                }));
            }
        }
        Ok(unknown)
    }

    pub fn query_logs_page(&self, query: &LogQuery<'_>) -> Result<LogPage, StorageError> {
        self.query_log_records(query, None)
    }

    pub(crate) fn query_log_records(
        &self,
        query: &LogQuery<'_>,
        group_id: Option<&str>,
    ) -> Result<LogPage, StorageError> {
        self.store()?.query_raw_page(query, group_id)
    }

    pub(crate) fn query_log_groups(
        &self,
        query: &LogQuery<'_>,
        listing: &LogGroupListing<'_>,
    ) -> Result<LogGroupPage, StorageError> {
        self.store()?.query_group_page(query, listing)
    }

    // --- Ergonomic Kernel Logging Helpers ---

    pub fn debug(&self, layer: &str, component: &str, message: impl Into<String>) {
        self.log_level("DEBUG", layer, component, message.into(), "");
    }

    pub fn info(&self, layer: &str, component: &str, message: impl Into<String>) {
        self.log_level("INFO", layer, component, message.into(), "");
    }

    pub fn warning(&self, layer: &str, component: &str, message: impl Into<String>) {
        self.log_level("WARNING", layer, component, message.into(), "");
    }

    pub fn error(&self, layer: &str, component: &str, message: impl Into<String>) {
        self.log_level("ERROR", layer, component, message.into(), "");
    }

    pub fn phase(
        &self,
        level: &str,
        layer: &str,
        component: &str,
        phase: &str,
        message: impl Into<String>,
    ) {
        self.log_level(level, layer, component, message.into(), phase);
    }

    pub fn progress(
        &self,
        layer: &str,
        component: &str,
        message: impl Into<String>,
        key: Option<String>,
        frac: Option<f64>,
        waiting: bool,
        done: bool,
    ) {
        self.reinject(LogRecord {
            causal: None,
            source_domain: Some("kernel".to_string()),
            id: None,
            ts: now_secs_f64(),
            level: "INFO".to_string(),
            layer: layer.to_string(),
            component: component.to_string(),
            message: message.into(),
            phase: String::new(),
            console_only: false,
            ephemeral: true,
            key,
            frac,
            waiting,
            done,
            state: None,
            source_instance: None,
            lifecycle: None,
        });
    }

    fn log_level(&self, level: &str, layer: &str, component: &str, message: String, phase: &str) {
        self.reinject(LogRecord {
            causal: None,
            source_domain: Some("kernel".to_string()),
            id: None,
            ts: now_secs_f64(),
            level: level.to_string(),
            layer: layer.to_string(),
            component: component.to_string(),
            message,
            phase: phase.to_string(),
            console_only: false,
            ephemeral: false,
            key: None,
            frac: None,
            waiting: false,
            done: false,
            state: None,
            source_instance: None,
            lifecycle: None,
        });
    }

    /// Formats a log record for console display with ANSI color codes.
    pub fn format_console(record: &LogRecord) -> String {
        let dt = chrono::DateTime::from_timestamp(
            record.ts as i64,
            ((record.ts.fract() * 1_000_000_000.0) as u32).min(999_999_999),
        )
        .unwrap_or_else(chrono::Utc::now);
        let time_str = dt.format("%H:%M:%S").to_string();

        let tag = if !record.layer.is_empty() || !record.component.is_empty() {
            format!(" [{}/{}]", record.layer, record.component)
        } else {
            String::new()
        };

        let phase_tag = if !record.phase.is_empty() {
            format!(" <{}>", record.phase)
        } else {
            String::new()
        };

        let (color, reset) = match record.level.to_uppercase().as_str() {
            "DEBUG" => ("\x1b[2m", "\x1b[0m"),
            "INFO" => ("\x1b[36m", "\x1b[0m"),
            "WARNING" | "WARN" => ("\x1b[33m", "\x1b[0m"),
            "ERROR" => ("\x1b[31m", "\x1b[0m"),
            "CRITICAL" => ("\x1b[41m", "\x1b[0m"),
            _ => ("", ""),
        };

        format!(
            "{time_str} {color}{:<8}{reset}{tag}{phase_tag} {}",
            record.level.to_uppercase(),
            record.message
        )
    }
}

#[cfg(test)]
#[path = "../../../tests/cases/logging/memory.rs"]
mod memory_tests;

#[cfg(test)]
mod subscriber_tests {
    use super::*;
    #[test]
    fn log_fanout_keeps_slow_and_additional_subscribers() {
        let hub = KernelLogHub::new(None).unwrap();
        let slow = hub.subscribe();
        let fast = hub.subscribe();
        let others: Vec<_> = (0..64).map(|_| hub.subscribe()).collect();
        for i in 0..150 {
            hub.broadcast(LogRecord {
                message: format!("event {i}"),
                ..LogRecord::default()
            });
            assert!(fast.try_recv().is_ok());
        }
        for rx in std::iter::once(slow).chain(others) {
            let messages: Vec<_> = rx.try_iter().map(|log| log.message).collect();
            assert_eq!(messages, (0..150).map(|i| format!("event {i}")).collect::<Vec<_>>());
        }
        hub.broadcast(LogRecord {
            message: "after-drain".into(),
            ..LogRecord::default()
        });
        assert_eq!(fast.try_recv().unwrap().message, "after-drain");
        hub.broadcast(LogRecord {
            message: "x".repeat(70_000),
            ..LogRecord::default()
        });
        assert_eq!(fast.try_recv().unwrap().message.len(), 70_000);
    }
}
#[cfg(test)]
mod persistence_independence_test {
    use super::*;
    #[test]
    fn queued_live_records_do_not_delay_persisted_history() {
        let hub = KernelLogHub::new(None).unwrap();
        let slow = hub.subscribe();
        for _ in 0..128 {
            hub.broadcast(LogRecord::default());
        }
        hub.reinject(LogRecord {
            message: "persisted-with-full-live-queue".into(),
            ..LogRecord::default()
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let rows = hub.query_logs(20, None, None, None, None, None).unwrap();
            if rows
                .iter()
                .any(|r| r.message == "persisted-with-full-live-queue")
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(slow.try_iter().last().unwrap().message, "persisted-with-full-live-queue");
    }
}

#[cfg(test)]
mod progress_state_tests {
    use super::*;

    #[test]
    fn progress_keeps_live_keys_past_the_old_count_and_size_limits() {
        let hub = KernelLogHub::new(None).unwrap();
        for index in 0..1025 {
            hub.reinject_from(LogRecord {
                key: Some(format!("job{index}")),
                source_domain: Some("worker".into()),
                message: if index == 1024 { "x".repeat(70_000) } else { String::new() },
                ephemeral: true,
                ..LogRecord::default()
            }, Some(7));
        }
        let active = hub.active_progress();
        assert_eq!(active.len(), 1025);
        assert!(active.iter().any(|record| record.message.len() == 70_000));
        hub.clear_instance_progress("worker", 7);
        assert!(hub.active_progress().is_empty());
    }
    #[test]
    fn terminal_states_clear_before_broadcast_and_preserve_fraction() {
        for state in [
            ProgressState::Completed,
            ProgressState::Failed,
            ProgressState::Cancelled,
        ] {
            let hub = KernelLogHub::new(None).unwrap();
            let rx = hub.subscribe();
            let record = LogRecord {
                source_domain: Some("a".into()),
                ephemeral: true,
                key: Some("shared".into()),
                frac: Some(0.4),
                waiting: true,
                ..Default::default()
            };
            hub.reinject(record.clone());
            assert_eq!(rx.recv().unwrap().state, Some(ProgressState::Running));
            hub.reinject(LogRecord {
                source_domain: Some("b".into()),
                ..record.clone()
            });
            rx.recv().unwrap();
            hub.reinject(LogRecord {
                state: Some(state),
                ..record
            });
            let terminal = rx.recv().unwrap();
            assert_eq!(terminal.state, Some(state));
            assert!(terminal.done);
            assert!(!terminal.waiting);
            assert_eq!(terminal.frac, Some(0.4));
            let active = hub.active_progress();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].source_domain.as_deref(), Some("b"));
        }
    }
    #[test]
    fn instance_cleanup_removes_only_the_restarted_generation() {
        let hub = KernelLogHub::new(None).unwrap();
        let add = |domain: &str, key: &str, instance: u64| {
            hub.reinject_from(
                LogRecord {
                    source_domain: Some(domain.into()),
                    ephemeral: true,
                    key: Some(key.into()),
                    ..Default::default()
                },
                Some(instance),
            );
        };
        add("a", "one", 1);
        add("a", "two", 2);
        add("b", "one", 3);
        assert_eq!(hub.active_progress().len(), 3);

        hub.clear_instance_progress("a", 1);
        let active = hub.active_progress();
        assert_eq!(active.len(), 2);
        assert!(active.iter().any(|r| r.source_domain.as_deref() == Some("a")
            && r.source_instance == Some(2)));
        assert!(active.iter().any(|r| r.source_domain.as_deref() == Some("b")));

        hub.clear_instance_progress("a", 2);
        assert_eq!(hub.active_progress().len(), 1);
        hub.clear_domain_progress("b");
        assert!(hub.active_progress().is_empty());
    }

    #[test]
    fn legacy_done_and_explicit_running_precedence() {
        let hub = KernelLogHub::new(None).unwrap();
        let rx = hub.subscribe();
        let record = LogRecord {
            ephemeral: true,
            key: Some("k".into()),
            done: true,
            ..Default::default()
        };
        hub.reinject(LogRecord {
            state: Some(ProgressState::Running),
            ..record.clone()
        });
        assert!(!rx.recv().unwrap().done);
        assert_eq!(hub.active_progress().len(), 1);
        hub.reinject(record);
        assert_eq!(rx.recv().unwrap().state, Some(ProgressState::Completed));
        assert!(hub.active_progress().is_empty());
        assert!(
            serde_json::from_value::<LogRecord>(serde_json::json!({"state":"unknown"})).is_err()
        );
        assert!(
            serde_json::from_value::<LogRecord>(serde_json::json!({"done":true}))
                .unwrap()
                .state
                .is_none()
        );
    }
}
