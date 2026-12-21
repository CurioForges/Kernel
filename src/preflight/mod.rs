//! Boot-only checks. Probe writes belong to exclusively created scratch directories.
mod platform;
mod services;
mod sqlite;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::StorageError;

const CHECK_LIMIT: Duration = Duration::from_secs(2);
const PHASE_LIMIT: Duration = Duration::from_secs(5);
const PAYLOAD: &[u8] = b"atelier preflight\n";

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Status {
    Passed,
    Warning,
    Unverified,
    Failed,
}

#[derive(Clone, Copy, Serialize)]
struct Outcome {
    status: Status,
    error_code: Option<i32>,
    reason: &'static str,
    suggestion: &'static str,
}

impl Outcome {
    const PASS: Self = Self {
        status: Status::Passed,
        error_code: None,
        reason: "verified",
        suggestion: "",
    };

    fn warning(reason: &'static str) -> Self {
        Self {
            status: Status::Warning,
            reason,
            suggestion: "Inspect the reported capability on this host.",
            ..Self::PASS
        }
    }

    fn unverified(reason: &'static str) -> Self {
        Self {
            status: Status::Unverified,
            suggestion: "Inspect the reported path and rerun startup after contention clears.",
            ..Self::warning(reason)
        }
    }

    fn storage(error: &StorageError) -> Self {
        match error {
            StorageError::Io(error) if error.kind() == io::ErrorKind::WouldBlock => {
                Self::unverified("database_owner_contended")
            }
            StorageError::Io(error) => Self {
                error_code: error.raw_os_error(),
                ..Self::warning("storage_io_failed")
            },
            StorageError::Sqlite(error) => Self::sqlite(error),
            StorageError::CorruptLedgerRecord(_) | StorageError::SchemaDrift { .. } => {
                Self::warning("stored_data_or_schema_invalid")
            }
            _ => Self::warning("storage_service_failed"),
        }
    }

    fn sqlite(error: &rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        if let rusqlite::Error::SqliteFailure(code, _) = error {
            return Self {
                error_code: Some(code.extended_code),
                ..if matches!(code.code, DatabaseBusy | DatabaseLocked) {
                    Self::unverified("sqlite_contention")
                } else {
                    Self::warning("sqlite_operation_failed")
                }
            };
        }
        Self::warning("sqlite_operation_failed")
    }
}

impl From<StorageError> for Outcome {
    fn from(error: StorageError) -> Self {
        Self::storage(&error)
    }
}

impl From<io::Error> for Outcome {
    fn from(error: io::Error) -> Self {
        Self {
            error_code: error.raw_os_error(),
            ..Self::warning("os_operation_failed")
        }
    }
}

impl From<rusqlite::Error> for Outcome {
    fn from(error: rusqlite::Error) -> Self {
        Self::sqlite(&error)
    }
}

type Probe = Result<(), Outcome>;

fn expect(condition: bool, reason: &'static str) -> Probe {
    if condition {
        Ok(())
    } else {
        Err(Outcome::warning(reason))
    }
}

#[derive(Serialize)]
struct Report<'a> {
    check_id: &'static str,
    phase: &'static str,
    path: &'a str,
    elapsed_ms: u128,
    #[serde(flatten)]
    outcome: Outcome,
}

fn report(
    phase: &'static str,
    check_id: &'static str,
    path: &Path,
    elapsed: Duration,
    outcome: Outcome,
) {
    // Structured codes and bounded path labels only. Raw errors can include data or credentials.
    let path: String = path.to_string_lossy().chars().take(512).collect();
    let entry = Report {
        phase,
        check_id,
        path: &path,
        elapsed_ms: elapsed.as_millis(),
        outcome,
    };
    if let Ok(json) = serde_json::to_string(&entry) {
        let _ = writeln!(io::stderr().lock(), "[KernelPreflight] {json}");
    }
}

enum Event {
    Begin(&'static str, PathBuf, Instant),
    End(Outcome),
}

struct Probes(mpsc::Sender<Event>);

impl Probes {
    fn check(&self, id: &'static str, path: &Path, probe: impl FnOnce() -> Probe) -> bool {
        if self
            .0
            .send(Event::Begin(id, path.into(), Instant::now()))
            .is_err()
        {
            return false;
        }
        let result = probe();
        let passed = result.is_ok();
        let _ = self
            .0
            .send(Event::End(result.err().unwrap_or(Outcome::PASS)));
        passed
    }

    fn unavailable(&self, ids: &[&'static str], path: &Path, reason: &'static str) {
        for &id in ids {
            self.check(id, path, || Err(Outcome::unverified(reason)));
        }
    }
}

fn supervise(
    phase: &'static str,
    path: &Path,
    check_limit: Duration,
    phase_limit: Duration,
    run: impl FnOnce(Probes) + Send + 'static,
) -> bool {
    let started = Instant::now();
    let (send, receive) = mpsc::channel();
    let mut current = ("phase", path.to_path_buf(), started);
    let mut active = false;
    let mut blocked = false;
    if let Err(error) = std::thread::Builder::new()
        .name(format!("kernel-preflight-{phase}"))
        .spawn(move || run(Probes(send)))
    {
        report(
            phase,
            current.0,
            &current.1,
            started.elapsed(),
            error.into(),
        );
        return false;
    }
    loop {
        let remaining = check_limit
            .saturating_sub(current.2.elapsed())
            .min(phase_limit.saturating_sub(started.elapsed()));
        match receive.recv_timeout(remaining) {
            Ok(Event::Begin(id, path, began)) => {
                current = (id, path, began);
                active = true;
            }
            Ok(Event::End(outcome)) => {
                blocked |= outcome.status == Status::Failed;
                report(phase, current.0, &current.1, current.2.elapsed(), outcome);
                current = ("phase", path.into(), Instant::now());
                active = false;
            }
            Err(RecvTimeoutError::Disconnected) if !active => return blocked,
            Err(error) => {
                let reason = if error == RecvTimeoutError::Timeout {
                    "probe_deadline_exceeded"
                } else {
                    "probe_worker_stopped"
                };
                report(
                    phase,
                    current.0,
                    &current.1,
                    current.2.elapsed(),
                    Outcome::unverified(reason),
                );
                report(
                    phase,
                    "E20",
                    path,
                    started.elapsed(),
                    Outcome {
                        suggestion: "Recheck the reported scratch path when blocked I/O returns.",
                        ..Outcome::unverified("cleanup_not_confirmed")
                    },
                );
                return blocked;
            }
        }
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> io::Result<Self> {
        let path = parent.join(format!(
            ".atelier-preflight-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn remove(self) -> Probe {
        fs::remove_dir_all(self.0)?;
        Ok(())
    }
}

fn cleanup(p: &Probes, scratch: Scratch) {
    let path = scratch.0.clone();
    if p.0.send(Event::Begin("E20", path, Instant::now())).is_err() {
        // The caller already reported unconfirmed cleanup at its deadline.
        let _ = scratch.remove();
    } else {
        let result = scratch.remove();
        let _ = p.0.send(Event::End(result.err().unwrap_or(Outcome::PASS)));
    }
}

fn directory(path: &Path) -> Probe {
    fs::create_dir_all(path).map_err(|error| {
        let kind = error.kind();
        let mut outcome = Outcome::from(error);
        outcome.reason = match kind {
            io::ErrorKind::NotADirectory | io::ErrorKind::AlreadyExists => {
                "required_path_is_not_a_directory"
            }
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                "required_directory_cannot_be_created"
            }
            _ => return outcome,
        };
        outcome.status = Status::Failed;
        outcome
    })
}

fn required_directory_access_failure(error: io::Error, reason: &'static str) -> Outcome {
    let kind = error.kind();
    let outcome = Outcome::from(error);
    match kind {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Outcome {
            status: Status::Failed,
            reason,
            suggestion: "Check the kernel access and write permissions on the required directory.",
            ..outcome
        },
        _ => outcome,
    }
}

fn file_probe(dir: &Path) -> Probe {
    let file = dir.join("file");
    let mut writer = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)?;
    writer.write_all(PAYLOAD)?;
    writer.sync_all()?;
    drop(writer);
    expect(fs::read(&file)? == PAYLOAD, "file_readback_mismatch")?;
    fs::remove_file(file)?;
    Ok(())
}

fn canonical_db_dir(path: &Path, parent: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path.parent().unwrap_or(parent).to_path_buf()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => parent.canonicalize(),
        Err(error) => Err(error),
    }
}

pub(crate) fn prerequisites(
    db: &Path,
    root: Option<&Path>,
    program: Option<PathBuf>,
) -> Result<(), StorageError> {
    let db = db.to_owned();
    let root = root.map(Path::to_owned);
    let label = db.clone();
    let blocked = supervise(
        "prerequisites",
        &label,
        CHECK_LIMIT,
        PHASE_LIMIT,
        move |p| {
            let mut db_dir = None;
            p.check("E01", &db, || {
                let parent = db
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                directory(parent)?;
                db_dir = Some(canonical_db_dir(&db, parent)?);
                Ok(())
            });
            let root = root
                .as_deref()
                .or(db_dir.as_deref())
                .unwrap_or(Path::new("."));
            let mut object_dir = None;
            p.check("E01", root, || {
                directory(root)?;
                object_dir = Some(root.canonicalize().map_err(|error| {
                    required_directory_access_failure(
                        error,
                        "required_directory_cannot_be_resolved",
                    )
                })?);
                Ok(())
            });
            let mut scratches = Vec::new();
            for dir in [db_dir.as_deref(), object_dir.as_deref()] {
                if let Some(dir) = dir {
                    let mut scratch = None;
                    p.check("E02", dir, || {
                        let created = Scratch::new(dir).map_err(|error| {
                            required_directory_access_failure(
                                error,
                                "required_directory_not_writable",
                            )
                        })?;
                        let result = file_probe(&created.0);
                        scratch = Some(created);
                        result
                    });
                    scratches.push(scratch);
                } else {
                    p.unavailable(&["E02"], &db, "directory_unverified");
                    scratches.push(None);
                }
            }
            if let Some(scratch) = &scratches[0] {
                sqlite::run(&p, &scratch.0, program.as_deref());
            } else {
                p.unavailable(
                    &["E03", "E04", "E05", "E06", "E07", "E08", "E09"],
                    &db,
                    "scratch_directory_unavailable",
                );
            }
            platform::run(&p, program.as_deref());
            for scratch in scratches.into_iter().flatten() {
                cleanup(&p, scratch);
            }
        },
    );
    if blocked {
        return Err(io::Error::other(
            "kernel preflight confirmed a required directory is unavailable or not writable",
        )
        .into());
    }
    Ok(())
}

pub(crate) fn runtime(db_dir: &Path, root: &Path) {
    let db_dir = db_dir.to_owned();
    let root = root.to_owned();
    let label = db_dir.clone();
    supervise("services", &label, CHECK_LIMIT, PHASE_LIMIT, move |p| {
        services::run(&p, &db_dir, &root);
    });
}

pub(crate) fn initialize<T>(
    live: bool,
    id: &'static str,
    path: &Path,
    init: impl FnOnce() -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    if !live {
        return init();
    }
    let started = Instant::now();
    let (done, wait) = mpsc::channel::<()>();
    let label = path.to_owned();
    let _observer = std::thread::Builder::new()
        .name("kernel-init-deadline".into())
        .spawn(move || {
            if wait.recv_timeout(CHECK_LIMIT) == Err(RecvTimeoutError::Timeout) {
                report(
                    "initialize",
                    id,
                    &label,
                    started.elapsed(),
                    Outcome::unverified("live_initialization_still_running"),
                );
            }
        });
    let result = init();
    let _ = done.send(());
    let outcome = result.as_ref().err().map_or(Outcome::PASS, |error| {
        let mut outcome = Outcome::storage(error);
        if outcome.status != Status::Unverified {
            outcome.status = Status::Failed;
        }
        outcome
    });
    report("initialize", id, path, started.elapsed(), outcome);
    result
}

pub(crate) use platform::fixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[path = "native_scratch_fault.rs"]
    mod native_scratch_fault;

    #[test]
    fn scratch_permission_or_read_only_errors_block_but_uncertain_errors_warn() {
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::ReadOnlyFilesystem,
        ] {
            for reason in [
                "required_directory_cannot_be_resolved",
                "required_directory_not_writable",
            ] {
                let outcome = required_directory_access_failure(io::Error::from(kind), reason);
                assert!(outcome.status == Status::Failed);
                assert_eq!(outcome.reason, reason);
            }
        }
        let outcome = required_directory_access_failure(
            io::Error::from(io::ErrorKind::WouldBlock),
            "required_directory_not_writable",
        );
        assert!(outcome.status == Status::Warning);
        assert_eq!(outcome.reason, "os_operation_failed");
    }

    #[test]
    fn timed_out_probe_is_unverified_and_can_finish_its_own_cleanup() {
        let (release, blocked) = mpsc::channel();
        let (finished, completion) = mpsc::channel();
        let path = std::env::temp_dir();
        let label = path.clone();
        let failed = supervise(
            "controlled_timeout",
            &label,
            Duration::from_millis(35),
            Duration::from_secs(2),
            move |p| {
                let scratch = Scratch::new(&path).unwrap();
                let label = scratch.0.clone();
                p.check("E02", &label, || {
                    blocked.recv().unwrap();
                    Ok(())
                });
                cleanup(&p, scratch);
                finished.send(label).unwrap();
            },
        );
        assert!(!failed);
        assert!(completion.try_recv().is_err());
        release.send(()).unwrap();
        let scratch = completion.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!scratch.exists());
    }
}
