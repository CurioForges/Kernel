use std::path::Path;

use parking_lot::Mutex;
use rusqlite::{Connection, TransactionBehavior, params};

use super::{DomainProcessSpec, SupervisorError};
use crate::services::storage::{StorageError, verify_sqlite_table_columns};

pub(crate) const TABLE: &str = "kernel_domain_assembly";
pub(crate) const COLUMNS: &[&str] = &["domain_id", "spec_json"];

pub(crate) struct AssemblyStore {
    db: Mutex<Connection>,
    #[cfg(test)]
    lose_commit_result: std::sync::atomic::AtomicBool,
}

impl AssemblyStore {
    pub(crate) fn open(path: &Path) -> Result<Self, StorageError> {
        // The host already holds the database owner and has enabled WAL.
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;
             CREATE TABLE IF NOT EXISTS kernel_domain_assembly (
                 domain_id TEXT NOT NULL PRIMARY KEY,
                 spec_json TEXT NOT NULL
             );",
        )?;
        verify_sqlite_table_columns(&db, TABLE, COLUMNS)?;
        Ok(Self {
            db: Mutex::new(db),
            #[cfg(test)]
            lose_commit_result: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(crate) fn load(&self) -> Result<Vec<DomainProcessSpec>, StorageError> {
        let db = self.db.lock();
        let mut query = db.prepare("SELECT domain_id, spec_json FROM kernel_domain_assembly")?;
        let mut rows = query.query([])?;
        let mut specs = Vec::new();
        while let Some(row) = rows.next()? {
            let domain: String = row.get(0)?;
            let raw: String = row.get(1)?;
            let spec = serde_json::from_str::<DomainProcessSpec>(&raw)
                .ok()
                .filter(|spec| spec.domain_id == domain && DomainProcessSpec::valid_id(&domain))
                .ok_or(StorageError::CorruptAssemblyRecord)?;
            specs.push(spec);
        }
        Ok(specs)
    }

    pub(super) fn change(
        &self,
        domain: &str,
        spec: Option<&DomainProcessSpec>,
        before_commit: impl FnOnce() -> Result<(), SupervisorError>,
    ) -> Result<(), SupervisorError> {
        let payload = spec.map(serde_json::to_string).transpose().map_err(|_| {
            SupervisorError::AssemblyPersistenceFailed { sqlite_code: None }
        })?;
        let mut db = self.db.lock();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| write_error(&error, false))?;
        let write = match payload {
            Some(payload) => tx.execute(
                "INSERT INTO kernel_domain_assembly (domain_id, spec_json) VALUES (?1, ?2)
                 ON CONFLICT (domain_id) DO UPDATE SET spec_json = excluded.spec_json",
                params![domain, payload],
            ),
            None => tx.execute(
                "DELETE FROM kernel_domain_assembly WHERE domain_id = ?1",
                [domain],
            ),
        };
        if let Err(error) = write {
            return Err(write_error(&error, !tx.is_autocommit() && tx.rollback().is_err()));
        }
        if let Err(error) = before_commit() {
            if let Err(rollback_error) = tx.rollback() {
                return Err(write_error(&rollback_error, true));
            }
            return Err(error);
        }
        // Keep ownership of the transaction on a failed COMMIT so the result
        // reflects whether rollback was confirmed.
        let commit = tx.execute_batch("COMMIT");
        #[cfg(test)]
        let commit = commit.and_then(|()| {
            if self.lose_commit_result.swap(false, std::sync::atomic::Ordering::AcqRel) {
                Err(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_FSYNC),
                    None,
                ))
            } else {
                Ok(())
            }
        });
        if let Err(error) = commit {
            let unknown = tx.is_autocommit() || tx.rollback().is_err();
            return Err(write_error(&error, unknown));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn lose_next_commit_result(&self) {
        self.lose_commit_result.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn write_error(error: &rusqlite::Error, unknown: bool) -> SupervisorError {
    let sqlite_code = error.sqlite_error().map(|code| code.extended_code);
    if unknown {
        SupervisorError::AssemblyOutcomeUnknown { sqlite_code }
    } else {
        SupervisorError::AssemblyPersistenceFailed { sqlite_code }
    }
}
