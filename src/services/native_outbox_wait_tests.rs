//! Native wait regressions; compiled only for the kernel unit suite.
use super::*;
use std::{sync::mpsc, thread};

fn with_parked_empty_receiver(
    timeout: Duration,
    action: impl FnOnce(
        PipeSender,
        mpsc::Receiver<(Result<KernelToDomainFrame, RecvTimeoutError>, Duration)>,
    ),
) {
    let db = Arc::new(Mutex::new(Connection::open_in_memory().unwrap()));
    initialize(&db.lock()).unwrap();
    let (tx, rx) = channel(db.clone());
    thread::scope(|scope| {
        let guard = db.lock();
        let (observed, result) = mpsc::channel();
        scope.spawn(move || {
            let start = Instant::now();
            let outcome = rx.recv_timeout(timeout);
            observed.send((outcome, start.elapsed())).unwrap();
        });

        // The empty receiver holds state while blocked on the DB. Once we
        // release the DB and acquire state, it has entered the wait path.
        let limit = Instant::now() + Duration::from_secs(3);
        while tx.0.state.try_lock().is_some() {
            if Instant::now() >= limit {
                drop(guard);
                panic!("receiver never reached the empty queue");
            }
            thread::yield_now();
        }
        drop(guard);
        {
            let state =
                tx.0.state
                    .try_lock_for(Duration::from_secs(3))
                    .expect("receiver did not park");
            assert!(!state.closed);
            assert_eq!(state.pending, 0);
            assert!(state.lease.is_none());
        }
        action(tx, result);
    });
}

#[test]
fn false_wakes_neither_return_early_nor_restart_the_elapsed_deadline() {
    let budget = Duration::from_millis(400);
    with_parked_empty_receiver(budget, |tx, result| {
        let watchdog = Instant::now() + Duration::from_secs(3);
        let mut actual_wakes = 0;
        loop {
            // Wake the real Condvar without changing queue state. notify_one
            // witnesses an actual parked thread, not just a notification call.
            {
                let state =
                    tx.0.state
                        .try_lock_for(Duration::from_secs(2))
                        .expect("outbox state stalled");
                if !state.closed && tx.0.wake.notify_one() {
                    actual_wakes += 1;
                }
            }
            match result.recv_timeout(Duration::from_millis(5)) {
                Ok((outcome, elapsed)) => {
                    assert!(
                        matches!(outcome, Err(RecvTimeoutError::Timeout)),
                        "{outcome:?}"
                    );
                    assert!(elapsed >= budget, "{elapsed:?} < {budget:?}");
                    assert!(
                        actual_wakes > 0,
                        "no false wake reached the parked receiver"
                    );
                    eprintln!(
                        "outbox false-wakes={actual_wakes} elapsed_us={}",
                        elapsed.as_micros()
                    );
                    break;
                }
                Err(RecvTimeoutError::Timeout) if Instant::now() < watchdog => {}
                other => panic!("deadline did not complete during false wakes: {other:?}"),
            }
        }
    });
}

#[test]
fn dropping_last_sender_wakes_receiver_without_waiting_for_timeout() {
    with_parked_empty_receiver(Duration::from_secs(12), |tx, result| {
        let remaining_owner = tx.clone();
        drop(tx);
        assert!(matches!(
            result.recv_timeout(Duration::from_millis(25)),
            Err(RecvTimeoutError::Timeout)
        ));
        drop(remaining_owner);
        let (outcome, _) = result
            .recv_timeout(Duration::from_secs(3))
            .expect("last sender did not wake receiver");
        assert!(
            matches!(outcome, Err(RecvTimeoutError::Disconnected)),
            "{outcome:?}"
        );
    });
}
