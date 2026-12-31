#![allow(dead_code)]

use atelier_kernel::{ContractStatus, DomainPipeClient, KernelToDomainFrame, MessageReceipt};
use std::time::{Duration, Instant};

pub(crate) fn through_terminal(
    client: &DomainPipeClient,
    message_id: Option<&str>,
) -> Vec<KernelToDomainFrame> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut frames = Vec::new();
    loop {
        let frame = client
            .recv_frame_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                panic!("waiting for terminal receipt {message_id:?}: {error}; frames: {frames:?}")
            });
        let done = matches!(&frame, KernelToDomainFrame::Receipt(receipt)
            if receipt.status.is_terminal() && message_id.is_none_or(|id| receipt.message_id == id));
        frames.push(frame);
        if done {
            return frames;
        }
    }
}

pub(crate) fn terminal(client: &DomainPipeClient, message_id: Option<&str>) -> MessageReceipt {
    match through_terminal(client, message_id).pop().unwrap() {
        KernelToDomainFrame::Receipt(receipt) => receipt,
        _ => unreachable!(),
    }
}

pub(crate) fn registered(client: &DomainPipeClient, id: &str) {
    let receipt = terminal(client, Some(id));
    assert_eq!(receipt.status, ContractStatus::Completed, "{receipt:?}");
}
#[allow(dead_code)]
pub fn service_path(path: &std::path::Path, relative: &str) -> std::path::PathBuf {
    let mut directory = path.as_os_str().to_os_string();
    directory.push(".data");
    let path = std::path::PathBuf::from(directory).join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    path
}

#[allow(dead_code)]
pub fn business_path(path: &std::path::Path) -> std::path::PathBuf {
    service_path(path, "business/permanent.sqlite")
}

#[allow(dead_code)]
pub fn history_today(path: &std::path::Path, service: &str) -> std::path::PathBuf {
    service_path(path, &format!("{service}/{}.sqlite", chrono::Utc::now().date_naive()))
}

#[allow(dead_code)]
pub fn attach_audit(db: &rusqlite::Connection, path: &std::path::Path) {
    let path = history_today(path, "receipts");
    db.execute("ATTACH DATABASE ?1 AS receipt_fixture", [path.to_str().unwrap()]).unwrap();
    db.execute_batch("CREATE TABLE IF NOT EXISTS receipt_fixture.audit(
        id INTEGER PRIMARY KEY AUTOINCREMENT,message_id TEXT NOT NULL,logical_id TEXT NOT NULL,seq INTEGER NOT NULL,
        source_domain TEXT NOT NULL,target TEXT NOT NULL,message_type TEXT NOT NULL,policy TEXT NOT NULL,
        status TEXT NOT NULL,data TEXT,created_at INTEGER NOT NULL,settled_at INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS receipt_fixture.idx_audit_message ON audit(message_id);
        CREATE INDEX IF NOT EXISTS receipt_fixture.idx_audit_logical ON audit(logical_id);").unwrap();
}
