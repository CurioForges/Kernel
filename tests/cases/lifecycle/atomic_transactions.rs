use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

struct Step<P, A>(P, A);

impl<P, A> Prepare for Step<P, A>
where
    P: FnMut(Transaction) -> Result<(), &'static str>,
    A: FnMut(Transaction),
{
    type Error = &'static str;

    fn prepare(&mut self, transaction: Transaction) -> Result<(), Self::Error> {
        self.0(transaction)
    }

    fn abort(&mut self, transaction: Transaction) {
        self.1(transaction);
    }
}

#[test]
fn ordered_prepare_keeps_old_data_visible_until_one_publication() {
    let mut owner = Publisher::new().unwrap();
    if cfg!(unix) {
        let PublicationWord::Shared(reader) = &owner.word else {
            unreachable!()
        };
        assert!(reader.mapping.get_os_id().len() <= 31);
    }
    let reader = Reader::open(owner.session()).unwrap();
    let old = reader.view().pin().unwrap();
    let data = RefCell::new(HashMap::from([(old, vec!["old"])]));
    let mut first = Step(
        |tx: Transaction| {
            assert_eq!(tx.phase, Phase::Preparing);
            data.borrow_mut().insert(tx.version, vec!["first"]);
            assert_eq!(data.borrow()[&reader.view().pin().unwrap()], ["old"]);
            Ok(())
        },
        |_| panic!("successful preparation must not be undone"),
    );
    let mut second = Step(
        |tx: Transaction| {
            assert_eq!(tx.phase, Phase::Preparing);
            data.borrow_mut()
                .get_mut(&tx.version)
                .unwrap()
                .push("second");
            assert_eq!(reader.view().pin(), Some(old));
            Ok(())
        },
        |_| panic!("successful preparation must not be undone"),
    );
    let committed = owner.execute(old, &mut [&mut first, &mut second]).unwrap();
    assert_eq!(committed.phase, Phase::Committed);
    let published = reader.view().pin().unwrap();
    assert_eq!(published, committed.version);
    assert_eq!(data.borrow()[&published], ["first", "second"]);

    let mut duplicate = Step(|_| panic!("stale attempts must not prepare"), |_| {});
    assert_eq!(
        owner.execute(old, &mut [&mut duplicate]),
        Err(TransactionError::StaleVersion)
    );
    assert_eq!(reader.view().pin(), Some(published));
}

#[test]
fn failed_prepare_cleans_partial_and_prior_steps_in_reverse_order() {
    let mut owner = Publisher::new().unwrap();
    let reader = Reader::open(owner.session()).unwrap();
    let old = reader.view().pin().unwrap();
    let resources = RefCell::new(Vec::new());
    let reader = &reader;
    let resources = &resources;
    let step = |label, result| {
        Step(
            move |tx: Transaction| {
                assert_eq!(tx.phase, Phase::Preparing);
                assert_eq!(reader.view().pin(), Some(old));
                resources.borrow_mut().push((label, tx.version));
                result
            },
            move |tx: Transaction| {
                assert_eq!(tx.phase, Phase::Aborted);
                assert_eq!(reader.view().pin(), Some(old));
                assert_eq!(resources.borrow_mut().pop(), Some((label, tx.version)));
            },
        )
    };
    let mut first = step("first", Ok(()));
    let mut second = step("second", Err("failed after creating candidate data"));
    let mut unstarted = Step(
        |_| panic!("step after failure must not start"),
        |_| panic!("unstarted step must not be cancelled"),
    );
    let Err(TransactionError::Prepare { transaction, error }) =
        owner.execute(old, &mut [&mut first, &mut second, &mut unstarted])
    else {
        panic!("expected preparation failure");
    };
    assert_eq!(error, "failed after creating candidate data");
    assert_eq!(transaction.phase, Phase::Aborted);
    assert!(resources.borrow().is_empty());
    assert_eq!(reader.view().pin(), Some(old));

    let committed = owner.execute::<&str>(old, &mut []).unwrap();
    assert!(committed.version.epoch > transaction.version.epoch);
    assert_eq!(
        owner.execute::<&str>(transaction.version, &mut []),
        Err(TransactionError::StaleVersion)
    );
}

#[test]
fn unwinding_a_step_releases_its_candidate() {
    let mut owner = Publisher::new().unwrap();
    let old = owner.view().pin().unwrap();
    let removed = std::cell::Cell::new(false);
    let mut step = Step(
        |_| panic!("participant unwound"),
        |tx: Transaction| {
            assert_eq!(tx.phase, Phase::Aborted);
            removed.set(true);
        },
    );
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        owner.execute(old, &mut [&mut step])
    }));
    assert!(result.is_err());
    assert!(removed.get());
    assert_eq!(owner.view().pin(), Some(old));
}

#[test]
fn epoch_exhaustion_does_not_wrap_or_run_prepare() {
    let mut owner = Publisher::new().unwrap();
    owner.allocated = NonZeroU64::MAX;
    let old = owner.view().pin().unwrap();
    let mut step = Step(|_| panic!("exhausted epochs must not prepare"), |_| {});
    assert_eq!(
        owner.execute(old, &mut [&mut step]),
        Err(TransactionError::VersionExhausted)
    );
    assert_eq!(owner.view().pin(), Some(old));
}

#[test]
fn native_atomic_word_is_aligned_in_publisher_and_child() {
    let owner = Publisher::new().unwrap();
    let PublicationWord::Shared(mapping) = &owner.word else {
        panic!("native acceptance requires an actual shared mapping");
    };
    assert_native_atomic_word(mapping);

    let mut child = Fixture::spawn("reader-layout", Some(owner.session()));
    assert_eq!(child.receive(), "aligned-u64 epoch=1");
    child.close_control();
    assert!(child.wait().success());
}

fn assert_native_atomic_word(reader: &Reader) {
    let ptr = reader.word_ptr();
    assert_eq!(ptr.cast::<u8>(), reader.mapping.as_ptr());
    assert!(ptr.is_aligned());
    assert_eq!(size_of::<AtomicU64>(), 8);
    assert!(reader.mapping.len() >= size_of::<AtomicU64>());
}

#[test]
fn concurrent_readers_and_child_pin_across_commit() {
    let mut owner = Publisher::new().unwrap();
    let reader = Reader::open(owner.session()).unwrap();
    let view = reader.view();
    let old = view.pin().unwrap();
    let mut child = Fixture::participant(owner.session());
    assert_eq!(child.receive(), "1 1");

    thread::scope(|scope| {
        let (report, snapshots) = mpsc::channel();
        let mut gates = Vec::new();
        for _ in 0..4 {
            let view = &view;
            let report = report.clone();
            let (advance, phase) = mpsc::channel();
            gates.push(advance);
            scope.spawn(move || {
                let pinned = view.pin().unwrap();
                report.send((pinned, Some(pinned))).unwrap();
                for _ in 0..2 {
                    phase.recv_timeout(TIMEOUT).unwrap();
                    report.send((pinned, view.pin())).unwrap();
                }
            });
        }
        let verify = |current| {
            for _ in 0..4 {
                assert_eq!(
                    snapshots.recv_timeout(TIMEOUT).unwrap(),
                    (old, Some(current))
                );
            }
        };
        verify(old);
        let mut step = Step(
            |_| {
                for gate in &gates {
                    gate.send(()).unwrap();
                }
                verify(old);
                child.send("read").unwrap();
                assert_eq!(child.receive(), "1 1");
                Ok(())
            },
            |_| panic!("successful preparation must not be undone"),
        );
        let committed = owner.execute(old, &mut [&mut step]).unwrap();
        for gate in &gates {
            gate.send(()).unwrap();
        }
        verify(committed.version);
        assert_eq!(view.pin(), Some(committed.version));
    });
    child.send("read").unwrap();
    assert_eq!(child.receive(), "1 2");
    child.close_control();
    assert!(child.wait().success());
    assert_eq!(view.pin().unwrap().epoch.get(), 2);
}

#[test]
fn failed_participant_leaves_old_publication_and_replacement_can_join() {
    let mut owner = Publisher::new().unwrap();
    let session = owner.session();
    let reader = Reader::open(session).unwrap();
    let old = reader.view().pin().unwrap();
    let mut gone = Fixture::participant(session);
    assert_eq!(gone.receive(), "1 1");
    gone.child.kill().unwrap();
    assert!(!gone.wait().success());

    let retained = std::cell::Cell::new(false);
    let mut first = Step(
        |_| {
            retained.set(true);
            Ok(())
        },
        |_| retained.set(false),
    );
    let mut remote = Step(
        |_| {
            gone.send("read")
                .map_err(|_| "participant control pipe closed")
        },
        |_| {},
    );
    assert!(matches!(
        owner.execute(old, &mut [&mut first, &mut remote]),
        Err(TransactionError::Prepare {
            error: "participant control pipe closed",
            ..
        })
    ));
    assert!(!retained.get());
    assert_eq!(reader.view().pin(), Some(old));

    let mut replacement = Fixture::participant(session);
    assert_eq!(replacement.receive(), "1 1");
    let next = owner.execute::<&str>(old, &mut []).unwrap();
    assert_eq!(next.version.epoch.get(), 3);
    replacement.send("read").unwrap();
    assert_eq!(replacement.receive(), "1 3");
    assert_eq!(reader.view().pin(), Some(next.version));
    drop(owner);
    assert_eq!(reader.view().pin(), None);
    replacement.send("read").unwrap();
    assert_eq!(replacement.receive(), "1 0");
    replacement.close_control();
    assert!(replacement.wait().success());
    drop(reader);
    assert!(Reader::open(session).is_err());
}

#[test]
fn abrupt_owner_exit_requires_a_new_session_even_when_an_old_view_survives() {
    assert_owner_exit("owner-preparing", 1);
    assert_owner_exit("owner-committed", 2);
}

fn assert_owner_exit(mode: &str, visible_epoch: u64) {
    let mut child = Fixture::spawn(mode, None);
    let session = Uuid::parse_str(&child.receive()).unwrap();
    let reader = Reader::open(session).unwrap();
    let old = reader.view().pin().unwrap();
    assert_eq!(old.epoch.get(), visible_epoch);
    child.child.kill().unwrap();
    assert!(!child.wait().success());
    assert_eq!(reader.view().pin(), Some(old));

    let mut fresh = Publisher::new().unwrap();
    let fresh_baseline = fresh.view().pin().unwrap();
    assert_ne!(fresh.session(), session);
    assert_eq!(fresh_baseline.epoch.get(), 1);
    assert_eq!(
        fresh.execute::<&str>(old, &mut []),
        Err(TransactionError::StaleVersion)
    );
    let new = fresh.execute::<&str>(fresh_baseline, &mut []).unwrap();
    assert_eq!(fresh.view().pin(), Some(new.version));
    assert_eq!(reader.view().pin(), Some(old));
    drop(reader);
    // Test fixture cleanup only: a force-exited owner can leave an ownerless
    // object. The isolated child's exit is confirmed and this is its exact ID.
    if let Ok(mut orphan) = Reader::open(session) {
        orphan.mapping.set_owner(true);
    }
    assert!(Reader::open(session).is_err());
}

const FIXTURE_MODE: &str = "ATELIER_TEST_ATOMIC_TRANSACTION_FIXTURE";
const FIXTURE_SESSION: &str = "ATELIER_TEST_ATOMIC_TRANSACTION_SESSION";
const FIXTURE_PREFIX: &str = "transaction-fixture ";
const TIMEOUT: Duration = Duration::from_secs(15);

struct Fixture {
    child: Child,
    input: Option<ChildStdin>,
    replies: mpsc::Receiver<String>,
}

impl Fixture {
    fn participant(session: Uuid) -> Self {
        Self::spawn("reader", Some(session))
    }

    fn spawn(mode: &str, session: Option<Uuid>) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "transactions::tests::fixture_process",
                "--nocapture",
            ])
            .env(FIXTURE_MODE, mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some(session) = session {
            command.env(FIXTURE_SESSION, session.to_string());
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (send, replies) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some((_, reply)) = line.split_once(FIXTURE_PREFIX) {
                    if send.send(reply.to_owned()).is_err() {
                        return;
                    }
                }
            }
        });
        Self {
            child,
            input,
            replies,
        }
    }

    fn send(&mut self, message: &str) -> io::Result<()> {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}")?;
        input.flush()
    }

    fn receive(&self) -> String {
        self.replies.recv_timeout(TIMEOUT).expect("fixture reply")
    }

    fn close_control(&mut self) {
        drop(self.input.take());
    }

    fn wait(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "fixture did not exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.close_control();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn announce(output: impl std::fmt::Display) {
    println!("{FIXTURE_PREFIX}{output}");
    io::stdout().flush().unwrap();
}

#[test]
fn fixture_process() {
    let Ok(mode) = std::env::var(FIXTURE_MODE) else {
        return;
    };
    let mut input = io::stdin().lock().lines();
    if mode == "owner-preparing" {
        let mut owner = Publisher::new().unwrap();
        let session = owner.session();
        let expected = owner.view().pin().unwrap();
        let mut step = Step(
            |tx: Transaction| {
                assert_eq!(tx.phase, Phase::Preparing);
                assert_eq!(tx.version.epoch.get(), 2);
                announce(session);
                assert!(input.next().is_none());
                Err("owner control closed during preparation")
            },
            |_| {},
        );
        assert!(matches!(
            owner.execute(expected, &mut [&mut step]),
            Err(TransactionError::Prepare { .. })
        ));
        return;
    }
    if mode == "owner-committed" {
        let mut owner = Publisher::new().unwrap();
        let expected = owner.view().pin().unwrap();
        let committed = owner.execute::<&str>(expected, &mut []).unwrap();
        assert_eq!(committed.phase, Phase::Committed);
        announce(owner.session());
        assert!(input.next().is_none());
        return;
    }

    let session = Uuid::parse_str(&std::env::var(FIXTURE_SESSION).unwrap()).unwrap();
    let reader = Reader::open(session).unwrap();
    if mode == "reader-layout" {
        assert_native_atomic_word(&reader);
        assert_eq!(reader.view().pin().unwrap().epoch.get(), 1);
        announce("aligned-u64 epoch=1");
        assert!(input.next().is_none());
        return;
    }
    assert_eq!(mode, "reader");
    let pinned = reader.view().pin().unwrap().epoch.get();
    announce(format_args!("{pinned} {pinned}"));
    for command in input {
        assert_eq!(command.unwrap(), "read");
        let current = reader.view().pin().map_or(0, |version| version.epoch.get());
        announce(format_args!("{pinned} {current}"));
    }
}

#[test]
fn native_mapping_rejects_unknown_session_and_duplicate_create() {
    let owner = Publisher::new().unwrap();
    let unknown = Uuid::new_v4();
    assert_ne!(unknown, owner.session());
    assert!(matches!(Reader::open(unknown), Err(MappingError::SharedMemory(_))));

    let observer = Reader::open(owner.session()).unwrap();
    let before = observer.view().pin().unwrap();
    let duplicate = mapping_config(owner.session()).size(size_of::<AtomicU64>()).create();
    assert!(matches!(duplicate, Err(ShmemError::MappingIdExists)));
    assert_eq!(observer.view().pin(), Some(before));
    assert_eq!(Reader::open(owner.session()).unwrap().view().pin(), Some(before));

    let independent = mapping_config(unknown).size(size_of::<AtomicU64>()).create().unwrap();
    assert_eq!(independent.len(), size_of::<AtomicU64>());
    assert_eq!(observer.view().pin(), Some(before));
}

#[test]
fn native_atomic_word_rejects_an_undersized_mapping() {
    let session = Uuid::new_v4();
    // Use the real owner view: its length is the requested byte count on
    // Windows as well as Unix. Windows re-open uses a page-rounded region
    // length, so do not claim that a reopened view knows the file byte count.
    let mapping = mapping_config(session).size(size_of::<AtomicU64>() - 1).create().unwrap();
    assert_eq!(mapping.len(), size_of::<AtomicU64>() - 1);
    #[cfg(unix)]
    assert!(matches!(Reader::open(session), Err(MappingError::InvalidLayout)));
    assert!(matches!(Reader::from_mapping(session, mapping), Err(MappingError::InvalidLayout)));

    let valid = Publisher::new().unwrap();
    let word = Reader::open(valid.session()).unwrap();
    assert!(word.word_ptr().is_aligned());
    assert_eq!(word.view().pin(), valid.view().pin());
}
