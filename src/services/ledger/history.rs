use std::collections::BTreeSet;

use rusqlite::{Connection, OpenFlags};

use crate::services::daily::{Day, Files, RETENTION_MS};
use crate::services::storage::StorageError;

pub(super) fn with_days<T>(
    db: &mut Connection,
    files: Option<&mut Files>,
    times: impl IntoIterator<Item = i64>,
    run: impl FnOnce(&mut Connection, bool, &[Day]) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let Some(files) = files else {
        return run(db, false, &[]);
    };
    let mut attached = Vec::new();
    let result = (|| {
        for day in times.into_iter().map(Day::at).collect::<BTreeSet<_>>() {
            files.attach(db, day)?;
            attached.push(day);
        }
        run(db, true, &attached)
    })();
    let detached: Result<Vec<_>, _> = attached
        .into_iter()
        .map(|day| Files::detach(db, day))
        .collect();
    let value = result?;
    detached?;
    Ok(value)
}

pub(super) fn initialize(db: &Connection, days: &[Day]) -> Result<(), StorageError> {
    for day in days {
        let schema = day.schema();
        db.execute_batch(&format!(
                "CREATE TABLE IF NOT EXISTS {schema}.audit(
                  id INTEGER PRIMARY KEY AUTOINCREMENT,message_id TEXT NOT NULL,logical_id TEXT NOT NULL,seq INTEGER NOT NULL,
                  source_domain TEXT NOT NULL,target TEXT NOT NULL,message_type TEXT NOT NULL,policy TEXT NOT NULL,
                  status TEXT NOT NULL,data TEXT,created_at INTEGER NOT NULL,settled_at INTEGER NOT NULL);
                 CREATE INDEX IF NOT EXISTS {schema}.idx_audit_message ON audit(message_id);
                 CREATE INDEX IF NOT EXISTS {schema}.idx_audit_logical ON audit(logical_id);
                 CREATE INDEX IF NOT EXISTS {schema}.idx_audit_retention ON audit(settled_at);"
        ))?;
    }
    Ok(())
}

pub(super) fn visit<T>(
    files: &Files,
    now: i64,
    mut visitor: impl FnMut(&Connection, i64) -> Result<Option<T>, StorageError>,
) -> Result<Option<T>, StorageError> {
    let cutoff = now - RETENTION_MS;
    for &day in files.days.range(Day::at(cutoff)..).rev() {
        let db = Connection::open_with_flags(files.path(day)?, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        if super::table_present(&db, "audit")
            && let Some(result) = visitor(&db, cutoff)?
        {
            return Ok(Some(result));
        }
    }
    Ok(None)
}

pub(super) fn sweep(files: &mut Files, now: i64) -> Result<(), StorageError> {
    let cutoff = now - RETENTION_MS;
    files.sweep_history(cutoff, |db| {
        if !super::table_present(db, "audit") {
            return Ok(false);
        }
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM audit WHERE settled_at>?1)",
            [cutoff],
            |row| row.get(0),
        )
    })
}
