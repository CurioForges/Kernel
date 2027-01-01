//! One writer for receipt transactions. The ledger remains the live authority.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};

use super::{DeliveryRecord, encoded_data, insert_audit_tx, status_str, write_messages_tx};
use crate::core::packet::{Packet, Payload};
use crate::services::database::{DatabaseOwner, acquire_writer};
use crate::services::daily::Files;
use crate::services::storage::StorageError;

const HISTORY_INTERVAL: Duration = Duration::from_secs(1);
pub(crate) const GROUP_SIZE: usize = 64;

pub(super) enum Write {
    Admit {
        record: DeliveryRecord,
        channel: String,
        seq: u64,
        frame: Packet,
        staged: bool,
    },
    Live(DeliveryRecord),
    Rejected(DeliveryRecord),
    Terminal(DeliveryRecord, Option<Payload>),
}

impl Write {
    fn archived_at(&self) -> Option<i64> {
        match self {
            Self::Rejected(record) | Self::Terminal(record, _) => Some(record.updated_at),
            _ => None,
        }
    }

    fn apply(&self, db: &Connection, daily: bool) -> Result<(), StorageError> {
        match self {
            Self::Admit { record, channel, seq, frame, staged } => {
                if *staged {
                    db.execute(
                        "UPDATE messages SET status=?2,updated_at=?3 WHERE message_id=?1",
                        params![record.message_id, status_str(record.status), record.updated_at],
                    )?;
                } else {
                    write_messages_tx(db, record)?;
                }
                crate::services::outbox::insert_frame(db, channel, *seq, frame)
            }
            Self::Live(record) => write_messages_tx(db, record),
            Self::Rejected(record) => insert_audit_tx(db, record, None, daily),
            Self::Terminal(record, raw) => {
                db.execute(
                    "DELETE FROM messages WHERE message_id=?1",
                    [&record.message_id],
                )?;
                db.execute(
                    "DELETE FROM kernel_outbox WHERE delivery_id=?1",
                    [&record.message_id],
                )?;
                insert_audit_tx(db, record, raw.as_ref(), daily)
            }
        }
    }
}

type Projection = (DeliveryRecord, Option<Payload>);
type History = HashMap<String, Projection>;
type Reply = Result<(), StorageError>;

struct Request {
    write: Write,
    reply: mpsc::Sender<Reply>,
}

#[derive(Default)]
struct Pending {
    requests: VecDeque<Request>,
    history: History,
    deadline: Option<Instant>,
    closing: bool,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    wake: Condvar,
}

pub(super) struct Persistence {
    queue: Arc<Queue>,
    worker: Mutex<Option<JoinHandle<Reply>>>,
}

impl Persistence {
    pub(super) fn start(
        db: Arc<Mutex<Connection>>,
        owner: Option<Arc<DatabaseOwner>>,
        history: Option<Arc<Mutex<Files>>>,
    ) -> Result<Self, StorageError> {
        let queue = Arc::new(Queue::default());
        let input = queue.clone();
        let worker = thread::Builder::new()
            .name("receipt-persistence".into())
            .spawn(move || run(&input, &db, owner.as_deref(), history.as_deref()))?;
        Ok(Self {
            queue,
            worker: Mutex::new(Some(worker)),
        })
    }

    pub(super) fn commit(&self, write: Write) -> Reply {
        let (reply, result) = mpsc::channel();
        self.enqueue([Request { write, reply }])?;
        result.recv().unwrap_or_else(|_| Err(closed()))
    }

    pub(super) fn commit_many(&self, writes: impl Iterator<Item = Write>) -> Vec<Reply> {
        let mut results = Vec::new();
        let requests = writes.map(|write| {
            let (reply, result) = mpsc::channel();
            results.push(result);
            Request { write, reply }
        }).collect::<Vec<_>>();
        if requests.is_empty() {
            return Vec::new();
        }
        if self.enqueue(requests).is_err() {
            return results.into_iter().map(|_| Err(closed())).collect();
        }
        results.into_iter().map(|result| result.recv().unwrap_or_else(|_| Err(closed()))).collect()
    }

    fn enqueue(&self, requests: impl IntoIterator<Item = Request>) -> Reply {
        let mut pending = self.queue.pending.lock();
        if pending.closing {
            return Err(closed());
        }
        pending.requests.extend(requests);
        self.queue.wake.notify_one();
        Ok(())
    }

    pub(super) fn project(&self, record: &DeliveryRecord, raw: Option<&Payload>) -> Reply {
        let mut pending = self.queue.pending.lock();
        if pending.closing {
            return Err(closed());
        }
        pending
            .history
            .insert(record.message_id.clone(), (record.clone(), raw.cloned()));
        if pending.deadline.is_none() {
            pending.deadline = Some(Instant::now() + HISTORY_INTERVAL);
            self.queue.wake.notify_one();
        }
        Ok(())
    }

    pub(super) fn finish(&self) {
        let mut worker = self.worker.lock();
        if let Some(worker) = worker.take() {
            {
                self.queue.pending.lock().closing = true;
                self.queue.wake.notify_one();
            }
            if let Err(error) = worker.join().unwrap_or_else(|_| Err(closed())) {
                eprintln!("receipt persistence shutdown drain failed: {error}");
            }
        }
    }
}

impl Drop for Persistence {
    fn drop(&mut self) {
        self.finish();
    }
}

fn closed() -> StorageError {
    std::io::Error::other("receipt persistence writer stopped").into()
}

fn run(queue: &Queue, db: &Mutex<Connection>, owner: Option<&DatabaseOwner>, archive: Option<&Mutex<Files>>) -> Reply {
    loop {
        let (requests, mut history, closing) = {
            let mut pending = queue.pending.lock();
            loop {
                let due = pending
                    .deadline
                    .is_some_and(|deadline| deadline <= Instant::now());
                if due || pending.closing || !pending.requests.is_empty() {
                    let flush = if pending.closing {
                        pending.requests.len() <= GROUP_SIZE
                    } else {
                        due
                    };
                    let history = if flush {
                        pending.deadline = None;
                        std::mem::take(&mut pending.history)
                    } else {
                        History::new()
                    };
                    let count = pending.requests.len().min(GROUP_SIZE);
                    let requests = pending.requests.drain(..count).collect::<Vec<_>>();
                    break (requests, history, pending.closing);
                }
                if let Some(deadline) = pending.deadline {
                    queue.wake.wait_until(&mut pending, deadline);
                } else {
                    queue.wake.wait(&mut pending);
                }
            }
        };

        if requests.is_empty() && history.is_empty() {
            return Ok(());
        }
        if !requests.is_empty() {
            let results = commit_group(db, owner, archive, &requests).unwrap_or_else(|error| {
                let message = error.to_string();
                requests
                    .iter()
                    .map(|_| Err(std::io::Error::other(message.clone()).into()))
                    .collect()
            });
            let mut pending = queue.pending.lock();
            for (request, result) in requests.into_iter().zip(results) {
                if result.is_ok() {
                    if let Write::Terminal(record, _) = &request.write {
                        pending.history.remove(&record.message_id);
                        history.remove(&record.message_id);
                    }
                }
                let _ = request.reply.send(result);
            }
            if pending.history.is_empty() {
                pending.deadline = None;
            }
        }
        // A SQLite failure in the projection transaction cannot roll back
        // an admission or terminal change, including an implicit rollback.
        if !history.is_empty() {
            if let Err(error) = flush_history(db, owner, &history) {
                eprintln!(
                    "receipt history batch failed ({} pending): {error}",
                    history.len()
                );
                if closing {
                    return Err(error);
                }
                let mut pending = queue.pending.lock();
                for (id, projection) in history {
                    // A later stage can arrive while SQLite processes this batch.
                    pending.history.entry(id).or_insert(projection);
                }
                pending
                    .deadline
                    .get_or_insert_with(|| Instant::now() + HISTORY_INTERVAL);
            }
        }
    }
}

fn commit_group(
    db: &Mutex<Connection>,
    owner: Option<&DatabaseOwner>,
    archive: Option<&Mutex<Files>>,
    requests: &[Request],
) -> Result<Vec<Reply>, StorageError> {
    let mut db = db.lock();
    let _writer = acquire_writer(owner);
    let mut files = archive.map(|files| files.lock());
    let days = requests.iter().filter_map(|request| request.write.archived_at());
    super::history::with_days(&mut db, files.as_deref_mut(), days, |db, daily, attached| {
        let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        super::history::initialize(&tx, attached)?;
        let results = requests
            .iter()
            .map(|request| isolated(&mut tx, |db| request.write.apply(db, daily)))
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit()?;
        Ok(results)
    })
}

fn flush_history(
    db: &Mutex<Connection>,
    owner: Option<&DatabaseOwner>,
    history: &History,
) -> Reply {
    transaction(db, owner, |tx| {
        let mut update = tx.prepare_cached(
            "UPDATE messages SET status=?1,data=?2,updated_at=?3 WHERE message_id=?4",
        )?;
        for (record, raw) in history.values() {
            update.execute(params![
                status_str(record.status),
                encoded_data(record, raw.as_ref())?,
                record.updated_at,
                record.message_id,
            ])?;
        }
        Ok(())
    })
}

fn transaction<T>(
    db: &Mutex<Connection>,
    owner: Option<&DatabaseOwner>,
    write: impl FnOnce(&mut Transaction<'_>) -> Result<T, StorageError>,
) -> Result<T, StorageError> {
    let mut db = db.lock();
    let _writer = acquire_writer(owner);
    let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = write(&mut tx)?;
    tx.commit()?;
    Ok(result)
}

// A statement failure can reject one operation. If SQLite rolls back the
// transaction itself, the savepoint cleanup fails and the entire group fails.
fn isolated(
    tx: &mut Transaction<'_>,
    write: impl FnOnce(&Connection) -> Reply,
) -> Result<Reply, StorageError> {
    let savepoint = tx.savepoint()?;
    let result = write(&savepoint);
    if result.is_ok() {
        savepoint.commit()?;
    } else {
        savepoint.finish()?;
    }
    Ok(result)
}

#[cfg(test)]
#[path = "../../../tests/cases/reliability/receipt_persistence.rs"]
mod tests;
