//! Durable append buffer independent from the application's SQLite writer lock.
use crate::{core::protocol::{LogRecord, ProgressState}, services::storage::StorageError};
use crate::services::database::{DatabaseOwner, acquire_writer};
use crate::services::daily::{Day, Files};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) const BATCH_BYTES: usize = 2 * 1024 * 1024;

pub(crate) const CURSOR_COLUMNS: &[&str] = &["source_id", "last_seq"];

// Stored in the existing causal JSON so retained day files need no schema migration.
#[derive(serde::Serialize, serde::Deserialize)]
struct TerminalProgress {
    key: String,
    frac: Option<f64>,
    state: ProgressState,
}

pub(super) fn restore_terminal(record: &mut LogRecord) -> serde_json::Result<()> {
    if let Some(progress) = record.causal.as_mut().and_then(serde_json::Value::as_object_mut)
        .and_then(|context| context.remove("terminal_progress"))
    {
        let progress: TerminalProgress = serde_json::from_value(progress)?;
        record.ephemeral = true;
        record.key = Some(progress.key);
        record.frac = progress.frac;
        record.done = true;
        record.state = Some(progress.state);
    }
    Ok(())
}

fn history_context(record: &LogRecord) -> serde_json::Result<Option<String>> {
    if record.ephemeral {
        let mut context = record.causal.clone().unwrap();
        context["terminal_progress"] = serde_json::to_value(TerminalProgress {
            key: record.key.clone().unwrap(),
            frac: record.frac,
            state: record.state.unwrap(),
        })?;
        return serde_json::to_string(&context).map(Some);
    }
    record.causal.as_ref().map(serde_json::to_string).transpose()
}

fn spool_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".log-spool.sqlite");
    PathBuf::from(name)
}

pub(crate) fn check_existing_structure(path: &Path) -> Result<(), StorageError> {
    let path = spool_path(path);
    if !path.try_exists()? {
        return Ok(());
    }
    let inspect = || {
        let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tables: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name <> 'sqlite_sequence'",
            [], |row| row.get(0),
        )?;
        if tables != 0 {
            for (table, columns) in [
                ("log_spool_metadata", &["id", "source_id"][..]),
                ("pending_logs", &["seq", "record"][..]),
            ] {
                crate::services::storage::verify_sqlite_table_columns(&db, table, columns)?;
            }
        }
        Ok(())
    };
    inspect().map_err(|error| match error {
        drift @ StorageError::SchemaDrift { .. } => drift,
        error => StorageError::LogPersistence(format!("log journal structure preflight {}: {error}", path.display())),
    })
}

pub(crate) struct LogSpool {
    db: Mutex<Connection>,
    source: String,
    accepted: AtomicU64,
    imported: AtomicU64,
    error: Mutex<Option<String>>,
    append_failure: Mutex<Option<String>>,
    owner: Option<Arc<DatabaseOwner>>,
}
impl LogSpool {
    pub fn open(
        path: Option<&Path>,
        target: &Connection,
        owner: Option<Arc<DatabaseOwner>>,
    ) -> Result<Arc<Self>, StorageError> {
        let mut db = match path {
            Some(p) => Connection::open(spool_path(p))?,
            None => Connection::open_in_memory()?,
        };
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;")?;
        let schema = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        schema.execute_batch(
            "CREATE TABLE IF NOT EXISTS log_spool_metadata(id INTEGER PRIMARY KEY,source_id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS pending_logs(seq INTEGER PRIMARY KEY AUTOINCREMENT,record TEXT NOT NULL);",
        )?;
        schema.commit()?;
        let existing: Option<String> = db
            .query_row(
                "SELECT source_id FROM log_spool_metadata WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if existing.is_none()
            && db.query_row("SELECT count(*) FROM pending_logs", [], |r| {
                r.get::<_, i64>(0)
            })? > 0
        {
            return Err(StorageError::LogPersistence(
                "pending journal has no source identity; refusing unsafe replay".into(),
            ));
        }
        let source = existing.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        db.execute(
            "INSERT OR IGNORE INTO log_spool_metadata(id,source_id) VALUES(1,?1)",
            [&source],
        )?;
        {
            let _writer = acquire_writer(owner.as_deref());
            target.execute_batch("CREATE TABLE IF NOT EXISTS kernel_log_import(source_id TEXT PRIMARY KEY,last_seq INTEGER NOT NULL);")?;
        }
        let imported: u64 = target
            .query_row(
                "SELECT last_seq FROM kernel_log_import WHERE source_id=?1",
                [&source],
                |r| Ok(r.get::<_, i64>(0)? as u64),
            )
            .optional()?
            .unwrap_or(0);
        let accepted: u64 =
            db.query_row("SELECT coalesce(max(seq),0) FROM pending_logs", [], |r| {
                Ok(r.get::<_, i64>(0)? as u64)
            })?;
        Ok(Arc::new(Self {
            owner,
            db: Mutex::new(db),
            source,
            accepted: AtomicU64::new(accepted.max(imported)),
            imported: AtomicU64::new(imported),
            error: Mutex::new(None),
            append_failure: Mutex::new(None),
        }))
    }
    pub fn append(
        &self, record: &mut LogRecord, period: Option<&super::causal::Period>,
    ) -> Result<bool, StorageError> {
        let db = self.db.lock();
        let mut terminal = period.filter(|_| record.ephemeral).map(|p| {
            (record.key.as_ref().unwrap(), p.terminal_keys.lock())
        });
        if terminal.as_ref().is_some_and(|(key, keys)| keys.contains(*key)) {
            return Ok(false);
        }
        let pending = period.and_then(|p| {
            let context = record.causal.as_mut().unwrap();
            if record.ephemeral {
                p.prepare_terminal(context);
                None
            } else {
                Some((p, p.prepare(context)))
            }
        });
        db.execute("INSERT INTO pending_logs(record) VALUES(?1)", [serde_json::to_string(record)?])?;
        if let Some((period, group)) = pending {
            period.publish(group);
        }
        if let Some((key, keys)) = terminal.as_mut() {
            keys.insert((*key).clone());
        }
        self.accepted.store(db.last_insert_rowid() as u64, Ordering::Release);
        Ok(true)
    }

    pub fn diagnostic(&self, error: impl ToString) {
        let text = error.to_string();
        let mut current = self.error.lock();
        if current.as_ref() != Some(&text) {
            eprintln!("kernel log persistence error: {text}");
        }
        *current = Some(text);
    }
    pub fn error(&self) -> Option<String> {
        self.append_failure
            .lock()
            .clone()
            .or_else(|| self.error.lock().clone())
    }
    pub fn append_failed(&self, error: impl ToString) {
        *self.append_failure.lock() = Some(error.to_string());
        self.diagnostic(error);
    }
    #[cfg(test)]
    pub fn import_batch(&self, target: &mut Connection) -> Result<bool, StorageError> {
        self.import_into(target, None)
    }

    pub fn import_into(&self, target: &mut Connection, daily: Option<&mut Files>) -> Result<bool, StorageError> {
        // At most 200 records / approximately 2 MiB, plus one possibly oversized record.
        let batch: Vec<(u64, LogRecord)> = {
            let db = self.db.lock();
            let mut query =
                db.prepare("SELECT seq,record FROM pending_logs ORDER BY seq LIMIT 200")?;
            let mut rows = query.query([])?;
            let mut batch = Vec::new();
            let mut bytes = 0;
            while let Some(row) = rows.next()? {
                let seq = row.get::<_, i64>(0)? as u64;
                let text: String = row.get(1)?;
                bytes += text.len();
                let record: LogRecord = serde_json::from_str(&text)?;
                if daily.is_some() && batch.first().is_some_and(|(_, first): &(u64, LogRecord)| {
                    log_day(first) != log_day(&record)
                }) {
                    break;
                }
                batch.push((seq, record));
                if bytes >= BATCH_BYTES {
                    break;
                }
            }
            batch
        };
        if batch.is_empty() {
            return Ok(false);
        }
        let last = batch.last().unwrap().0;
        let writer = acquire_writer(self.owner.as_deref());
        let committed = if let Some(files) = daily {
            let day = log_day(&batch[0].1);
            files.attach(target, day)?;
            let schema = day.schema();
            let committed = self.commit_batch(target, &schema, &batch, last);
            let detached = Files::detach(target, day);
            let committed = committed?;
            detached?;
            committed
        } else {
            self.commit_batch(target, "main", &batch, last)?
        };
        drop(writer);
        // Publish actual hub_logs commit before cleanup. If cleanup fails, replay consults cursor.
        self.imported.store(committed, Ordering::Release);
        self.db
            .lock()
            .execute("DELETE FROM pending_logs WHERE seq<=?1", [committed as i64])?;
        *self.error.lock() = None;
        Ok(true)
    }

    fn commit_batch(&self, target: &mut Connection, schema: &str, batch: &[(u64, LogRecord)], last: u64) -> Result<u64, StorageError> {
        let tx = target.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if schema != "main" {
            super::logging::LogStore::create_history(&tx, schema)?;
        }
        let cursor: u64 = tx
            .query_row(
                "SELECT last_seq FROM kernel_log_import WHERE source_id=?1",
                [&self.source],
                |r| Ok(r.get::<_, i64>(0)? as u64),
            )
            .optional()?
            .unwrap_or(0);
        {
            let mut insert=tx.prepare_cached(&format!("INSERT INTO {schema}.hub_logs(id,ts,level,layer,component,message,phase,source_domain,lifecycle,causal) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)"))?;
            let count = batch.iter().filter(|(seq, _)| *seq > cursor).count() as i64;
            let mut id = if schema == "main" || count == 0 { None } else {
                let end: i64 = tx.prepare_cached("UPDATE kernel_log_sequence SET last_id=last_id+?1 WHERE id=1 RETURNING last_id")?
                    .query_row([count], |row| row.get(0))?;
                Some(end - count + 1)
            };
            for (seq, r) in batch {
                if *seq > cursor {
                    insert.execute(params![
                        id,
                        r.ts,
                        r.level,
                        r.layer,
                        r.component,
                        r.message,
                        r.phase,
                        r.source_domain,
                        r.lifecycle.as_ref().map(serde_json::to_string).transpose()?,
                        history_context(r)?
                    ])?;
                    id = id.map(|id| id + 1);
                }
            }
        }
        let committed = last.max(cursor);
        tx.execute("INSERT INTO kernel_log_import(source_id,last_seq) VALUES(?1,?2) ON CONFLICT(source_id) DO UPDATE SET last_seq=excluded.last_seq",params![self.source,committed as i64])?;
        tx.commit()?;
        Ok(committed)
    }
    pub fn flush(&self, timeout: Duration) -> Result<(), StorageError> {
        let target = self.accepted.load(Ordering::Acquire);
        let deadline = Instant::now() + timeout;
        while self.imported.load(Ordering::Acquire) < target {
            if Instant::now() >= deadline {
                return Err(StorageError::LogPersistence(format!(
                    "flush timed out before importing sequence {target}: {}",
                    self.error()
                        .unwrap_or_else(|| "writer still pending".into())
                )));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(error) = self.append_failure.lock().clone() {
            return Err(StorageError::LogPersistence(error));
        }
        Ok(())
    }
}

fn log_day(record: &LogRecord) -> Day {
    Day::at((record.ts * 1000.0).floor() as i64)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn target() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        super::super::logging::LogStore::create_history(&c, "main").unwrap();
        c
    }
    fn record(text: &str) -> LogRecord {
        LogRecord {
            message: text.into(),
            ..LogRecord::default()
        }
    }
    #[test]
    fn failed_batch_rolls_back_and_keeps_all_records_for_retry() {
        let mut c = target();
        let spool = LogSpool::open(None, &c, None).unwrap();
        c.execute_batch("CREATE TRIGGER reject_record BEFORE INSERT ON hub_logs WHEN NEW.message='bad' BEGIN SELECT RAISE(FAIL,'injected insert failure'); END;").unwrap();
        for text in ["first", "bad", "last"] {
            spool.append(&mut record(text), None).unwrap();
        }
        assert!(spool.import_batch(&mut c).is_err());
        assert_eq!(
            c.query_row("SELECT count(*) FROM hub_logs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            spool
                .db
                .lock()
                .query_row("SELECT count(*) FROM pending_logs", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            3
        );
        c.execute_batch("DROP TRIGGER reject_record;").unwrap();
        spool.import_batch(&mut c).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM hub_logs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        spool.flush(Duration::ZERO).unwrap();
    }
    #[test]
    fn committed_batch_replayed_after_cleanup_failure_is_not_duplicated() {
        let mut c = target();
        let spool = LogSpool::open(None, &c, None).unwrap();
        spool.append(&mut record("once"), None).unwrap();
        spool.db.lock().execute_batch("CREATE TRIGGER reject_cleanup BEFORE DELETE ON pending_logs BEGIN SELECT RAISE(FAIL,'injected cleanup failure'); END;").unwrap();
        assert!(spool.import_batch(&mut c).is_err());
        assert_eq!(
            c.query_row("SELECT count(*) FROM hub_logs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        spool
            .db
            .lock()
            .execute_batch("DROP TRIGGER reject_cleanup;")
            .unwrap();
        spool.import_batch(&mut c).unwrap();
        assert_eq!(
            c.query_row("SELECT count(*) FROM hub_logs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    #[test]
    fn failed_append_is_explicit_and_never_acknowledged_as_accepted() {
        let c = target();
        let spool = LogSpool::open(None, &c, None).unwrap();
        spool.db.lock().execute_batch("CREATE TRIGGER reject_append BEFORE INSERT ON pending_logs BEGIN SELECT RAISE(FAIL,'injected disk write failure'); END;").unwrap();
        assert!(spool.append(&mut record("not accepted"), None).is_err());
        assert_eq!(spool.accepted.load(Ordering::Acquire), 0);
    }
}
