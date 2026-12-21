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

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn elapsed_outbox_deadline_survives_process_realtime_jumps() {
    use std::{fs, process::Command, time::SystemTime};

    const CHILD: &str = "ATELIER_CI52_REALTIME_CHILD";
    const EXACT: &str = "services::outbox::native_outbox_wait_tests::elapsed_outbox_deadline_survives_process_realtime_jumps";

    if std::env::var_os(CHILD).is_none() {
        let fixture = tempfile::tempdir().unwrap();
        let library = fixture.path().join("clock.so");
        let build = Command::new("cc")
            .args(["-shared", "-fPIC", "-std=c11", "-o"])
            .arg(&library)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/ci/native_wall_clock.c"
            ))
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let log = fixture.path().join("result.log");
        let stdout = fs::File::create(&log).unwrap();
        let stderr = stdout.try_clone().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", EXACT, "--nocapture"])
            .env("LD_PRELOAD", library)
            .env(CHILD, "1")
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .unwrap();
        let max = Instant::now() + Duration::from_secs(15);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= max {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "isolated clock test timed out: {}",
                    fs::read_to_string(log).unwrap()
                );
            }
            thread::sleep(Duration::from_millis(10));
        };
        let evidence = fs::read_to_string(log).unwrap();
        assert!(
            status.success() && evidence.contains("clock-shift-witness: 3"),
            "{status}: {evidence}"
        );
        for line in evidence
            .lines()
            .filter(|line| line.starts_with("shift_seconds="))
        {
            eprintln!("{line}");
        }
        return;
    }

    let symbol = unsafe {
        libc::dlsym(
            libc::RTLD_DEFAULT,
            c"atelier_fixture_set_realtime_shift".as_ptr(),
        )
    };
    assert!(!symbol.is_null());
    let shift: unsafe extern "C" fn(libc::c_long) = unsafe { std::mem::transmute(symbol) };
    let budget = Duration::from_millis(400);
    let mut durations = Vec::new();
    for signed_seconds in [0, 3600, -3600] {
        with_parked_empty_receiver(budget, |tx, result| {
            let before = SystemTime::now();
            let mono = Instant::now();
            unsafe { shift(signed_seconds) };
            let after = SystemTime::now();
            assert!(mono.elapsed() < Duration::from_secs(1));
            match signed_seconds {
                3600 => assert!(
                    (3599..=3601).contains(&after.duration_since(before).unwrap().as_secs())
                ),
                -3600 => assert!(
                    (3599..=3601).contains(&before.duration_since(after).unwrap().as_secs())
                ),
                _ => assert!(after.duration_since(before).unwrap() < Duration::from_secs(1)),
            }
            let woke = tx.0.state.lock().pending == 0 && tx.0.wake.notify_one();
            assert!(woke, "no real parked receiver observed the clock variant");
            let observed = result.recv_timeout(Duration::from_secs(2));
            unsafe { shift(0) };
            let (outcome, elapsed) = observed.unwrap();
            assert!(matches!(outcome, Err(RecvTimeoutError::Timeout)));
            assert!((budget..budget + Duration::from_millis(750)).contains(&elapsed));
            durations.push(elapsed);
            eprintln!(
                "shift_seconds={signed_seconds} elapsed_us={}",
                elapsed.as_micros()
            );
        });
    }
    for shifted in &durations[1..] {
        assert!(shifted.abs_diff(durations[0]) < Duration::from_millis(750));
    }
    eprintln!("clock-shift-witness: 3");
}
