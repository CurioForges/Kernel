use super::*;
use crate::services::logs::causal::Period;
use serde_json::json;

fn log(period: &Period) -> LogRecord {
    LogRecord {
        causal: Some(
            json!({"event":"log","kernel_instance":"test","message_id":period.id,"period_id":period.id,"attribution":"verified"}),
        ),
        ..Default::default()
    }
}

#[test]
fn filtered_and_failed_outputs_cannot_become_parents() {
    let root = tempfile::tempdir().unwrap();
    let logger = KernelLogHub::new(Some(&root.path().join("logger.db"))).unwrap();
    logger.set_console_enabled(false);
    let parent = Period::new("a".into(), None);
    let child = Period::new("b".into(), Some(parent.clone()));
    for ephemeral in [false, true] {
        logger.reinject_scoped(
            LogRecord {
                ephemeral,
                console_only: !ephemeral,
                ..log(&parent)
            },
            None,
            Some(&parent),
        );
    }
    let spool = Connection::open(root.path().join("logger.db.log-spool.sqlite")).unwrap();
    spool.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON pending_logs BEGIN SELECT RAISE(FAIL,'fault'); END;").unwrap();
    logger.reinject_scoped(log(&parent), None, Some(&parent));
    assert_eq!(logger.missed(), 1);
    assert!(logger.persistence_error().is_some());
    spool.execute_batch("DROP TRIGGER fail").unwrap();
    let live = logger.subscribe();
    logger.reinject_scoped(log(&child), None, Some(&child));
    assert!(live.recv().unwrap().causal.unwrap()["parent_period_id"].is_null());
    logger.reinject_scoped(log(&parent), None, Some(&parent));
    logger.reinject_scoped(log(&child), None, Some(&child));
    assert_eq!(
        live.try_iter().last().unwrap().causal.unwrap()["parent_period_id"],
        "a"
    );
}

#[test]
fn concurrent_outputs_follow_the_journal_and_release_the_last_ancestor() {
    let logger = KernelLogHub::new(None).unwrap();
    logger.set_console_enabled(false);
    let parent = Period::new("a".into(), None);
    let weak = Arc::downgrade(&parent);
    let child = Period::new("b".into(), Some(parent.clone()));
    let start = std::sync::Barrier::new(16);
    thread::scope(|scope| {
        for index in 0..16 {
            let period = if index % 3 == 0 { &parent } else { &child };
            let (logger, start) = (&logger, &start);
            scope.spawn(move || {
                start.wait();
                logger.reinject_scoped(log(period), None, Some(period));
            });
        }
    });
    logger.flush(Duration::from_secs(10)).unwrap();
    let logs = logger.query_logs(20, None, None, None, None, None).unwrap();
    assert_eq!(logs.len(), 16);
    let mut previous = 0;
    let mut seen = false;
    for row in logs.iter().rev() {
        let meta = row.causal.as_ref().unwrap();
        let sequence = meta["sequence"].as_u64().unwrap();
        assert!(sequence > previous);
        previous = sequence;
        if meta["message_id"] == "a" {
            seen = true;
        } else {
            assert_eq!(meta["parent_period_id"].as_str(), seen.then_some("a"));
        }
    }
    drop(parent);
    let mut tail = child;
    for i in 0..50000 {
        tail = Period::new(i.to_string(), Some(tail));
    }
    assert!(weak.upgrade().is_some());
    drop(tail);
    assert!(weak.upgrade().is_none());
}
