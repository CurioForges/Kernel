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
    let period = Period::new("historical-period".into(), None);
    let mut terminal = LogRecord {
        causal: Some(serde_json::json!({
            "kernel_instance":"test-kernel","period_id":period.id,"producer_domain":"worker",
            "producer_generation":1
        })),
        ts: last_yesterday,
        message: "late".into(),
        ephemeral: true,
        done: true,
        state: Some(ProgressState::Failed),
        key: Some("job".into()),
        frac: Some(0.25),
        ..Default::default()
    };
    store.emit_scoped(&mut terminal, Some(&period)).unwrap();
    store.flush(Duration::from_secs(5)).unwrap();
    let first = store
        .query_page(&LogQuery {
            limit: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(first.logs[0].message, "late");
    assert_eq!(first.logs[0].state, Some(ProgressState::Failed));
    assert_eq!(first.next_before_id, first.logs[0].id);
    drop(store);

    // Simulate an already-retained day from before group selection was added.
    let mut files = Files::open(dir.path().to_owned()).unwrap();
    let previous = files.path(Day::at(midnight - 1)).unwrap();
    let old_day = Connection::open(&previous).unwrap();
    old_day
        .execute_batch(
            "DROP INDEX idx_hub_logs_causal_group_id;
         DROP INDEX idx_hub_logs_causal_parent_group_id;",
        )
        .unwrap();
    drop(old_day);
    let store = LogStore::open_checked(Some(&path), None, true).unwrap();
    let old_day = Connection::open(&previous).unwrap();
    let group_indexes: i64 = old_day
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN
         ('idx_hub_logs_causal_group_id', 'idx_hub_logs_causal_parent_group_id')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(group_indexes, 2);
    drop(old_day);
    assert_eq!(
        store.query_page(&LogQuery::default()).unwrap().logs[0].frac,
        Some(0.25)
    );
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
    assert_eq!(files.days.len(), 2);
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
