use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// Only the boot probes own these scratch directories. A diagnostic deadline
/// can return before they finish; the fixture must not race their cleanup.
pub(crate) fn pending_probe_dirs(roots: &[&Path]) -> Vec<PathBuf> {
    let mut pending = Vec::new();
    for root in roots {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("inspect preflight root {root:?}: {error}"),
        };
        for entry in entries {
            let entry = entry.unwrap();
            if entry.file_name().to_string_lossy().starts_with(".atelier-preflight-") {
                pending.push(entry.path());
            }
        }
    }
    pending.sort();
    pending.dedup();
    pending
}

pub(crate) fn wait_probe_cleanup(roots: &[&Path], mut while_pending: impl FnMut()) {
    let start = Instant::now();
    let mut last_progress = start;
    let mut last_report = start;
    let mut previous = pending_probe_dirs(roots);
    while !previous.is_empty() {
        while_pending();
        thread::sleep(Duration::from_millis(20));
        let pending = pending_probe_dirs(roots);
        if pending != previous {
            last_progress = Instant::now();
        }
        // A no-progress watchdog, not a performance assertion. A confirmed
        // stuck probe is not allowed to hide a leaked handle or hang CI forever.
        assert!(pending.is_empty() || last_progress.elapsed() < Duration::from_secs(120),
            "preflight scratch cleanup made no directory progress: {pending:?}");
        if last_report.elapsed() >= Duration::from_secs(30) {
            eprintln!("waiting for preflight scratch cleanup: {pending:?}; elapsed {:?}", start.elapsed());
            last_report = Instant::now();
        }
        previous = pending;
    }
    println!("preflight scratch cleanup observed: {:?}", start.elapsed());
}
