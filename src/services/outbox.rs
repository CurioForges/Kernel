//! Per-generation transport queues. Durable payloads are spooled, never an unbounded RAM channel.
use crate::core::protocol::{
    DeliveryPolicy, KERNEL_EVENTS_TARGET, KernelMessage, KernelToDomainFrame, MSG_SYSTEM_DOMAIN_EVENT,
};
use crate::handler_contracts::MessageContract;
use parking_lot::{Condvar, Mutex};

use super::database::{DatabaseOwner, acquire_writer};
use super::ledger::{DeliveryRecord, KernelLedger};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvError, RecvTimeoutError, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::core::packet::{Packet, Payload, Request};

pub const OUTBOX_COLUMNS: &[&str] = &["id", "channel", "delivery_id", "priority", "seq", "frame"];

const MEMORY_BYTES: usize = 2 * 1024 * 1024;
const EVENT_BYTES: usize = 256 * 1024;
const MEMORY_ITEMS: usize = 1024;

pub(crate) type SystemFrameSender = mpsc::Sender<(PipeSender, KernelToDomainFrame)>;

/// Handoff for frames ordered under a producer's lock. Only this worker may
/// wait for the destination queue and its temporary storage.
pub(crate) fn start_system_delivery(stop: Arc<AtomicBool>) -> (SystemFrameSender, JoinHandle<()>) {
    let (sender, receiver) = mpsc::channel::<(PipeSender, KernelToDomainFrame)>();
    let worker = thread::Builder::new()
        .name("kernel-system-delivery".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match receiver.recv_timeout(Duration::from_millis(50)) {
                    Ok((pipe, frame)) => {
                        let _ = pipe.send(frame);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("cannot start kernel system delivery");
    (sender, worker)
}

pub(crate) fn initialize(conn: &Connection) -> Result<(), crate::services::storage::StorageError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS kernel_outbox (
        id INTEGER PRIMARY KEY AUTOINCREMENT, channel TEXT NOT NULL,
        delivery_id TEXT, priority INTEGER NOT NULL, seq INTEGER NOT NULL DEFAULT 0, frame TEXT NOT NULL);
        ",
    )?;
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_kernel_outbox_channel ON kernel_outbox(channel,priority,seq,id);")?;
    Ok(())
}

pub(crate) fn insert_frame(
    db: &Connection,
    channel: &str,
    seq: u64,
    packet: &Packet,
) -> Result<(), crate::services::storage::StorageError> {
    let frame = &packet.frame;
    let (_, lane) = classify(frame);
    let id = match frame {
        KernelToDomainFrame::Deliver(m) => {
            Some(m.message_id.as_str())
        }
        _ => None,
    };
    db.execute(
        "INSERT INTO kernel_outbox(channel,delivery_id,priority,seq,frame) VALUES(?1,?2,?3,?4,?5)",
        params![channel, id, lane as i64, seq as i64, packet.stored()],
    )?;
    Ok(())
}

pub(crate) fn check_persistent_frame(
    frame: &KernelToDomainFrame,
    delivery_id: Option<&str>,
    priority: i64,
) -> std::io::Result<()> {
    match frame {
        KernelToDomainFrame::Deliver(message)
            if priority == 1 && delivery_id == Some(message.message_id.as_str()) =>
        {
            Ok(())
        }
        KernelToDomainFrame::Receipt(_) if priority == 0 && delivery_id.is_none() => Ok(()),
        _ => Err(atelier_client::wire::invalid(
            "outbox frame does not match stored delivery ID or priority",
        )),
    }
}

#[derive(Debug)]
pub struct QueueError(pub String);

pub(crate) struct DeliveryTarget {
    pub(crate) pipe: PipeSender,
    pub(crate) message: KernelMessage,
    pub(crate) contract: Arc<MessageContract>,
    pub(crate) instance: u64,
}

struct MemoryItem {
    frame: Packet,
    bytes: usize,
    lane: usize,
    /// 业务帧（lane 1）的每通道单调序号；其他 lane 为 0。
    seq: u64,
}
enum Lease {
    Disk(i64, bool, u64),
    Memory(usize, usize, u64),
    StateSnapshot,
    Temporary(i64, usize, u64),
}
struct State {
    memory: [VecDeque<MemoryItem>; 3],
    bytes: [usize; 3],
    counts: [usize; 3],
    domain_snapshot: Option<(u64, Packet)>,
    snapshot_bytes: usize,
    snapshot_inflight: usize,
    temporary: Option<Connection>,
    temporary_pending: [usize; 3],
    pending: usize,
    sent: [i64; 2],
    /// 每通道业务帧单调序号：`business_seq` 为下一个待分配，`sent_business_seq` 为已投递到的序号。
    business_seq: u64,
    sent_business_seq: u64,
    pending_receipts: usize,
    turn: usize,
    lease: Option<Lease>,
    drain: bool,
}
#[derive(Default)]
struct OutputStatus {
    closed: bool,
    failure: Option<String>,
}
struct Inner {
    channel: String,
    db: Arc<Mutex<Connection>>,
    owner: Option<Arc<DatabaseOwner>>,
    state: Mutex<State>,
    // Candidate eligibility reads this during an assembly transaction.
    // Keep it independent of queue I/O and the database writer permit.
    status: Mutex<OutputStatus>,
    wake: Condvar,
    senders: AtomicUsize,
    diagnostics: std::sync::OnceLock<std::sync::Weak<crate::diag::process_diagnostics::ProcessDiagnostics>>,
}
impl Inner {
    fn is_closed(&self) -> bool {
        self.status.lock().closed
    }

    // Call while holding state, so receivers cannot miss a close wakeup.
    fn mark_closed(&self, failure: Option<String>) {
        let mut status = self.status.lock();
        status.closed = true;
        if status.failure.is_none() {
            status.failure = failure;
        }
    }

    fn failure(&self) -> Option<String> {
        let status = self.status.lock();
        status.failure.clone().or_else(|| status.closed.then(|| "domain output disconnected".into()))
    }
}

pub struct PipeSender(Arc<Inner>);
pub struct PipeReceiver(Arc<Inner>);
impl Clone for PipeSender {
    fn clone(&self) -> Self {
        self.0.senders.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}
impl Drop for PipeSender {
    fn drop(&mut self) {
        if self.0.senders.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.wake.notify_all();
        }
    }
}

pub fn channel(db: Arc<Mutex<Connection>>) -> (PipeSender, PipeReceiver) {
    make_channel(db, None)
}

pub(crate) fn hosted_channel(ledger: &KernelLedger) -> (PipeSender, PipeReceiver) {
    make_channel(ledger.db_conn.as_ref().unwrap().clone(), ledger.database_owner())
}

fn make_channel(
    db: Arc<Mutex<Connection>>,
    owner: Option<Arc<DatabaseOwner>>,
) -> (PipeSender, PipeReceiver) {
    let inner = Arc::new(Inner {
        channel: uuid::Uuid::new_v4().to_string(),
        db,
        owner,
        state: Mutex::new(State {
            memory: std::array::from_fn(|_| VecDeque::new()),
            bytes: [0; 3],
            counts: [0; 3],
            domain_snapshot: None,
            snapshot_bytes: 0,
            snapshot_inflight: 0,
            temporary: None,
            temporary_pending: [0; 3],
            pending: 0,
            sent: [0; 2],
            business_seq: 1,
            sent_business_seq: 0,
            pending_receipts: 0,
            turn: 0,
            lease: None,
            drain: false,
        }),
        status: Mutex::default(),
        wake: Condvar::new(),
        senders: AtomicUsize::new(1),
        diagnostics: std::sync::OnceLock::new(),
    });
    (PipeSender(inner.clone()), PipeReceiver(inner))
}
fn classify(frame: &KernelToDomainFrame) -> (bool, usize) {
    match frame {
        KernelToDomainFrame::Receipt(r) => (r.policy == DeliveryPolicy::Durable, 0),
        KernelToDomainFrame::ReadyResult { .. }
        | KernelToDomainFrame::StreamChunk(_)
        | KernelToDomainFrame::StreamCredit(_)
        | KernelToDomainFrame::CancelInvocation { .. } => (false, 0),
        KernelToDomainFrame::Deliver(m) => {
            if (m.target == KERNEL_EVENTS_TARGET && m.message_type == MSG_SYSTEM_DOMAIN_EVENT)
                || (m.target.starts_with("kernel.")
                && matches!(
                    m.message_type.as_str(),
                    "LogEvent" | "ObservationEvent" | "TelemetryEvent" | "NotifyEvent"
                ))
            {
                (false, 2)
            } else {
                (m.delivery == DeliveryPolicy::Durable, 1)
            }
        }
    }
}
// Temporary transport overflow belongs only to this generation. It is neither a
// durable ledger nor a replay queue; SQLite deletes its temporary file on close.
fn enqueue_transient(
    s: &mut State,
    mut frame: Packet,
    lane: usize,
    seq: u64,
    local: Option<&mut Request>,
) -> Result<(), QueueError> {
    let bytes = frame.len();
    let limit = if lane == 2 {
        EVENT_BYTES.saturating_sub(s.snapshot_bytes.saturating_add(s.snapshot_inflight))
    } else {
        MEMORY_BYTES
    };
    let fits = bytes <= limit && s.bytes[lane] <= limit - bytes && s.counts[lane] < MEMORY_ITEMS;
    if !fits || s.temporary_pending[lane] != 0 {
        if s.temporary.is_none() {
            let db = Connection::open("")
                .map_err(|e| QueueError(format!("temporary transport open failed: {e}")))?;
            db.execute_batch("PRAGMA cache_size=-512; CREATE TABLE frames(id INTEGER PRIMARY KEY, lane INTEGER NOT NULL, seq INTEGER NOT NULL, frame TEXT NOT NULL); CREATE INDEX frames_lane_order ON frames(lane,seq,id);")
                .map_err(|e| QueueError(format!("temporary transport initialize failed: {e}")))?;
            s.temporary = Some(db);
        }
        let db = s.temporary.as_ref().unwrap();
        db.execute(
            "INSERT INTO frames(lane,seq,frame) VALUES(?1,?2,?3)",
            params![lane as i64, seq as i64, frame.stored()],
        )
        .map_err(|e| QueueError(format!("temporary transport write failed: {e}")))?;
        s.temporary_pending[lane] += 1;
        return Ok(());
    }
    // A single native consumer can take ownership after validation. On overflow
    // only encoded bytes survive, just like any other disk delivery.
    if let (Some(request), KernelToDomainFrame::Deliver(message)) = (local, &mut frame.frame) {
        message.params = request.params.take();
        message.data = request.data.take();
        frame.payload = None;
    }
    s.bytes[lane] += bytes;
    s.counts[lane] += 1;
    s.memory[lane].push_back(MemoryItem { frame, bytes, lane, seq });
    Ok(())
}

/// 临时溢出区某 lane 的队首 seq（用于业务帧按 seq 出队比较）。
fn peek_temp_seq(s: &State, lane: usize) -> Result<Option<u64>, QueueError> {
    if s.temporary_pending[lane] == 0 {
        return Ok(None);
    }
    let db = s.temporary.as_ref().ok_or_else(|| {
        QueueError("temporary transport read failed: pending rows without a connection".into())
    })?;
    match db.query_row(
        "SELECT seq FROM frames WHERE lane=?1 ORDER BY seq,id LIMIT 1",
        [lane as i64],
        |r| r.get::<_, i64>(0).map(|v| v as u64),
    ) {
        Ok(seq) => Ok(Some(seq)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Err(QueueError(
            "temporary transport read failed: pending row missing".into(),
        )),
        Err(e) => Err(QueueError(format!("temporary transport read failed: {e}"))),
    }
}

// Let Row::get preserve SQLite column diagnostics. Decode from borrowed TEXT
// so the body needs only one owned allocation. A malformed packet is still
// reported separately from a database read failure.
struct StoredPacket(std::io::Result<Packet>);

impl StoredPacket {
    fn persistent(self, delivery_id: Option<&str>, priority: i64) -> std::io::Result<Packet> {
        let packet = self.0?;
        check_persistent_frame(&packet.frame, delivery_id, priority)?;
        Ok(packet)
    }
}

impl rusqlite::types::FromSql for StoredPacket {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Ok(Self(Packet::restore(value.as_str()?)))
    }
}

fn take_temporary(
    inner: &Inner,
    s: &mut State,
    lane: usize,
) -> Result<Option<Packet>, RecvTimeoutError> {
    if s.temporary_pending[lane] == 0 {
        return Ok(None);
    }
    let result: Result<Packet, String> = (|| {
        let (id, seq, packet): (i64, i64, _) = s
            .temporary
            .as_ref()
            .unwrap()
            .query_row(
                "SELECT id,seq,frame FROM frames WHERE lane=?1 ORDER BY seq,id LIMIT 1",
                [lane as i64],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, StoredPacket>(2)?.0)),
            )
            .map_err(|e| e.to_string())?;
        let frame = packet.map_err(|e| e.to_string())?;
        if classify(&frame.frame).1 != lane {
            return Err("outbox frame does not match temporary lane".into());
        }
        s.lease = Some(Lease::Temporary(id, lane, seq as u64));
        Ok(frame)
    })();
    match result {
        Ok(frame) => Ok(Some(frame)),
        Err(e) => {
            inner.mark_closed(Some(format!("temporary transport read failed: {e}")));
            Err(RecvTimeoutError::Disconnected)
        }
    }
}

fn take_event(inner: &Inner, s: &mut State) -> Result<Option<Packet>, RecvTimeoutError> {
    if let Some(item) = s.memory[2].pop_front() {
        s.lease = Some(Lease::Memory(item.lane, item.bytes, item.seq));
        return Ok(Some(item.frame));
    }
    take_temporary(inner, s, 2)
}

impl PipeSender {
    pub(crate) fn set_process_diagnostics(&self, diagnostics: &Arc<crate::diag::process_diagnostics::ProcessDiagnostics>) {
        let _ = self.0.diagnostics.set(Arc::downgrade(diagnostics));
    }

    pub(crate) fn process_diagnostics(&self) -> Option<Arc<crate::diag::process_diagnostics::ProcessDiagnostics>> {
        self.0.diagnostics.get()?.upgrade()
    }

    pub(crate) fn accept(
        &self,
        ledger: &KernelLedger,
        msg: &KernelMessage,
        seq: u64,
        contract: Arc<MessageContract>,
        target_instance: u64,
        payload: Payload,
        local: Option<&mut Request>,
    ) -> Result<(DeliveryRecord, bool), QueueError> {
        let mut state = self.0.state.lock();
        let frame = self.delivery_frame(&state, msg, payload)?;
        let channel_seq = state.business_seq;
        let admission = match ledger.prepare_delivery(
            msg, seq, &self.0.channel, channel_seq, contract, target_instance, &frame,
        ) {
            Ok(admission) => admission,
            Err(record) => return Ok((record, false)),
        };
        let (record, created) = ledger.commit_delivery(admission);
        if created {
            state.business_seq += 1;
            if msg.delivery == DeliveryPolicy::Durable {
                state.pending += 1;
                self.0.wake.notify_one();
            } else {
                enqueue_transient(&mut state, frame, 1, channel_seq, local)?;
                self.0.wake.notify_one();
            }
        }
        Ok((record, created))
    }

    pub(crate) fn accept_durable_group(
        ledger: &KernelLedger,
        targets: &[&DeliveryTarget],
        seq: u64,
        payload: &Payload,
    ) -> Vec<Result<(DeliveryRecord, bool), QueueError>> {
        // Keep each generation's sequence, pending count and close/drain boundary
        // locked through the commit. All group admissions acquire pipes in channel order.
        let pipes: BTreeMap<_, _> = targets.iter().map(|target| {
            (target.pipe.channel_id(), &target.pipe)
        }).collect();
        let mut states: BTreeMap<_, _> = pipes.into_iter().map(|(channel, pipe)| {
            (channel, pipe.0.state.lock())
        }).collect();

        let mut admissions = Vec::with_capacity(targets.len());
        let prepared: Vec<_> = targets.iter().map(|target| {
            let pipe = &target.pipe;
            let channel = pipe.channel_id();
            let state = states.get_mut(channel).unwrap();
            let frame = match pipe.delivery_frame(state, &target.message, payload.clone()) {
                Ok(frame) => frame,
                Err(error) => return Some(Err(error)),
            };
            match ledger.prepare_delivery(
                &target.message, seq, channel, state.business_seq, target.contract.clone(),
                target.instance, &frame,
            ) {
                Ok(admission) => {
                    // A failed child can leave a gap in the internal business sequence.
                    state.business_seq += 1;
                    admissions.push(admission);
                    None
                }
                Err(record) => Some(Ok((record, false))),
            }
        }).collect();

        let mut committed = ledger.commit_deliveries(admissions).into_iter();
        targets.iter().zip(prepared).map(|(target, result)| {
            result.unwrap_or_else(|| {
                let (record, created) = committed.next().unwrap();
                if created {
                    states.get_mut(target.pipe.channel_id()).unwrap().pending += 1;
                    target.pipe.0.wake.notify_one();
                }
                Ok((record, created))
            })
        }).collect()
    }

    fn delivery_frame(
        &self, state: &State, msg: &KernelMessage, payload: Payload,
    ) -> Result<Packet, QueueError> {
        if self.0.is_closed() || state.drain {
            return Err(QueueError("domain output disconnected".into()));
        }
        Packet::new(KernelToDomainFrame::Deliver(msg.clone()), Some(payload))
            .map_err(|error| QueueError(error.to_string()))
    }

    pub fn send(&self, frame: KernelToDomainFrame) -> Result<(), QueueError> {
        self.send_payload(frame, false, None)
    }

    /// Remove an unleased transient delivery. Durable deliveries are removed
    /// by the ledger terminal transaction.
    pub(crate) fn discard_transient_delivery(&self, seq: u64) -> Result<(), QueueError> {
        let mut state = self.0.state.lock();
        if self.0.is_closed() || matches!(state.lease, Some(Lease::Temporary(_, 1, leased)) if leased == seq) {
            return Ok(());
        }
        if let Some(index) = state.memory[1].iter().position(|item| item.seq == seq) {
            let item = state.memory[1].remove(index).unwrap();
            state.bytes[1] -= item.bytes;
            state.counts[1] -= 1;
        } else if let Some(db) = &state.temporary {
            let removed = db.execute("DELETE FROM frames WHERE lane=1 AND seq=?1", [seq as i64])
                .map_err(|error| QueueError(format!("temporary delivery discard failed: {error}")))?;
            state.temporary_pending[1] -= removed;
            if state.temporary_pending == [0; 3] {
                state.temporary = None;
            }
        }
        Ok(())
    }

    pub(crate) fn send_payload(
        &self,
        frame: KernelToDomainFrame,
        unpersisted: bool,
        payload: Option<Payload>,
    ) -> Result<(), QueueError> {
        let (mut durable, lane) = classify(&frame);
        durable &= !unpersisted;
        let snapshot = match &frame {
            KernelToDomainFrame::Deliver(m) if m.target == "kernel.observer"
                && m.message_type == "ObservationEvent"
                && m.data["message_type"] == "DomainStateSnapshot" =>
                Some(m.data["details"]["revision"].as_u64().unwrap_or(0)),
            _ => None,
        };
        let frame = Packet::new(frame, payload).map_err(|e| QueueError(e.to_string()))?;
        let mut s = self.0.state.lock();
        if let Some(failure) = self.0.failure() {
            return Err(QueueError(failure));
        }
        if let Some(revision) = snapshot {
            if s.domain_snapshot.as_ref().is_none_or(|(old, _)| revision >= *old) {
                s.snapshot_bytes = frame.len();
                s.domain_snapshot = Some((revision, frame));
                self.0.wake.notify_one();
            }
            return Ok(());
        }
        // Receipt state/results are already authoritative in the ledger. Keep the ordinary
        // control path independent from SQLite; only backlog beyond its reserved window spools.
        if durable
            && lane == 0
            && s.pending_receipts == 0
            && frame.len() <= MEMORY_BYTES
            && s.bytes[0] <= MEMORY_BYTES - frame.len()
            && s.counts[0] < MEMORY_ITEMS
        {
            durable = false;
        }
        if durable {
            let seq = if lane == 1 { s.business_seq } else { 0 };
            let result = {
                let db = self.0.db.lock();
                let _writer = acquire_writer(self.0.owner.as_deref());
                insert_frame(&db, &self.0.channel, seq, &frame)
            };
            if let Err(e) = result {
                let error = format!("kernel_outbox_persistence_failed: {e}");
                self.0.mark_closed(Some(error.clone()));
                self.0.wake.notify_all();
                return Err(QueueError(error));
            }
            if lane == 1 {
                s.business_seq += 1;
            }
            s.pending += 1;
            if lane == 0 {
                s.pending_receipts += 1;
            }
        } else {
            let seq = if lane == 1 { s.business_seq } else { 0 };
            if let Err(error) = enqueue_transient(&mut s, frame, lane, seq, None) {
                if lane == 2 {
                    self.0.mark_closed(Some(error.0.clone()));
                    self.0.wake.notify_all();
                }
                return Err(error);
            }
            if lane == 1 {
                s.business_seq += 1;
            }
        }
        self.0.wake.notify_one();
        Ok(())
    }
    pub(crate) fn channel_id(&self) -> &str {
        &self.0.channel
    }
    pub fn failure(&self) -> Option<String> {
        self.0.failure()
    }
    pub fn close(&self) {
        close(&self.0);
    }
    /// Wake the receiver and end reception when the existing queue is empty.
    pub(crate) fn finish_receiving(&self) {
        let mut state = self.0.state.lock();
        state.drain = true;
        self.0.wake.notify_all();
    }

    pub(crate) fn finished_receiving(&self) -> bool {
        let state = self.0.state.lock();
        state.drain && !self.0.is_closed()
    }
    pub(crate) fn fail(&self, reason: &str) {
        let _state = self.0.state.lock();
        if !self.0.is_closed() {
            self.0.mark_closed(Some(reason.into()));
            self.0.wake.notify_all();
        }
    }
    #[cfg(test)]
    fn counts(&self) -> (usize, usize) {
        let s = self.0.state.lock();
        (
            s.pending,
            s.bytes.iter().sum::<usize>() + s.snapshot_bytes + s.snapshot_inflight,
        )
    }
}
impl PipeReceiver {
    fn next(&self, timeout: Duration) -> Result<KernelToDomainFrame, RecvTimeoutError> {
        self.recv_packet(timeout)?.materialize().map_err(|error| {
            self.0.mark_closed(Some(format!("corrupt outbox: {error}")));
            RecvTimeoutError::Disconnected
        })
    }

    pub(crate) fn recv_packet(&self, timeout: Duration) -> Result<Packet, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut s = self.0.state.lock();
        loop {
            if self.0.is_closed() {
                return Err(RecvTimeoutError::Disconnected);
            }
            assert!(
                s.lease.is_none(),
                "a pipe frame must be acknowledged after physical write"
            );
            // Control receipts have their own capacity and priority; preserve order within each lane.
            if let Some(item) = s.memory[0].pop_front() {
                s.lease = Some(Lease::Memory(item.lane, item.bytes, item.seq));
                return Ok(item.frame);
            }
            if let Some(frame) = take_temporary(&self.0, &mut s, 0)? {
                return Ok(frame);
            }
            if let Some((_, frame)) = s.domain_snapshot.take() {
                s.snapshot_inflight = s.snapshot_bytes;
                s.snapshot_bytes = 0;
                s.lease = Some(Lease::StateSnapshot);
                return Ok(frame);
            }
            // Rotate business (seq-ordered across memory/temp/sqlite) and live events.
            // A durable flood cannot indefinitely starve status responses or the live stream.
            s.turn = (s.turn + 1) % 3;
            if s.turn != 0 {
                let lanes = if s.turn == 1 { [1usize, 2] } else { [2, 1] };
                for lane in lanes {
                    if lane == 1 {
                        if let Some(frame) = self.deliver_business(&mut s)? {
                            return Ok(frame);
                        }
                    } else if let Some(frame) = take_event(&self.0, &mut s)? {
                        return Ok(frame);
                    }
                }
            }
            // Durable receipts spilled to SQLite (priority 0). Business is fully handled above.
            if s.pending_receipts > 0 {
                let row: rusqlite::Result<Option<(i64, _)>> = self.0.db.lock().query_row(
                    "SELECT id,frame,delivery_id FROM kernel_outbox WHERE channel=?1 AND priority=0 AND id>?2 ORDER BY id LIMIT 1",
                    params![self.0.channel, s.sent[0]],
                    |r| {
                        let delivery_id: Option<String> = r.get(2)?;
                        Ok((r.get(0)?, r.get::<_, StoredPacket>(1)?.persistent(delivery_id.as_deref(), 0)))
                    },
                ).optional();
                match row {
                    Ok(Some((id, packet))) => match packet {
                        Ok(frame) => {
                            s.lease = Some(Lease::Disk(id, true, 0));
                            return Ok(frame);
                        }
                        Err(e) => {
                            self.0.mark_closed(Some(format!("corrupt outbox: {e}")));
                        }
                    },
                    Ok(None) => {
                        self.0.mark_closed(Some("outbox pending row missing".into()));
                    }
                    Err(e) => {
                        self.0.mark_closed(Some(format!("outbox read failed: {e}")));
                    }
                }
                continue;
            }
            if let Some(frame) = self.deliver_business(&mut s)? {
                return Ok(frame);
            }
            if let Some(frame) = take_event(&self.0, &mut s)? {
                return Ok(frame);
            }
            if s.drain || self.0.senders.load(Ordering::Acquire) == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            self.0.wake.wait_for(&mut s, deadline - now);
        }
    }

    /// 业务帧按每通道单调 seq 出队：Durable(SQLite) 与 Volatile/Ephemeral(memory/temp) 共享同一序号，
    /// 跨策略乱序（审计 A2）从结构上消失。
    fn deliver_business(
        &self,
        s: &mut State,
    ) -> Result<Option<Packet>, RecvTimeoutError> {
        let temp_seq = match peek_temp_seq(s, 1) {
            Ok(seq) => seq,
            Err(QueueError(error)) => {
                self.0.mark_closed(Some(error));
                return Err(RecvTimeoutError::Disconnected);
            }
        };
        let disk = if s.pending > s.pending_receipts {
            let db = self.0.db.lock();
            db.query_row(
                "SELECT seq,id,frame,delivery_id FROM kernel_outbox WHERE channel=?1 AND priority=1 AND seq>?2 ORDER BY seq,id LIMIT 1",
                params![self.0.channel, s.sent_business_seq as i64],
                |r| {
                    let delivery_id: Option<String> = r.get(3)?;
                    Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?, r.get::<_, StoredPacket>(2)?.persistent(delivery_id.as_deref(), 1)))
                },
            )
            .optional()
        } else {
            Ok(None)
        };
        let disk = match disk {
            Ok(None) => {
                // Terminal settlement can delete an envelope before the receiver leases it.
                // This scan ran with the queue locked, so there is no uncounted admission.
                s.pending = s.pending_receipts;
                None
            }
            Ok(row) => row,
            Err(e) => {
                self.0.mark_closed(Some(format!("outbox read failed: {e}")));
                return Err(RecvTimeoutError::Disconnected);
            }
        };
        let mem_seq = s.memory[1].front().map(|i| i.seq);
        let disk_seq = disk.as_ref().map(|(seq, _, _)| *seq);
        let mut candidates: Vec<(u64, u8)> = Vec::new();
        if let Some(seq) = mem_seq {
            candidates.push((seq, 0));
        }
        if let Some(seq) = temp_seq {
            candidates.push((seq, 1));
        }
        if let Some(seq) = disk_seq {
            candidates.push((seq, 2));
        }
        let Some(&(_, which)) = candidates.iter().min_by_key(|(seq, _)| *seq) else {
            return Ok(None);
        };
        match which {
            0 => {
                let item = s.memory[1].pop_front().unwrap();
                s.lease = Some(Lease::Memory(item.lane, item.bytes, item.seq));
                Ok(Some(item.frame))
            }
            1 => take_temporary(&self.0, s, 1),
            _ => {
                let (seq, id, packet) = disk.unwrap();
                match packet {
                    Ok(frame) => {
                        s.lease = Some(Lease::Disk(id, false, seq));
                        Ok(Some(frame))
                    }
                    Err(e) => {
                        self.0.mark_closed(Some(format!("corrupt outbox: {e}")));
                        Err(RecvTimeoutError::Disconnected)
                    }
                }
            }
        }
    }
    pub fn recv(&self) -> Result<KernelToDomainFrame, RecvError> {
        loop {
            match self.next(Duration::from_secs(60)) {
                Ok(f) => return Ok(f),
                Err(RecvTimeoutError::Timeout) => {}
                Err(_) => return Err(RecvError),
            }
        }
    }
    pub fn recv_timeout(&self, timeout: Duration) -> Result<KernelToDomainFrame, RecvTimeoutError> {
        self.next(timeout)
    }
    pub fn try_recv(&self) -> Result<KernelToDomainFrame, TryRecvError> {
        self.next(Duration::ZERO).map_err(|e| match e {
            RecvTimeoutError::Timeout => TryRecvError::Empty,
            _ => TryRecvError::Disconnected,
        })
    }
    pub fn acknowledge(&self) -> Result<(), QueueError> {
        let mut s = self.0.state.lock();
        match s.lease.take() {
            Some(Lease::Disk(id, receipt, seq)) => {
                let acknowledged = {
                    let db = self.0.db.lock();
                    let _writer = acquire_writer(self.0.owner.as_deref());
                    db.execute(
                        "DELETE FROM kernel_outbox WHERE id=?1 AND channel=?2 AND (delivery_id IS NULL OR NOT EXISTS(SELECT 1 FROM messages WHERE message_id=delivery_id))",
                        params![id, self.0.channel],
                    )
                };
                if let Err(e) = acknowledged {
                    let error = format!("outbox acknowledgement failed: {e}");
                    self.0.mark_closed(Some(error.clone()));
                    return Err(QueueError(error));
                }
                if receipt {
                    s.sent[0] = id;
                    s.pending_receipts -= 1;
                } else {
                    s.sent_business_seq = s.sent_business_seq.max(seq);
                }
                s.pending -= 1;
            }
            Some(Lease::Temporary(id, lane, seq)) => {
                s.temporary
                    .as_ref()
                    .unwrap()
                    .execute("DELETE FROM frames WHERE id=?1", [id])
                    .map_err(|e| {
                        QueueError(format!("temporary transport acknowledgement failed: {e}"))
                    })?;
                s.temporary_pending[lane] -= 1;
                if s.temporary_pending == [0; 3] {
                    s.temporary = None;
                }
                if lane == 1 {
                    s.sent_business_seq = s.sent_business_seq.max(seq);
                }
            }
            Some(Lease::StateSnapshot) => {
                s.snapshot_inflight = 0;
            }
            Some(Lease::Memory(lane, bytes, seq)) => {
                s.bytes[lane] -= bytes;
                s.counts[lane] -= 1;
                if lane == 1 {
                    s.sent_business_seq = s.sent_business_seq.max(seq);
                }
            }
            None => {}
        }
        Ok(())
    }
}
fn close(inner: &Inner) {
    let mut s = inner.state.lock();
    inner.mark_closed(None);
    s.memory.iter_mut().for_each(VecDeque::clear);
    s.bytes = [0; 3];
    s.counts = [0; 3];
    s.lease = None;
    s.domain_snapshot = None;
    s.snapshot_bytes = 0;
    s.snapshot_inflight = 0;
    s.temporary = None;
    s.temporary_pending = [0; 3];
    // Only already committed terminal envelopes are cleaned here. The ledger closes live
    // deliveries after transport closure and removes their envelopes in the terminal transaction.
    let cleaned = {
        let db = inner.db.lock();
        let _writer = acquire_writer(inner.owner.as_deref());
        db.execute(
            "DELETE FROM kernel_outbox WHERE channel=?1 AND (delivery_id IS NULL OR NOT EXISTS(SELECT 1 FROM messages WHERE message_id=delivery_id))",
            [&inner.channel],
        )
    };
    if let Err(e) = cleaned {
        inner.mark_closed(Some(format!("outbox cleanup failed: {e}")));
    } else {
        s.pending = 0;
        s.pending_receipts = 0;
    }
    inner.wake.notify_all();
}
impl Drop for PipeReceiver {
    fn drop(&mut self) {
        close(&self.0);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AtelierKernel, ContractStatus, KernelMessage};
    use serde_json::json;
    fn frame(kind: &str, i: usize) -> KernelToDomainFrame {
        KernelToDomainFrame::Deliver(KernelMessage {
            session: None,
            result_mode: Default::default(),
            logical_id: format!("l{i}"),
            message_id: format!("m{i}"),
            source_domain: "sender".into(),
            target: if kind == "LogEvent" {
                "kernel.logger"
            } else {
                "worker.run"
            }
            .into(),
            targets: vec!["worker.run".into()],
            message_type: kind.into(),
            delivery: if matches!(kind, "LogEvent" | "Ephemeral") {
                DeliveryPolicy::Ephemeral
            } else if kind == "Volatile" {
                DeliveryPolicy::Volatile
            } else {
                DeliveryPolicy::Durable
            },
            params: json!({"index":i}),
            timestamp: 0,
            data: json!({"text":"x".repeat(8192)}),
        })
    }
    #[test]
    fn persistent_dequeue_rejects_mismatched_delivery_id() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db.clone());
        tx.send(frame("Durable", 1)).unwrap();
        db.lock()
            .execute(
                "UPDATE kernel_outbox SET delivery_id = 'different' WHERE channel = ?1",
                [tx.channel_id()],
            )
            .unwrap();

        assert!(matches!(
            rx.recv_packet(Duration::from_millis(100)),
            Err(RecvTimeoutError::Disconnected)
        ));
        assert!(
            tx.failure()
                .unwrap()
                .contains("stored delivery ID or priority")
        );
    }

    /// 审计 A2：Durable 与 Volatile/Ephemeral 共享每通道单调 seq，跨策略 FIFO 按投递顺序，
    /// 与存储层（SQLite / 内存）无关。
    #[test]
    fn cross_policy_business_fifo_is_preserved() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db);
        // Durable(0) → Volatile(1) → Durable(2) → Volatile(3) → Ephemeral(4)，交替入队。
        let order = ["Durable", "Volatile", "Durable", "Volatile", "Ephemeral"];
        for (i, kind) in order.iter().enumerate() {
            tx.send(frame(kind, i)).unwrap();
        }
        let mut seen = Vec::new();
        for _ in 0..order.len() {
            match rx.try_recv().unwrap() {
                KernelToDomainFrame::Deliver(m) => {
                    seen.push(m.params["index"].as_u64().unwrap() as usize)
                }
                _ => panic!(),
            }
            rx.acknowledge().unwrap();
        }
        assert_eq!(seen, vec![0, 1, 2, 3, 4], "跨策略业务帧必须按投递顺序（A2）");
    }

    fn overflowing_business_frame(i: usize) -> KernelToDomainFrame {
        let KernelToDomainFrame::Deliver(mut message) = frame("Ephemeral", i) else {
            unreachable!();
        };
        message.data = json!({"text": "x".repeat(MEMORY_BYTES)});
        KernelToDomainFrame::Deliver(message)
    }

    #[test]
    fn business_candidate_fault_disconnects_without_selecting_or_acknowledging() {
        for (fault, reason) in [
            ("temporary SQL", "no such table: frames"),
            ("temporary row", "pending row missing"),
            ("temporary connection", "pending rows without a connection"),
            ("persistent SQL", "no such table: kernel_outbox"),
        ] {
            let kernel = AtelierKernel::new_in_memory().unwrap();
            let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
            let (tx, rx) = channel(db.clone());
            tx.send(frame("Ephemeral", 0)).unwrap();
            rx.try_recv().unwrap();
            rx.acknowledge().unwrap();
            tx.send(frame("Durable", 1)).unwrap();
            tx.send(frame("Ephemeral", 2)).unwrap();
            tx.send(overflowing_business_frame(3)).unwrap();

            let mut persistent_rows = "SELECT count(*) FROM kernel_outbox";
            let mut temporary_rows = "SELECT count(*) FROM frames";
            {
                let mut state = tx.0.state.lock();
                let temp = state.temporary.as_ref().unwrap();
                match fault {
                    "temporary SQL" => {
                        temp.execute("ALTER TABLE frames RENAME TO hidden_frames", [])
                            .unwrap();
                        temporary_rows = "SELECT count(*) FROM hidden_frames";
                    }
                    "temporary row" => {
                        assert_eq!(
                            temp.execute("DELETE FROM frames WHERE lane=1", []).unwrap(),
                            1
                        );
                    }
                    "temporary connection" => drop(state.temporary.take()),
                    "persistent SQL" => {
                        db.lock()
                            .execute("ALTER TABLE kernel_outbox RENAME TO hidden_outbox", [])
                            .unwrap();
                        persistent_rows = "SELECT count(*) FROM hidden_outbox";
                    }
                    _ => unreachable!(),
                }
            }

            let observe = || {
                let state = tx.0.state.lock();
                assert!(state.lease.is_none(), "{fault}: unexpected lease");
                let disk_rows: i64 = db
                    .lock()
                    .query_row(persistent_rows, [], |r| r.get(0))
                    .unwrap();
                let temp_rows: Option<i64> = state
                    .temporary
                    .as_ref()
                    .map(|temp| temp.query_row(temporary_rows, [], |r| r.get(0)).unwrap());
                (
                    state.sent_business_seq,
                    state.sent,
                    state.pending,
                    state.temporary_pending,
                    state.memory[1].front().map(|item| item.seq),
                    disk_rows,
                    temp_rows,
                )
            };
            let before = observe();
            assert!(
                matches!(rx.try_recv(), Err(TryRecvError::Disconnected)),
                "{fault}"
            );
            assert!(tx.failure().unwrap().contains(reason), "{fault}");
            // Observe before Drop/close can legitimately discard this generation's rows.
            assert_eq!(observe(), before, "{fault}");
            if fault == "persistent SQL" {
                db.lock()
                    .execute("ALTER TABLE hidden_outbox RENAME TO kernel_outbox", [])
                    .unwrap();
            }
        }
    }

    #[test]
    fn business_fifo_merges_memory_temporary_and_persistent_candidates() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let (tx, rx) = channel(kernel.ledger().db_conn.as_ref().unwrap().clone());
        for frame in [
            frame("Ephemeral", 0),
            overflowing_business_frame(1),
            frame("Durable", 2),
            frame("Volatile", 3),
            frame("Durable", 4),
        ] {
            tx.send(frame).unwrap();
        }
        {
            let state = tx.0.state.lock();
            assert_eq!(
                (
                    state.memory[1].len(),
                    state.temporary_pending[1],
                    state.pending
                ),
                (1, 2, 2)
            );
        }
        for expected in 0..5_u64 {
            let KernelToDomainFrame::Deliver(message) = rx.try_recv().unwrap() else {
                panic!("expected business frame");
            };
            assert_eq!(message.params["index"], expected);
            assert_eq!(tx.0.state.lock().sent_business_seq, expected);
            rx.acknowledge().unwrap();
            assert_eq!(tx.0.state.lock().sent_business_seq, expected + 1);
        }
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
        assert!(tx.failure().is_none());
    }

    #[test]
    fn durable_backlog_is_in_sqlite_and_no_payload_is_removed_before_write_ack() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db.clone());
        for i in 0..1500 {
            tx.send(frame("Durable", i)).unwrap();
        }
        assert_eq!(tx.counts(), (1500, 0));
        let count: i64 = db
            .lock()
            .query_row("SELECT count(*) FROM kernel_outbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1500);
        for i in 0..1500 {
            match rx.try_recv().unwrap() {
                KernelToDomainFrame::Deliver(m) => assert_eq!(m.params["index"], i),
                _ => panic!(),
            };
            assert_eq!(tx.counts().0, 1500 - i);
            rx.acknowledge().unwrap();
        }
        assert_eq!(tx.counts(), (0, 0));
    }
    #[test]
    fn transient_backlog_spills_without_disconnect() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, transient_rx) = channel(db.clone());
        let mut accepted = 0;
        for i in 0..1500 {
            if tx.send(frame("Ephemeral", i)).is_err() {
                break;
            }
            accepted += 1;
        }
        assert_eq!(accepted, 1500);
        assert!(tx.failure().is_none());
        for i in 0..1500 {
            match transient_rx.try_recv().unwrap() {
                KernelToDomainFrame::Deliver(m) => assert_eq!(m.params["index"], i),
                _ => panic!(),
            }
            transient_rx.acknowledge().unwrap();
        }
        let mut large = frame("Ephemeral", 1501);
        if let KernelToDomainFrame::Deliver(ref mut m) = large {
            m.data = json!({"text":"x".repeat(12*1024*1024)});
        }
        tx.send(large).unwrap();
        transient_rx.try_recv().unwrap();
        transient_rx.acknowledge().unwrap();
        assert!(tx.failure().is_none());
        assert!(tx.0.state.lock().temporary.is_none());
        assert!(tx.counts().1 <= MEMORY_BYTES);
    }

    #[test]
    fn event_window_spills_in_order_and_resumes_in_memory() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db.clone());
        let kinds = [
            ("LogEvent", "kernel.logger"),
            ("ObservationEvent", "kernel.observer"),
            ("TelemetryEvent", "kernel.telemetry"),
            ("NotifyEvent", "kernel.notify"),
            (MSG_SYSTEM_DOMAIN_EVENT, KERNEL_EVENTS_TARGET),
        ];
        for i in 0..1_100 {
            let (kind, target) = kinds[i % kinds.len()];
            let KernelToDomainFrame::Deliver(mut msg) = frame(kind, i) else { unreachable!() };
            msg.target = target.into();
            msg.delivery = DeliveryPolicy::Ephemeral;
            tx.send(KernelToDomainFrame::Deliver(msg)).unwrap();
        }
        assert!(tx.counts().1 <= EVENT_BYTES);
        assert!(tx.0.state.lock().temporary_pending[2] > 0);
        tx.send(frame("Ephemeral", 7)).unwrap();
        tx.send(KernelToDomainFrame::Receipt(crate::core::protocol::MessageReceipt {
            logical_id: "control".into(),
            message_id: "control".into(),
            seq: 1,
            target: "worker.run".into(),
            message_type: "Ephemeral".into(),
            policy: DeliveryPolicy::Ephemeral,
            status: crate::core::protocol::ContractStatus::Completed,
            data: None,
            timestamp: 0,
        })).unwrap();
        assert!(matches!(rx.try_recv().unwrap(), KernelToDomainFrame::Receipt(_)));
        rx.acknowledge().unwrap();
        match rx.try_recv().unwrap() {
            KernelToDomainFrame::Deliver(m) => assert_eq!(m.message_type, "Ephemeral"),
            _ => panic!("expected business priority"),
        }
        rx.acknowledge().unwrap();
        for i in 0..=1_100 {
            match rx.try_recv().unwrap() {
                KernelToDomainFrame::Deliver(m) => {
                    assert_eq!(m.params["index"], i);
                    assert_eq!(m.message_type, kinds[i % kinds.len()].0);
                }
                _ => panic!("expected a system event"),
            }
            rx.acknowledge().unwrap();
            if i == 0 {
                // Freed memory cannot overtake older rows while this lane is spilling.
                tx.send(frame("LogEvent", 1_100)).unwrap();
            }
        }
        assert!(tx.0.state.lock().temporary.is_none());
        tx.send(frame("LogEvent", 1_101)).unwrap();
        assert_eq!(tx.0.state.lock().memory[2].len(), 1);
        let disk: i64 = db
            .lock()
            .query_row("SELECT count(*) FROM kernel_outbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(disk, 0);
    }

    #[test]
    fn event_item_window_spills_and_generation_close_discards_its_temporary_rows() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db.clone());
        let event = KernelToDomainFrame::Deliver(KernelMessage {
            session: None,
            result_mode: Default::default(),
            logical_id: String::new(),
            message_id: String::new(),
            source_domain: String::new(),
            target: "kernel.logger".into(),
            targets: Vec::new(),
            message_type: "LogEvent".into(),
            delivery: DeliveryPolicy::Ephemeral,
            params: json!({}),
            timestamp: 0,
            data: serde_json::Value::Null,
        });
        for _ in 0..=MEMORY_ITEMS {
            tx.send(event.clone()).unwrap();
        }
        {
            let s = tx.0.state.lock();
            assert_eq!(s.counts[2], MEMORY_ITEMS);
            assert_eq!(s.temporary_pending[2], 1);
        }
        // Trigger the real SQLite write error path without touching the host filesystem.
        tx.0.state.lock().temporary.as_ref().unwrap()
            .execute_batch("PRAGMA query_only=ON").unwrap();
        assert!(tx.send(event).unwrap_err().0.contains("temporary transport write failed"));
        assert!(tx.failure().unwrap().contains("temporary transport write failed"));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Disconnected)));
        tx.close();
        assert!(tx.0.state.lock().temporary.is_none());
        let (_, other_rx) = channel(db);
        assert!(other_rx.try_recv().is_err());
    }
    #[test]
    fn sustained_durable_backlog_does_not_starve_live_events() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let (tx, rx) = channel(kernel.ledger().db_conn.as_ref().unwrap().clone());
        for i in 0..100 {
            tx.send(frame("Durable", i)).unwrap();
        }
        tx.send(frame("LogEvent", 1)).unwrap();
        let mut event = false;
        for _ in 0..3 {
            if let KernelToDomainFrame::Deliver(m) = rx.try_recv().unwrap() {
                event |= m.message_type == "LogEvent";
            }
            rx.acknowledge().unwrap();
        }
        assert!(event);
        assert!(tx.counts().0 > 90);
    }
    #[test]
    fn replacing_generation_fails_pending_work_and_never_replays_it() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let sender = kernel.attach_domain("sender");
        let worker = kernel.attach_domain("worker");
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
        let ids = sender.send(
            vec!["worker.run".into()],
            "Durable",
            json!({}),
            json!({"secret":"original"}),
        );
        let replacement = kernel.attach_domain("worker");
        crate::receipt_fixture::registered(&replacement, &replacement.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
        assert!(
            !replacement
                .drain_frames()
                .iter()
                .any(|f| matches!(f, KernelToDomainFrame::Deliver(_)))
        );
        assert!(worker.drain_frames().is_empty());
        assert_eq!(
            kernel
                .ledger()
                .get_persisted_record(&ids[0])
                .unwrap()
                .status,
            ContractStatus::ExecutionFailed
        );
        assert!(sender.drain_frames().iter().any(|f|matches!(f,KernelToDomainFrame::Receipt(r) if r.message_id==ids[0] && r.status==ContractStatus::ExecutionFailed)));
    }
    #[test]
    fn transport_schema_initialization_does_not_mutate_ledger_facts() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE messages(message_id TEXT,status TEXT,data TEXT); INSERT INTO messages VALUES('pending','sent',NULL);").unwrap();
        initialize(&conn).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            status, "sent",
            "startup recovery belongs to the ledger's atomic transaction, not transport schema setup"
        );
        // End-to-end process recovery is covered in tests/core_reliability.rs and outbox_backpressure.rs.
    }

    #[test]
    fn startup_accepts_persisted_durable_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kernel.db");
        let receipt = {
            let kernel = AtelierKernel::open_with_db_and_root(&path, &dir.path().join("files"))
                .unwrap();
            let caller = kernel.attach_domain("caller");
            let target = kernel.attach_domain("worker");
            crate::receipt_fixture::registered(&target, &target.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
            let id = caller.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
            target.report_receipt(&id, "worker.run", ContractStatus::Completed, Some(json!(7)));
            caller
                .drain_frames()
                .into_iter()
                .find(|frame| matches!(frame, KernelToDomainFrame::Receipt(receipt)
                    if receipt.message_id == id
                        && receipt.status == ContractStatus::Completed
                        && receipt.policy == DeliveryPolicy::Durable))
                .expect("caller received a completed Durable receipt")
        };

        let channel_id = uuid::Uuid::new_v4().to_string();
        let db = Connection::open(&path).unwrap();
        let packet = Packet::new(receipt, None).unwrap();
        insert_frame(&db, &channel_id, 0, &packet).unwrap();
        drop(db);

        let reopened = crate::KernelLedger::open_with_db(Some(&path)).unwrap();
        let db = reopened.db_conn.as_ref().unwrap().lock();
        let persisted: (i64, Option<String>, String) = db
            .query_row(
                "SELECT priority, delivery_id, frame FROM kernel_outbox WHERE channel=?1",
                [&channel_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(persisted, (0, None, packet.stored()));
    }

    #[test]
    fn outbox_insert_failure_is_explicit_and_does_not_accept_payload() {
        let kernel = AtelierKernel::new_in_memory().unwrap();
        let db = kernel.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, _rx) = channel(db.clone());
        db.lock().execute_batch("CREATE TRIGGER reject_queue BEFORE INSERT ON kernel_outbox BEGIN SELECT RAISE(FAIL,'disk fault injected'); END;").unwrap();
        assert!(
            tx.send(frame("Durable", 1))
                .unwrap_err()
                .0
                .contains("persistence_failed")
        );
        assert_eq!(tx.counts(), (0, 0));
    }
}
#[cfg(test)]
mod control_and_schema_tests {
    use super::*;
    use crate::{AtelierKernel, ContractStatus, MessageReceipt};
    #[test]
    fn receipts_spill_after_reserved_window_and_preserve_order() {
        let k = AtelierKernel::new_in_memory().unwrap();
        let (tx, rx) = channel(k.ledger().db_conn.as_ref().unwrap().clone());
        for i in 0..3000 {
            tx.send(KernelToDomainFrame::Receipt(MessageReceipt {
                logical_id: format!("l{i}"),
                message_id: format!("m{i}"),
                seq: i,
                target: "worker.run".into(),
                message_type: "Durable".into(),
                policy: crate::core::protocol::DeliveryPolicy::Durable,
                status: ContractStatus::Completed,
                data: Some(serde_json::json!({"payload":"x".repeat(2048)})),
                timestamp: 0,
            }))
            .unwrap();
        }
        assert!(tx.counts().0 > 0);
        assert!(tx.counts().1 <= MEMORY_BYTES);
        for i in 0..3000 {
            match rx.try_recv().unwrap() {
                KernelToDomainFrame::Receipt(r) => assert_eq!(r.seq, i),
                _ => panic!(),
            };
            rx.acknowledge().unwrap();
        }
        assert_eq!(tx.counts(), (0, 0));
    }
    #[test]
    fn outbox_schema_drift_is_rejected_before_startup_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drift.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE kernel_outbox(id INTEGER);").unwrap();
        drop(conn);
        assert!(matches!(
            crate::KernelLedger::open_with_db(Some(&path)),
            Err(crate::StorageError::SchemaDrift { .. })
        ));
    }
}

#[cfg(test)]
mod first_failure_diagnostics_test {
    use super::*;
    #[test]
    fn cleanup_failure_does_not_replace_original_outbox_error() {
        let db = Arc::new(Mutex::new(Connection::open_in_memory().unwrap()));
        initialize(&db.lock()).unwrap();
        let (tx, _rx) = channel(db.clone());
        tx.fail("original output failure");
        db.lock().execute_batch("DROP TABLE kernel_outbox").unwrap();
        tx.close();
        assert_eq!(tx.failure().as_deref(), Some("original output failure"));
    }
}

#[cfg(test)]
mod domain_state_slot_tests {
    use super::*;
    #[test]
    fn latest_domain_state_does_not_evict_observations() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let db = k.ledger().db_conn.as_ref().unwrap().clone();
        let (tx, rx) = channel(db.clone());
        for i in 0..90 {
            let message = crate::core::protocol::KernelMessage {
                session: None,
                result_mode: Default::default(),
                logical_id: String::new(),
                message_id: format!("event_{i}"),
                source_domain: "kernel".into(),
                target: "kernel.observer".into(),
                targets: vec!["kernel.observer".into()],
                message_type: "ObservationEvent".into(),
                delivery: DeliveryPolicy::Ephemeral,
                params: serde_json::json!({}),
                timestamp: 0,
                data: serde_json::json!({"padding":"x".repeat(8192)}),
            };
            tx.send(KernelToDomainFrame::Deliver(message)).unwrap();
        }
        for revision in [1, 500, 499] {
            let event = k.observer().domain_state_snapshot();
            let mut value = serde_json::to_value(event).unwrap();
            value["details"]["revision"] = revision.into();
            value["details"]["fixture_padding"] = "x".repeat(32 * 1024).into();
            tx.send(KernelToDomainFrame::Deliver(
                crate::core::protocol::KernelMessage {
                    session: None,
                    result_mode: Default::default(),
                    logical_id: String::new(),
                    message_id: String::new(),
                    source_domain: "kernel".into(),
                    target: "kernel.observer".into(),
                    targets: vec!["kernel.observer".into()],
                    message_type: "ObservationEvent".into(),
                    delivery: DeliveryPolicy::Ephemeral,
                    params: serde_json::json!({}),
                    timestamp: 0,
                    data: value,
                },
            ))
            .unwrap();
        }
        match rx.try_recv().unwrap() {
            KernelToDomainFrame::Deliver(m) => assert_eq!(m.data["details"]["revision"], 500),
            _ => panic!(),
        };
        rx.acknowledge().unwrap();
        for i in 0..90 {
            match rx.try_recv().unwrap() {
                KernelToDomainFrame::Deliver(m) => assert_eq!(m.message_id, format!("event_{i}")),
                _ => panic!("expected ordinary observation"),
            }
            rx.acknowledge().unwrap();
        }
        assert!(tx.failure().is_none());
        let persisted: i64 = db
            .lock()
            .query_row("SELECT count(*) FROM kernel_outbox", [], |r| r.get(0))
            .unwrap();
        assert_eq!(persisted, 0);
    }
}

#[cfg(test)]
mod domain_state_reservation_tests {
    use super::*;
    use serde_json::json;
    fn event(data: serde_json::Value) -> KernelToDomainFrame {
        KernelToDomainFrame::Deliver(crate::core::protocol::KernelMessage {
            session: None,
            result_mode: Default::default(),
            logical_id: String::new(),
            message_id: String::new(),
            source_domain: "kernel".into(),
            target: "kernel.observer".into(),
            targets: vec!["kernel.observer".into()],
            message_type: "ObservationEvent".into(),
            delivery: DeliveryPolicy::Ephemeral,
            params: json!({}),
            timestamp: 0,
            data,
        })
    }
    #[test]
    fn pending_and_inflight_snapshot_reserve_space_before_live_events_arrive() {
        for inflight in [false, true] {
            let k = crate::AtelierKernel::new_in_memory().unwrap();
            let (tx, rx) = channel(k.ledger().db_conn.as_ref().unwrap().clone());
            tx.send(event(
                json!({"message_type":"DomainStateSnapshot","details":{"revision":1,"domains":[]}}),
            ))
            .unwrap();
            if inflight {
                rx.try_recv().unwrap();
            }
            for _ in 0..1000 {
                let _ = tx.send(event(json!({"payload":"x".repeat(8192)})));
            }
            assert!(
                tx.counts().1 <= EVENT_BYTES,
                "inflight={inflight}, bytes={}",
                tx.counts().1
            );
            if inflight {
                rx.acknowledge().unwrap();
            } else {
                match rx.try_recv().unwrap() {
                    KernelToDomainFrame::Deliver(m) => assert_eq!(m.data["details"]["revision"], 1),
                    _ => panic!(),
                };
                rx.acknowledge().unwrap();
            }
        }
    }
}
