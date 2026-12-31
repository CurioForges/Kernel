use super::*;
use crate::services::daily::{Day, Files, RETENTION_MS};

#[test]
fn issue113_log_history_orders_by_global_id_and_reclaims_only_expired_days() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.sqlite");
    let midnight = Day::at((now_secs_f64() * 1000.0) as i64).start();
    let last_yesterday = midnight as f64 / 1000.0 - 0.001;
    let store = LogStore::open_checked(Some(&path), None, true).unwrap();
    let logs = [
        (last_yesterday - 1.0, "older"),
        (midnight as f64 / 1000.0, "today"),
        (last_yesterday, "late"),
    ];
    for (ts, text) in logs {
        store
            .emit(LogRecord {
                ts,
                message: text.into(),
                ..Default::default()
            })
            .unwrap();
    }
    store.flush(Duration::from_secs(5)).unwrap();
    let first = store
        .query_page(&LogQuery {
            limit: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(first.logs[0].message, "late");
    assert_eq!(first.next_before_id, first.logs[0].id);
    drop(store);

    let store = LogStore::open_checked(Some(&path), None, true).unwrap();
    let next = store
        .query_page(&LogQuery {
            limit: 10,
            before_id: first.next_before_id,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        next.logs
            .iter()
            .map(|record| record.message.as_str())
            .collect::<Vec<_>>(),
        ["today", "older"]
    );
    let mut files = Files::open(dir.path().to_owned()).unwrap();
    assert_eq!(files.days.len(), 2);
    let previous = files.path(Day::at(midnight - 1)).unwrap();
    drop(store);
    LogStore::collect_expired(&mut files, last_yesterday - 0.001).unwrap();
    assert!(previous.exists());
    // The collector receives the already-subtracted cutoff. Querying the late
    // record did not move its timestamp or its day membership.
    let expiry = last_yesterday + RETENTION_MS as f64 / 1000.0;
    LogStore::collect_expired(&mut files, expiry - RETENTION_MS as f64 / 1000.0).unwrap();
    assert!(!previous.exists());
    assert_eq!(files.days.len(), 1);
}
