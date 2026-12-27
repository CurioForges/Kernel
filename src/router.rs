use crate::services::logs::causal::{self, Capture, Node, Parent};
use crate::diag::process_diagnostics::ProcessDiagnostics;
mod sessions;
use sessions::{Participant, Session, Sessions};
use crate::services::outbox::{PipeSender, StreamQueueError};
use crate::handler_contracts::{self, Handlers};
use crate::handler_discovery;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use serde_json::{Value, json};

use crate::services::ledger::{CancelledDelivery, KernelLedger, ReceiptTransition, StreamChunkTransition};
use crate::services::logs::logging::{KernelLogHub, LogQuery};
use crate::core::protocol::LogRecord;
use crate::services::objects::{DeleteOutcome, FileObject, GetOutcome, ObjectHub};
use crate::services::observer::KernelObserver;
use crate::services::events::DomainEvents;
use crate::core::protocol::{
    ContractStatus, DeliveryPolicy, DomainStatus, DomainToKernelFrame, HandlerDescriptor,
    InboundReceipt, KERNEL_EVENTS_TARGET, KERNEL_LOGGER_TARGET, KERNEL_NOTIFY_TARGET, KERNEL_OBSERVER_TARGET,
    KERNEL_REGISTRY_TARGET, KERNEL_RUNTIME_TARGET, KERNEL_STORAGE_TARGET, KERNEL_SUPERVISOR_TARGET,
    KERNEL_TELEMETRY_TARGET, KernelMessage, KernelToDomainFrame, MSG_QUERY_DOMAIN_ASSEMBLY,
    MSG_QUERY_HANDLERS, MSG_QUERY_LOGS, MSG_QUERY_OBSERVER, MSG_QUERY_PROGRESS, MSG_QUERY_RUNTIME,
    MSG_REGISTER_HANDLERS, MSG_RESTART_DOMAIN, MSG_START_DOMAIN, MSG_STOP_DOMAIN,
    MSG_STORAGE_OBJECT_DELETE, MSG_STORAGE_OBJECT_GET, MSG_STORAGE_OBJECT_LIST,
    MSG_STORAGE_OBJECT_PUT,
    MSG_SUBSCRIBE_DOMAIN_EVENTS, MSG_SUBSCRIBE_LOGS, MSG_SUBSCRIBE_NOTIFY, MSG_SUBSCRIBE_OBSERVER, MSG_SUBSCRIBE_TELEMETRY,
    MSG_SYSTEM_LOG_EVENT, MSG_SYSTEM_NOTIFY_EVENT, MSG_SYSTEM_OBSERVER_EVENT,
    MSG_SYSTEM_TELEMETRY_EVENT, MSG_UNREGISTER_HANDLERS, MSG_UNSUBSCRIBE_LOGS,
    MSG_UNSUBSCRIBE_DOMAIN_EVENTS, MSG_UNSUBSCRIBE_NOTIFY, MSG_UNSUBSCRIBE_OBSERVER,
    MSG_UNSUBSCRIBE_TELEMETRY, MSG_UPDATE_DOMAIN,
    MAX_IPC_FRAME, MessageReceipt, ObservationEvent, OutboundMessage, SessionContext, SessionOperation,
    StreamChunk, StreamPosition,
    StreamResult, now_millis, parse_target_address,
};
use crate::services::storage::{DomainStorageEngine, StorageError};
use crate::services::storage::associations::{AssociationWriteContext, PreparedAssociationDeclaration};

/// Hard ceiling for one `QueryObserver` reply. The observer history itself approaches the
/// 16 MiB IPC frame limit, so an unbounded `limit` turns a read into a transport failure.
const OBSERVER_QUERY_LIMIT_MAX: u64 = 1_000;

struct ControlPermit {
    count: Arc<AtomicUsize>,
}
/// C4 文件对象 → 线上 JSON（不含内核内部 object_id）。
fn file_object_json(file: &FileObject) -> Value {
    json!({
        "owner": file.owner,
        "virtual_path": file.virtual_path,
        "physical_path": file.physical_path,
        "size": file.size,
        "file_type": file.file_type,
        "created_at": file.created_at,
        "updated_at": file.updated_at,
    })
}


impl Drop for ControlPermit {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Filter options registered by a domain subscribing to kernel log events.
#[derive(Debug, Clone)]
pub struct LogSubscriptionFilter {
    pub min_level: Option<u8>,
    pub source_domain: Option<String>,
}

fn level_to_weight(level: &str) -> u8 {
    match level.trim().to_uppercase().as_str() {
        "DEBUG" => 10,
        "INFO" => 20,
        "WARN" | "WARNING" => 30,
        "ERROR" => 40,
        "CRITICAL" | "FATAL" => 50,
        _ => 0,
    }
}

impl LogSubscriptionFilter {
    pub fn new(level: Option<&str>, source_domain: Option<&str>) -> Self {
        let min_level = level.and_then(|l| {
            let trimmed = l.trim();
            if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("ALL") {
                None
            } else {
                let w = level_to_weight(trimmed);
                if w > 0 { Some(w) } else { None }
            }
        });
        let source_domain = source_domain.and_then(|d| {
            let trimmed = d.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        Self {
            min_level,
            source_domain,
        }
    }

    pub fn matches(&self, record: &LogRecord) -> bool {
        if let Some(min_w) = self.min_level {
            let rec_w = level_to_weight(&record.level);
            if rec_w > 0 && rec_w < min_w {
                return false;
            }
        }
        if let Some(expected_domain) = &self.source_domain {
            let matches_src = record.source_domain.as_deref() == Some(expected_domain.as_str())
                || record.component.eq_ignore_ascii_case(expected_domain);
            if !matches_src {
                return false;
            }
        }
        true
    }
}

#[derive(Clone)]
pub struct CandidateEntry {
    pub instance_id: u64,
    pub pipe_tx: PipeSender,
    pub(crate) handlers: Handlers,
    pub ready: bool,
    association_declaration: Option<Arc<PreparedAssociationDeclaration>>,
}

#[derive(Clone)]
pub struct DrainingEntry {
    pub instance_id: u64,
    pub pipe_tx: PipeSender,
    pub started_at: Instant,
}

fn generation_pipe(
    domains: &RwLock<HashMap<String, DomainEntry>>,
    key: &str,
) -> Option<PipeSender> {
    let (domain, generation) = key
        .rsplit_once('#')
        .and_then(|(d, g)| g.parse::<u64>().ok().map(|g| (d, g)))
        .unwrap_or((key, 0));
    let map = domains.read();
    let entry = map.get(domain)?;
    if generation == 0 || entry.instance_id == generation {
        entry.pipe_tx.clone()
    } else if let Some(candidate) = entry
        .candidate
        .as_ref()
        .filter(|c| c.instance_id == generation)
    {
        Some(candidate.pipe_tx.clone())
    } else {
        entry
            .draining
            .iter()
            .find(|d| d.instance_id == generation)
            .map(|d| d.pipe_tx.clone())
    }
}

/// Internal registration state of a single managed Domain.
struct DomainEntry {
    /// Monotonically increasing process/pipe instance generation ID.
    instance_id: u64,
    status: DomainStatus,
    pipe_tx: Option<PipeSender>,
    handlers: Handlers,
    candidate: Option<CandidateEntry>,
    draining: Vec<DrainingEntry>,
    association_declaration: Option<Arc<PreparedAssociationDeclaration>>,
    association_predecessor_pending: bool,
    // Only the current rolling transition can still update the observer mirror.
    rolling_observation: Option<Arc<()>>,
}

struct LockedSession<'a> {
    context: SessionContext,
    state: parking_lot::MutexGuard<'a, Sessions>,
}

pub(crate) struct CutoverSessions<'a> {
    state: parking_lot::MutexGuard<'a, Sessions>,
    invalidated: Vec<String>,
}

/// Core Atelier Kernel Router: manages domain routes, generates message IDs,
/// enforces three-level idempotency, intercepts invalid targets (`TargetInvalid`),
/// routes 4-stage receipts, and dispatches storage messages.
pub struct KernelRouter {
    /// Serialize delivery transitions and publication to caller/observer together.
    /// Dedicated pipe I/O runs outside this gate on supervisor pump threads.
    next_instance_id: AtomicU64,
    /// Per-domain serialization gate that closes the TOCTOU window between checking `instance_id`
    /// and processing an inbound frame or replacing a domain generation via `attach_domain_pipe`.
    domain_gates: RwLock<HashMap<String, Arc<Mutex<()>>>>,
    domains: Arc<RwLock<HashMap<String, DomainEntry>>>,
    /// `<domain>.<handler> -> domain` lookup table.
    routes: RwLock<HashMap<String, String>>,
    observer: Arc<KernelObserver>,
    storage: Arc<DomainStorageEngine>,
    logger: Arc<KernelLogHub>,
    object_hub: Arc<Mutex<ObjectHub>>,
    /// In-memory ring buffer of recent notifications and telemetry frames for observation consoles.
    ui_inbox: RwLock<Vec<KernelMessage>>,
    /// Active domain subscriptions for kernel log events.
    log_subscribers: Arc<RwLock<HashMap<String, LogSubscriptionFilter>>>,
    /// Active domain subscriptions for kernel telemetry events.
    telemetry_subscribers: Arc<RwLock<HashSet<String>>>,
    /// Active domain subscriptions for kernel notification events.
    notify_subscribers: Arc<RwLock<HashSet<String>>>,
    /// Active domain subscriptions for kernel observation events.
    observer_subscribers: Arc<RwLock<HashSet<String>>>,
    domain_events: DomainEvents,
    sessions: Mutex<Sessions>,
    system_events: std::sync::mpsc::Sender<(PipeSender, KernelToDomainFrame)>,
    /// Shutdown signal for the background log fanout thread.
    stop_log_pump: Arc<AtomicBool>,
    /// Handle to the background log fanout worker thread.
    log_pump_handle: Mutex<Option<thread::JoinHandle<()>>>,
    /// Handle to the background observer fanout worker thread.
    observer_pump_handle: Mutex<Option<thread::JoinHandle<()>>>,
    /// Optional back-reference to domain supervisor for runtime queries and domain control.
    supervisor: RwLock<Option<(Weak<crate::supervisor::DomainSupervisor>, Arc<AtomicBool>)>>,
    control_inflight: Arc<AtomicUsize>,
    // The router can outlive the host. Drop its persistent components before the owner.
    ledger: Arc<KernelLedger>,
}

impl KernelRouter {
    pub fn new(
        ledger: Arc<KernelLedger>,
        observer: Arc<KernelObserver>,
        storage: Arc<DomainStorageEngine>,
        logger: Arc<KernelLogHub>,
        object_hub: Arc<Mutex<ObjectHub>>,
    ) -> Self {
        logger.start_causal_worker();
        logger.handoff(ledger.take_recovery_facts());
        ledger.set_logger(&logger);
        let domains = Arc::new(RwLock::new(HashMap::<String, DomainEntry>::new()));
        let log_subscribers =
            Arc::new(RwLock::new(HashMap::<String, LogSubscriptionFilter>::new()));
        let telemetry_subscribers = Arc::new(RwLock::new(HashSet::new()));
        let notify_subscribers = Arc::new(RwLock::new(HashSet::new()));
        let observer_subscribers = Arc::new(RwLock::new(HashSet::<String>::new()));
        let stop_log_pump = Arc::new(AtomicBool::new(false));

        let rx = logger.subscribe();
        let log_subs_worker = Arc::clone(&log_subscribers);
        let domains_worker = Arc::clone(&domains);
        let stop_flag = Arc::clone(&stop_log_pump);

        let pump_handle = thread::Builder::new()
            .name("kernel-log-fanout".to_string())
            .spawn(move || {
                static COUNTER: AtomicU64 = AtomicU64::new(1);
                while !stop_flag.load(Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(record) => {
                            let subs = log_subs_worker.read().clone();
                            if subs.is_empty() {
                                continue;
                            }
                            let data = match serde_json::to_value(&record) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            for (domain_id, filter) in subs {
                                if !filter.matches(&record) {
                                    continue;
                                }
                                if let Some(tx) = generation_pipe(&domains_worker, &domain_id) {
                                    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
                                    let now = now_millis();
                                    let msg = KernelMessage {
                                        session: None,
                                        result_mode: Default::default(),
                                        logical_id: format!("sys_log_{}_{}", now, id),
                                        message_id: format!("sys_log_{}_{}", now, id),
                                        source_domain: record
                                            .source_domain
                                            .clone()
                                            .unwrap_or_else(|| "kernel".to_string()),
                                        target: KERNEL_LOGGER_TARGET.to_string(),
                                        targets: vec![KERNEL_LOGGER_TARGET.to_string()],
                                        message_type: MSG_SYSTEM_LOG_EVENT.to_string(),
                                        delivery: DeliveryPolicy::Ephemeral,
                                        params: json!({}),
                                        timestamp: now,
                                        data: data.clone(),
                                    };
                                    let _ = tx.send(KernelToDomainFrame::Deliver(msg));
                                }
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .map_err(|error| logger.record_worker_failure(format!("log subscriber fanout: {error}")))
            .ok();

        let obs_rx = observer.subscribe();
        let (system_events, system_rx) = std::sync::mpsc::channel::<(PipeSender, KernelToDomainFrame)>();
        let state_rx = observer.subscribe_domain_states();
        let state_observer = observer.clone();
        let counters_worker = Arc::clone(&ledger);
        let obs_subs_worker = Arc::clone(&observer_subscribers);
        let obs_domains_worker = Arc::clone(&domains);
        let obs_stop_flag = Arc::clone(&stop_log_pump);

        let observer_pump_handle = thread::Builder::new()
            .name("kernel-observer-fanout".to_string())
            .spawn(move || {
                while !obs_stop_flag.load(Ordering::Relaxed) {
                    if state_rx.try_recv().is_ok() {
                        let event = state_observer.domain_state_snapshot();
                        let data = serde_json::to_value(&event).unwrap();
                        let subscribers = obs_subs_worker.read().clone();
                        for subscriber in subscribers {
                            if let Some(tx) = generation_pipe(&obs_domains_worker, &subscriber) {
                                let _ = tx.send(KernelToDomainFrame::Deliver(KernelMessage {
                                    session: None,
                                    result_mode: Default::default(),
                                    logical_id: String::new(),
                                    message_id: format!("state_{}", data["details"]["revision"]),
                                    source_domain: "kernel".into(),
                                    target: KERNEL_OBSERVER_TARGET.into(),
                                    targets: vec![KERNEL_OBSERVER_TARGET.into()],
                                    message_type: MSG_SYSTEM_OBSERVER_EVENT.into(),
                                    delivery: DeliveryPolicy::Ephemeral,
                                    params: json!({}),
                                    timestamp: event.timestamp,
                                    data: data.clone(),
                                }));
                            }
                        }
                    }
                    // Telemetry and notify select the destination generation at publication,
                    // then release the producer to continue without doing overflow I/O.
                    let wait = if let Ok((tx, frame)) = system_rx.try_recv() {
                        let _ = tx.send(frame);
                        Duration::ZERO
                    } else {
                        Duration::from_millis(50)
                    };
                    match obs_rx.recv_timeout(wait) {
                        Ok(event) => {
                            let subs = obs_subs_worker.read().clone();
                            if subs.is_empty() {
                                continue;
                            }
                            let mut data = match serde_json::to_value(&event) {
                                Ok(v) => v,
                                Err(_) => continue,
                            };
                            // 累计计数随事件携带：消费方用相邻事件的差值算真速率，
                            // 即使部分事件被丢弃也能自我校正，不需要任何定时帧。
                            let (sent_total, terminal_total) = counters_worker.counters();
                            if let Some(object) = data.as_object_mut() {
                                object.insert(
                                    "stats".into(),
                                    json!({
                                        "kernel_instance": counters_worker.instance_id(),
                                        "sent_total": sent_total,
                                        "terminal_total": terminal_total,
                                        "emitted_total": state_observer.emitted_total(),
                                        "dropped_total": state_observer.dropped_total(),
                                    }),
                                );
                            }
                            for domain_id in subs {
                                if let Some(tx) = generation_pipe(&obs_domains_worker, &domain_id) {
                                    let msg = KernelMessage {
                                        session: None,
                                        result_mode: Default::default(),
                                        logical_id: event.logical_id.clone(),
                                        message_id: format!("obs_{}", event.event_id),
                                        source_domain: "kernel".to_string(),
                                        target: KERNEL_OBSERVER_TARGET.to_string(),
                                        targets: vec![KERNEL_OBSERVER_TARGET.to_string()],
                                        message_type: MSG_SYSTEM_OBSERVER_EVENT.to_string(),
                                        delivery: DeliveryPolicy::Ephemeral,
                                        params: json!({}),
                                        timestamp: event.timestamp,
                                        data: data.clone(),
                                    };
                                    let frame = KernelToDomainFrame::Deliver(msg);
                                    // Enqueue failures close this generation's outbox and retain its failure reason.
                                    // The supervisor converges it outside publication/domain locks; do not fault
                                    // synchronously here (that would recursively publish under the same locks).
                                    if tx.send(frame).is_err() {
                                        state_observer.record_dropped_delivery();
                                    }
                                }
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .expect("cannot start kernel stream fanout");

        Self {
            next_instance_id: AtomicU64::new(1),
            domain_gates: RwLock::new(HashMap::new()),
            domains,
            routes: RwLock::new(HashMap::new()),
            observer,
            storage,
            logger,
            object_hub,
            ui_inbox: RwLock::new(Vec::new()),
            log_subscribers,
            telemetry_subscribers,
            notify_subscribers,
            observer_subscribers,
            domain_events: DomainEvents::new(system_events.clone()),
            sessions: Mutex::new(Sessions::new()),
            system_events,
            stop_log_pump,
            log_pump_handle: Mutex::new(pump_handle),
            observer_pump_handle: Mutex::new(Some(observer_pump_handle)),
            supervisor: RwLock::new(None),
            control_inflight: Arc::new(AtomicUsize::new(0)),
            ledger,
        }
    }

    pub(crate) fn finish_shutdown(&self) {
        // The supervisor's closing flag rejects new input. Wait out frames that entered
        // before it was set, then their lifecycle workers. No lock is held while waiting.
        let gates: Vec<_> = self.domain_gates.read().values().cloned().collect();
        for gate in gates {
            drop(gate.lock());
        }
        while self.control_inflight.load(Ordering::Acquire) != 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn spawn_lifecycle(
        &self,
        action: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        self.control_inflight.fetch_add(1, Ordering::AcqRel);
        let permit = ControlPermit {
            count: Arc::clone(&self.control_inflight),
        };
        thread::Builder::new()
            .name("kernel-lifecycle-control".into())
            .spawn(move || {
                let _permit = permit;
                action();
            })
            .map(|_| ())
    }
    pub fn set_supervisor(&self, supervisor: Weak<crate::supervisor::DomainSupervisor>) {
        let closing = supervisor.upgrade().map_or_else(
            || Arc::new(AtomicBool::new(true)),
            |owner| owner.shutdown_signal(),
        );
        *self.supervisor.write() = Some((supervisor, closing));
    }

    pub fn supervisor(&self) -> Option<Arc<crate::supervisor::DomainSupervisor>> {
        self.supervisor
            .read()
            .as_ref()
            .and_then(|(owner, _)| owner.upgrade())
    }

    pub fn observer_subscribers_count(&self) -> usize {
        self.observer_subscribers.read().len()
    }

    pub fn log_subscribers_count(&self) -> usize {
        self.log_subscribers.read().len()
    }

    pub fn telemetry_subscribers_count(&self) -> usize {
        self.telemetry_subscribers.read().len()
    }

    pub fn notify_subscribers_count(&self) -> usize {
        self.notify_subscribers.read().len()
    }

    pub fn ledger(&self) -> &Arc<KernelLedger> {
        &self.ledger
    }

    pub fn observer(&self) -> &Arc<KernelObserver> {
        &self.observer
    }

    pub fn storage(&self) -> &Arc<DomainStorageEngine> {
        &self.storage
    }

    pub fn logger(&self) -> &Arc<KernelLogHub> {
        &self.logger
    }

    pub(crate) fn domain_events(&self) -> &DomainEvents {
        &self.domain_events
    }

    /// Returns a snapshot of recently ingested system notifications and telemetry messages.
    pub fn ui_inbox(&self) -> Vec<KernelMessage> {
        self.ui_inbox.read().clone()
    }

    /// Ingests a message into the UI inbox ring buffer (bounded at 500 entries).
    pub fn push_ui_inbox(&self, msg: KernelMessage) {
        if serde_json::to_vec(&msg).map_or(true, |bytes| bytes.len() > 256 * 1024) {
            return;
        }
        let mut inbox = self.ui_inbox.write();
        inbox.insert(0, msg);
        if inbox.len() > 500 {
            inbox.truncate(500);
        }
    }

    /// Returns the per-domain serialization mutex used to guarantee atomic generation isolation.
    pub(crate) fn domain_gate(&self, domain_id: &str) -> Arc<Mutex<()>> {
        if let Some(gate) = self.domain_gates.read().get(domain_id) {
            return Arc::clone(gate);
        }
        let mut gates = self.domain_gates.write();
        Arc::clone(
            gates
                .entry(domain_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    /// Attaches a physical pipe channel (`Kernel -> Domain`) for `domain_id` and returns
    /// the newly assigned process/pipe generation `instance_id`.
    ///
    /// Acquires the per-domain serialization gate so a domain replacement can NEVER interleave
    /// mid-execution of an old instance's `handle_raw_pipe_line_for_instance`.
    pub fn attach_domain_pipe(&self, domain_id: &str, pipe_tx: PipeSender) -> u64 {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();

        if let Some(previous) = self.domain_instance_id(domain_id) {
            self.mark_domain_faulted_locked(
                domain_id,
                Some(previous),
                "domain process generation replaced",
            );
        }
        let mut domains = self.domains.write();
        let mut routes = self.routes.write();

        let instance_id = self.next_instance_id.fetch_add(1, Ordering::Relaxed);

        let entry = domains
            .entry(domain_id.to_string())
            .or_insert_with(|| DomainEntry {
                instance_id,
                status: DomainStatus::Spawning,
                pipe_tx: None,
                handlers: HashMap::new(),
                candidate: None,
                draining: Vec::new(),
                association_declaration: None,
                association_predecessor_pending: false,
                rolling_observation: None,
            });
        // Clean up any leftover routes from a prior generation before binding the new instance.
        for h in entry.handlers.keys() {
            routes.remove(&format!("{domain_id}.{h}"));
        }
        entry.handlers.clear();
        if let Some(candidate) = entry.candidate.take() {
            self.domain_events.unsubscribe(domain_id, candidate.instance_id);
        }
        if let Some(declaration) = entry.association_declaration.take() {
            entry.association_predecessor_pending |= declaration.supersede();
        }
        entry.draining.clear();
        entry.instance_id = instance_id;
        entry.status = DomainStatus::Spawning;
        entry.pipe_tx = Some(pipe_tx);
        entry.rolling_observation = None;
        self.observer
            .record_domain_state(domain_id, instance_id, DomainStatus::Spawning, None);

        self.remove_subscriptions(domain_id, instance_id);

        instance_id
    }

    /// Attaches a candidate pipe for a zero-downtime rolling update.
    pub fn attach_candidate_pipe(&self, domain_id: &str, pipe_tx: PipeSender) -> u64 {
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();

        let candidate_instance_id = self.next_instance_id.fetch_add(1, Ordering::Relaxed);
        let mut domains = self.domains.write();
        let entry = domains
            .entry(domain_id.to_string())
            .or_insert_with(|| DomainEntry {
                instance_id: 0,
                status: DomainStatus::Spawning,
                pipe_tx: None,
                handlers: HashMap::new(),
                candidate: None,
                draining: Vec::new(),
                association_declaration: None,
                association_predecessor_pending: false,
                rolling_observation: None,
            });
        if let Some(candidate) = entry.candidate.replace(CandidateEntry {
            instance_id: candidate_instance_id,
            pipe_tx,
            handlers: HashMap::new(),
            ready: false,
            association_declaration: None,
        }) {
            self.domain_events.unsubscribe(domain_id, candidate.instance_id);
        }
        candidate_instance_id
    }

    /// Checks candidate handler registration. The supervisor tracks application readiness.
    pub fn is_candidate_ready(&self, domain: &str, generation: u64) -> bool {
        let pipe = {
            let map = self.domains.read();
            map.get(domain)
                .and_then(|e| e.candidate.as_ref())
                .filter(|c| c.instance_id == generation && c.ready)
                .map(|c| c.pipe_tx.clone())
        };
        pipe.is_some_and(|tx| tx.failure().is_none())
    }

    /// Atomically commits candidate instance, moving old instance into draining, and updating routes.
    pub fn commit_candidate(&self, domain_id: &str, candidate_instance_id: u64) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();
        let committed = self.with_candidate_association_snapshot(domain_id, candidate_instance_id, |snapshot| {
            let committed = self.commit_candidate_locked(domain_id, candidate_instance_id, false, || true)?;
            self.activate_domain_events(domain_id, candidate_instance_id, &committed.2, Vec::new, snapshot);
            Some(committed)
        });
        if let Some((_, observation, invalidated)) = committed {
            self.finish_cutover_sessions(invalidated);
            self.observe_candidate_publication(domain_id, candidate_instance_id, &observation);
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn commit_candidate_declaration(
        &self,
        domain_id: &str,
        candidate_instance_id: u64,
    ) -> Option<Arc<PreparedAssociationDeclaration>> {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();
        let (declaration, observation, invalidated) =
            self.with_candidate_association_snapshot(domain_id, candidate_instance_id, |snapshot| {
                let committed = self.publish_managed_candidate_locked(domain_id, candidate_instance_id, || true)?;
                self.activate_domain_events(domain_id, candidate_instance_id, &committed.2, Vec::new, snapshot);
                Some(committed)
            })?;
        self.finish_cutover_sessions(invalidated);
        self.observe_candidate_publication(domain_id, candidate_instance_id, &observation);
        Some(declaration)
    }

    /// Caller holds this domain's frame gate and Supervisor state across the
    /// publication and installation. Router readers are excluded by these
    /// existing directory locks until the selected generation is installed.
    pub(crate) fn publish_managed_candidate_locked(
        &self,
        domain_id: &str,
        candidate_instance_id: u64,
        publish: impl FnOnce() -> bool,
    ) -> Option<(Arc<PreparedAssociationDeclaration>, Weak<()>, CutoverSessions<'_>)> {
        let (declaration, observation, invalidated) =
            self.commit_candidate_locked(domain_id, candidate_instance_id, true, publish)?;
        Some((
            declaration.expect("managed publication confirms omissions"),
            observation,
            invalidated,
        ))
    }

    pub(crate) fn observe_candidate_publication(
        &self,
        domain_id: &str,
        generation: u64,
        observation: &Weak<()>,
    ) {
        self.observer.record_domain_state_if_current(
            domain_id,
            generation,
            DomainStatus::Active,
            Some("rolling_update_committed"),
            Some(observation),
        );
    }

    fn commit_candidate_locked(
        &self,
        domain_id: &str,
        candidate_instance_id: u64,
        confirm_omission: bool,
        publish: impl FnOnce() -> bool,
    ) -> Option<(Option<Arc<PreparedAssociationDeclaration>>, Weak<()>, CutoverSessions<'_>)> {
        let mut sessions = self.sessions.lock();
        let mut domains = self.domains.write();
        let mut routes = self.routes.write();
        if let Some(entry) = domains.get_mut(domain_id) {
            if entry
                .candidate
                .as_ref()
                .is_some_and(|c| c.instance_id == candidate_instance_id && c.ready)
                && publish()
            {
                if let Some(candidate) = entry.candidate.take() {
                    let invalidated = self.invalidate_generation_sessions(
                        &mut sessions, entry.instance_id, "generation_replaced",
                    );
                    if let Some(old_pipe) = entry.pipe_tx.take() {
                        if entry.instance_id > 0 {
                            entry.draining.push(DrainingEntry {
                                instance_id: entry.instance_id,
                                pipe_tx: old_pipe,
                                started_at: Instant::now(),
                            });
                        }
                    }
                    for h in entry.handlers.keys() {
                        routes.remove(&format!("{domain_id}.{h}"));
                    }
                    entry.instance_id = candidate.instance_id;
                    entry.pipe_tx = Some(candidate.pipe_tx);
                    entry.handlers = candidate.handlers;
                    entry.status = DomainStatus::Active;
                    if let Some(declaration) = entry.association_declaration.take() {
                        entry.association_predecessor_pending |= declaration.supersede();
                    }
                    entry.association_declaration = candidate.association_declaration.or_else(|| {
                        confirm_omission
                            .then(|| Arc::new(PreparedAssociationDeclaration::new(domain_id, None)))
                    });
                    if let Some(declaration) = &entry.association_declaration
                        && std::mem::take(&mut entry.association_predecessor_pending)
                    {
                        declaration.serialize_with_predecessor();
                    }
                    for h in entry.handlers.keys() {
                        routes.insert(format!("{domain_id}.{h}"), domain_id.to_string());
                    }
                    let observation = Arc::new(());
                    let pending = Arc::downgrade(&observation);
                    entry.rolling_observation = Some(observation);
                    return Some((entry.association_declaration.clone(), pending, CutoverSessions {
                        state: sessions, invalidated,
                    }));
                }
            }
        }
        None
    }

    pub(crate) fn activate_domain_events(
        &self, domain: &str, generation: u64,
        cutover: &CutoverSessions<'_>,
        port_snapshot: impl FnOnce() -> Vec<crate::services::events::ObjectState>,
        association_snapshot: Result<Vec<crate::services::events::ObjectState>, StorageError>,
    ) {
        match association_snapshot {
            Ok(associations) => self.domain_events.activate(domain, generation, || {
                let mut snapshot = port_snapshot();
                snapshot.extend(sessions::snapshot(&cutover.state, generation));
                snapshot.extend(associations);
                snapshot
            }),
            Err(error) => self.domain_events.fail_snapshot(domain, generation, &error.to_string()),
        }
    }

    pub(crate) fn with_candidate_association_snapshot<T>(
        &self, domain: &str, generation: u64,
        install: impl FnOnce(Result<Vec<crate::services::events::ObjectState>, StorageError>) -> T,
    ) -> T {
        if self.domain_events.is_pending(domain, generation) {
            self.storage.with_association_snapshot(domain, install)
        } else {
            install(Ok(Vec::new()))
        }
    }

    pub(crate) fn claim_association_commit(&self, domain: &str, declaration: &PreparedAssociationDeclaration) -> bool {
        let domains = self.domains.read();
        domains.get(domain).is_some_and(|entry| entry.pipe_tx.is_some() &&
            entry.association_declaration.as_deref().is_some_and(|current| std::ptr::eq(current, declaration))
            && declaration.claim_commit())
    }

    pub(crate) fn publish_association_facts(&self, facts: Vec<crate::services::storage::associations::AssociationFact>) {
        let domains = self.domains.read();
        for fact in facts {
            let recipients: Vec<_> = fact.domains.iter().filter_map(|domain| {
                let entry = domains.get(domain)?;
                (entry.status == DomainStatus::Active && entry.pipe_tx.is_some())
                    .then_some((domain.as_str(), entry.instance_id))
            }).collect();
            self.domain_events.publish(&recipients, fact.fact);
        }
    }

    pub(crate) fn finish_cutover_sessions(&self, cutover: CutoverSessions<'_>) {
        let _capture = Capture::start(&self.logger);
        self.cancel_sessions_deliveries(&cutover.invalidated, "generation_replaced");
        drop(cutover);
    }

    pub(crate) fn stage_association_declaration(
        &self, domain: &str, generation: u64, value: Option<&Value>,
    ) -> Option<Arc<PreparedAssociationDeclaration>> {
        let declaration = Arc::new(PreparedAssociationDeclaration::new(domain, value));
        // Lookup and staging share the registry lock with removal and handoff.
        // The frame execution gate can be held by the old generation in storage.
        let mut domains = self.domains.write();
        let entry = domains.get_mut(domain)?;
        if let Some(candidate) = entry.candidate.as_mut().filter(|c| c.instance_id == generation) {
            candidate.association_declaration.get_or_insert(declaration);
            return None;
        }
        if entry.instance_id == generation
            && entry.pipe_tx.is_some()
            && entry.association_declaration.is_none()
        {
            if std::mem::take(&mut entry.association_predecessor_pending) {
                declaration.serialize_with_predecessor();
            }
            entry.association_declaration = Some(declaration.clone());
            return Some(declaration);
        }
        None
    }

    pub(crate) fn confirm_association_declaration(
        &self, domain: &str, generation: u64, declaration: &PreparedAssociationDeclaration,
    ) -> Vec<crate::AssociationWarning> {
        let pipe = self.pipe_for_instance(domain, generation);
        let Some((applied, warnings)) = self.storage.confirm_associations(domain, declaration) else {
            return Vec::new();
        };
        for warning in &warnings {
            self.logger.warning("KERNEL", "supervisor", json!(warning).to_string());
        }
        if declaration.explicit || !warnings.is_empty() {
            self.send_association_ready_result(pipe, !applied, warnings.clone());
        }
        warnings
    }

    fn send_association_ready_result(
        &self, pipe: Option<PipeSender>, rejected: bool, warnings: Vec<crate::AssociationWarning>,
    ) {
        use crate::core::protocol::ReadyAssociationStatus;
        if let Some(pipe) = pipe {
            let frame = KernelToDomainFrame::ReadyResult {
                association_status: if rejected { ReadyAssociationStatus::Rejected } else { ReadyAssociationStatus::Applied },
                association_warnings: warnings,
            };
            if self.system_events.send((pipe.clone(), frame)).is_err() {
                pipe.fail("kernel system frame handoff disconnected");
            }
        }
    }

    pub(crate) fn association_worker_failed(&self, domain: &str, generation: u64) {
        let warning = crate::AssociationWarning {
            domain: domain.into(), group_id: None, reason: "association_declaration_failed".into(),
            state: "unknown".into(), record_id: None, path: None,
            detail: Some("could not start association confirmation worker".into()),
        };
        self.logger.warning("KERNEL", "supervisor", json!(warning).to_string());
        self.send_association_ready_result(self.pipe_for_instance(domain, generation), true, vec![warning]);
    }

    /// Aborts a candidate instance without altering the active routes.
    pub fn abort_candidate(&self, domain: &str, generation: u64) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain);
        let _domain_guard = gate.lock();
        let candidate = {
            let mut domains = self.domains.write();
            domains.get_mut(domain).and_then(|e| {
                if e.candidate
                    .as_ref()
                    .is_some_and(|c| c.instance_id == generation)
                {
                    e.candidate.take()
                } else {
                    None
                }
            })
        };
        if let Some(candidate) = candidate {
            candidate.pipe_tx.close();
            self.remove_subscriptions(domain, generation);
            self.ledger
                .clear_session_dedup_for_domain(&format!("{domain}#{generation}"));
            true
        } else {
            false
        }
    }

    /// Removes an old instance from draining once all in-flight messages have been reaped.
    pub fn cleanup_draining_instance(&self, domain_id: &str, instance_id: u64) {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();
        let old = {
            let mut domains = self.domains.write();
            domains.get_mut(domain_id).and_then(|e| {
                e.draining
                    .iter()
                    .position(|d| d.instance_id == instance_id)
                    .map(|i| e.draining.remove(i))
            })
        };
        if let Some(old) = old {
            old.pipe_tx.close();
            self.ledger.retire_execution_scopes(instance_id);
            for (source, receipt) in self.ledger.fail_inflight_for_generation(
                domain_id,
                instance_id,
                old.pipe_tx.channel_id(),
                "retired process generation",
                |cancelled| self.finish_cancellation(cancelled),
            ) {
                self.observer.emit(
                    &source,
                    &receipt.target,
                    &receipt.message_id,
                    &receipt.logical_id,
                    receipt.seq,
                    &receipt.message_type,
                    receipt.status,
                    receipt.data.clone(),
                );
                self.send_to_domain_pipe(&source, KernelToDomainFrame::Receipt(receipt));
            }
        }
        self.remove_subscriptions(domain_id, instance_id);
        self.ledger
            .clear_session_dedup_for_domain(&format!("{domain_id}#{instance_id}"));
    }

    /// Validates whether an instance_id belongs to the active, candidate, or draining generation.
    pub fn is_valid_instance_for_domain(&self, domain_id: &str, instance_id: u64) -> bool {
        // Share the supervisor's existing signal, never temporarily own the supervisor
        // while holding an input gate (its last Arc could otherwise run Drop recursively).
        if self
            .supervisor
            .read()
            .as_ref()
            .is_some_and(|(_, closing)| closing.load(Ordering::Acquire))
        {
            return false;
        }
        let domains = self.domains.read();
        if let Some(entry) = domains.get(domain_id) {
            if entry.instance_id == instance_id {
                return entry.pipe_tx.is_some();
            }
            if let Some(c) = &entry.candidate {
                if c.instance_id == instance_id {
                    return true;
                }
            }
            if entry.draining.iter().any(|d| d.instance_id == instance_id) {
                return true;
            }
        }
        false
    }

    /// Returns the current active generation `instance_id` for `domain_id`, if attached.
    pub fn domain_instance_id(&self, domain_id: &str) -> Option<u64> {
        self.domains.read().get(domain_id).map(|d| d.instance_id)
    }

    /// Returns the current lifecycle status of `domain_id`.
    pub fn domain_status(&self, domain_id: &str) -> Option<DomainStatus> {
        self.domains.read().get(domain_id).map(|d| d.status)
    }

    /// Returns all currently active `"<domain>.<handler>"` routes.
    pub fn active_routes(&self) -> Vec<String> {
        let mut list: Vec<String> = self.routes.read().keys().cloned().collect();
        list.sort();
        list
    }

    fn sorted_domain_routes(domain: &str, entry: &DomainEntry) -> Vec<String> {
        let mut routes: Vec<_> = entry.handlers.keys().map(|h| format!("{domain}.{h}")).collect();
        routes.sort();
        routes
    }

    pub(crate) fn domain_routes(&self, domain: &str) -> Option<(DomainStatus, Vec<String>)> {
        let domains = self.domains.read();
        let entry = domains.get(domain)?;
        Some((entry.status, Self::sorted_domain_routes(domain, entry)))
    }

    /// Returns a sorted snapshot of all known domains: `(domain_id, status, sorted_routes)`.
    pub fn all_domains(&self) -> Vec<(String, DomainStatus, Vec<String>)> {
        let domains = self.domains.read();
        let mut list: Vec<(String, DomainStatus, Vec<String>)> = domains
            .iter()
            .map(|(domain_id, entry)| {
                (domain_id.clone(), entry.status, Self::sorted_domain_routes(domain_id, entry))
            })
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    /// Queries registered handlers across active domains (with optional domain / target / handler filters),
    /// returning their route address, owning domain, handler name, description, and status.
    pub fn available_handlers(
        &self,
        domain_filter: Option<&str>,
        target_filter: Option<&str>,
        handler_filter: Option<&str>,
        include_inactive: bool,
    ) -> Vec<HandlerDescriptor> {
        let query = handler_discovery::Query::business(
            domain_filter, target_filter, handler_filter, include_inactive,
        );
        let domains = self.domains.read();
        let mut descriptors: Vec<_> = Self::handler_snapshot(&domains, &query)
            .map(handler_discovery::Description::typed)
            .collect();
        descriptors.sort_unstable_by(|a, b| a.target.cmp(&b.target));
        descriptors
    }

    fn handler_snapshot<'a>(
        domains: &'a HashMap<String, DomainEntry>,
        query: &'a handler_discovery::Query<'_>,
    ) -> impl Iterator<Item = handler_discovery::Description<'a>> {
        domains.iter().filter(move |(id, entry)| {
            query.includes_business() && id.as_str() != "kernel" && query.matches_domain(id)
                && (query.include_inactive || entry.status == DomainStatus::Active)
        }).flat_map(move |(domain, entry)| {
            entry.handlers.iter().filter_map(move |(handler, contract)| {
                let target = format!("{domain}.{handler}");
                handler_discovery::matches_address(query, &target, handler).then_some(
                    handler_discovery::Description {
                        target, domain, handler, contract: &contract.definition,
                        bytes: contract.bytes, generation: Some((entry.instance_id, entry.status)),
                    }
                )
            })
        })
    }

    pub fn query_handlers(&self, params: &Value) -> Result<Value, &'static str> {
        let query = handler_discovery::Query::parse(params)?;
        if !query.includes_business() {
            return handler_discovery::project(&query, std::iter::empty());
        }
        let domains = self.domains.read();
        handler_discovery::project(&query, Self::handler_snapshot(&domains, &query))
    }

    /// Looks up the human-readable description for a registered business target.
    pub fn handler_description(&self, target: &str) -> Option<String> {
        let (domain_id, handler) = parse_target_address(target)?;
        let domains = self.domains.read();
        domains.get(domain_id)
            .and_then(|entry| entry.handlers.get(handler))
            .map(|contract| handler_discovery::purpose(&contract.definition).to_owned())
    }

    pub(crate) fn handle_managed_pipe_line(
        &self,
        domain: &str,
        generation: u64,
        line: &str,
        diagnostics: &ProcessDiagnostics,
    ) {
        self.handle_pipe_line(domain, generation, line, Some(diagnostics));
    }

    /// Processes a raw JSON line from a specific process generation `instance_id` of `authenticated_domain`.
    /// Holds the per-domain serialization gate across both the `instance_id` check and frame execution,
    /// completely eliminating any TOCTOU window against `attach_domain_pipe`.
    pub fn handle_raw_pipe_line_for_instance(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        raw_line: &str,
    ) {
        self.handle_pipe_line(authenticated_domain, instance_id, raw_line, None);
    }

    fn handle_pipe_line(
        &self,
        domain: &str,
        generation: u64,
        line: &str,
        diagnostics: Option<&ProcessDiagnostics>,
    ) {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain);
        let _domain_guard = gate.lock();
        if self.is_valid_instance_for_domain(domain, generation) {
            self.handle_raw_pipe_line_inner(domain, generation, line, diagnostics);
        }
    }

    /// Processes a raw JSON line coming from the physical stdout pipe of `authenticated_domain`.
    pub fn handle_raw_pipe_line(&self, authenticated_domain: &str, raw_line: &str) {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(authenticated_domain);
        let _domain_guard = gate.lock();
        let instance = self.domain_instance_id(authenticated_domain).unwrap_or(0);
        if self.is_valid_instance_for_domain(authenticated_domain, instance) {
            self.handle_raw_pipe_line_inner(authenticated_domain, instance, raw_line, None);
        }
    }

    fn handle_raw_pipe_line_inner(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        raw_line: &str,
        diagnostics: Option<&ProcessDiagnostics>,
    ) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        match serde_json::from_str::<DomainToKernelFrame>(trimmed) {
            Ok(frame) => {
                self.handle_frame_inner(authenticated_domain, instance_id, frame, diagnostics);
            }
            Err(err) => {
                let msg_id = self.ledger.generate_message_id();
                let err_data = Some(json!({
                    "error": "invalid_json_frame",
                    "reason": err.to_string(),
                }));
                let node = Node {
                    id: msg_id.clone(), logical: msg_id.replacen("msg_", "logical_", 1),
                    source: authenticated_domain.into(), source_generation: Some(instance_id),
                    target: "kernel.contract".into(), kernel: self.ledger.instance_id().into(),
                    parent: Arc::new(Parent::unresolved(&Value::Null)),
                };
                let mut fact = node.fact("submission_rejected", "kernel", None);
                let meta = fact.causal.as_mut().unwrap();
                meta["status"] = json!(ContractStatus::ContractInvalid);
                meta["cause"] = json!("invalid_json_frame");
                causal::record(fact);
                let receipt = MessageReceipt {
                    logical_id: node.logical,
                    message_id: msg_id.clone(),
                    seq: 0,
                    target: "kernel.contract".to_string(),
                    message_type: "MalformedFrame".to_string(),
                    policy: DeliveryPolicy::Durable,
                    status: ContractStatus::ContractInvalid,
                    data: err_data.clone(),
                    timestamp: now_millis(),
                };
                self.observer.emit(
                    authenticated_domain,
                    "kernel.contract",
                    &msg_id,
                    &msg_id.replacen("msg_", "logical_", 1),
                    0,
                    "MalformedFrame",
                    ContractStatus::ContractInvalid,
                    err_data,
                );
                self.send_to_instance(
                    authenticated_domain,
                    Some(instance_id),
                    KernelToDomainFrame::Receipt(receipt),
                );
            }
        }
    }

    /// Processes a structured `DomainToKernelFrame` for a specific `instance_id` of `authenticated_domain`.
    /// Holds the per-domain serialization gate across both the `instance_id` check and frame execution.
    pub fn handle_frame_for_instance(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        frame: DomainToKernelFrame,
    ) -> Option<Vec<String>> {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(authenticated_domain);
        let _domain_guard = gate.lock();
        if !self.is_valid_instance_for_domain(authenticated_domain, instance_id) {
            return None;
        }
        self.handle_frame_inner(authenticated_domain, instance_id, frame, None)
    }

    /// Processes a structured `DomainToKernelFrame` from `authenticated_domain`.
    /// Returns ordered kernel-assigned child IDs when the frame is a `Send`.
    pub fn handle_frame(
        &self,
        authenticated_domain: &str,
        frame: DomainToKernelFrame,
    ) -> Option<Vec<String>> {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(authenticated_domain);
        let _domain_guard = gate.lock();
        let instance = self.domain_instance_id(authenticated_domain).unwrap_or(0);
        if !self.is_valid_instance_for_domain(authenticated_domain, instance) {
            return None;
        }
        self.handle_frame_inner(authenticated_domain, instance, frame, None)
    }

    fn handle_frame_inner(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        frame: DomainToKernelFrame,
        diagnostics: Option<&ProcessDiagnostics>,
    ) -> Option<Vec<String>> {
        match frame {
            DomainToKernelFrame::Ready { .. } => None,
            DomainToKernelFrame::Send(outbound) => Some(self.handle_outbound_message_inner(
                authenticated_domain,
                instance_id,
                outbound,
                diagnostics,
            )),
            DomainToKernelFrame::StreamChunk(chunk) => {
                self.handle_stream_chunk(authenticated_domain, instance_id, chunk);
                None
            }
            DomainToKernelFrame::StreamCredit(position) => {
                self.handle_stream_credit(authenticated_domain, instance_id, position);
                None
            }
            DomainToKernelFrame::CancelInvocation { seq } => {
                self.cancel_invocation(authenticated_domain, instance_id, seq);
                None
            }
            DomainToKernelFrame::Receipt(inbound) => {
                self.handle_inbound_receipt_inner(authenticated_domain, Some(instance_id), inbound);
                None
            }
            DomainToKernelFrame::Log(payload) => {
                let context = payload.context.clone();
                let mut record = payload.into_record();
                record.causal = None;
                record.lifecycle = None;
                record.source_domain = Some(authenticated_domain.to_string());
                if record.component.is_empty() {
                    record.component = authenticated_domain.to_string();
                }
                if record.layer.is_empty() {
                    record.layer = "DOMAIN".to_string();
                }
                record.source_instance = Some(instance_id);
                if let Some(pipe) = self.pipe_for_instance(authenticated_domain, instance_id) {
                    self.ledger.causal_log(authenticated_domain, instance_id, pipe.channel_id(), &context, record);
                }
                None
            }
        }
    }

    /// Handles a new message submission from `authenticated_domain`.
    /// Generates `message_id` in the kernel and guarantees idempotent delivery.
    pub fn handle_outbound_message(
        &self,
        authenticated_domain: &str,
        outbound: OutboundMessage,
    ) -> Vec<String> {
        self.handle_frame(authenticated_domain, DomainToKernelFrame::Send(outbound))
            .unwrap_or_default()
    }
    fn handle_outbound_message_inner(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        outbound: OutboundMessage,
        diagnostics: Option<&ProcessDiagnostics>,
    ) -> Vec<String> {
        let invalid_targets = outbound.targets.is_empty();
        let invalid_field = if invalid_targets || ((outbound.session.is_some() || outbound.accepts_stream) && outbound.targets.len() != 1) {
            Some("targets")
        } else if outbound.message_type.trim().is_empty() {
            Some("message_type")
        } else if !outbound.params.is_object() {
            Some("params")
        } else {
            None
        };
        let mut seen = HashSet::new();
        let targets: Vec<String> = if invalid_targets {
            vec!["kernel.contract".into()]
        } else {
            outbound
                .targets
                .iter()
                .filter(|t| seen.insert(t.as_str()))
                .cloned()
                .collect()
        };
        let policy_of = |target: &str| {
            outbound
                .delivery
                .unwrap_or_else(|| crate::core::protocol::DeliveryPolicy::resolve(target, &outbound.message_type))
        };
        // 纯 Ephemeral 提交不做高水位过期判定（C3:56：同序号重放视为新的瞬态投递）。
        let dedup_required = targets
            .iter()
            .any(|t| policy_of(t) != crate::core::protocol::DeliveryPolicy::Ephemeral);
        let (logical_id, ids, duplicate) = match self.ledger.try_allocate_submission(
            &format!("{authenticated_domain}#{instance_id}"),
            outbound.seq,
            targets.len(),
            dedup_required,
        ) {
            Ok(value) => value,
            Err(error) => {
                let (status, details) = match &error {
                    StorageError::StaleSubmission { .. } => (
                        ContractStatus::ContractInvalid,
                        json!({"error": "stale_submission", "reason": error.to_string(), "persisted": false}),
                    ),
                    _ => (
                        ContractStatus::ExecutionFailed,
                        json!({
                            "error": "kernel_persistence_failed",
                            "phase": "submission_identity_lookup",
                            "reason": error.to_string(),
                            "persisted": false,
                        }),
                    ),
                };
                // These IDs only correlate rejection receipts with the caller's submission.
                let logical = self.ledger.generate_message_id();
                let ids: Vec<_> = targets
                    .iter()
                    .map(|_| self.ledger.generate_message_id())
                    .collect();
                for (target, id) in targets.iter().zip(&ids) {
                    let node = Node {
                        id: id.clone(), logical: logical.clone(),
                        source: authenticated_domain.into(), source_generation: Some(instance_id),
                        target: target.clone(), kernel: self.ledger.instance_id().into(),
                        parent: Arc::new(Parent::unresolved(&outbound.context)),
                    };
                    let mut fact = node.fact("submission_rejected", "kernel", None);
                    let meta = fact.causal.as_mut().unwrap();
                    meta["status"] = json!(status);
                    meta["cause"] = details["error"].clone();
                    causal::record(fact);
                    let delivery = policy_of(target);
                    self.send_to_instance_inner(
                        authenticated_domain,
                        Some(instance_id),
                        KernelToDomainFrame::Receipt(MessageReceipt {
                            logical_id: logical.clone(),
                            message_id: id.clone(),
                            seq: outbound.seq,
                            target: target.clone(),
                            message_type: outbound.message_type.clone(),
                            policy: delivery,
                            status,
                            data: Some(details.clone()),
                            timestamp: now_millis(),
                        }),
                        true,
                    );
                }
                return ids;
            }
        };
        if duplicate {
            // Snapshot and replay under the publication gate too: otherwise a
            // stale replay can arrive after a newer live receipt.
            for (target, id) in targets.iter().zip(&ids) {
                let gate = self.ledger.message_gate(id);
                let _guard = gate.lock();
                let Some(receipts) = self.ledger.receipts_for_replay(&logical_id, id) else {
                    continue;
                };
                if receipts.is_empty() {
                    // 结果已随终态回收：从观察器还原真实终态，而不是一律报告失败。
                    let delivery = outbound.delivery.unwrap_or_else(|| {
                        crate::core::protocol::DeliveryPolicy::resolve(target, &outbound.message_type)
                    });
                    let observed = self
                        .observer
                        .events_for_message(id)
                        .into_iter()
                        .find(|e| e.status.is_terminal());
                    let (status, data) = match observed {
                        Some(e) => (e.status, e.details),
                        None => (
                            ContractStatus::ExecutionFailed,
                            Some(json!({
                                "error": "kernel_result_expired",
                                "reason": "replayed submission already completed; its result was reclaimed",
                                "persisted": false
                            })),
                        ),
                    };
                    self.send_to_instance(
                        authenticated_domain,
                        Some(instance_id),
                        KernelToDomainFrame::Receipt(MessageReceipt {
                            logical_id: logical_id.clone(),
                            message_id: id.clone(),
                            seq: outbound.seq,
                            target: target.clone(),
                            message_type: outbound.message_type.clone(),
                            policy: delivery,
                            status,
                            data,
                            timestamp: now_millis(),
                        }),
                    );
                    continue;
                }
                for receipt in receipts {
                    self.send_to_instance(
                        authenticated_domain,
                        Some(instance_id),
                        KernelToDomainFrame::Receipt(receipt),
                    );
                }
            }
            return ids;
        }
        let parent = Arc::new(self.pipe_for_instance(authenticated_domain, instance_id)
            .map_or_else(|| Parent::unresolved(&outbound.context), |pipe| {
                self.ledger.causal_parent(authenticated_domain, instance_id, pipe.channel_id(), &outbound.context)
            }));
        self.ledger.bind_origin(&ids, instance_id);
        let ingress_ts = now_millis();
        for (target, message_id) in targets.iter().zip(&ids) {
            self.ledger.bind_causal_node(Node {
                id: message_id.clone(), logical: logical_id.clone(),
                source: authenticated_domain.into(), source_generation: Some(instance_id),
                target: target.clone(), kernel: self.ledger.instance_id().into(),
                parent: parent.clone(),
            });
            let delivery = outbound.delivery.unwrap_or_else(|| {
                crate::core::protocol::DeliveryPolicy::resolve(target, &outbound.message_type)
            });
            let builtin = if outbound.session.is_none() { target.as_str() } else { "" };
            let kernel_msg = KernelMessage {
                session: None,
                result_mode: Default::default(),
                logical_id: logical_id.clone(),
                message_id: message_id.clone(),
                source_domain: authenticated_domain.to_string(),
                target: target.clone(),
                targets: targets.clone(),
                message_type: outbound.message_type.clone(),
                delivery,
                params: outbound.params.clone(),
                timestamp: ingress_ts,
                data: outbound.data.clone(),
            };
            if let Some(field) = invalid_field {
                let data = Some(handler_contracts::error(
                    "contract_validation_failed", target, Some(&outbound.message_type), field, "",
                ));
                let (record, _) = self.ledger.record_initial_target_state_locked(
                    message_id,
                    &kernel_msg.logical_id,
                    outbound.seq,
                    authenticated_domain,
                    target,
                    &outbound.message_type,
                    kernel_msg.delivery,
                    ContractStatus::ContractInvalid,
                    data.clone(),
                );
                self.observer.emit(
                    authenticated_domain,
                    target,
                    message_id,
                    &logical_id,
                    outbound.seq,
                    &outbound.message_type,
                    record.status,
                    record.data.clone(),
                );
                self.send_to_domain_pipe(
                    authenticated_domain,
                    KernelToDomainFrame::Receipt(record.to_receipt()),
                );
            } else if builtin == KERNEL_REGISTRY_TARGET {
                self.dispatch_kernel_registry(
                    authenticated_domain,
                    outbound.seq,
                    &kernel_msg,
                    diagnostics,
                );
            } else if builtin == KERNEL_STORAGE_TARGET {
                self.dispatch_kernel_storage(authenticated_domain, instance_id, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_LOGGER_TARGET {
                self.dispatch_kernel_logger(authenticated_domain, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_RUNTIME_TARGET {
                self.dispatch_kernel_runtime(authenticated_domain, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_OBSERVER_TARGET {
                self.dispatch_kernel_observer(authenticated_domain, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_EVENTS_TARGET {
                self.dispatch_kernel_events(authenticated_domain, instance_id, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_SUPERVISOR_TARGET {
                // The request has been authenticated and its identities allocated under
                // the source gate. Lifecycle work may replace that very source domain;
                // execute it outside the gate, without weakening pipe identity checks.
                if let Some(supervisor) = self.supervisor() {
                    let router = Arc::clone(supervisor.router());
                    let source = authenticated_domain.to_string();
                    let seq = outbound.seq;
                    let request = kernel_msg.clone();
                    if let Err(error) = self.spawn_lifecycle(move || {
                        router.dispatch_kernel_supervisor(&source, seq, &request);
                    })
                    {
                        if self.emit_kernel_internal_stages(authenticated_domain, seq, &kernel_msg)
                        {
                            self.complete_kernel_internal_target(authenticated_domain, &kernel_msg, ContractStatus::ExecutionFailed,
                                Some(json!({"error":"supervisor_worker_failed","reason":error.to_string()})));
                        }
                    }
                } else {
                    self.dispatch_kernel_supervisor(
                        authenticated_domain,
                        outbound.seq,
                        &kernel_msg,
                    );
                }
            } else if builtin == KERNEL_TELEMETRY_TARGET
                || builtin == "web_ui.metric_tick"
                || (builtin.starts_with("web_ui")
                    && (kernel_msg.message_type == "MetricTick"
                        || kernel_msg.message_type == "StockTelemetry"
                        || kernel_msg.message_type == "SensorTelemetry"))
            {
                self.dispatch_kernel_telemetry(authenticated_domain, outbound.seq, &kernel_msg);
            } else if builtin == KERNEL_NOTIFY_TARGET
                || builtin == "web_ui.push_alert"
                || builtin == "web_ui"
                || builtin.starts_with("web_ui.")
            {
                self.dispatch_kernel_notify(authenticated_domain, outbound.seq, &kernel_msg);
            } else {
                self.dispatch_domain_target(
                    authenticated_domain, outbound.seq, kernel_msg, outbound.accepts_stream, outbound.session.as_ref(),
                );
            }
        }
        ids
    }

    /// Dispatches a message targeting `kernel.registry` (`RegisterHandlers` / `UnregisterHandlers` / `QueryHandlers`).
    fn dispatch_kernel_registry(
        &self,
        source_domain: &str,
        seq: u64,
        msg: &KernelMessage,
        diagnostics: Option<&ProcessDiagnostics>,
    ) {
        // Emit Stage 1 (Sent), Stage 2 (Received), Stage 3 (Started)
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_REGISTER_HANDLERS => {
                let handlers = match handler_contracts::compile(source_domain, &msg.params["handlers"]) {
                    Ok(handlers) => handlers,
                    Err(error) => {
                        let origin = self.ledger.source_instance(&msg.message_id);
                        if let Some(candidate) = self.domains.write().get_mut(source_domain)
                            .and_then(|entry| entry.candidate.as_mut())
                            .filter(|candidate| Some(candidate.instance_id) == origin)
                        {
                            candidate.ready = false;
                        }
                        if let Some(diagnostics) = diagnostics {
                            diagnostics.record("registration", json!({"code":error["error"]}), true);
                        }
                        self.complete_kernel_internal_target(
                            source_domain, msg, ContractStatus::ContractInvalid, Some(error),
                        );
                        return;
                    }
                };
                if let Err(error) = self.storage.ensure_domain_table(source_domain) {
                    if let Some(diagnostics) = diagnostics {
                        diagnostics.record_error("registration", &error, true);
                    }
                    self.complete_kernel_internal_target(source_domain,msg,ContractStatus::ExecutionFailed,Some(json!({"error":"domain_storage_unavailable","reason":error.to_string()})));
                    return;
                }
                let origin = self.ledger.source_instance(&msg.message_id);
                let mut registered_routes: Vec<_> = handlers.keys()
                    .map(|name| format!("{source_domain}.{name}")).collect();
                registered_routes.sort();
                let registered_handlers: Vec<_> = registered_routes.iter().map(|target| {
                    let (_, name) = parse_target_address(target).unwrap();
                    json!({
                        "target": target, "domain": source_domain, "handler": name,
                        "description": handlers[name].definition["purpose"],
                    })
                }).collect();
                let registration = {
                    let mut domains = self.domains.write();
                    let entry = domains.entry(source_domain.to_string()).or_insert_with(|| DomainEntry {
                        instance_id: self.next_instance_id.fetch_add(1, Ordering::Relaxed),
                        status: DomainStatus::Spawning,
                        pipe_tx: None,
                        handlers: HashMap::new(),
                        candidate: None,
                        draining: Vec::new(),
                        association_declaration: None,
                        association_predecessor_pending: false,
                        rolling_observation: None,
                    });
                    if let Some(candidate) = entry.candidate.as_mut()
                        .filter(|candidate| Some(candidate.instance_id) == origin)
                    {
                        candidate.handlers = handlers;
                        candidate.ready = true;
                        Ok("candidate_ready")
                    } else if origin.is_some_and(|id| id != 0 && id != entry.instance_id) {
                        Err("stale_generation_registration")
                    } else {
                        let retained = entry.handlers.iter()
                            .filter(|(name, _)| !handlers.contains_key(*name));
                        let count = retained.clone().count() + handlers.len();
                        let bytes = retained.map(|(_, value)| value.bytes)
                            .chain(handlers.values().map(|value| value.bytes))
                            .sum::<usize>() + 1;
                        if count > handler_contracts::MAX_HANDLERS || bytes > handler_contracts::MAX_REGISTRATION_BYTES {
                            Err("handler_contract_limit")
                        } else {
                            let mut routes = self.routes.write();
                            entry.handlers.extend(handlers);
                            entry.status = DomainStatus::Active;
                            for target in &registered_routes {
                                routes.insert(target.clone(), source_domain.to_string());
                            }
                            if entry.rolling_observation.is_none() {
                                self.observer.record_domain_state(source_domain, entry.instance_id, DomainStatus::Active, None);
                            }
                            Ok("active")
                        }
                    }
                };
                let (status, data) = match registration {
                    Ok(status) => (
                        ContractStatus::Completed,
                        json!({
                            "domain": source_domain, "status": status, "registered_routes": registered_routes,
                            "handlers": registered_handlers,
                        }),
                    ),
                    Err(code) => {
                        if let Some(diagnostics) = diagnostics {
                            diagnostics.record("registration", json!({"code":code}), true);
                        }
                        (
                            ContractStatus::ContractInvalid,
                            handler_contracts::error(code, source_domain, None, "handlers", ""),
                        )
                    }
                };
                self.complete_kernel_internal_target(source_domain, msg, status, Some(data));
            }
            MSG_UNREGISTER_HANDLERS => {
                let mut removed_routes = Vec::new();
                {
                    let mut domains = self.domains.write();
                    let mut routes = self.routes.write();
                    if let Some(entry) = domains.get_mut(source_domain) {
                        if self
                            .ledger
                            .source_instance(&msg.message_id)
                            .is_none_or(|origin| origin == 0 || origin == entry.instance_id)
                        {
                            for (h, _) in entry.handlers.drain() {
                                let full_route = format!("{source_domain}.{h}");
                                routes.remove(&full_route);
                                removed_routes.push(full_route);
                            }
                        }
                    }
                }
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "domain": source_domain,
                        "unregistered_routes": removed_routes,
                    })),
                );
            }
            MSG_QUERY_HANDLERS => {
                let (status, data) = match self.query_handlers(&msg.params) {
                    Ok(data) => (ContractStatus::Completed, data),
                    Err(code) => (ContractStatus::ContractInvalid,
                        json!({"error": code, "reason": handler_discovery::error_message(code)})),
                };
                self.complete_kernel_internal_target(
                    source_domain, msg, status, Some(data),
                );
            }
            other => {
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::ExecutionFailed,
                    Some(json!({
                        "error": "unsupported_registry_message_type",
                        "message_type": other,
                    })),
                );
            }
        }
    }

    /// Dispatches a CRUD message targeting `kernel.storage` ("Storage as Messaging").
    fn dispatch_kernel_storage(&self, source_domain: &str, instance_id: u64, seq: u64, msg: &KernelMessage) {
        // Emit Stage 1 (Sent), Stage 2 (Received), Stage 3 (Started)
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        // C4 对象接口：虚拟路径 → 唯一 id → 平铺物理文件（内核只索引，域拿 id 引用）。
        match msg.message_type.as_str() {
            MSG_STORAGE_OBJECT_PUT => {
                // 创建/覆盖：先索引、后原子替换；object_id 完全由内核分配。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                    return;
                };
                let Some(staging_path) = msg.params.get("staging_path").and_then(Value::as_str)
                else {
                    self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_staging_path"})),
                    );
                    return;
                };
                let result = self
                    .object_hub
                    .lock()
                    .put(source_domain, virtual_path, staging_path);
                match result {
                    Ok(file) => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::Completed,
                        Some(file_object_json(&file)),
                    ),
                    Err(error) => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error": "object_put_failed", "reason": error})),
                    ),
                }
            }
            MSG_STORAGE_OBJECT_GET => {
                // 跨域读取：owner 缺省为调用域。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                    return;
                };
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let outcome = self.object_hub.lock().get(owner, virtual_path);
                match outcome {
                    GetOutcome::Found(file) => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::Completed,
                        Some(file_object_json(&file)),
                    ),
                    GetOutcome::FileMissing => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error": "object_file_missing"})),
                    ),
                    GetOutcome::Unknown => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error": "object_not_found"})),
                    ),
                }
            }
            MSG_STORAGE_OBJECT_DELETE => {
                // 跨域删除允许；删除对象 = 删物理文件 + 删索引行，幂等。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                    return;
                };
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let outcome = self.object_hub.lock().delete(owner, virtual_path);
                match outcome {
                    DeleteOutcome::Deleted => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::Completed,
                        Some(json!({"deleted": true})),
                    ),
                    DeleteOutcome::Unknown => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::Completed,
                        Some(json!({"deleted": false, "reason": "object_not_found"})),
                    ),
                    DeleteOutcome::UnlinkFailed(reason) => self.complete_kernel_internal_target(
                        source_domain,
                        msg,
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error": "object_unlink_failed", "reason": reason})),
                    ),
                }
            }
            MSG_STORAGE_OBJECT_LIST => {
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let objects: Vec<_> = self
                    .object_hub
                    .lock()
                    .list(owner)
                    .into_iter()
                    .map(|file| file_object_json(&file))
                    .collect();
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({"objects": objects})),
                );
            }
            _ => {
                let (current_generation, declaration) = self
                    .domains
                    .read()
                    .get(source_domain)
                    .map(|entry| {
                        let current = entry.instance_id == instance_id;
                        let declaration = match entry.candidate.as_ref().filter(|c| c.instance_id == instance_id) {
                            Some(candidate) => candidate.association_declaration.clone(),
                            None => entry.association_declaration.clone(),
                        };
                        (current, declaration)
                    })
                    .unwrap_or_default();
                let binding_context = AssociationWriteContext {
                    current_generation,
                    declaration: declaration.as_deref(),
                };
                match self.storage.execute_message_for_generation(msg, binding_context) {
                    Ok(result_data) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::Completed,
                            Some(result_data),
                        );
                    }
                    Err(err) => {
                        let (status, code) = match err {
                            StorageError::InvalidStorageQuery(_) => (ContractStatus::ContractInvalid, "invalid_storage_query"),
                            StorageError::InvalidAssociation(_) => (ContractStatus::ContractInvalid, "invalid_storage_association"),
                            StorageError::AssociationRejected { code, .. } => (ContractStatus::ExecutionFailed, code),
                            StorageError::ResourceExhausted(_) => (ContractStatus::ExecutionFailed, "resource_exhausted"),
                            _ => (ContractStatus::ExecutionFailed, "storage_execution_failed"),
                        };
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            status,
                            Some(json!({"error": code, "reason": err.to_string()})),
                        );
                    }
                }
            }
        }
    }

    /// Dispatches a log or progress query message targeting `kernel.logger`.
    fn dispatch_kernel_logger(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_LOGS => {
                let level = msg.params.get("level").and_then(Value::as_str);
                let filter_domain = msg
                    .params
                    .get("source_domain")
                    .or_else(|| msg.params.get("domain"))
                    .and_then(Value::as_str);
                let filter = LogSubscriptionFilter::new(level, filter_domain);
                self.log_subscribers
                    .write()
                    .insert(self.subscription_key(source_domain, msg), filter);

                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_LOGGER_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_LOGS => {
                self.log_subscribers
                    .write()
                    .remove(&self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_LOGGER_TARGET,
                    })),
                );
            }
            MSG_QUERY_LOGS => {
                if msg.params.get("relation").is_some() {
                    let (status, result) = match self.logger.query_relations(&msg.params) {
                        Ok(result) => (ContractStatus::Completed, result),
                        Err(error @ StorageError::InvalidLogQuery(_)) => (
                            ContractStatus::ContractInvalid, json!({"error":"invalid_log_query","reason":error.to_string()}),
                        ),
                        Err(error) => (
                            ContractStatus::ExecutionFailed, json!({"error":"query_logs_failed","reason":error.to_string()}),
                        ),
                    };
                    self.complete_kernel_internal_target(source_domain, msg, status, Some(result));
                    return;
                }
                let query = match LogQuery::from_params(&msg.params) {
                    Ok(query) => query,
                    Err(error) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ContractInvalid,
                            Some(json!({"error":"invalid_log_query","reason":error.to_string()})),
                        );
                        return;
                    }
                };
                match self.logger.query_logs_page(&query) {
                    Ok(page) => {
                        let related = query.message_id.is_some() || query.logical_id.is_some()
                            || query.period_instance.is_some() || query.source_route.is_some()
                            || query.producer_route.is_some() || query.status.is_some()
                            || query.source_generation.is_some() || query.producer_generation.is_some()
                            || query.execution_generation.is_some();
                        let mut meta = json!({});
                        if related {
                            match self.logger.unknown_period_ends(&page, self.ledger.instance_id()) {
                                Ok(unknown) => meta = json!({
                                    "coverage":"observed", "records_missed":self.logger.missed(),
                                    "period_ends_unknown":unknown,
                                }),
                                Err(error) => {
                                    self.complete_kernel_internal_target(source_domain, msg,
                                        ContractStatus::ExecutionFailed, Some(json!({
                                            "error":"query_logs_failed","reason":error.to_string(),
                                        })));
                                    return;
                                }
                            }
                        }
                        meta["logs"] = json!(page.logs);
                        meta["total"] = json!(page.total);
                        meta["has_more"] = json!(page.has_more);
                        meta["next_before_id"] = json!(page.next_before_id);
                        self.complete_kernel_internal_target(source_domain, msg, ContractStatus::Completed, Some(meta));
                    }
                    Err(err) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some(json!({
                                "error": "query_logs_failed",
                                "reason": err.to_string(),
                            })),
                        );
                    }
                }
            }
            MSG_QUERY_PROGRESS => {
                let active = self.logger.active_progress();
                let count = active.len();
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "progress": active,
                        "count": count,
                    })),
                );
            }
            other => {
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::ExecutionFailed,
                    Some(json!({
                        "error": "unsupported_logger_message_type",
                        "message_type": other,
                    })),
                );
            }
        }
    }

    /// Dispatches a high-frequency metric/telemetry stream targeting `kernel.telemetry`.
    fn dispatch_kernel_telemetry(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_TELEMETRY => {
                self.telemetry_subscribers
                    .write()
                    .insert(self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_TELEMETRY_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_TELEMETRY => {
                self.telemetry_subscribers
                    .write()
                    .remove(&self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_TELEMETRY_TARGET,
                    })),
                );
            }
            _ => {
                self.push_ui_inbox(msg.clone());

                let subs: Vec<String> = self.telemetry_subscribers.read().iter().cloned().collect();
                if !subs.is_empty() {
                    static COUNTER: AtomicU64 = AtomicU64::new(1);
                    let telem_data =
                        if msg.data.is_object() && !msg.data.as_object().unwrap().is_empty() {
                            let mut d = msg.data.clone();
                            if let Some(obj) = d.as_object_mut() {
                                obj.entry("metric_name".to_string())
                                    .or_insert_with(|| json!(msg.message_type));
                                obj.entry("source_domain".to_string())
                                    .or_insert_with(|| json!(source_domain));
                            }
                            d
                        } else {
                            json!({
                                "metric_name": msg.message_type,
                                "source_domain": source_domain,
                                "params": msg.params,
                                "data": msg.data,
                            })
                        };
                    for sub_domain in subs {
                        let now = now_millis();
                        let sub_id = COUNTER.fetch_add(1, Ordering::Relaxed);
                        let event_msg = KernelMessage {
                            session: None,
                            result_mode: Default::default(),
                            logical_id: format!("sys_telem_{}_{}", now, sub_id),
                            message_id: format!("sys_telem_{}_{}", now, sub_id),
                            source_domain: source_domain.to_string(),
                            target: KERNEL_TELEMETRY_TARGET.to_string(),
                            targets: vec![KERNEL_TELEMETRY_TARGET.to_string()],
                            message_type: MSG_SYSTEM_TELEMETRY_EVENT.to_string(),
                            delivery: DeliveryPolicy::Ephemeral,
                            params: msg.params.clone(),
                            timestamp: now,
                            data: telem_data.clone(),
                        };
                        if let Some(tx) = generation_pipe(&self.domains, &sub_domain) {
                            let _ = self.system_events.send((tx, KernelToDomainFrame::Deliver(event_msg)));
                        }
                    }
                }

                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "recorded",
                        "telemetry_type": msg.message_type,
                        "source": source_domain,
                    })),
                );
            }
        }
    }

    /// Dispatches an asynchronous system notification or alert targeting `kernel.notify`.
    fn dispatch_kernel_notify(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_NOTIFY => {
                self.notify_subscribers
                    .write()
                    .insert(self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_NOTIFY_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_NOTIFY => {
                self.notify_subscribers
                    .write()
                    .remove(&self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_NOTIFY_TARGET,
                    })),
                );
            }
            _ => {
                self.push_ui_inbox(msg.clone());

                let severity = msg
                    .params
                    .get("severity")
                    .or_else(|| msg.params.get("level"))
                    .and_then(Value::as_str)
                    .unwrap_or("info");

                let text = msg
                    .data
                    .get("text")
                    .or_else(|| msg.data.get("greeting"))
                    .or_else(|| msg.data.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or(&msg.message_type);

                match severity.to_lowercase().as_str() {
                    "warn" | "warning" => self.logger.warning("NOTIFY", source_domain, text),
                    "error" | "critical" => self.logger.error("NOTIFY", source_domain, text),
                    _ => self.logger.info("NOTIFY", source_domain, text),
                }

                let subs: Vec<String> = self.notify_subscribers.read().iter().cloned().collect();
                if !subs.is_empty() {
                    static COUNTER: AtomicU64 = AtomicU64::new(1);
                    let alert_data = json!({
                        "notification_type": msg.message_type,
                        "source_domain": source_domain,
                        "severity": severity,
                        "message": text,
                        "details": msg.data,
                        "params": msg.params,
                    });
                    for sub_domain in subs {
                        let now = now_millis();
                        let sub_id = COUNTER.fetch_add(1, Ordering::Relaxed);
                        let event_msg = KernelMessage {
                            session: None,
                            result_mode: Default::default(),
                            logical_id: format!("sys_notify_{}_{}", now, sub_id),
                            message_id: format!("sys_notify_{}_{}", now, sub_id),
                            source_domain: source_domain.to_string(),
                            target: KERNEL_NOTIFY_TARGET.to_string(),
                            targets: vec![KERNEL_NOTIFY_TARGET.to_string()],
                            message_type: MSG_SYSTEM_NOTIFY_EVENT.to_string(),
                            delivery: DeliveryPolicy::Ephemeral,
                            params: msg.params.clone(),
                            timestamp: now,
                            data: alert_data.clone(),
                        };
                        if let Some(tx) = generation_pipe(&self.domains, &sub_domain) {
                            let _ = self.system_events.send((tx, KernelToDomainFrame::Deliver(event_msg)));
                        }
                    }
                }

                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "delivered",
                        "notification_type": msg.message_type,
                        "source": source_domain,
                    })),
                );
            }
        }
    }

    /// Dispatches a domain assembly query message targeting `kernel.runtime`.
    fn dispatch_kernel_runtime(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_QUERY_RUNTIME | MSG_QUERY_DOMAIN_ASSEMBLY => {}
            _ => {
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::ContractInvalid,
                    Some(json!({
                        "error": "unknown_message_type",
                        "reason": format!("kernel.runtime does not support {}", msg.message_type),
                    })),
                );
                return;
            }
        }

        let target_domain = msg
            .params
            .get("domain")
            .or_else(|| msg.params.get("domain_id"))
            .or_else(|| msg.data.get("domain"))
            .or_else(|| msg.data.get("domain_id"))
            .and_then(Value::as_str);

        let ids: Vec<_> = match target_domain {
            Some(id) => vec![id.to_owned()],
            None => self.domains.read().keys().cloned().collect(),
        };
        let supervisor = self.supervisor();
        let mut domain_list = Vec::new();
        for id in ids {
            let read = |state: Option<&crate::supervisor::DomainState>| {
                let (status, instance_id, handlers) = {
                    let domains = self.domains.read();
                    let entry = domains.get(&id)?;
                    let handlers: HashMap<_, _> = entry.handlers.iter().map(|(name, contract)| {
                        (name.clone(), handler_discovery::purpose(&contract.definition).to_owned())
                    }).collect();
                    (entry.status, entry.instance_id, handlers)
                };
                let mut routes: Vec<_> = handlers.keys().map(|h| format!("{id}.{h}")).collect();
                routes.sort();
                let process = match state {
                    Some(state) => {
                        let spec = state.spec();
                        json!({
                            "pid": state.pid(),
                            "command": spec.command,
                            "args": spec.args,
                            "working_dir": spec.working_dir,
                            "ports": spec.ports,
                            "active_managed_ports": if status == DomainStatus::Active {
                                state.active_managed_ports(instance_id)
                            } else {
                                Vec::new()
                            },
                            "windows_job": spec.windows_job,
                            "auto_restart": spec.auto_restart,
                            "max_restarts": spec.max_restarts,
                            "restart_delay_ms": spec.restart_delay_ms,
                            "restart_count": state.restart_count(),
                            "is_stopped": state.stopped(),
                        })
                    }
                    None if supervisor.is_some() => json!({"pid": null, "in_process": true}),
                    None => Value::Null,
                };
                Some(json!({
                    "domain_id": id,
                    "status": format!("{status:?}"),
                    "instance_id": instance_id,
                    "routes": routes,
                    "handlers": handlers,
                    "process": process,
                }))
            };
            let snapshot = match &supervisor {
                Some(supervisor) => supervisor.inspect_domain(&id, read),
                None => read(None),
            };
            domain_list.extend(snapshot);
        }
        // Receipt publication reads domains again. A queued registration writer
        // makes a recursive read block forever while this snapshot owns the lock.
        domain_list.sort_by(|a, b| a["domain_id"].as_str().cmp(&b["domain_id"].as_str()));

        let single_domain = if domain_list.len() == 1 && target_domain.is_some() {
            Some(domain_list[0].clone())
        } else {
            None
        };

        let response_data = json!({
            "count": domain_list.len(),
            "domains": domain_list,
            "domain": single_domain,
            "ledger": self.ledger.retention_counts(),
            "observations": {"dropped_total": self.observer.dropped_total()},
            "logging": {"persistence_error":self.logger.persistence_error(), "records_missed":self.logger.missed()},
        });

        self.complete_kernel_internal_target(
            source_domain,
            msg,
            ContractStatus::Completed,
            Some(response_data),
        );
    }

    fn dispatch_kernel_events(
        &self,
        domain: &str,
        instance: u64,
        seq: u64,
        msg: &KernelMessage,
    ) {
        if !self.emit_kernel_internal_stages(domain, seq, msg) {
            return;
        }

        let association_snapshot = |snapshot: Result<Vec<crate::services::events::ObjectState>, StorageError>| {
            let associations = snapshot.map_err(|error| json!({
                "error":"association_snapshot_failed", "reason":error.to_string()
            }))?;
            let apply = |state: Option<&crate::supervisor::DomainState>| {
                let sessions = self.sessions.lock();
                match msg.message_type.as_str() {
                    MSG_SUBSCRIBE_DOMAIN_EVENTS => {
                        // Frame authentication and this dispatch share the domain gate with cutover.
                        let (pipe, pending) = {
                            let domains = self.domains.read();
                            let entry = &domains[domain];
                            if entry.instance_id == instance {
                                (entry.pipe_tx.clone(), false)
                            } else {
                                let candidate = entry.candidate.as_ref().filter(|c| c.instance_id == instance);
                                (candidate.map(|c| c.pipe_tx.clone()), true)
                            }
                        };
                        if let Some(pipe) = pipe {
                            let snapshot = (!pending).then_some(|| {
                                let mut result = state.map_or_else(Vec::new, |state| state.port_event_snapshot(domain, instance));
                                result.extend(sessions::snapshot(&sessions, instance));
                                result.extend(associations);
                                result
                            });
                            let id = self.domain_events.subscribe(domain, instance, pipe, snapshot);
                            Ok(json!({"target": KERNEL_EVENTS_TARGET, "status": "subscribed", "subscription_id": id}))
                        } else {
                            Err(json!({"error":"domain_generation_retired"}))
                        }
                    }
                    MSG_UNSUBSCRIBE_DOMAIN_EVENTS => {
                        if sessions.values().any(|session| session.includes(instance)) {
                            Err(json!({"error":"domain_has_sessions"}))
                        } else {
                            self.domain_events.unsubscribe(domain, instance);
                            Ok(json!({"target": KERNEL_EVENTS_TARGET, "status": "unsubscribed"}))
                        }
                    }
                    _ => Err(json!({"error":"unknown_message_type"})),
                }
            };
            // Read Storage before either of these existing runtime locks.
            match self.supervisor() {
                Some(supervisor) => supervisor.inspect_domain(domain, apply),
                None => apply(None),
            }
        };
        let first_live_subscription = msg.message_type == MSG_SUBSCRIBE_DOMAIN_EVENTS
            && !self.domain_events.is_active(domain, instance)
            && self.domains.read().get(domain).is_some_and(|entry| entry.instance_id == instance);
        let result = if first_live_subscription {
            self.storage.with_association_snapshot(domain, association_snapshot)
        } else {
            association_snapshot(Ok(Vec::new()))
        };
        let (status, data) = match result {
            Ok(data) => (ContractStatus::Completed, data),
            Err(error) => (ContractStatus::ExecutionFailed, error),
        };
        self.complete_kernel_internal_target(domain, msg, status, Some(data));
    }

    /// Dispatches a message lifecycle observation message targeting `kernel.observer`.
    fn dispatch_kernel_observer(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_OBSERVER => {
                self.observer_subscribers
                    .write()
                    .insert(self.subscription_key(source_domain, msg));
                let event = self.observer.domain_state_snapshot();
                self.send_to_instance(
                    source_domain,
                    self.ledger.source_instance(&msg.message_id),
                    KernelToDomainFrame::Deliver(KernelMessage {
                        session: None,
                        result_mode: Default::default(),
                        logical_id: String::new(),
                        message_id: format!(
                            "state_{}",
                            event.details.as_ref().unwrap()["revision"]
                        ),
                        source_domain: "kernel".into(),
                        target: KERNEL_OBSERVER_TARGET.into(),
                        targets: vec![KERNEL_OBSERVER_TARGET.into()],
                        message_type: MSG_SYSTEM_OBSERVER_EVENT.into(),
                        delivery: DeliveryPolicy::Ephemeral,
                        params: json!({}),
                        timestamp: event.timestamp,
                        data: serde_json::to_value(event).unwrap(),
                    }),
                );
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_OBSERVER_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_OBSERVER => {
                self.observer_subscribers
                    .write()
                    .remove(&self.subscription_key(source_domain, msg));
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_OBSERVER_TARGET,
                    })),
                );
            }
            MSG_QUERY_OBSERVER | _ => {
                let msg_id_filter = msg.params.get("message_id").and_then(Value::as_str);
                let target_filter = msg.params.get("target").and_then(Value::as_str);
                let source_filter = msg.params.get("source_domain").and_then(Value::as_str);
                // 上限必须收敛：观察历史本身接近 16MiB 帧上限，无界 limit 会把回复撑爆成传输失败。
                let limit = msg
                    .params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(100)
                    .min(OBSERVER_QUERY_LIMIT_MAX) as usize;

                let all_events = self.observer.snapshot();
                let mut filtered: Vec<ObservationEvent> = all_events
                    .into_iter()
                    .filter(|e| {
                        if let Some(mid) = msg_id_filter {
                            if e.message_id != mid {
                                return false;
                            }
                        }
                        if let Some(tf) = target_filter {
                            if e.target != tf {
                                return false;
                            }
                        }
                        if let Some(sf) = source_filter {
                            if e.source_domain != sf {
                                return false;
                            }
                        }
                        true
                    })
                    .collect();

                if filtered.len() > limit {
                    filtered = filtered.split_off(filtered.len() - limit);
                }

                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(json!({
                        "count": filtered.len(),
                        "events": filtered,
                    })),
                );
            }
        }
    }

    /// Dispatches a process lifecycle management message targeting `kernel.supervisor`.
    fn dispatch_kernel_supervisor(&self, source_domain: &str, seq: u64, msg: &KernelMessage) {
        let _capture = Capture::start(&self.logger);
        if !self.emit_kernel_internal_stages(source_domain, seq, msg) {
            return;
        }

        let sup = match self.supervisor() {
            Some(s) => s,
            None => {
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::ExecutionFailed,
                    Some(json!({
                        "error": "supervisor_unavailable",
                        "reason": "Kernel supervisor component is not attached",
                    })),
                );
                return;
            }
        };

        let target_domain = msg
            .params
            .get("domain")
            .or_else(|| msg.params.get("domain_id"))
            .or_else(|| msg.data.get("domain"))
            .or_else(|| msg.data.get("domain_id"))
            .and_then(Value::as_str);

        let operation = match msg.message_type.as_str() {
            MSG_START_DOMAIN => "start",
            MSG_STOP_DOMAIN => "stop",
            MSG_RESTART_DOMAIN => "restart",
            _ => "update",
        };
        let diagnostics = ProcessDiagnostics::operation(self.logger(), operation, target_domain);
        let failure = |stage, error: &crate::supervisor::SupervisorError| {
            if !diagnostics.has_fault() {
                diagnostics.record_error(stage, error, true);
            }
            diagnostics.receipt(false)
        };

        match msg.message_type.as_str() {
            MSG_START_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record("validation", json!({"message":"domain parameter required"}), true);
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                        return;
                    }
                };

                let spec_val = msg.params.get("spec").or_else(|| msg.data.get("spec"));
                let res = if let Some(sv) = spec_val {
                    match serde_json::from_value::<crate::supervisor::DomainProcessSpec>(sv.clone())
                    {
                        Ok(mut spec) => {
                            spec.domain_id = domain_id.to_string();
                            sup.start_operation(spec, &diagnostics)
                        }
                        Err(_) => {
                            self.complete_kernel_internal_target(
                                source_domain,
                                msg,
                                ContractStatus::ExecutionFailed,
                                Some({
                                    diagnostics.record("validation", json!({"message":"invalid process specification"}), true);
                                    json!({"error":"invalid_spec","reason":"invalid process specification","diagnostics":diagnostics.receipt(false)})
                                }),
                            );
                            return;
                        }
                    }
                } else {
                    sup.respawn_operation(domain_id, &diagnostics)
                };

                match res {
                    Ok(pid) => {
                        let mut data = json!({ "domain_id": domain_id, "pid": pid, "status": "started", "operation_id":diagnostics.id });
                        if spec_val.is_some() && sup.persists_assembly() {
                            data["assembly_status"] = json!("pending");
                        }
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::Completed,
                            Some(data),
                        );
                    }
                    Err(e) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some(json!({ "error": e.assembly_code().unwrap_or("spawn_failed"), "reason": e.to_string(), "diagnostics":failure("start", &e) })),
                        );
                    }
                }
            }
            MSG_STOP_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record("validation", json!({"message":"domain parameter required"}), true);
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                        return;
                    }
                };
                let stopped = sup.stop_operation(domain_id, &diagnostics);
                let mut data =
                    json!({"domain_id":domain_id,"status":"stopped","was_running":stopped,"operation_id":diagnostics.id});
                if diagnostics.has_fault() {
                    data["diagnostics"] = diagnostics.receipt(false);
                }
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::Completed,
                    Some(data),
                );
            }
            MSG_RESTART_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record("validation", json!({"message":"domain parameter required"}), true);
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                        return;
                    }
                };
                match sup.respawn_operation(domain_id, &diagnostics) {
                    Ok(pid) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::Completed,
                            Some(json!({ "domain_id": domain_id, "pid": pid, "status": "restarted", "operation_id":diagnostics.id })),
                        );
                    }
                    Err(e) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some(json!({ "error": e.assembly_code().unwrap_or("restart_failed"), "reason": e.to_string(), "diagnostics":failure("restart", &e) })),
                        );
                    }
                }
            }
            MSG_UPDATE_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record("validation", json!({"message":"domain parameter required"}), true);
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                        return;
                    }
                };

                let spec_val = msg.params.get("spec").or_else(|| msg.data.get("spec"));
                let new_spec = if let Some(sv) = spec_val {
                    match serde_json::from_value::<crate::supervisor::DomainProcessSpec>(sv.clone())
                    {
                        Ok(mut spec) => {
                            spec.domain_id = domain_id.to_string();
                            Some(spec)
                        }
                        Err(_) => {
                            self.complete_kernel_internal_target(
                                source_domain,
                                msg,
                                ContractStatus::ExecutionFailed,
                                Some({
                                    diagnostics.record("validation", json!({"message":"invalid process specification"}), true);
                                    json!({"error":"invalid_spec","reason":"invalid process specification","diagnostics":diagnostics.receipt(false)})
                                }),
                            );
                            return;
                        }
                    }
                } else {
                    None
                };

                let timeout_ms = msg
                    .params
                    .get("timeout_ms")
                    .or_else(|| msg.data.get("timeout_ms"))
                    .and_then(Value::as_u64)
                    .unwrap_or(5000);
                match sup.update_operation(
                    domain_id,
                    new_spec,
                    Duration::from_millis(timeout_ms),
                    &diagnostics,
                ) {
                    Ok(update_res) => {
                        let mut data = json!({
                            "domain_id": update_res.domain_id,
                            "new_pid": update_res.new_pid,
                            "old_pid": update_res.old_pid,
                            "instance_id": update_res.instance_id,
                            "status": update_res.status,
                            "operation_id": diagnostics.id,
                        });
                        if !update_res.association_warnings.is_empty() {
                            data["association_warnings"] = json!(update_res.association_warnings);
                        }
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::Completed,
                            Some(data),
                        );
                    }
                    Err(e) => {
                        self.complete_kernel_internal_target(
                            source_domain,
                            msg,
                            ContractStatus::ExecutionFailed,
                            Some(json!({
                                "domain_id": domain_id,
                                "status": if e.requires_recovery() { "recovery_required" } else { "rolled_back" },
                                "error": e.assembly_code().unwrap_or("update_failed"),
                                "reason": e.to_string(),
                                "diagnostics": failure("update_validation", &e),
                            })),
                        );
                    }
                }
            }
            _ => {
                self.complete_kernel_internal_target(
                    source_domain,
                    msg,
                    ContractStatus::ContractInvalid,
                    Some(json!({
                        "error": "unknown_message_type",
                        "reason": format!("kernel.supervisor does not support {}", msg.message_type),
                    })),
                );
            }
        }
    }

    /// Emits `Sent -> Received -> Started` receipts for kernel built-in targets (`kernel.registry`, `kernel.storage`, `kernel.logger`, etc.).
    fn emit_kernel_internal_stages(
        &self,
        source_domain: &str,
        seq: u64,
        msg: &KernelMessage,
    ) -> bool {
        self.emit_internal_stages(source_domain, seq, msg, "kernel")
    }

    fn emit_internal_stages(
        &self, source_domain: &str, seq: u64, msg: &KernelMessage, reporting_domain: &str,
    ) -> bool {
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        let (sent_rec, created) = self.ledger.record_initial_target_state_locked(
            &msg.message_id,
            &msg.logical_id,
            seq,
            source_domain,
            &msg.target,
            &msg.message_type,
            msg.delivery,
            ContractStatus::Sent,
            None,
        );
        if !created {
            self.send_to_domain_pipe(
                source_domain,
                KernelToDomainFrame::Receipt(sent_rec.to_receipt()),
            );
            return false;
        }
        self.observer.emit(
            source_domain,
            &msg.target,
            &msg.message_id,
            &msg.logical_id,
            seq,
            &msg.message_type,
            ContractStatus::Sent,
            None,
        );
        self.send_to_domain_pipe(
            source_domain,
            KernelToDomainFrame::Receipt(sent_rec.to_receipt()),
        );

        for stage in [ContractStatus::Received, ContractStatus::Started] {
            if let ReceiptTransition::Advanced { receipt, .. } = self.ledger.advance_status_locked(
                reporting_domain,
                &msg.message_id,
                &msg.target,
                stage,
                None,
                "kernel",
                |_| false,
            ) {
                self.observer.emit(
                    source_domain,
                    &msg.target,
                    &msg.message_id,
                    &msg.logical_id,
                    seq,
                    &msg.message_type,
                    receipt.status,
                    receipt.data.clone(),
                );
                let succeeded = receipt.status == stage;
                self.send_to_domain_pipe(source_domain, KernelToDomainFrame::Receipt(receipt));
                if !succeeded {
                    return false;
                }
            }
        }
        true
    }

    fn complete_kernel_internal_target(
        &self,
        source_domain: &str,
        msg: &KernelMessage,
        final_status: ContractStatus,
        data: Option<Value>,
    ) {
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        if let ReceiptTransition::Advanced { receipt, .. } = self.ledger.advance_status_locked(
            "kernel",
            &msg.message_id,
            &msg.target,
            final_status,
            data.clone(),
            "kernel",
            |_| false,
        ) {
            // Query payloads belong to the requester, not a second full result cache.
            let observed_data = if crate::core::protocol::DeliveryPolicy::is_infrastructure_query(
                &msg.target,
                &msg.message_type,
            ) && final_status == ContractStatus::Completed
            {
                data.as_ref().map(|value| {
                    let count = value
                        .get("count")
                        .and_then(Value::as_u64)
                        .unwrap_or_else(|| {
                            ["items", "events", "domains", "handlers", "logs", "progress"]
                                .iter()
                                .find_map(|key| value.get(key).and_then(Value::as_array))
                                .map_or(0, |items| items.len() as u64)
                        });
                    json!({ "count": count })
                })
            } else {
                data
            };
            self.observer.emit(
                source_domain,
                &msg.target,
                &msg.message_id,
                &msg.logical_id,
                receipt.seq,
                &msg.message_type,
                receipt.status,
                if receipt.status == final_status
                    && !self.ledger.has_unpersisted_failure(&receipt.message_id)
                {
                    observed_data
                } else {
                    receipt.data.clone()
                },
            );
            self.send_to_domain_pipe(source_domain, KernelToDomainFrame::Receipt(receipt));
        }
    }

    /// Validates and routes a message targeting a business domain handler (`"<domain>.<handler>"`).
    /// If the target does not exist or is not Active, does NOT send the message and immediately returns `TargetInvalid`.
    fn dispatch_domain_target(
        &self,
        source_domain: &str,
        seq: u64,
        mut msg: KernelMessage,
        accepts_stream: bool,
        operation: Option<&SessionOperation>,
    ) {
        let mut sessions = operation.map(|_| self.sessions.lock());
        if let Some(SessionOperation::Close { session_id }) = operation {
            self.close_session(source_domain, seq, &msg, session_id, sessions.as_deref_mut().unwrap());
            return;
        }
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        let target = msg.target.clone();

        // Snapshot the pipe and contract under the same locks as registration and cutover.
        let route = {
            let domains = self.domains.read();
            let routes = self.routes.read();
            routes.get(&target).and_then(|domain| {
                let entry = domains.get(domain)?;
                let (_, handler) = parse_target_address(&target)?;
                if entry.status != DomainStatus::Active {
                    return None;
                }
                let contract = entry.handlers.get(handler)?.messages.get(&msg.message_type).cloned();
                Some((entry.pipe_tx.clone()?, contract, entry.instance_id))
            })
        };
        let validate = || {
            let Some((pipe, contract, instance)) = route else {
                return Err((ContractStatus::TargetInvalid, json!({
                    "error": "target_not_found_or_inactive", "target": target,
                })));
            };
            let invalid = |code, field, path| (ContractStatus::ContractInvalid,
                handler_contracts::error(code, &target, Some(&msg.message_type), field, path));
            let contract = contract.ok_or_else(|| invalid("unsupported_handler_message_type", "message_type", ""))?;
            if contract.chunk.is_some() && !accepts_stream {
                return Err(invalid("stream_consumer_required", "accepts_stream", ""));
            }
            if contract.session != operation.is_some() {
                return Err(invalid("handler_interaction_mode_mismatch", "interaction_mode", ""));
            }
            for (field, validator, payload) in [
                ("params", &contract.params, &msg.params), ("data", &contract.data, &msg.data),
            ] {
                if let Err(e) = validator.validate(payload) {
                    return Err(invalid("invalid_handler_input", field, &e.schema_path().to_string()));
                }
            }
            let mut context = None;
            let mut opening = None;
            if let Some(operation) = operation {
                let origin = self.ledger.source_instance(&msg.message_id).unwrap_or_default();
                let (execution, _) = parse_target_address(&target).unwrap();
                match operation {
                    SessionOperation::Open => {
                        if !self.domain_events.is_active(source_domain, origin)
                            || !self.domain_events.is_active(execution, instance)
                            || self.domain_instance_id(source_domain) != Some(origin)
                        {
                            return Err(invalid("session_subscription_required", "operation", ""));
                        }
                        let id = uuid::Uuid::new_v4().to_string();
                        context = Some(SessionContext { session_id: id.clone(), opening: true });
                        opening = Some(Session {
                            id,
                            source: Participant { domain: source_domain.into(), generation: origin },
                            execution: Participant { domain: execution.into(), generation: instance },
                            target: target.clone(),
                            opened: false,
                        });
                    }
                    SessionOperation::Call { session_id } => {
                        let session = sessions.as_deref().and_then(|state| state.get(session_id))
                            .filter(|s| s.opened && s.source.generation == origin
                                && s.execution.generation == instance && s.target == target);
                        if session.is_none() {
                            return Err(invalid("session_unavailable", "session_id", ""));
                        }
                        context = Some(SessionContext { session_id: session_id.clone(), opening: false });
                    }
                    SessionOperation::Close { .. } => unreachable!(),
                }
            }
            Ok((pipe, contract, instance, context, opening))
        };
        let (target_pipe, contract, instance, context, opening) = match validate() {
            Ok(route) => route,
            Err((status, error)) => {
                let (rec, created) = self.ledger.record_initial_target_state_locked(
                    &msg.message_id, &msg.logical_id, seq, source_domain, &target,
                    &msg.message_type, msg.delivery, status, Some(error),
                );
                if created || rec.status == ContractStatus::ExecutionFailed {
                    self.observer.emit(
                        source_domain, &target, &msg.message_id, &msg.logical_id, seq,
                        &msg.message_type, rec.status, rec.data.clone(),
                    );
                    self.send_to_domain_pipe(source_domain, KernelToDomainFrame::Receipt(rec.to_receipt()));
                }
                return;
            }
        };

        msg.result_mode = if contract.chunk.is_some() { crate::core::protocol::ResultMode::Stream } else { Default::default() };
        msg.session = context;

        // Reliable admission commits the record and complete envelope in the same transaction.
        let (sent_rec, created) = match target_pipe.accept(
            &self.ledger, &msg, seq, contract, instance,
        ) {
            Ok(result) => result,
            Err(error) => {
                let (mut failed, _) = self.ledger.record_initial_target_state_locked(
                    &msg.message_id,
                    &msg.logical_id,
                    seq,
                    source_domain,
                    &target,
                    &msg.message_type,
                    msg.delivery,
                    ContractStatus::ExecutionFailed,
                    Some(json!({"error":"target_output_unavailable","reason":error.0})),
                );
                if !failed.status.is_terminal() {
                    if let Some((owner, _)) = parse_target_address(&target) {
                        if let ReceiptTransition::Advanced { receipt, .. } =
                            self.ledger.advance_status_locked(
                                owner,
                                &msg.message_id,
                                &target,
                                ContractStatus::ExecutionFailed,
                                Some(json!({"error":"target_output_unavailable","reason":error.0})),
                                "kernel",
                                |_| false,
                            )
                        {
                            failed.status = receipt.status;
                            failed.updated_at = receipt.timestamp;
                            failed.data = receipt.data;
                        }
                    }
                }
                self.observer.emit(
                    source_domain,
                    &target,
                    &msg.message_id,
                    &msg.logical_id,
                    seq,
                    &msg.message_type,
                    failed.status,
                    failed.data.clone(),
                );
                self.send_to_domain_pipe(
                    source_domain,
                    KernelToDomainFrame::Receipt(failed.to_receipt()),
                );
                // The closed outbox already carries the generation's failure. The monitor
                // revokes it outside source/message locks, avoiding A->B / B->A lock cycles.
                return;
            }
        };
        if created && let Some(session) = opening {
            sessions.as_deref_mut().unwrap().insert(session.id.clone(), session);
        }
        if !created {
            self.observer.emit(
                source_domain,
                &target,
                &msg.message_id,
                &msg.logical_id,
                seq,
                &msg.message_type,
                sent_rec.status,
                sent_rec.data.clone(),
            );
            self.send_to_domain_pipe(
                source_domain,
                KernelToDomainFrame::Receipt(sent_rec.to_receipt()),
            );
            return;
        }

        // Emit Stage 1 (`Sent`) receipt to sender and observer.
        self.observer.emit(
            source_domain,
            &target,
            &msg.message_id,
            &msg.logical_id,
            seq,
            &msg.message_type,
            ContractStatus::Sent,
            None,
        );
        self.send_to_domain_pipe(
            source_domain,
            KernelToDomainFrame::Receipt(sent_rec.to_receipt()),
        );
    }

    /// Processes an inbound receipt (`Received`, `Started`, `Completed`, `ExecutionFailed`) reported by `reporting_domain`.
    pub fn handle_inbound_receipt(&self, reporting_domain: &str, inbound: InboundReceipt) {
        let _capture = Capture::start(&self.logger);
        self.handle_inbound_receipt_inner(reporting_domain, None, inbound)
    }
    fn handle_inbound_receipt_inner(
        &self,
        reporting_domain: &str,
        instance: Option<u64>,
        inbound: InboundReceipt,
    ) {
        if let Some(instance) = instance {
            let Some(pipe) = self.pipe_for_instance(reporting_domain, instance) else {
                return;
            };
            if !self
                .ledger
                .accepts_channel(&inbound.message_id, pipe.channel_id())
            {
                return;
            }
        }
        if !inbound.status.is_valid_inbound_receipt() {
            return;
        }

        let Ok(mut session) = self.session_fence(&inbound.message_id) else {
            return;
        };
        let gate = self.ledger.message_gate(&inbound.message_id);
        let _publication = gate.lock();
        self.publish_inbound_receipt_locked(reporting_domain, inbound, session.as_mut(), reporting_domain);
    }

    fn session_fence(&self, message_id: &str) -> Result<Option<LockedSession<'_>>, ()> {
        let Some(context) = self.ledger.session_context(message_id) else {
            return Ok(None);
        };
        let state = self.sessions.lock();
        if !state.contains_key(&context.session_id) {
            return Err(());
        }
        Ok(Some(LockedSession { context, state }))
    }

    fn settle_opening(&self, session: Option<&mut LockedSession<'_>>, status: ContractStatus) {
        if let Some(session) = session
            && session.context.opening && status.is_terminal()
        {
            let id = &session.context.session_id;
            if status == ContractStatus::Completed {
                if let Some(opened) = session.state.get_mut(id) {
                    opened.opened = true;
                    opened.publish(&self.domain_events, "SessionCreated", "opened", "active");
                }
            } else {
                session.state.remove(id);
            }
        }
    }

    fn publish_inbound_receipt_locked(
        &self, reporting_domain: &str, inbound: InboundReceipt, mut session: Option<&mut LockedSession<'_>>, producer: &str,
    ) {
        match self.ledger.advance_status_locked(
            reporting_domain,
            &inbound.message_id,
            &inbound.target,
            inbound.status,
            inbound.data,
            producer,
            |source| {
                self.ledger
                    .source_instance(&inbound.message_id)
                    .and_then(|instance| self.pipe_for_instance(source, instance))
                    .is_some_and(|pipe| pipe.uses_ipc())
            },
        ) {
            ReceiptTransition::Advanced {
                source_domain,
                receipt,
            } => {
                if inbound.status == ContractStatus::Completed
                    && receipt.status.is_terminal() && receipt.status != ContractStatus::Completed
                    && let Some(opening) = session.as_deref_mut().filter(|s| s.context.opening)
                    && let Some(owner) = opening.state.get(&opening.context.session_id)
                {
                    self.publish_message_cancelled(
                        &owner.execution.domain, owner.execution.generation,
                        &source_domain, &receipt, "session_open_not_committed",
                    );
                }
                self.settle_opening(session, receipt.status);
                self.publish_delivery_receipt(&source_domain, receipt);
            }
            ReceiptTransition::DuplicateOrStale
            | ReceiptTransition::UnknownDelivery
            | ReceiptTransition::UnauthorizedTarget => {
                // Absorbed or rejected by kernel idempotency & physical identity guard.
            }
        }
    }

    fn publish_delivery_receipt(&self, source: &str, receipt: MessageReceipt) {
        self.observer.emit(
            source, &receipt.target, &receipt.message_id, &receipt.logical_id,
            receipt.seq, &receipt.message_type, receipt.status, receipt.data.clone(),
        );
        self.send_to_domain_pipe(source, KernelToDomainFrame::Receipt(receipt));
    }

    fn cancel_invocation(&self, domain: &str, instance: u64, seq: u64) {
        if seq == 0 {
            return;
        }
        for id in self.ledger.active_submission_ids(domain, instance, seq) {
            let Ok(mut session) = self.session_fence(&id) else {
                continue;
            };
            let gate = self.ledger.message_gate(&id);
            let _publication = gate.lock();
            self.fail_interaction_locked(&id, Some(instance), "invocation_cancelled", json!({
                "error": "invocation_cancelled", "execution_outcome": "unknown",
            }), session.as_mut());
        }
    }

    fn fail_interaction_locked(
        &self, id: &str, origin: Option<u64>, cause: &'static str, details: Value,
        session: Option<&mut LockedSession<'_>>,
    ) {
        if let Some(cancelled) = self.ledger.cancel_interaction_locked(id, origin, cause, details) {
            self.settle_opening(session, cancelled.receipt.status);
            self.finish_cancellation(cancelled);
        }
    }

    fn close_session(&self, source: &str, seq: u64, msg: &KernelMessage, id: &str, sessions: &mut Sessions) {
        let Some((owner, _)) = parse_target_address(&msg.target) else {
            self.reject_session_close(source, seq, msg, "invalid_session_target");
            return;
        };
        let origin = self.ledger.source_instance(&msg.message_id);
        if sessions.get(id).is_some_and(|session| {
            Some(session.source.generation) != origin || msg.target != session.target
        }) {
            self.reject_session_close(source, seq, msg, "session_unavailable");
            return;
        }
        if !self.emit_internal_stages(source, seq, msg, owner) {
            return;
        }
        let closed = if let Some(session) = sessions.remove(id) {
            self.publish_session_destroyed(&session, "closed");
            self.cancel_sessions_deliveries(std::slice::from_ref(&session.id), "closed");
            true
        } else {
            false
        };
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        self.publish_inbound_receipt_locked(owner, InboundReceipt {
            message_id: msg.message_id.clone(),
            target: msg.target.clone(),
            status: ContractStatus::Completed,
            data: Some(json!({"closed": closed})),
        }, None, "kernel");
    }

    fn reject_session_close(&self, source: &str, seq: u64, msg: &KernelMessage, reason: &str) {
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        let (record, _) = self.ledger.record_initial_target_state_locked(
            &msg.message_id, &msg.logical_id, seq, source, &msg.target, &msg.message_type,
            msg.delivery, ContractStatus::ContractInvalid, Some(json!({"error": reason})),
        );
        self.publish_delivery_receipt(source, record.to_receipt());
    }

    fn publish_session_destroyed(&self, session: &Session, cause: &'static str) {
        if session.opened {
            session.publish(&self.domain_events, "SessionDestroyed", cause, "destroyed");
        }
    }

    fn invalidate_generation_sessions(
        &self, sessions: &mut Sessions, generation: u64, cause: &'static str,
    ) -> Vec<String> {
        let mut invalidated = Vec::new();
        sessions.retain(|id, session| {
            if session.includes(generation) {
                self.publish_session_destroyed(session, cause);
                invalidated.push(id.clone());
                false
            } else {
                true
            }
        });
        invalidated
    }

    fn cancel_sessions_deliveries(&self, ids: &[String], cause: &'static str) {
        if ids.is_empty() {
            return;
        }
        let ids: HashSet<_> = ids.iter().map(String::as_str).collect();
        for (message_id, id) in self.ledger.session_deliveries(&ids) {
            let gate = self.ledger.message_gate(&message_id);
            let _publication = gate.lock();
            self.fail_interaction_locked(&message_id, None, cause, json!({
                "error": "session_destroyed", "cause": cause, "session_id": id,
                "execution_outcome": "unknown",
            }), None);
        }
    }

    pub(crate) fn delivery_is_live(&self, frame: &KernelToDomainFrame) -> bool {
        match frame {
            KernelToDomainFrame::Deliver(message) => {
                if let Some(session) = &message.session {
                    let sessions = self.sessions.lock();
                    sessions.contains_key(&session.session_id)
                        && self.ledger.session_context(&message.message_id).is_some()
                } else {
                    message.result_mode != crate::core::protocol::ResultMode::Stream
                        || self.ledger.stream_is_live(&message.message_id)
                }
            }
            KernelToDomainFrame::StreamChunk(result) => self.ledger.stream_is_live(&result.chunk.position.message_id),
            KernelToDomainFrame::StreamCredit(position) => self.ledger.stream_is_live(&position.message_id),
            _ => true,
        }
    }

    fn finish_cancellation(&self, cancelled: CancelledDelivery) {
        let receipt = cancelled.receipt;
        if let Some((target, _)) = parse_target_address(&receipt.target) {
            if let Some(pipe) = self.pipe_for_instance(target, cancelled.target_instance) {
                if receipt.policy != DeliveryPolicy::Durable
                    && let Err(error) = pipe.discard_transient_delivery(cancelled.channel_seq)
                {
                    pipe.fail(&error.0);
                }
                if cancelled.streaming
                    && let Err(error) = pipe.send(KernelToDomainFrame::CancelInvocation {
                        message_id: receipt.message_id.clone(),
                        cause: cancelled.cause.into(),
                    })
                {
                    pipe.fail(&error.0);
                }
            }
            if cancelled.session {
                self.publish_message_cancelled(
                    target, cancelled.target_instance, &cancelled.source, &receipt, cancelled.cause,
                );
            }
        }
        self.publish_delivery_receipt(&cancelled.source, receipt);
    }

    fn publish_message_cancelled(
        &self, target: &str, instance: u64, source: &str, receipt: &MessageReceipt, cause: &'static str,
    ) {
        self.domain_events.publish(&[(target, instance)], crate::services::events::Fact {
            event_type: "MessageCancelled",
            cause,
            object: crate::services::events::ObjectState {
                object_type: "message",
                id: json!(receipt.message_id),
                state: json!({"source_domain": source, "target": receipt.target, "status": receipt.status}),
            },
        });
    }
    fn handle_stream_chunk(&self, domain: &str, generation: u64, chunk: StreamChunk) {
        let Some(sender) = self.pipe_for_instance(domain, generation) else {
            return;
        };
        let Ok(mut session) = self.session_fence(&chunk.position.message_id) else {
            return;
        };
        let gate = self.ledger.message_gate(&chunk.position.message_id);
        let _publication = gate.lock();
        let Some(transition) = self.ledger.accept_stream_chunk_locked(sender.channel_id(), &chunk) else {
            return;
        };
        let (source, source_instance, seq) = match transition {
            StreamChunkTransition::Invalid(receipt) => {
                self.fail_interaction_locked(
                    &receipt.message_id, None, "stream_chunk_rejected",
                    receipt.data.unwrap_or(Value::Null), session.as_mut(),
                );
                return;
            }
            StreamChunkTransition::Forward { source, source_instance, seq } => {
                (source, source_instance, seq)
            }
        };
        let message_id = chunk.position.message_id.clone();
        let failure = if let Some(pipe) = self.pipe_for_instance(&source, source_instance) {
            pipe.send_stream_result(StreamResult { chunk, seq }).err().map(|error| match error {
                StreamQueueError::Oversized(bytes) => json!({
                    "error": "response_too_large", "actual_bytes": bytes, "limit_bytes": MAX_IPC_FRAME
                }),
                StreamQueueError::Queue(error) => {
                    json!({"error": "stream_output_unavailable", "reason": error.0})
                }
            })
        } else {
            Some(json!({"error": "stream_source_disconnected"}))
        };
        if let Some(data) = failure {
            self.fail_interaction_locked(&message_id, None, "stream_delivery_failed", data, session.as_mut());
        }
    }

    fn handle_stream_credit(&self, domain: &str, generation: u64, position: StreamPosition) {
        let Ok(mut session) = self.session_fence(&position.message_id) else {
            return;
        };
        let gate = self.ledger.message_gate(&position.message_id);
        let _publication = gate.lock();
        let Some((target, target_instance)) = self.ledger.release_stream_credit_locked(
            domain, generation, &position,
        ) else {
            return;
        };
        let Some((owner, _)) = parse_target_address(&target) else {
            return;
        };
        let message_id = position.message_id.clone();
        let frame = KernelToDomainFrame::StreamCredit(position);
        let result = self.pipe_for_instance(owner, target_instance)
            .ok_or_else(|| "stream target disconnected".to_owned())
            .and_then(|pipe| pipe.send(frame).map_err(|error| error.0));
        if let Err(reason) = result {
            self.fail_interaction_locked(&message_id, None, "stream_target_disconnected", json!({
                "error": "stream_target_disconnected", "reason": reason,
            }), session.as_mut());
        }
    }

    /// Atomically revokes a faulted/stopped domain's routes and fails all in-flight deliveries targeting it,
    /// without checking generation `instance_id`.
    pub fn mark_domain_faulted(&self, domain_id: &str, reason: &str) -> bool {
        self.mark_domain_faulted_for_instance(domain_id, None, reason)
    }

    /// Atomically revokes a faulted/stopped domain's routes ONLY IF `expected_instance_id` (when provided)
    /// matches the currently active generation `instance_id` of `domain_id`.
    /// Prevents a stale reader thread from an old process generation from revoking a newly respawned domain's routes.
    pub fn mark_domain_faulted_for_instance(
        &self,
        domain_id: &str,
        expected_instance_id: Option<u64>,
        reason: &str,
    ) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();
        self.mark_domain_faulted_locked(domain_id, expected_instance_id, reason)
    }
    pub(crate) fn record_spawn_failure(&self, domain_id: &str, reason: &str) {
        let gate = self.domain_gate(domain_id);
        let _guard = gate.lock();
        let mut domains = self.domains.write();
        let entry = domains
            .entry(domain_id.into())
            .or_insert_with(|| DomainEntry {
                instance_id: 0,
                status: DomainStatus::Faulted,
                pipe_tx: None,
                handlers: HashMap::new(),
                candidate: None,
                draining: Vec::new(),
                association_declaration: None,
                association_predecessor_pending: false,
                rolling_observation: None,
            });
        entry.status = DomainStatus::Faulted;
        entry.rolling_observation = None;
        self.observer.record_domain_state(
            domain_id,
            entry.instance_id,
            DomainStatus::Faulted,
            Some(reason),
        );
    }
    pub(crate) fn mark_domain_stopped_for_instance(
        &self,
        domain_id: &str,
        generation: Option<u64>,
        reason: &str,
    ) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _guard = gate.lock();
        self.mark_domain_disconnected_locked(domain_id, generation, reason, DomainStatus::Stopped)
    }
    /// Unloads a detached domain from runtime registries (`domains`, `routes`, subscriptions,
    /// and observer state snapshots). `next_instance_id` remains globally monotonic so any
    /// future re-attach receives a strictly newer generation.
    pub(crate) fn remove_domain(&self, domain_id: &str) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain_id);
        let _guard = gate.lock();
        let removed_entry = {
            let mut domains = self.domains.write();
            let mut routes = self.routes.write();
            if let Some(mut entry) = domains.remove(domain_id) {
                entry.rolling_observation = None;
                for h in entry.handlers.keys() {
                    routes.remove(&format!("{domain_id}.{h}"));
                }
                if let Some(candidate) = &entry.candidate {
                    for h in candidate.handlers.keys() {
                        routes.remove(&format!("{domain_id}.{h}"));
                    }
                }
                Some(entry)
            } else {
                None
            }
        };
        let observer_removed = self.observer.remove_domain_state(domain_id);
        let Some(entry) = removed_entry else {
            return observer_removed;
        };
        self.remove_subscriptions(domain_id, entry.instance_id);
        self.ledger.retire_execution_scopes(entry.instance_id);
        if let Some(tx) = entry.pipe_tx {
            tx.close();
        }
        if let Some(candidate) = entry.candidate {
            self.remove_subscriptions(domain_id, candidate.instance_id);
            candidate.pipe_tx.close();
        }
        for draining in entry.draining {
            self.ledger.retire_execution_scopes(draining.instance_id);
            self.remove_subscriptions(domain_id, draining.instance_id);
            draining.pipe_tx.close();
        }
        true
    }
    fn mark_domain_faulted_locked(
        &self,
        domain_id: &str,
        expected_instance_id: Option<u64>,
        reason: &str,
    ) -> bool {
        self.mark_domain_disconnected_locked(
            domain_id,
            expected_instance_id,
            reason,
            DomainStatus::Faulted,
        )
    }
    fn mark_domain_disconnected_locked(
        &self,
        domain_id: &str,
        expected_instance_id: Option<u64>,
        reason: &str,
        final_status: DomainStatus,
    ) -> bool {
        let mut sessions = self.sessions.lock();
        if let Some(expected) = expected_instance_id {
            let inactive = {
                let mut domains = self.domains.write();
                domains.get_mut(domain_id).and_then(|entry| {
                    if entry.instance_id == expected {
                        return None;
                    }
                    if entry
                        .candidate
                        .as_ref()
                        .is_some_and(|c| c.instance_id == expected)
                    {
                        entry.candidate.take().map(|c| c.pipe_tx)
                    } else {
                        entry
                            .draining
                            .iter()
                            .position(|d| d.instance_id == expected)
                            .map(|i| entry.draining.remove(i).pipe_tx)
                    }
                })
            };
            if let Some(pipe) = inactive {
                drop(sessions);
                pipe.close();
                self.ledger.retire_execution_scopes(expected);
                self.remove_subscriptions(domain_id, expected);
                for (source, receipt) in
                    self.ledger
                        .fail_inflight_for_generation(domain_id, expected, pipe.channel_id(), reason,
                            |cancelled| self.finish_cancellation(cancelled))
                {
                    self.observer.emit(
                        &source,
                        &receipt.target,
                        &receipt.message_id,
                        &receipt.logical_id,
                        receipt.seq,
                        &receipt.message_type,
                        receipt.status,
                        receipt.data.clone(),
                    );
                    self.send_to_domain_pipe(&source, KernelToDomainFrame::Receipt(receipt));
                }
                self.ledger
                    .clear_session_dedup_for_domain(&format!("{domain_id}#{expected}"));
                return true;
            }
        }
        let old_pipe;
        let generation;
        let invalidated;
        {
            let mut domains = self.domains.write();
            let mut routes = self.routes.write();
            let Some(entry) = domains.get_mut(domain_id) else {
                return false;
            };
            if let Some(expected_id) = expected_instance_id
                && entry.instance_id != expected_id
            {
                // Stale fault notification from an older process instance; ignore safely.
                return false;
            }
            if entry.status == DomainStatus::Stopped && final_status == DomainStatus::Faulted {
                return true;
            }
            generation = entry.instance_id;
            invalidated = self.invalidate_generation_sessions(
                &mut sessions, generation, "generation_disconnected",
            );
            eprintln!(
                "kernel domain {domain_id} generation {} disconnected: {reason}",
                entry.instance_id
            );
            entry.status = final_status;
            entry.rolling_observation = None;
            self.observer
                .record_domain_state(domain_id, generation, final_status, Some(reason));
            old_pipe = entry.pipe_tx.take();

            for h in entry.handlers.keys() {
                routes.remove(&format!("{domain_id}.{h}"));
            }
            entry.handlers.clear();
        }

        self.cancel_sessions_deliveries(&invalidated, "generation_disconnected");
        drop(sessions);
        self.remove_subscriptions(domain_id, generation);
        self.ledger.retire_execution_scopes(generation);

        let failed_deliveries = if let Some(tx) = old_pipe {
            tx.close();
            self.ledger
                .fail_inflight_for_generation(domain_id, generation, tx.channel_id(), reason,
                    |cancelled| self.finish_cancellation(cancelled))
        } else {
            Vec::new()
        };
        for (source_domain, receipt) in failed_deliveries {
            self.observer.emit(
                &source_domain,
                &receipt.target,
                &receipt.message_id,
                &receipt.logical_id,
                receipt.seq,
                &receipt.message_type,
                receipt.status,
                receipt.data.clone(),
            );
            self.send_to_domain_pipe(&source_domain, KernelToDomainFrame::Receipt(receipt));
        }
        self.ledger
            .clear_session_dedup_for_domain(&format!("{domain_id}#{generation}"));
        true
    }

    pub(crate) fn failed_output_queues(&self) -> Vec<(String, u64, String)> {
        let pipes: Vec<_> = self
            .domains
            .read()
            .iter()
            .filter_map(|(id, entry)| {
                entry
                    .pipe_tx
                    .as_ref()
                    .map(|tx| (id.clone(), entry.instance_id, tx.clone()))
            })
            .collect();
        pipes
            .into_iter()
            .filter_map(|(id, generation, tx)| tx.failure().map(|reason| (id, generation, reason)))
            .collect()
    }

    fn subscription_key(&self, domain: &str, msg: &KernelMessage) -> String {
        format!(
            "{domain}#{}",
            self.ledger.source_instance(&msg.message_id).unwrap_or(0)
        )
    }
    fn remove_subscriptions(&self, domain: &str, generation: u64) {
        self.domain_events.unsubscribe(domain, generation);
        let key = format!("{domain}#{generation}");
        self.log_subscribers.write().remove(&key);
        self.telemetry_subscribers.write().remove(&key);
        self.notify_subscribers.write().remove(&key);
        self.observer_subscribers.write().remove(&key);
    }
    fn pipe_for_instance(&self, domain: &str, instance: u64) -> Option<PipeSender> {
        self.domains.read().get(domain).and_then(|entry| {
            if entry.instance_id == instance {
                entry.pipe_tx.clone()
            } else if let Some(candidate) = entry
                .candidate
                .as_ref()
                .filter(|c| c.instance_id == instance)
            {
                Some(candidate.pipe_tx.clone())
            } else {
                entry
                    .draining
                    .iter()
                    .find(|d| d.instance_id == instance)
                    .map(|d| d.pipe_tx.clone())
            }
        })
    }
    fn send_to_instance(&self, domain: &str, instance: Option<u64>, frame: KernelToDomainFrame) {
        let failure = matches!(&frame, KernelToDomainFrame::Receipt(r) if self.ledger.has_unpersisted_failure(&r.message_id));
        self.send_to_instance_inner(domain, instance, frame, failure);
    }
    fn send_to_instance_inner(
        &self,
        domain: &str,
        instance: Option<u64>,
        frame: KernelToDomainFrame,
        unpersisted: bool,
    ) {
        let pipe = match instance {
            Some(id) if id > 0 => self.pipe_for_instance(domain, id),
            _ => self
                .domains
                .read()
                .get(domain)
                .and_then(|e| e.pipe_tx.clone()),
        };
        if let Some(tx) = pipe {
            // Enqueue failures close this generation's outbox and retain its failure reason.
            // The supervisor converges it outside publication/domain locks; do not fault
            // synchronously here (that would recursively publish under the same locks).
            let _ = if unpersisted {
                tx.send_unpersisted_failure(frame)
            } else {
                tx.send(frame)
            };
        }
    }
    fn send_to_domain_pipe(&self, domain_id: &str, frame: KernelToDomainFrame) {
        let origin = match &frame {
            KernelToDomainFrame::Receipt(r) => self.ledger.source_instance(&r.message_id),
            _ => None,
        };
        let terminal = match &frame {
            KernelToDomainFrame::Receipt(r) if r.status.is_terminal() => Some(r.clone()),
            _ => None,
        };
        self.send_to_instance(domain_id, origin, frame);
        if let Some(receipt) = terminal {
            // Publication retires live routing identity, not the committed Durable result.
            // Failed persistence keeps its live failure identity while the source is alive.
            // A failed/missing old pipe must never turn into mail for a new generation.
            self.ledger.finish_publication(&receipt);
        }
    }
}

impl Drop for KernelRouter {
    fn drop(&mut self) {
        self.stop_log_pump.store(true, Ordering::SeqCst);
        if let Some(handle) = self.log_pump_handle.lock().take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.observer_pump_handle.lock().take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod control_generation_tests {
    use super::*;

    #[test]
    fn old_control_completion_cannot_enter_replacement_pipe() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let old = kernel.attach_domain("controller");
        let (_, ids, _) = kernel
            .ledger()
            .allocate_submission("controller-session", 2, 1);
        let old_id = ids[0].clone();
        kernel.ledger().bind_origin(&ids, old.instance_id());
        let replacement = kernel.attach_domain("controller");
        let receipt = MessageReceipt {
            logical_id: "logical-old".into(),
            message_id: old_id,
            seq: 2,
            target: KERNEL_SUPERVISOR_TARGET.into(),
            message_type: MSG_RESTART_DOMAIN.into(),
            policy: DeliveryPolicy::Durable,
            status: ContractStatus::Completed,
            data: Some(json!({"status":"restarted"})),
            timestamp: now_millis(),
        };
        kernel
            .router()
            .send_to_domain_pipe("controller", KernelToDomainFrame::Receipt(receipt.clone()));
        assert!(replacement.drain_frames().is_empty());
        let mut current = receipt;
        current.message_id = "current-control".into();
        kernel
            .router()
            .send_to_domain_pipe("controller", KernelToDomainFrame::Receipt(current));
        assert_eq!(replacement.drain_frames().len(), 1);
    }
}
#[cfg(test)]
mod generation_acceptance_tests {
    use super::*;
    fn register(router: &KernelRouter, generation: u64, name: &str) -> Vec<String> {
        router
            .handle_frame_for_instance(
                "worker",
                generation,
                DomainToKernelFrame::Send(OutboundMessage {
                    context: serde_json::Value::Null,
                    session: None,
                    accepts_stream: false,
                    seq: 1,
                    targets: vec![KERNEL_REGISTRY_TARGET.into()],
                    message_type: MSG_REGISTER_HANDLERS.into(),
                    delivery: None,
                    params: json!({"handlers":[crate::handler_fixture::handler(name, &["Durable"])]}),
                    data: json!({}),
                }),
            )
            .unwrap()
    }

    #[test]
    fn ready_declarations_stage_while_the_frame_gate_is_held() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let old = k.attach_domain("worker");
        let old_generation = old.instance_id();
        let router = k.router();
        let (tx, _rx) = crate::services::outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let candidate = router.attach_candidate_pipe("worker", tx);
        register(router, candidate, "new");

        let gate = router.domain_gate("worker");
        let blocked_frame = gate.lock();
        let (done, staged) = std::sync::mpsc::channel();
        let ready = std::thread::scope(|scope| {
            scope.spawn(move || {
                let declaration = json!([{"group_id":"values","members":[
                    {"domain":"worker","record_id":"row","path":"/value"},
                    {"domain":"peer","record_id":"row","path":"/value"}
                ]}]);
                let initial = router.stage_association_declaration("worker", old_generation, None);
                let candidate_result =
                    router.stage_association_declaration("worker", candidate, Some(&declaration));
                let domains = router.domains.read();
                let saved = domains["worker"]
                    .candidate
                    .as_ref()
                    .unwrap()
                    .association_declaration
                    .clone();
                let _ = done.send((initial, candidate_result, saved));
            });
            let result = staged.recv_timeout(std::time::Duration::from_secs(2));
            drop(blocked_frame);
            result
        });
        let (initial, candidate_result, saved) = ready.expect("Ready staging waited on an in-flight frame");
        assert!(initial.is_some());
        assert!(candidate_result.is_none(), "candidate consent cannot publish before handoff");
        let adopted = router.commit_candidate_declaration("worker", candidate).unwrap();
        assert!(Arc::ptr_eq(&saved.unwrap(), &adopted));
    }

    #[test]
    fn candidate_sequence_registration_and_receipts_are_isolated_from_old_generation() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let old = k.attach_domain("worker");
        old.register_handlers(&[crate::handler_fixture::handler("old", &["Durable"])]);
        old.drain_frames();
        let sender = k.attach_domain("sender");
        let pending = sender.send_one(
            vec!["worker.old".into()],
            "Durable",
            json!({}),
            json!({"owner":"old"}),
        );
        old.drain_frames();
        sender.drain_frames();
        let (tx, rx) = crate::services::outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let candidate = k.router().attach_candidate_pipe("worker", tx);
        let ids = register(k.router(), candidate, "new");
        assert!(k.router().is_candidate_ready("worker", candidate));
        assert_eq!(k.router().active_routes(), vec!["worker.old"]);
        let mut candidate_completed = false;
        while let Ok(frame) = rx.try_recv() {
            if let KernelToDomainFrame::Receipt(r) = frame {
                if r.message_id == ids[0] && r.status == ContractStatus::Completed {
                    candidate_completed = true;
                }
            }
            rx.acknowledge().unwrap();
        }
        assert!(
            candidate_completed,
            "candidate registration collided with old seq=1"
        );
        assert!(
            old.drain_frames().is_empty(),
            "candidate reply leaked to old pipe"
        );
        assert!(k.router().commit_candidate("worker", candidate));
        let current = sender.send_one(
            vec!["worker.new".into()],
            "Durable",
            json!({}),
            json!({"owner":"new"}),
        );
        sender.drain_frames();
        old.report_receipt(
            &current,
            "worker.new",
            ContractStatus::Completed,
            Some(json!({"wrong":true})),
        );
        assert_eq!(
            k.ledger()
                .get_record(&current, "worker.new")
                .unwrap()
                .status,
            ContractStatus::Sent,
            "draining old generation claimed new generation's message"
        );
        k.router()
            .cleanup_draining_instance("worker", old.instance_id());
        assert_eq!(
            k.ledger()
                .get_record(&pending, "worker.old")
                .unwrap()
                .status,
            ContractStatus::ExecutionFailed
        );
        assert_eq!(
            k.ledger()
                .get_record(&current, "worker.new")
                .unwrap()
                .status,
            ContractStatus::Sent,
            "old generation cleanup failed new work"
        );
        k.router().handle_frame_for_instance(
            "worker",
            candidate,
            DomainToKernelFrame::Receipt(InboundReceipt {
                message_id: current.clone(),
                target: "worker.new".into(),
                status: ContractStatus::Completed,
                data: Some(json!({"right":true})),
            }),
        );
        assert_eq!(
            k.ledger().get_record(&current, "worker.new").unwrap().data,
            Some(json!({"right":true}))
        );
    }
    #[test]
    fn candidate_eof_removes_candidate_readiness_without_revoking_active_routes() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let old = k.attach_domain("worker");
        old.register_handlers(&[crate::handler_fixture::handler("old", &["Durable"])]);
        old.drain_frames();
        let (tx, _rx) = crate::services::outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let candidate = k.router().attach_candidate_pipe("worker", tx);
        register(k.router(), candidate, "new");
        assert!(k.router().is_candidate_ready("worker", candidate));
        assert!(k.router().mark_domain_faulted_for_instance(
            "worker",
            Some(candidate),
            "candidate IPC EOF"
        ));
        assert!(!k.router().is_candidate_ready("worker", candidate));
        assert_eq!(
            k.router().domain_status("worker"),
            Some(DomainStatus::Active)
        );
        assert_eq!(k.router().active_routes(), vec!["worker.old"]);
    }
}

#[cfg(test)]
mod receipt_publication_failure_tests {
    use super::*;
    #[test]
    fn failed_unpersisted_terminal_send_retains_live_failure_identity() {
        let k = crate::AtelierKernel::new_in_memory().unwrap();
        let sender = k.attach_domain("sender");
        let worker = k.attach_domain("worker");
        worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]);
        worker.drain_frames();
        let id = sender.send_one(vec!["worker.run".into()], "Durable", json!({}), json!({}));
        worker.drain_frames();
        sender.drain_frames();
        k.ledger().bind_origin(&[id.clone()], u64::MAX / 2);
        k.ledger().db_conn.as_ref().unwrap().lock().execute_batch(
            "CREATE TRIGGER reject_terminal BEFORE INSERT ON audit BEGIN SELECT RAISE(FAIL,'injected terminal write failure'); END;"
        ).unwrap();
        worker.report_receipt(
            &id,
            "worker.run",
            ContractStatus::Completed,
            Some(json!({"not_committed":true})),
        );
        assert!(sender.drain_frames().is_empty());
        assert!(
            k.ledger().source_instance(&id).is_some(),
            "unpersisted failure needs live identity for replay"
        );
        let receipt = k.ledger().receipts_for_message(&id).pop().unwrap();
        assert_eq!(receipt.status, ContractStatus::ExecutionFailed);
        assert_eq!(receipt.data.unwrap()["persisted"], false);
        assert_eq!(
            k.ledger().get_persisted_record(&id).unwrap().status,
            ContractStatus::Sent
        );
    }
}

#[cfg(test)]
#[path = "../tests/cases/lifecycle/association_publication.rs"]
mod association_publication_tests;
