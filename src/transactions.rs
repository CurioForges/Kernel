//! Coordination for kernel-owned transactions. Participants own candidate data
//! and its lifetime. The runtime publisher owns the session and selection word.

use std::mem::size_of;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[cfg(windows)]
#[path = "transactions/windows_mapping.rs"]
mod mapping;

#[cfg(target_os = "linux")]
#[path = "transactions/linux_mapping.rs"]
mod mapping;

#[cfg(all(unix, not(target_os = "linux")))]
mod mapping {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    pub(super) use shared_memory::Shmem as Mapping;
    use shared_memory::ShmemConf;

    // Keep the complete UUID within Darwin's 31-byte shm name limit.
    fn config(session: Uuid) -> ShmemConf {
        let name = format!("/atx1-{}", URL_SAFE_NO_PAD.encode(session.as_bytes()));
        ShmemConf::new().os_id(name)
    }

    pub(super) fn open(session: Uuid) -> Result<Mapping, MappingError> {
        Ok(config(session).open()?)
    }

    pub(super) fn create() -> Result<(Uuid, Mapping), MappingError> {
        let session = Uuid::new_v4();
        let mapping = config(session).size(size_of::<AtomicU64>()).create()?;
        Ok((session, mapping))
    }
}

/// Run ordered steps on an already-open local transaction, then call its own
/// commit once. The resource owns rollback on drop, including partial preparation.
pub(crate) fn commit_after<T, E>(
    transaction: T,
    steps: &[impl Fn(&T) -> Result<(), E>],
    commit: impl FnOnce(T) -> Result<(), E>,
) -> Result<(), E> {
    for step in steps {
        step(&transaction)?;
    }
    commit(transaction)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub(crate) struct Version {
    session: Uuid,
    epoch: NonZeroU64,
}

impl Version {
    pub(crate) fn session(self) -> Uuid {
        self.session
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    Preparing,
    Committed,
    Aborted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Transaction {
    pub(crate) version: Version,
    pub(crate) phase: Phase,
}

pub(crate) trait Prepare {
    type Error;

    /// Install candidate data under the supplied version without publishing it.
    fn prepare(
        &mut self,
        transaction: Transaction,
        publisher: &Publisher,
    ) -> Result<(), Self::Error>;

    /// Release the candidate, including any partial work from a failing step.
    /// This cleanup must not unwind.
    fn abort(&mut self, transaction: Transaction);
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum TransactionError<E> {
    StaleVersion,
    VersionExhausted,
    Prepare {
        transaction: Transaction,
        error: E,
    },
    #[cfg(test)]
    PublishConflict(Transaction),
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum MappingError {
    #[cfg(all(unix, not(target_os = "linux")))]
    #[error(transparent)]
    SharedMemory(#[from] shared_memory::ShmemError),
    #[cfg(any(windows, target_os = "linux"))]
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid transaction word mapping layout")]
    InvalidLayout,
}

pub(crate) struct Reader {
    session: Uuid,
    mapping: mapping::Mapping,
}

// SAFETY: This wrapper has exclusive ownership of the mapping and exposes only
// shared atomic access. Moving it moves an OS view and its handles, not the
// referenced pages. Unix munmap and Windows unmap/close have no thread affinity.
// A ReadView borrows Reader, preventing a move or unmap while it is in use.
unsafe impl Send for Reader {}

impl Reader {
    /// Open the initialized session identified by the publisher's control message.
    /// The publisher's control connection determines session liveness.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn open(session: Uuid) -> Result<Self, MappingError> {
        Self::from_mapping(session, mapping::open(session)?)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn from_descriptor(
        session: Uuid,
        fd: std::os::fd::OwnedFd,
    ) -> Result<Self, MappingError> {
        Self::from_mapping(session, mapping::open(fd)?)
    }

    fn from_mapping(session: Uuid, mapping: mapping::Mapping) -> Result<Self, MappingError> {
        #[cfg(all(unix, not(target_os = "linux")))]
        if mapping.len() < size_of::<AtomicU64>() {
            return Err(MappingError::InvalidLayout);
        }
        let word = mapping.as_ptr().cast::<AtomicU64>();
        if !word.is_aligned() {
            return Err(MappingError::InvalidLayout);
        }
        Ok(Self { session, mapping })
    }

    fn word_ptr(&self) -> *mut AtomicU64 {
        self.mapping.as_ptr().cast()
    }

    pub(crate) fn view(&self) -> ReadView<'_> {
        // SAFETY: The owner initializes the aligned word before handing out
        // its session ID. All subsequent accesses are atomic and the borrow
        // keeps this process's mapping alive. Rust references never span processes.
        let word = unsafe { &*self.word_ptr() };
        ReadView {
            session: self.session,
            word,
        }
    }
}

/// A read-only atomic reference can be used by scoped reader threads without
/// moving or sharing the mapping itself. Keep the returned version for the entire
/// logical read, and pin the participant's data under its own lifetime rules.
pub(crate) struct ReadView<'a> {
    session: Uuid,
    word: &'a AtomicU64,
}

impl ReadView<'_> {
    pub(crate) fn pin(&self) -> Option<Version> {
        NonZeroU64::new(self.word.load(Ordering::Acquire)).map(|epoch| Version {
            session: self.session,
            epoch,
        })
    }
}

/// Single writer. A new session starts at baseline epoch 1. Zero means a
/// normally closed session. A hard owner exit cannot store zero: surviving
/// readers must discard that session on loss of the owner control connection.
pub(crate) struct Publisher {
    session: Uuid,
    word: PublicationWord,
    allocated: NonZeroU64,
}

enum PublicationWord {
    Local(AtomicU64),
    Shared(Reader),
}

impl Publisher {
    pub(crate) fn new() -> Result<Self, MappingError> {
        let (session, mapping) = mapping::create()?;
        let reader = Reader::from_mapping(session, mapping)?;
        // SAFETY: create is exclusive and the session ID has not been handed
        // to any reader. from_mapping checked the word's size and alignment.
        unsafe { reader.word_ptr().write(AtomicU64::new(0)) };
        reader.view().word.store(1, Ordering::Release);
        Ok(Self {
            session,
            word: PublicationWord::Shared(reader),
            allocated: NonZeroU64::MIN,
        })
    }

    pub(crate) fn local() -> Self {
        Self {
            session: Uuid::new_v4(),
            word: PublicationWord::Local(AtomicU64::new(1)),
            allocated: NonZeroU64::MIN,
        }
    }

    pub(crate) fn is_shared(&self) -> bool {
        matches!(self.word, PublicationWord::Shared(_))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn descriptor(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
        match &self.word {
            PublicationWord::Local(_) => None,
            PublicationWord::Shared(reader) => reader.mapping.descriptor(),
        }
    }

    #[cfg(test)]
    pub(crate) fn session(&self) -> Uuid {
        self.session
    }

    pub(crate) fn view(&self) -> ReadView<'_> {
        match &self.word {
            PublicationWord::Local(word) => ReadView {
                session: self.session,
                word,
            },
            PublicationWord::Shared(reader) => reader.view(),
        }
    }

    #[cfg(test)]
    pub(crate) fn execute<E>(
        &mut self,
        expected: Version,
        steps: &mut [&mut dyn Prepare<Error = E>],
    ) -> Result<Transaction, TransactionError<E>> {
        self.prepare(expected, steps)?.commit()
    }

    pub(crate) fn prepare<'a, 'plan, 'step, E>(
        &'a mut self,
        expected: Version,
        steps: &'plan mut [&'step mut dyn Prepare<Error = E>],
    ) -> Result<Prepared<'a, 'plan, 'step, E>, TransactionError<E>> {
        if self.view().pin() != Some(expected) {
            return Err(TransactionError::StaleVersion);
        }
        let epoch = self
            .allocated
            .checked_add(1)
            .ok_or(TransactionError::VersionExhausted)?;
        self.allocated = epoch;
        let mut preparation = Preparation {
            steps,
            started: 0,
            transaction: Transaction {
                phase: Phase::Preparing,
                version: Version {
                    session: self.session,
                    epoch,
                },
            },
        };
        for step in preparation.steps.iter_mut() {
            preparation.started += 1;
            if let Err(error) = step.prepare(preparation.transaction, self) {
                return Err(TransactionError::Prepare {
                    transaction: preparation.abort(),
                    error,
                });
            }
        }

        Ok(Prepared {
            word: self.view().word,
            expected,
            preparation,
        })
    }
}

/// The caller may hold its existing participant locks across the final CAS.
/// Dropping without committing releases the prepared steps in reverse order.
pub(crate) struct Prepared<'a, 'plan, 'step, E> {
    word: &'a AtomicU64,
    expected: Version,
    preparation: Preparation<'plan, 'step, E>,
}

impl<E> Prepared<'_, '_, '_, E> {
    #[cfg(test)]
    pub(crate) fn commit(mut self) -> Result<Transaction, TransactionError<E>> {
        if self.publish() {
            Ok(self.preparation.transaction)
        } else {
            Err(TransactionError::PublishConflict(self.preparation.abort()))
        }
    }

    pub(crate) fn publish(&mut self) -> bool {
        if self.preparation.transaction.phase != Phase::Preparing {
            return false;
        }
        if self
            .word
            .compare_exchange(
                self.expected.epoch.get(),
                self.preparation.transaction.version.epoch.get(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
        self.preparation.transaction.phase = Phase::Committed;
        true
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.view().word.store(0, Ordering::Release);
    }
}

struct Preparation<'plan, 'step, E> {
    steps: &'plan mut [&'step mut dyn Prepare<Error = E>],
    started: usize,
    transaction: Transaction,
}

impl<E> Preparation<'_, '_, E> {
    fn abort(&mut self) -> Transaction {
        self.transaction.phase = Phase::Aborted;
        for step in self.steps[..self.started].iter_mut().rev() {
            step.abort(self.transaction);
        }
        self.transaction
    }
}

impl<E> Drop for Preparation<'_, '_, E> {
    fn drop(&mut self) {
        if self.transaction.phase == Phase::Preparing {
            self.abort();
        }
    }
}

#[cfg(test)]
#[path = "../tests/cases/lifecycle/atomic_transactions.rs"]
mod tests;
