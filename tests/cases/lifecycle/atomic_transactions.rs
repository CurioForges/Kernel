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
    if mode == "reader-abi-v1" {
        read_raw_v1_word(session, input);
        return;
    }
    if mode == "reader-native-access-mode" {
        assert_scoped_native_read_view(session);
        return;
    }
    let reader = Reader::open(session).unwrap();
    if mode == "reader-ordering" {
        let payload = Uuid::parse_str(&input.next().unwrap().unwrap()).unwrap();
        read_ordering_publications(&reader, payload);
        assert!(input.next().is_none());
        return;
    }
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
    assert!(matches!(
        Reader::open(unknown),
        Err(MappingError::SharedMemory(_))
    ));

    let observer = Reader::open(owner.session()).unwrap();
    let before = observer.view().pin().unwrap();
    let duplicate = mapping_config(owner.session())
        .size(size_of::<AtomicU64>())
        .create();
    assert!(matches!(duplicate, Err(ShmemError::MappingIdExists)));
    assert_eq!(observer.view().pin(), Some(before));
    assert_eq!(
        Reader::open(owner.session()).unwrap().view().pin(),
        Some(before)
    );

    let independent = mapping_config(unknown)
        .size(size_of::<AtomicU64>())
        .create()
        .unwrap();
    assert_eq!(independent.len(), size_of::<AtomicU64>());
    assert_eq!(observer.view().pin(), Some(before));
}

#[test]
fn native_atomic_word_rejects_an_undersized_mapping() {
    let session = Uuid::new_v4();
    // Use the real owner view: its length is the requested byte count on
    // Windows as well as Unix. Windows re-open uses a page-rounded region
    // length, so do not claim that a reopened view knows the file byte count.
    let mapping = mapping_config(session)
        .size(size_of::<AtomicU64>() - 1)
        .create()
        .unwrap();
    assert_eq!(mapping.len(), size_of::<AtomicU64>() - 1);
    #[cfg(unix)]
    assert!(matches!(
        Reader::open(session),
        Err(MappingError::InvalidLayout)
    ));
    assert!(matches!(
        Reader::from_mapping(session, mapping),
        Err(MappingError::InvalidLayout)
    ));

    let valid = Publisher::new().unwrap();
    let word = Reader::open(valid.session()).unwrap();
    assert!(word.word_ptr().is_aligned());
    assert_eq!(word.view().pin(), valid.view().pin());
}

// Fixture data lives in a separate mapping: the product ABI remains exactly
// one epoch word. There is one immutable slot per publication, so reusing a
// slot or racing a reader's reclamation cannot mask a visibility failure.
const ORDERING_ROUNDS: usize = 128;

fn ordering_slot(mapping: &Shmem, index: usize) -> &AtomicU64 {
    assert!(index < ORDERING_ROUNDS);
    assert!(mapping.len() >= ORDERING_ROUNDS * size_of::<AtomicU64>());
    let base = mapping.as_ptr().cast::<AtomicU64>();
    assert!(base.is_aligned());
    // SAFETY: The owner initializes all these slots before the child opens the
    // mapping. Every subsequent access is atomic and the borrow keeps it live.
    unsafe { &*base.add(index) }
}

fn ordering_marker(index: usize) -> u64 {
    0x12_34_56_78_90_ab_cd_00 | (index as u64 + 1)
}

#[test]
fn native_child_acquires_prepared_payload_on_each_publication() {
    let mut owner = Publisher::new().unwrap();
    let mut version = owner.view().pin().unwrap();
    let payload_id = Uuid::new_v4();
    let payload = mapping_config(payload_id)
        .size(ORDERING_ROUNDS * size_of::<AtomicU64>())
        .create()
        .unwrap();
    let base = payload.as_ptr().cast::<AtomicU64>();
    assert!(base.is_aligned());
    // SAFETY: The newly created mapping is private, aligned and large enough
    // for the entire array; do not expose the object until it is initialized.
    for index in 0..ORDERING_ROUNDS {
        unsafe { base.add(index).write(AtomicU64::new(0)) };
    }
    let mut child = Fixture::spawn("reader-ordering", Some(owner.session()));
    child.send(&payload_id.to_string()).unwrap();
    assert_eq!(child.receive(), "polling");
    for index in 0..ORDERING_ROUNDS {
        let mut prepare = Step(
            |tx: Transaction| {
                assert_eq!(tx.version.epoch.get(), index as u64 + 2);
                ordering_slot(&payload, index).store(ordering_marker(index), Ordering::Relaxed);
                Ok(())
            },
            |_| panic!("successful preparation must not be undone"),
        );
        version = owner.execute(version, &mut [&mut prepare]).unwrap().version;
        // The child must see the epoch before checking this slot. There is no
        // parent-to-child pipe notification after preparation or commit.
        assert_eq!(child.receive(), format!("observed {}", index + 2));
    }
    child.close_control();
    assert!(child.wait().success());
}

fn read_ordering_publications(reader: &Reader, id: Uuid) {
    let payload = mapping_config(id).open().unwrap();
    assert_eq!(reader.view().pin().unwrap().epoch.get(), 1);
    announce("polling");
    for index in 0..ORDERING_ROUNDS {
        let deadline = Instant::now() + TIMEOUT;
        let expected = index as u64 + 2;
        loop {
            let epoch = reader.view().pin().expect("publisher closed").epoch.get();
            if epoch == expected {
                break;
            }
            assert!(epoch < expected, "skipped publication {expected}: {epoch}");
            assert!(Instant::now() < deadline, "missing publication {expected}");
            thread::yield_now();
        }
        assert_eq!(
            ordering_slot(&payload, index).load(Ordering::Relaxed),
            ordering_marker(index),
            "epoch {expected} exposed unprepared payload"
        );
        announce(format_args!("observed {expected}"));
    }
}

#[test]
fn native_v1_word_has_same_layout_in_an_independent_child_view() {
    let mut owner = Publisher::new().unwrap();
    let other = Publisher::new().unwrap();
    let mut child = Fixture::spawn("reader-abi-v1", Some(owner.session()));
    let mut other_child = Fixture::spawn("reader-abi-v1", Some(other.session()));
    assert_eq!(child.receive(), "1");
    assert_eq!(other_child.receive(), "1");
    // Exercise significant bits above u32 rather than just epochs 1 and 2.
    owner.allocated = NonZeroU64::new(0x0102_0304_0506_0707).unwrap();
    let old = owner.view().pin().unwrap();
    let committed = owner.execute::<&str>(old, &mut []).unwrap();
    assert_eq!(committed.version.epoch.get(), 0x0102_0304_0506_0708);
    child.send("read").unwrap();
    assert_eq!(child.receive(), "102030405060708");
    other_child.send("read").unwrap();
    assert_eq!(other_child.receive(), "1");

    drop(owner);
    child.send("read").unwrap();
    assert_eq!(child.receive(), "0");
    other_child.send("read").unwrap();
    assert_eq!(other_child.receive(), "1");

    child.close_control();
    other_child.close_control();
    assert!(child.wait().success());
    assert!(other_child.wait().success());
}

fn read_raw_v1_word(session: Uuid, mut input: impl Iterator<Item = io::Result<String>>) {
    let name = if cfg!(unix) {
        format!("/atx1-{}", URL_SAFE_NO_PAD.encode(session.as_bytes()))
    } else {
        format!("atelier-tx-v1-{}", session.simple())
    };
    // Open through the native mapping dependency without Reader or a Version
    // round trip; interpret offset zero as the native v1 atomic word.
    let mapping = ShmemConf::new().os_id(name).open().unwrap();
    assert!(mapping.len() >= 8);
    let word = mapping.as_ptr().cast::<AtomicU64>();
    assert!(word.is_aligned());
    // SAFETY: The v1 publisher initializes the word before announcing the
    // session, keeps its own accesses atomic, and this mapping stays live.
    let word = unsafe { &*word };
    announce(format_args!("{:x}", word.load(Ordering::Acquire)));
    for command in &mut input {
        assert_eq!(command.unwrap(), "read");
        announce(format_args!("{:x}", word.load(Ordering::Acquire)));
    }
}

#[test]
fn abruptly_lost_reader_does_not_reset_the_committed_session() {
    let mut owner = Publisher::new().unwrap();
    let session = owner.session();
    let initial = owner.view().pin().unwrap();
    let mut reader = Fixture::participant(session);
    let mut survivor = Fixture::participant(session);
    assert_eq!(reader.receive(), "1 1");
    assert_eq!(survivor.receive(), "1 1");
    let current = owner.execute::<&str>(initial, &mut []).unwrap().version;
    reader.send("read").unwrap();
    assert_eq!(reader.receive(), "1 2");
    reader.child.kill().unwrap();
    assert!(!reader.wait().success());

    // Losing a reader after publication is not the owner dying or a rollback.
    let mut replacement = Fixture::participant(session);
    assert_eq!(replacement.receive(), "2 2");
    survivor.send("read").unwrap();
    assert_eq!(survivor.receive(), "1 2");
    assert_eq!(owner.view().pin(), Some(current));
    let next = owner.execute::<&str>(current, &mut []).unwrap().version;
    assert_eq!(next.epoch.get(), 3);
    for (reader, expected) in [(&mut survivor, "1 3"), (&mut replacement, "2 3")] {
        reader.send("read").unwrap();
        assert_eq!(reader.receive(), expected);
        reader.close_control();
        assert!(reader.wait().success());
    }
}

#[test]
fn native_read_only_mapping_cannot_be_promoted_to_shared_write() {
    let mut publisher = Publisher::new().unwrap();
    let old = publisher.view().pin().unwrap();
    let commit = publisher.execute::<&str>(old, &mut []).unwrap();
    let mut child = Fixture::spawn("reader-native-access-mode", Some(publisher.session()));
    assert_eq!(child.receive(), "read=2 write-on-read-handle=denied readwrite-control=2");
    child.close_control();
    assert!(child.wait().success());
    assert_eq!(publisher.view().pin(), Some(commit.version));
}

#[cfg(unix)]
fn assert_scoped_native_read_view(session: Uuid) {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    let name = CString::new(format!("/atx1-{}", URL_SAFE_NO_PAD.encode(session.as_bytes()))).unwrap();
    let open = |flags| {
        let fd = unsafe { libc::shm_open(name.as_ptr(), flags, 0) };
        assert!(fd >= 0, "{}", io::Error::last_os_error());
        unsafe { OwnedFd::from_raw_fd(fd) }
    };
    let map = |fd: &OwnedFd, prot| unsafe {
        libc::mmap(std::ptr::null_mut(), size_of::<AtomicU64>(), prot, libc::MAP_SHARED,
                   fd.as_raw_fd(), 0)
    };
    let value = |address: *mut libc::c_void| {
        assert_ne!(address, libc::MAP_FAILED, "{}", io::Error::last_os_error());
        let epoch = unsafe { (*address.cast::<AtomicU64>()).load(Ordering::Acquire) };
        assert_eq!(unsafe { libc::munmap(address, size_of::<AtomicU64>()) }, 0);
        epoch
    };
    let ro = open(libc::O_RDONLY);
    let read = value(map(&ro, libc::PROT_READ));
    let denied = map(&ro, libc::PROT_READ | libc::PROT_WRITE);
    let error = io::Error::last_os_error();
    if denied != libc::MAP_FAILED {
        unsafe { libc::munmap(denied, size_of::<AtomicU64>()) };
        panic!("read-only descriptor unexpectedly granted MAP_SHARED write");
    }
    assert_eq!(error.raw_os_error(), Some(libc::EACCES), "{error}");
    let rw = open(libc::O_RDWR);
    let control = value(map(&rw, libc::PROT_READ | libc::PROT_WRITE));
    announce(format_args!("read={read} write-on-read-handle=denied readwrite-control={control}"));
}

#[cfg(windows)]
fn assert_scoped_native_read_view(session: Uuid) {
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;

    #[repr(C)]
    struct ViewAddress { value: *mut c_void }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn MapViewOfFile(handle: *mut c_void, access: u32, high: u32, low: u32,
                         bytes: usize) -> ViewAddress;
        fn UnmapViewOfFile(address: ViewAddress) -> i32;
    }

    const READ: u32 = 4;
    const WRITE: u32 = 2;
    let name: Vec<u16> = format!("atelier-tx-v1-{}", session.simple())
        .encode_utf16().chain(Some(0)).collect();
    let open = |access| {
        let handle = unsafe { OpenFileMappingW(access, 0, name.as_ptr()) };
        assert!(!handle.is_null(), "{}", io::Error::last_os_error());
        unsafe { OwnedHandle::from_raw_handle(handle) }
    };
    let map = |handle: &OwnedHandle, access| unsafe {
        MapViewOfFile(handle.as_raw_handle(), access, 0, 0, size_of::<AtomicU64>())
    };
    let value = |address: ViewAddress| {
        assert!(!address.value.is_null(), "{}", io::Error::last_os_error());
        let epoch = unsafe { (*address.value.cast::<AtomicU64>()).load(Ordering::Acquire) };
        assert_ne!(unsafe { UnmapViewOfFile(address) }, 0);
        epoch
    };
    let ro = open(READ);
    let read = value(map(&ro, READ));
    let denied = map(&ro, READ | WRITE);
    let error = io::Error::last_os_error();
    if !denied.value.is_null() {
        unsafe { UnmapViewOfFile(denied) };
        panic!("read-only mapping handle unexpectedly granted shared write");
    }
    assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32), "{error}");
    let rw = open(READ | WRITE);
    let control = value(map(&rw, READ | WRITE));
    announce(format_args!("read={read} write-on-read-handle=denied readwrite-control={control}"));
}
