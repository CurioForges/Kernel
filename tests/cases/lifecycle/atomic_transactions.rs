use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use crate::services::ports::relay_control;
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;

struct Step<P, A>(P, A);

impl<P, A> Prepare for Step<P, A>
where
    P: FnMut(Transaction) -> Result<(), &'static str>,
    A: FnMut(Transaction),
{
    type Error = &'static str;

    fn prepare(&mut self, transaction: Transaction, _: &Publisher) -> Result<(), Self::Error> {
        self.0(transaction)
    }

    fn abort(&mut self, transaction: Transaction) {
        self.1(transaction);
    }
}

fn reader_of(owner: &Publisher) -> Reader {
    #[cfg(target_os = "linux")]
    {
        let fd = owner.descriptor().unwrap().try_clone_to_owned().unwrap();
        Reader::from_descriptor(owner.session(), fd).unwrap()
    }
    #[cfg(not(target_os = "linux"))]
    Reader::open(owner.session()).unwrap()
}

#[test]
fn ordered_prepare_keeps_old_data_visible_until_one_publication() {
    let mut owner = Publisher::new().unwrap();
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let PublicationWord::Shared(reader) = &owner.word else {
            unreachable!()
        };
        assert!(reader.mapping.get_os_id().len() <= 31);
    }
    let reader = reader_of(&owner);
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
    let reader = reader_of(&owner);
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
fn concurrent_readers_and_child_pin_across_commit() {
    let mut owner = Publisher::new().unwrap();
    let reader = reader_of(&owner);
    let view = reader.view();
    let old = view.pin().unwrap();
    let mut child = Fixture::participant(&owner);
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
    #[cfg(not(target_os = "linux"))]
    let session = owner.session();
    let reader = reader_of(&owner);
    let old = reader.view().pin().unwrap();
    let mut gone = Fixture::participant(&owner);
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

    let mut replacement = Fixture::participant(&owner);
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
    #[cfg(not(target_os = "linux"))]
    assert!(Reader::open(session).is_err());
}

#[test]
fn abrupt_owner_exit_requires_a_new_session_even_when_an_old_view_survives() {
    assert_owner_exit("owner-preparing", 1, true);
    assert_owner_exit("owner-committed", 2, true);
}

#[test]
fn normal_owner_exit_closes_the_session_for_new_and_existing_readers() {
    assert_owner_exit("owner-committed", 2, false);
}

fn assert_owner_exit(mode: &str, visible_epoch: u64, abrupt: bool) {
    let mut independent = Fixture::spawn("owner-committed", None);
    let independent_reader = independent.owner_reader();

    let mut child = Fixture::spawn(mode, None);
    let reader = child.owner_reader();
    let session = reader.session;
    assert_ne!(session, independent_reader.session);
    let old = reader.view().pin().unwrap();
    assert_eq!(old.epoch.get(), visible_epoch);
    if abrupt {
        child.child.kill().unwrap();
    } else {
        child.close_control();
    }
    assert_eq!(child.wait().success(), !abrupt);
    let retained_epoch = abrupt.then_some(old);
    assert_eq!(reader.view().pin(), retained_epoch);

    #[cfg(windows)]
    {
        let mut late = Fixture::spawn("reader-missing", Some(session));
        assert_eq!(late.receive(), "missing");
        assert!(late.wait().success());
    }
    #[cfg(target_os = "linux")]
    if abrupt {
        // The held view survives, but the dead publisher cannot hand out
        // another descriptor over its private channel.
        assert!(
            relay_control::receive(
                child.input.as_ref().unwrap(),
                &mut [0; relay_control::REQUEST_CAPACITY]
            )
            .unwrap()
            .is_none()
        );
    }
    independent.send("reopen").unwrap();
    assert_eq!(
        independent.owner_reader().view().pin(),
        independent_reader.view().pin()
    );
    assert_eq!(independent_reader.view().pin().unwrap().epoch.get(), 2);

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
    assert_eq!(reader.view().pin(), retained_epoch);
    drop(reader);
    #[cfg(all(unix, not(target_os = "linux")))]
    // Test fixture cleanup only: a force-exited owner can leave an ownerless
    // object. The isolated child's exit is confirmed and this is its exact ID.
    if let Ok(mut orphan) = Reader::open(session) {
        orphan.mapping.set_owner(true);
    }
    #[cfg(not(target_os = "linux"))]
    assert!(Reader::open(session).is_err());
    independent.close_control();
    assert!(independent.wait().success());
}

const FIXTURE_MODE: &str = "ATELIER_TEST_ATOMIC_TRANSACTION_FIXTURE";
const FIXTURE_SESSION: &str = "ATELIER_TEST_ATOMIC_TRANSACTION_SESSION";
const FIXTURE_PREFIX: &str = "transaction-fixture ";
const TIMEOUT: Duration = Duration::from_secs(15);

struct Fixture {
    child: Child,
    #[cfg(target_os = "linux")]
    input: Option<OwnedFd>,
    #[cfg(not(target_os = "linux"))]
    input: Option<std::process::ChildStdin>,
    replies: mpsc::Receiver<String>,
}

impl Fixture {
    fn participant(owner: &Publisher) -> Self {
        let fixture = Self::spawn("reader", Some(owner.session()));
        #[cfg(target_os = "linux")]
        relay_control::send(fixture.input.as_ref().unwrap(), b"join", owner.descriptor()).unwrap();
        fixture
    }

    fn owner_reader(&self) -> Reader {
        let session = Uuid::parse_str(&self.receive()).unwrap();
        #[cfg(target_os = "linux")]
        {
            let mut packet = [0; relay_control::REQUEST_CAPACITY];
            let (bytes, fd) = relay_control::receive(self.input.as_ref().unwrap(), &mut packet)
                .unwrap()
                .unwrap();
            assert_eq!(bytes, b"publication");
            Reader::from_descriptor(session, fd.unwrap()).unwrap()
        }
        #[cfg(not(target_os = "linux"))]
        Reader::open(session).unwrap()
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
            .stdout(Stdio::piped());
        if let Some(session) = session {
            command.env(FIXTURE_SESSION, session.to_string());
        }
        #[cfg(target_os = "linux")]
        let input = {
            let (parent, child) = relay_control::pair().unwrap();
            command.stdin(Stdio::from(child));
            Some(parent)
        };
        #[cfg(not(target_os = "linux"))]
        command.stdin(Stdio::piped());
        let mut child = command.spawn().unwrap();
        drop(command);
        #[cfg(not(target_os = "linux"))]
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
        #[cfg(target_os = "linux")]
        return relay_control::send(self.input.as_ref().unwrap(), message.as_bytes(), None);
        #[cfg(not(target_os = "linux"))]
        {
            let input = self.input.as_mut().unwrap();
            writeln!(input, "{message}")?;
            input.flush()
        }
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

fn announce_owner(owner: &Publisher) {
    #[cfg(target_os = "linux")]
    relay_control::send(io::stdin(), b"publication", owner.descriptor()).unwrap();
    announce(owner.session());
}

#[test]
fn fixture_process() {
    let Ok(mode) = std::env::var(FIXTURE_MODE) else {
        return;
    };
    #[cfg(target_os = "linux")]
    let mut input = {
        let mut packet = [0; relay_control::REQUEST_CAPACITY];
        std::iter::from_fn(move || {
            relay_control::receive(io::stdin(), &mut packet)
                .unwrap()
                .map(|(bytes, fd)| (String::from_utf8(bytes.to_vec()).unwrap(), fd))
        })
    };
    #[cfg(not(target_os = "linux"))]
    let mut input = io::stdin().lock().lines().map(|line| (line.unwrap(), ()));
    if mode == "owner-preparing" {
        let mut owner = Publisher::new().unwrap();
        let expected = owner.view().pin().unwrap();
        struct HoldPrepare<F>(F);
        impl<F: FnMut(Transaction, &Publisher)> Prepare for HoldPrepare<F> {
            type Error = &'static str;
            fn prepare(
                &mut self,
                tx: Transaction,
                publisher: &Publisher,
            ) -> Result<(), Self::Error> {
                self.0(tx, publisher);
                Err("owner control closed during preparation")
            }
            fn abort(&mut self, _: Transaction) {}
        }
        let mut step = HoldPrepare(|tx: Transaction, publisher: &Publisher| {
            assert_eq!(tx.phase, Phase::Preparing);
            assert_eq!(tx.version.epoch.get(), 2);
            announce_owner(publisher);
            assert!(input.next().is_none());
        });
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
        announce_owner(&owner);
        for (command, _) in input {
            assert_eq!(command, "reopen");
            announce_owner(&owner);
        }
        return;
    }

    let session = Uuid::parse_str(&std::env::var(FIXTURE_SESSION).unwrap()).unwrap();
    #[cfg(windows)]
    if mode == "reader-missing" {
        assert!(matches!(
            Reader::open(session),
            Err(MappingError::Io(error))
                if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND as i32)
        ));
        announce("missing");
        return;
    }

    assert_eq!(mode, "reader");
    #[cfg(target_os = "linux")]
    let reader = {
        let (command, fd) = input.next().unwrap();
        assert_eq!(command, "join");
        Reader::from_descriptor(session, fd.unwrap()).unwrap()
    };
    #[cfg(not(target_os = "linux"))]
    let reader = Reader::open(session).unwrap();
    let pinned = reader.view().pin().unwrap().epoch.get();
    announce(format_args!("{pinned} {pinned}"));
    for (command, _) in input {
        assert_eq!(command, "read");
        let current = reader.view().pin().map_or(0, |version| version.epoch.get());
        announce(format_args!("{pinned} {current}"));
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn native_publication_word_has_read_only_aligned_reader_view() {
    let mut publisher = Publisher::new().unwrap();
    let reader = reader_of(&publisher);
    let PublicationWord::Shared(owner) = &publisher.word else {
        panic!("expected native publication mapping");
    };
    assert!(owner.word_ptr().is_aligned());
    assert!(reader.word_ptr().is_aligned());
    assert_eq!(std::mem::size_of::<AtomicU64>(), 8);
    #[cfg(target_os = "linux")]
    {
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let protection = |ptr: *mut AtomicU64| {
            let address = ptr as usize;
            maps.lines().find_map(|line| {
                let mut fields = line.split_whitespace();
                let (start, end) = fields.next()?.split_once('-')?;
                let start = usize::from_str_radix(start, 16).ok()?;
                let end = usize::from_str_radix(end, 16).ok()?;
                (start <= address && address < end).then(|| fields.next().unwrap().to_owned())
            }).unwrap()
        };
        assert!(protection(owner.word_ptr()).starts_with("rw"));
        assert!(protection(reader.word_ptr()).starts_with("r-"));
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_READONLY, PAGE_READWRITE, VirtualQuery};
        let protection = |ptr: *mut AtomicU64| {
            let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            assert_ne!(unsafe { VirtualQuery(ptr.cast(), &mut info, std::mem::size_of_val(&info)) }, 0);
            info.Protect
        };
        assert_eq!(protection(owner.word_ptr()), PAGE_READWRITE);
        assert_eq!(protection(reader.word_ptr()), PAGE_READONLY);
    }
    let old = reader.view().pin().unwrap();
    let committed = publisher.execute::<&str>(old, &mut []).unwrap();
    assert_eq!(reader.view().pin(), Some(committed.version));
}
