use std::fs::File;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, TransactionBehavior};

use crate::{DomainStorageEngine, KernelLedger};

use super::platform::{Fixture, LOCK_FILE, SQLITE_FILE};
use super::{Outcome, Probes, expect};

const BUSY_LIMIT: Duration = Duration::from_millis(60);

fn rows(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM probe", [], |row| row.get(0))
}

fn busy(result: rusqlite::Result<()>) -> bool {
    matches!(result, Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == ErrorCode::DatabaseBusy)
}

pub(super) fn run(p: &Probes, dir: &Path, program: Option<&Path>) {
    let db = dir.join(SQLITE_FILE);
    p.check("E03", dir, || {
        let program = program.ok_or(Outcome::unverified(
            "embedded_host_has_no_fixture_executable",
        ))?;
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.join(LOCK_FILE))?;
        let child = Fixture::start(program, dir, "file")?;
        expect(
            matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
            "file_lock_contention_not_observed",
        )?;
        child.finish()?;
        file.try_lock().map_err(io_error)?;
        file.unlock()?;
        Ok(())
    });
    p.check("E04", &db, || {
        let path = dir.join("owner.db");
        let (_, owner) = crate::services::database::acquire_database_owner(&path)?;
        expect(
            matches!(
                crate::services::database::acquire_database_owner(&path),
                Err(crate::StorageError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock
            ),
            "second_database_owner_admitted",
        )?;
        drop(owner);
        let _ = crate::services::database::acquire_database_owner(&path)?;
        Ok(())
    });
    let mut initialized = None;
    p.check("E05", &db, || {
        let ledger = KernelLedger::open_with_db(Some(&db))?;
        let storage = DomainStorageEngine::open_file(&db)?;
        storage.ensure_domain_table("preflight")?;
        initialized = Some((ledger, storage));
        Ok(())
    });
    p.check("E06", &db, || {
        let (ledger, storage) = initialized
            .take()
            .ok_or(Outcome::unverified("sqlite_fixture_unavailable"))?;
        let conn = ledger.db_conn.as_ref().unwrap().lock();
        let settings = crate::services::storage::sqlite_journal_settings(&conn)?;
        verify_wal(settings, 2, "ledger_wal_or_full_sync_not_observed")?;
        verify_wal(
            storage.journal_settings()?,
            1,
            "storage_wal_or_normal_sync_not_observed",
        )?;
        let (busy, frames, written): (i64, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(FULL)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        expect(
            busy == 0 && frames >= 0 && frames == written,
            "checkpoint_incomplete",
        )
    });
    let created = p.check("E07", &db, || {
        let mut conn = Connection::open(&db)?;
        conn.execute_batch("CREATE TABLE probe(value INTEGER)")?;
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO probe VALUES (1)", [])?;
        tx.commit()?;
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO probe VALUES (2)", [])?;
        tx.rollback()?;
        conn.close().map_err(|(_, error)| error)?;
        expect(
            rows(&Connection::open(&db)?)? == 1,
            "commit_or_rollback_mismatch",
        )
    });
    if !created {
        p.unavailable(&["E08", "E09"], &db, "transaction_fixture_unavailable");
        return;
    }

    p.check("E08", &db, || {
        let mut writer = Connection::open(&db)?;
        let reader = Connection::open(&db)?;
        reader.busy_timeout(BUSY_LIMIT)?;
        let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO probe VALUES (2)", [])?;
        expect(rows(&reader)? == 1, "uncommitted_write_visible")?;
        expect(
            busy(reader.execute_batch("CREATE TABLE contention(value INTEGER)")),
            "ddl_contention_not_observed",
        )?;
        tx.commit()?;
        expect(rows(&reader)? == 2, "committed_write_not_visible")?;
        reader.execute_batch("CREATE TABLE contention(value INTEGER)")?;
        Ok(())
    });
    p.check("E09", &db, || {
        let program = program.ok_or(Outcome::unverified(
            "embedded_host_has_no_fixture_executable",
        ))?;
        let conn = Connection::open(&db)?;
        conn.busy_timeout(BUSY_LIMIT)?;
        let child = Fixture::start(program, dir, "sqlite")?;
        expect(
            busy(conn.execute_batch("BEGIN IMMEDIATE")),
            "cross_process_sqlite_contention_not_observed",
        )?;
        child.finish()?;
        conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK")?;
        Ok(())
    });
}

fn io_error(error: std::fs::TryLockError) -> std::io::Error {
    error.into()
}

fn verify_wal(settings: (String, i64), expected_sync: i64, reason: &'static str) -> super::Probe {
    expect(
        settings.0.eq_ignore_ascii_case("wal") && settings.1 == expected_sync,
        reason,
    )
}

#[cfg(test)]
#[test]
fn sqlite_without_wal_is_reported_without_inferring_the_cause() {
    let db = Connection::open_in_memory().unwrap();
    let settings = crate::services::storage::sqlite_journal_settings(&db).unwrap();
    let outcome = verify_wal(settings, 2, "wal_not_observed").unwrap_err();
    assert!(outcome.status == super::Status::Warning);
    assert_eq!(outcome.reason, "wal_not_observed");
}
