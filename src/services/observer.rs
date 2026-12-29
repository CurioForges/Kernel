use crate::core::protocol::{ContractStatus, ObservationEvent, now_millis};
use crate::core::packet::Payload;
use parking_lot::Mutex;

#[derive(Clone)]
pub(crate) struct Observation {
    pub event: ObservationEvent,
    pub raw: Option<Payload>,
}

impl Observation {
    fn materialize(&self) -> ObservationEvent {
        let mut event = self.event.clone();
        if let Some(body) = &self.raw {
            event.details = serde_json::from_str(body).expect("validated receipt");
        }
        event
    }

    pub fn projection(&self, stats: Value) -> Payload {
        let mut meta = serde_json::to_value(&self.event).unwrap();
        meta["stats"] = stats;
        let mut result = String::from(r#"{"params":{},"data":"#);
        if let Some(body) = &self.raw {
            meta.as_object_mut().unwrap().remove("details");
            let encoded = serde_json::to_string(&meta).unwrap();
            result.reserve(encoded.len() + body.len() + 16);
            result.push_str(&encoded[..encoded.len()-1]);
            result.push_str(r#","details":"#);
            result.push_str(body);
            result.push('}');
        } else {
            result.push_str(&serde_json::to_string(&meta).unwrap());
        }
        result.push('}');
        std::sync::Arc::new(result)
    }
}

use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
const MAX_HISTORY_EVENT_BYTES: usize = 262_144;
const MAX_HISTORY_BYTES: usize = 16 * 1024 * 1024;
struct History {
    next_id: u64,
    state_revision: u64,
    stream_id: String,
    domain_states: BTreeMap<String, Value>,
    state_subscribers: Vec<SyncSender<()>>,
    events: VecDeque<(Observation, usize)>,
    bytes: usize,
    subscribers: Vec<Sender<ObservationEvent>>,
    fanout: Vec<Sender<Observation>>,
}
/// Observations own no delivery state. History retention and live fanout are independent.
pub struct KernelObserver {
    state: Mutex<History>,
    max_history: usize,
    /// 观察事件无法加入已选代际出口的次数。
    dropped_total: std::sync::atomic::AtomicU64,
    /// 自启动以来产生的观察事件总数（含随后被丢弃的）。
    emitted_total: std::sync::atomic::AtomicU64,
}
impl Default for KernelObserver {
    fn default() -> Self {
        Self::new(10_000)
    }
}
impl KernelObserver {
    pub fn new(max_history: usize) -> Self {
        Self {
            state: Mutex::new(History {
                next_id: 1,
                state_revision: 0,
                stream_id: uuid::Uuid::new_v4().to_string(),
                domain_states: BTreeMap::new(),
                state_subscribers: Vec::new(),
                events: VecDeque::new(),
                bytes: 0,
                subscribers: Vec::new(),
                fanout: Vec::new(),
            }),
            max_history: max_history.max(64),
            dropped_total: std::sync::atomic::AtomicU64::new(0),
            emitted_total: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 观察流自启动以来无法加入已选代际出口的事件数。
    pub fn dropped_total(&self) -> u64 {
        self.dropped_total.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn record_dropped_delivery(&self) {
        self.dropped_total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// 观察流自启动以来产生的观察事件数（含被丢弃的）。
    pub fn emitted_total(&self) -> u64 {
        self.emitted_total.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Coalesced change notification: one wakeup always represents the latest full state.
    pub(crate) fn subscribe_domain_states(&self) -> Receiver<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.state.lock().state_subscribers.push(tx);
        rx
    }
    pub(crate) fn record_domain_state(
        &self,
        domain: &str,
        generation: u64,
        status: crate::core::protocol::DomainStatus,
        reason: Option<&str>,
    ) {
        self.record_domain_state_if_current(domain, generation, status, reason, None);
    }

    pub(crate) fn record_domain_state_if_current(
        &self,
        domain: &str,
        generation: u64,
        status: crate::core::protocol::DomainStatus,
        reason: Option<&str>,
        current: Option<&std::sync::Weak<()>>,
    ) {
        let change = {
            let mut s = self.state.lock();
            // The Router invalidates the marker before writing a newer state.
            // Checking under History's lock also orders delayed notifications
            // against removal, without acquiring a Router lock here.
            if current.is_some_and(|marker| marker.strong_count() == 0) {
                return;
            }
            let status = serde_json::to_value(status).unwrap();
            if s.domain_states
                .get(domain)
                .is_some_and(|v| v["instance_id"] == generation && v["status"] == status)
            {
                return;
            }
            s.state_revision += 1;
            let state = serde_json::json!({"domain_id":domain,"instance_id":generation,"generation":generation,"status":status,"revision":s.state_revision,"timestamp":now_millis(),"reason":reason.map(|s|s.chars().take(1024).collect::<String>())});
            s.domain_states.insert(domain.into(), state.clone());
            s.state_subscribers.retain(|tx| match tx.try_send(()) {
                Ok(()) | Err(TrySendError::Full(_)) => true,
                Err(TrySendError::Disconnected(_)) => false,
            });
            state
        };
        self.emit(
            "kernel",
            "kernel.runtime",
            "",
            "",
            0,
            "DomainStatusChanged",
            ContractStatus::Completed,
            Some(change),
        );
    }
    pub(crate) fn remove_domain_state(&self, domain: &str) -> bool {
        let mut s = self.state.lock();
        if s.domain_states.remove(domain).is_none() {
            return false;
        }
        s.state_revision += 1;
        s.state_subscribers.retain(|tx| match tx.try_send(()) {
            Ok(()) | Err(TrySendError::Full(_)) => true,
            Err(TrySendError::Disconnected(_)) => false,
        });
        true
    }
    pub fn domain_state_snapshot(&self) -> ObservationEvent {
        let s = self.state.lock();
        ObservationEvent {
            logical_id: String::new(),
            event_id: s.next_id.saturating_sub(1),
            timestamp: now_millis(),
            source_domain: "kernel".into(),
            target: "kernel.runtime".into(),
            message_id: String::new(),
            seq: 0,
            message_type: "DomainStateSnapshot".into(),
            status: ContractStatus::Completed,
            details: Some(
                serde_json::json!({"stream_id":s.stream_id,"revision":s.state_revision,"domains":s.domain_states.values().collect::<Vec<_>>()}),
            ),
        }
    }
    #[cfg(test)]
    pub(crate) fn with_history_locked(&self, f: impl FnOnce()) {
        let _history = self.state.lock();
        f();
    }
    pub(crate) fn subscribe_encoded(&self) -> Receiver<Observation> {
        let (tx, rx) = mpsc::channel();
        self.state.lock().fanout.push(tx);
        rx
    }

    pub fn subscribe(&self) -> Receiver<ObservationEvent> {
        let (tx, rx) = mpsc::channel();
        self.state.lock().subscribers.push(tx);
        rx
    }
    #[allow(clippy::too_many_arguments)]
    pub fn emit(
        &self,
        source: &str,
        target: &str,
        message_id: &str,
        logical_id: &str,
        seq: u64,
        kind: &str,
        status: ContractStatus,
        details: Option<Value>,
    ) -> ObservationEvent {
        self.emit_payload(source, target, message_id, logical_id, seq, kind, status, details, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_payload(
        &self, source: &str, target: &str, message_id: &str, logical_id: &str, seq: u64,
        kind: &str, status: ContractStatus, details: Option<Value>, raw: Option<Payload>,
    ) -> ObservationEvent {
        let mut state = self.state.lock();
        let event = ObservationEvent {
            event_id: state.next_id,
            timestamp: now_millis(),
            source_domain: source.into(),
            target: target.into(),
            message_id: message_id.into(),
            logical_id: logical_id.into(),
            seq,
            message_type: kind.into(),
            status,
            details,
        };
        state.next_id = state.next_id.saturating_add(1);
        self.emitted_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Count without materializing another potentially huge serialized business result.
        struct Counter(usize);
        impl std::io::Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > MAX_HISTORY_EVENT_BYTES.saturating_sub(self.0) {
                    return Err(std::io::Error::other("oversized observation"));
                }
                self.0 += bytes.len();
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut size = Counter(0);
        let item = Observation { event, raw };
        let fits = serde_json::to_writer(&mut size, &item.event).is_ok();
        if let Some(body) = &item.raw {
            size.0 = size.0 - 4 + body.len(); // replace the metadata's null details
        }
        if fits && size.0 <= MAX_HISTORY_EVENT_BYTES {
            while state.events.len() >= self.max_history || state.bytes + size.0 > MAX_HISTORY_BYTES {
                if let Some((_, bytes)) = state.events.pop_front() {
                    state.bytes -= bytes;
                } else {
                    break;
                }
            }
            state.bytes += size.0;
            state.events.push_back((item.clone(), size.0));
        }
        state.fanout.retain(|tx| tx.send(item.clone()).is_ok());
        if !state.subscribers.is_empty() {
            let value = item.materialize();
            state.subscribers.retain(|tx| tx.send(value.clone()).is_ok());
        }
        item.event
    }
    pub fn snapshot(&self) -> Vec<ObservationEvent> {
        self.state
            .lock()
            .events
            .iter()
            .map(|(event, _)| event.materialize())
            .collect()
    }
    pub(crate) fn terminal_for_replay(&self, id: &str) -> Option<Observation> {
        self.state.lock().events.iter().find(|(o, _)| {
            o.event.message_id == id && o.event.status.is_terminal()
        }).map(|(o, _)| o.clone())
    }

    pub fn events_for_message(&self, id: &str) -> Vec<ObservationEvent> {
        self.state
            .lock()
            .events
            .iter()
            .filter(|(event, _)| event.event.message_id == id)
            .map(|(event, _)| event.materialize())
            .collect()
    }
}

#[cfg(test)]
mod domain_state_tests {
    use super::*;
    use crate::core::protocol::DomainStatus;
    #[test]
    fn live_subscribers_keep_events_outside_the_history_window() {
        let observer = KernelObserver::new(64);
        let subscribers: Vec<_> = (0..66).map(|_| observer.subscribe()).collect();
        for seq in 1..=70 {
            observer.emit("worker", "app.run", "m", "l", seq, "Run", ContractStatus::Sent, None);
        }
        // Drop all but one test receiver before sending a large live-only event.
        for rx in subscribers {
            assert_eq!(rx.try_iter().map(|event| event.seq).collect::<Vec<_>>(), (1..=70).collect::<Vec<_>>());
        }
        let live = observer.subscribe();
        observer.emit("worker", "app.run", "m", "l", 71, "Run", ContractStatus::Completed,
            Some(serde_json::json!({"payload": "x".repeat(MAX_HISTORY_EVENT_BYTES + 1)})));
        assert_eq!(live.try_recv().unwrap().seq, 71);
        assert_eq!(observer.snapshot().last().unwrap().seq, 70);
        assert_eq!(observer.dropped_total(), 0);
    }

    #[test]
    fn state_notifications_coalesce_to_current_snapshot_and_deduplicate_repeated_state() {
        let observer = KernelObserver::new(64);
        let wake = observer.subscribe_domain_states();
        for generation in 1..1000 {
            observer.record_domain_state("worker", generation, DomainStatus::Active, None);
        }
        assert!(wake.try_recv().is_ok());
        assert!(wake.try_recv().is_err());
        let image = observer.domain_state_snapshot().details.unwrap();
        assert_eq!(image["revision"], 999);
        assert_eq!(image["domains"][0]["instance_id"], 999);
        observer.record_domain_state("worker", 999, DomainStatus::Active, None);
        assert!(wake.try_recv().is_err());
        assert_eq!(
            observer.domain_state_snapshot().details.unwrap()["revision"],
            999
        );
    }
}
