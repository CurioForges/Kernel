use crate::services::logs::causal::{self, Capture, Node, Parent};
use crate::diag::process_diagnostics::ProcessDiagnostics;
use crate::core::packet::{Payload, Request};
mod sessions;
use sessions::{Participant, Session, Sessions};
use crate::services::outbox::PipeSender;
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
use crate::services::logs::logging::KernelLogHub;
use crate::core::protocol::LogRecord;
use crate::services::objects::ObjectHub;
use crate::services::observer::KernelObserver;
use crate::services::events::DomainEvents;
use crate::core::protocol::{
    ContractStatus, DeliveryPolicy, DomainStatus, DomainToKernelFrame, HandlerDescriptor,
    InboundReceipt, KERNEL_LOGGER_TARGET, KERNEL_NOTIFY_TARGET, KERNEL_OBSERVER_TARGET,
    KERNEL_TELEMETRY_TARGET, KernelMessage, KernelToDomainFrame, MSG_SYSTEM_LOG_EVENT,
    MSG_SYSTEM_OBSERVER_EVENT, MessageReceipt, OutboundMessage, SessionContext, SessionOperation,
    StreamChunk, StreamPosition,
    StreamResult, now_millis, parse_target_address, routed_target,
};
#[cfg(test)]
use crate::core::protocol::{KERNEL_REGISTRY_TARGET, KERNEL_SUPERVISOR_TARGET, MSG_REGISTER_HANDLERS, MSG_RESTART_DOMAIN};
use crate::services::storage::{DomainStorageEngine, StorageError};
use crate::services::storage::associations::PreparedAssociationDeclaration;

struct ControlPermit {
    count: Arc<AtomicUsize>,
}

#[derive(Default)]
struct DomainGates {
    ingress: Arc<Mutex<()>>,
    association_generation: Arc<Mutex<()>>,
    registration_publication: Arc<Mutex<()>>,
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
    on_registered: Option<Arc<dyn Fn() + Send + Sync>>,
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
    domain_gates: RwLock<HashMap<String, Arc<DomainGates>>>,
    domains: Arc<RwLock<HashMap<String, DomainEntry>>>,
    /// `<domain>.<handler> -> domain` lookup table.
    routes: RwLock<HashMap<String, String>>,
    observer: Arc<KernelObserver>,
    storage: Arc<DomainStorageEngine>,
    logger: Arc<KernelLogHub>,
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
        _object_hub: Arc<Mutex<ObjectHub>>,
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

        let obs_rx = observer.subscribe_encoded();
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
                            let (sent_total, terminal_total) = counters_worker.counters();
                            let raw = event.projection(json!({
                                "kernel_instance": counters_worker.instance_id(),
                                "sent_total": sent_total,
                                "terminal_total": terminal_total,
                                "emitted_total": state_observer.emitted_total(),
                                "dropped_total": state_observer.dropped_total(),
                            }));
                            let event = event.event;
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
                                        data: Value::Null,
                                    };
                                    let frame = KernelToDomainFrame::Deliver(msg);
                                    // Enqueue failures close this generation's outbox and retain its failure reason.
                                    // The supervisor converges it outside publication/domain locks; do not fault
                                    // synchronously here (that would recursively publish under the same locks).
                                    if tx.send_payload(frame, false, Some(raw.clone())).is_err() {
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
        let gates: Vec<_> = self.domain_gates.read().values().map(|gates| gates.ingress.clone()).collect();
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
        self.gates_for_domain(domain_id).ingress.clone()
    }

    pub(crate) fn association_generation_gate(&self, domain_id: &str) -> Arc<Mutex<()>> {
        self.gates_for_domain(domain_id).association_generation.clone()
    }

    pub(crate) fn registration_publication_gate(&self, domain_id: &str) -> Arc<Mutex<()>> {
        self.gates_for_domain(domain_id).registration_publication.clone()
    }

    fn gates_for_domain(&self, domain_id: &str) -> Arc<DomainGates> {
        if let Some(gate) = self.domain_gates.read().get(domain_id) {
            return Arc::clone(gate);
        }
        let mut gates = self.domain_gates.write();
        Arc::clone(
            gates
                .entry(domain_id.to_string())
                .or_default(),
        )
    }

    /// Attaches a physical pipe channel (`Kernel -> Domain`) for `domain_id` and returns
    /// the newly assigned process/pipe generation `instance_id`.
    ///
    /// Acquires the per-domain serialization gate so a domain replacement can NEVER interleave
    /// mid-execution of an old instance's `handle_raw_pipe_line_for_instance`.
    pub fn attach_domain_pipe(&self, domain_id: &str, pipe_tx: PipeSender) -> u64 {
        if domain_id == crate::core::protocol::KERNEL_DOMAIN_ID {
            pipe_tx.close();
            return 0;
        }
        self.attach_domain_pipe_inner(domain_id, pipe_tx)
    }

    pub(crate) fn attach_builtin_pipe(&self, pipe: PipeSender) -> u64 {
        self.attach_domain_pipe_inner(crate::core::protocol::KERNEL_DOMAIN_ID, pipe)
    }

    fn attach_domain_pipe_inner(&self, domain_id: &str, pipe_tx: PipeSender) -> u64 {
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

        let associations = self.association_generation_gate(domain_id);
        let _association = associations.lock();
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
        if domain_id == crate::core::protocol::KERNEL_DOMAIN_ID {
            pipe_tx.close();
            return 0;
        }
        let gate = self.domain_gate(domain_id);
        let _domain_guard = gate.lock();
        let associations = self.association_generation_gate(domain_id);
        let _association = associations.lock();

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
            on_registered: None,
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
        let generation_gate = self.association_generation_gate(domain);
        let _association = generation_gate.lock();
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
        let generation_gate = self.association_generation_gate(domain);
        let _association = generation_gate.lock();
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
        let associations = self.association_generation_gate(domain);
        let _association = associations.lock();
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

    fn admission_open(&self) -> bool {
        // Share the supervisor's existing signal, never temporarily own the supervisor
        // while holding an input gate (its last Arc could otherwise run Drop recursively).
        self.supervisor
            .read()
            .as_ref()
            .is_none_or(|(_, closing)| !closing.load(Ordering::Acquire))
    }

    /// Returns the current active generation `instance_id` for `domain_id`, if attached.
    pub fn domain_instance_id(&self, domain_id: &str) -> Option<u64> {
        self.domains.read().get(domain_id).map(|d| d.instance_id)
    }

    /// Returns the current lifecycle status of `domain_id`.
    pub fn domain_status(&self, domain_id: &str) -> Option<DomainStatus> {
        self.domains.read().get(domain_id).map(|d| d.status)
    }

    /// Returns currently active application routes for startup and control clients.
    pub fn active_routes(&self) -> Vec<String> {
        let mut list: Vec<String> = self.routes.read().iter()
            .filter(|(_, domain)| domain.as_str() != crate::core::protocol::KERNEL_DOMAIN_ID)
            .map(|(target, _)| target.clone()).collect();
        list.sort();
        list
    }

    fn sorted_domain_routes(domain: &str, entry: &DomainEntry) -> Vec<String> {
        let mut routes: Vec<_> = entry.handlers.keys().map(|h| format!("{domain}.{h}")).collect();
        routes.sort();
        routes
    }

    pub(crate) fn domain_ids(&self) -> Vec<String> {
        self.domains.read().keys().cloned().collect()
    }

    pub(crate) fn domain_handler_details(&self, domain: &str) -> Option<(DomainStatus, u64, HashMap<String, String>)> {
        let domains = self.domains.read();
        let entry = domains.get(domain)?;
        let handlers = entry.handlers.iter().map(|(name, contract)| {
            (name.clone(), handler_discovery::purpose(&contract.definition).to_owned())
        }).collect();
        Some((entry.status, entry.instance_id, handlers))
    }

    pub(crate) fn association_write_context(&self, domain: &str, instance_id: u64) -> (bool, Option<Arc<PreparedAssociationDeclaration>>) {
        self.domains.read().get(domain)
            .map(|entry| {
                if let Some(candidate) = entry.candidate.as_ref().filter(|c| c.instance_id == instance_id) {
                    (false, candidate.association_declaration.clone())
                } else {
                    (entry.instance_id == instance_id && entry.pipe_tx.is_some(), entry.association_declaration.clone())
                }
            }).unwrap_or_default()
    }

    pub(crate) fn subscriber_pipe(&self, key: &str) -> Option<PipeSender> {
        generation_pipe(&self.domains, key)
    }

    pub(crate) fn change_stream_subscription(
        &self, domain: &str, generation: u64, target: &str, enabled: bool, filter: Option<LogSubscriptionFilter>,
    ) -> bool {
        let domains = self.domains.read();
        if enabled && domains.get(domain).is_none_or(|entry| {
            !(entry.instance_id == generation && entry.pipe_tx.is_some())
                && !entry.candidate.as_ref().is_some_and(|candidate| candidate.instance_id == generation)
                && !entry.draining.iter().any(|draining| draining.instance_id == generation)
        }) {
            return false;
        }
        let key = format!("{domain}#{generation}");
        let subscribers = match target {
            KERNEL_OBSERVER_TARGET => &self.observer_subscribers,
            KERNEL_TELEMETRY_TARGET => &self.telemetry_subscribers,
            KERNEL_NOTIFY_TARGET => &self.notify_subscribers,
            KERNEL_LOGGER_TARGET => {
                let mut logs = self.log_subscribers.write();
                if let Some(filter) = filter {
                    logs.insert(key, filter);
                } else {
                    logs.remove(&key);
                }
                return true;
            }
            _ => unreachable!("stream subscription target"),
        };
        if enabled {
            subscribers.write().insert(key);
        } else {
            subscribers.write().remove(&key);
        }
        true
    }

    pub(crate) fn stream_subscribers(&self, target: &str) -> Vec<String> {
        let subscribers = match target {
            KERNEL_TELEMETRY_TARGET => &self.telemetry_subscribers,
            KERNEL_NOTIFY_TARGET => &self.notify_subscribers,
            _ => unreachable!("broadcast target"),
        };
        subscribers.read().iter().cloned().collect()
    }

    pub(crate) fn unsubscribe_domain_events_for_generation(&self, domain: &str, generation: u64) -> bool {
        let gate = self.association_generation_gate(domain);
        let _association = gate.lock();
        let sessions = self.sessions.lock();
        if sessions.values().any(|session| session.includes(generation)) {
            return false;
        }
        self.domain_events.unsubscribe(domain, generation);
        true
    }

    pub(crate) fn subscribe_domain_events_for_generation(&self, domain: &str, generation: u64) -> Result<uuid::Uuid, Value> {
        let gate = self.association_generation_gate(domain);
        let _association = gate.lock();
        let install = |snapshot: Result<Vec<crate::services::events::ObjectState>, StorageError>| {
            let associations = snapshot.map_err(|error| json!({
                "error":"association_snapshot_failed", "reason":error.to_string(),
            }))?;
            let apply = |state: Option<&crate::supervisor::DomainState>| {
                let sessions = self.sessions.lock();
                let domains = self.domains.read();
                let entry = domains.get(domain).ok_or_else(|| json!({"error":"domain_generation_retired"}))?;
                let (pipe, active) = if entry.instance_id == generation {
                    (entry.pipe_tx.clone(), true)
                } else {
                    (entry.candidate.as_ref().filter(|c| c.instance_id == generation)
                        .map(|c| c.pipe_tx.clone()), false)
                };
                let pipe = pipe.ok_or_else(|| json!({"error":"domain_generation_retired"}))?;
                let snapshot = active.then_some(|| {
                    let mut result = state.map_or_else(Vec::new, |state| state.port_event_snapshot(domain, generation));
                    result.extend(sessions::snapshot(&sessions, generation));
                    result.extend(associations);
                    result
                });
                Ok(self.domain_events.subscribe(domain, generation, pipe, snapshot))
            };
            match self.supervisor() {
                Some(supervisor) => supervisor.inspect_domain(domain, apply),
                None => apply(None),
            }
        };
        if !self.domain_events.is_active(domain, generation) && self.domain_instance_id(domain) == Some(generation) {
            self.storage.with_association_snapshot(domain, install)
        } else {
            install(Ok(Vec::new()))
        }
    }

    pub(crate) fn send_system_event(&self, pipe: PipeSender, message: KernelMessage) {
        let _ = self.system_events.send((pipe, KernelToDomainFrame::Deliver(message)));
    }

    pub(crate) fn reject_candidate_registration(&self, domain: &str, generation: u64) {
        let gate = self.registration_publication_gate(domain);
        let _publication = gate.lock();
        if let Some(candidate) = self.domains.write().get_mut(domain)
            .and_then(|entry| entry.candidate.as_mut())
            .filter(|candidate| candidate.instance_id == generation)
        {
            candidate.ready = false;
        }
    }

    pub(crate) fn process_diagnostics(&self, domain: &str, generation: u64) -> Option<Arc<ProcessDiagnostics>> {
        self.pipe_for_instance(domain, generation)?.process_diagnostics()
    }

    pub(crate) fn on_candidate_registered(&self, domain: &str, generation: u64, callback: Arc<dyn Fn() + Send + Sync>) {
        if let Some(candidate) = self.domains.write().get_mut(domain)
            .and_then(|entry| entry.candidate.as_mut())
            .filter(|candidate| candidate.instance_id == generation)
        {
            candidate.on_registered = Some(callback);
        }
    }

    pub(crate) fn register_handlers_for_generation(
        &self, domain: &str, generation: u64, handlers: Handlers,
    ) -> Result<&'static str, &'static str> {
        let gate = self.registration_publication_gate(domain);
        let _publication = gate.lock();
        let mut domains = self.domains.write();
        let entry = domains.get_mut(domain).ok_or("stale_generation_registration")?;
        if let Some(candidate) = entry.candidate.as_mut().filter(|candidate| candidate.instance_id == generation) {
            candidate.handlers = handlers;
            candidate.ready = true;
            let callback = candidate.on_registered.clone();
            drop(domains);
            drop(_publication);
            if let Some(callback) = callback {
                callback();
            }
            return Ok("candidate_ready");
        }
        if entry.instance_id != generation || entry.pipe_tx.is_none() {
            return Err("stale_generation_registration");
        }
        let retained = entry.handlers.iter().filter(|(name, _)| !handlers.contains_key(*name));
        let count = retained.clone().count() + handlers.len();
        let bytes = retained.map(|(_, value)| value.bytes)
            .chain(handlers.values().map(|value| value.bytes)).sum::<usize>() + 1;
        if count > handler_contracts::MAX_HANDLERS || bytes > handler_contracts::MAX_REGISTRATION_BYTES {
            return Err("handler_contract_limit");
        }
        let mut routes = self.routes.write();
        for name in handlers.keys() {
            routes.insert(format!("{domain}.{name}"), domain.to_owned());
        }
        entry.handlers.extend(handlers);
        entry.status = DomainStatus::Active;
        if entry.rolling_observation.is_none() {
            self.observer.record_domain_state(domain, generation, DomainStatus::Active, None);
        }
        Ok("active")
    }

    pub(crate) fn unregister_handlers_for_generation(&self, domain: &str, generation: u64) -> Vec<String> {
        let mut domains = self.domains.write();
        let Some(entry) = domains.get_mut(domain).filter(|entry| entry.instance_id == generation) else {
            return Vec::new();
        };
        let mut routes = self.routes.write();
        entry.handlers.drain().map(|(name, _)| {
            let target = format!("{domain}.{name}");
            routes.remove(&target);
            target
        }).collect()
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

    /// Processes a raw JSON line from a specific process generation `instance_id` of `authenticated_domain`.
    /// Holds the per-domain serialization gate across both the `instance_id` check and frame execution,
    /// completely eliminating any TOCTOU window against `attach_domain_pipe`.
    pub fn handle_raw_pipe_line_for_instance(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        raw_line: &str,
    ) {
        self.handle_pipe_line(authenticated_domain, instance_id, raw_line);
    }

    fn handle_pipe_line(
        &self,
        domain: &str,
        generation: u64,
        line: &str,
    ) {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain);
        let _domain_guard = gate.lock();
        if self.is_valid_instance_for_domain(domain, generation) {
            self.handle_raw_pipe_line_inner(domain, generation, line);
        }
    }

    /// Processes a raw JSON line coming from the physical stdout pipe of `authenticated_domain`.
    pub fn handle_raw_pipe_line(&self, authenticated_domain: &str, raw_line: &str) {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(authenticated_domain);
        let _domain_guard = gate.lock();
        let instance = self.domain_instance_id(authenticated_domain).unwrap_or(0);
        if self.is_valid_instance_for_domain(authenticated_domain, instance) {
            self.handle_raw_pipe_line_inner(authenticated_domain, instance, raw_line);
        }
    }

    fn handle_raw_pipe_line_inner(
        &self,
        authenticated_domain: &str,
        instance_id: u64,
        raw_line: &str,
    ) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        match serde_json::from_str::<DomainToKernelFrame>(trimmed) {
            Ok(frame) => {
                self.handle_frame_inner(authenticated_domain, instance_id, frame, None);
            }
            Err(err) => {
                if !self.admission_open() {
                    return;
                }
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
        self.handle_packet_for_instance(authenticated_domain, instance_id, frame, None)
    }

    pub(crate) fn handle_packet_for_instance(
        &self, authenticated_domain: &str, instance_id: u64, frame: DomainToKernelFrame, raw: Option<Payload>,
    ) -> Option<Vec<String>> {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(authenticated_domain);
        let _domain_guard = gate.lock();
        if !self.is_valid_instance_for_domain(authenticated_domain, instance_id) {
            return None;
        }
        self.handle_frame_inner(authenticated_domain, instance_id, frame, raw)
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
        raw: Option<Payload>,
    ) -> Option<Vec<String>> {
        match frame {
            DomainToKernelFrame::Ready { .. } => None,
            DomainToKernelFrame::Send(_) if !self.admission_open() => None,
            DomainToKernelFrame::Send(outbound) => Some(self.handle_outbound_message_inner(
                authenticated_domain,
                instance_id,
                outbound,
                raw,
            )),
            DomainToKernelFrame::StreamChunk(chunk) => {
                self.handle_stream_chunk(authenticated_domain, instance_id, chunk, raw);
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
                self.handle_inbound_receipt_inner(authenticated_domain, Some(instance_id), inbound, raw);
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
        raw: Option<Payload>,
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
                        None,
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
        let request = Request { params: outbound.params, data: outbound.data };
        let payload = raw.unwrap_or_else(|| Arc::new(serde_json::to_string(&request).expect("JSON request")));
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
                params: Value::Null,
                timestamp: ingress_ts,
                data: Value::Null,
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
            } else {
                self.dispatch_domain_target(
                    authenticated_domain, outbound.seq, kernel_msg, outbound.accepts_stream, outbound.session.as_ref(), &request, &payload,
                );
            }
        }
        ids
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
                &mut None,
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

    /// Validates and routes a message targeting a business domain handler (`"<domain>.<handler>"`).
    /// If the target does not exist or is not Active, does NOT send the message and immediately returns `TargetInvalid`.
    fn dispatch_domain_target(
        &self,
        source_domain: &str,
        seq: u64,
        mut msg: KernelMessage,
        accepts_stream: bool,
        operation: Option<&SessionOperation>,
        request: &Request,
        payload: &Payload,
    ) {
        let mut sessions = operation.map(|_| self.sessions.lock());
        if let Some(SessionOperation::Close { session_id }) = operation {
            self.close_session(source_domain, seq, &msg, session_id, sessions.as_deref_mut().unwrap());
            return;
        }
        let gate = self.ledger.message_gate(&msg.message_id);
        let _publication = gate.lock();
        let target = msg.target.clone();
        let address = if operation.is_none() { routed_target(&target, &msg.message_type) } else { &target };

        // Snapshot the pipe and contract under the same locks as registration and cutover.
        let route = {
            let domains = self.domains.read();
            let routes = self.routes.read();
            routes.get(address).and_then(|domain| {
                let entry = domains.get(domain)?;
                let (_, handler) = parse_target_address(address)?;
                if entry.status != DomainStatus::Active {
                    return None;
                }
                let contract = entry.handlers.get(handler)?.message(&msg.message_type);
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
                ("params", &contract.params, &request.params), ("data", &contract.data, &request.data),
            ] {
                #[cfg(test)]
                let _check = crate::payload_tests::sample("schema");
                if let Err(e) = validator.validate(payload) {
                    let code = if field == "params" {
                        contract.params_rejection_code.as_deref().unwrap_or("invalid_handler_input")
                    } else {
                        "invalid_handler_input"
                    };
                    return Err(invalid(code, field, &e.schema_path().to_string()));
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
            &self.ledger, &msg, seq, contract, instance, address != target, payload.clone(),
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
                    if let Some((owner, _)) = parse_target_address(address) {
                        if let ReceiptTransition::Advanced { receipt, .. } =
                            self.ledger.advance_status_locked(
                                owner,
                                &msg.message_id,
                                &target,
                                ContractStatus::ExecutionFailed,
                                Some(json!({"error":"target_output_unavailable","reason":error.0})),
                                "kernel",
                                &mut None,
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
        self.handle_inbound_receipt_inner(reporting_domain, None, inbound, None);
    }

    pub(crate) fn handle_inbound_receipt_for_instance(
        &self, domain: &str, generation: u64, inbound: InboundReceipt,
    ) -> bool {
        let _capture = Capture::start(&self.logger);
        let gate = self.domain_gate(domain);
        let _guard = gate.lock();
        self.handle_inbound_receipt_inner(domain, Some(generation), inbound, None)
    }
    fn handle_inbound_receipt_inner(
        &self,
        reporting_domain: &str,
        instance: Option<u64>,
        inbound: InboundReceipt,
        raw: Option<Payload>,
    ) -> bool {
        if let Some(instance) = instance {
            let Some(pipe) = self.pipe_for_instance(reporting_domain, instance) else {
                return false;
            };
            if !self
                .ledger
                .accepts_channel(&inbound.message_id, pipe.channel_id())
            {
                return false;
            }
        }
        // Native input processing has historically reported ContractInvalid
        // for errors such as a rejected registration batch. The host endpoint
        // preserves that status through this same channel-bound receipt path.
        let native_rejection = reporting_domain == crate::core::protocol::KERNEL_DOMAIN_ID
            && instance.is_some() && inbound.status == ContractStatus::ContractInvalid;
        if !inbound.status.is_valid_inbound_receipt() && !native_rejection {
            return false;
        }

        let Ok(mut session) = self.session_fence(&inbound.message_id) else {
            return false;
        };
        let gate = self.ledger.message_gate(&inbound.message_id);
        let _publication = gate.lock();
        self.publish_inbound_receipt_locked(reporting_domain, inbound, session.as_mut(), reporting_domain, raw)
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
        mut raw: Option<Payload>,
    ) -> bool {
        match self.ledger.advance_status_locked(
            reporting_domain,
            &inbound.message_id,
            &inbound.target,
            inbound.status,
            inbound.data,
            producer,
            &mut raw,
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
                let accepted = receipt.status == inbound.status;
                self.publish_receipt_payload(&source_domain, receipt, raw);
                accepted
            }
            ReceiptTransition::DuplicateOrStale
            | ReceiptTransition::UnknownDelivery
            | ReceiptTransition::UnauthorizedTarget => {
                false
            }
        }
    }

    fn publish_delivery_receipt(&self, source: &str, receipt: MessageReceipt) {
        self.publish_receipt_payload(source, receipt, None);
    }

    fn publish_receipt_payload(&self, source: &str, receipt: MessageReceipt, raw: Option<Payload>) {
        let details = if receipt.status == ContractStatus::Completed
            && DeliveryPolicy::is_infrastructure_query(&receipt.target, &receipt.message_type)
        {
            receipt.data.as_ref().map(|value| {
                let count = value.get("count").and_then(Value::as_u64).unwrap_or_else(|| {
                    ["items", "events", "domains", "handlers", "logs", "progress"]
                        .iter().find_map(|key| value.get(key).and_then(Value::as_array))
                        .map_or(0, |items| items.len() as u64)
                });
                json!({"count":count})
            })
        } else {
            receipt.data.clone()
        };
        self.observer.emit_payload(
            source, &receipt.target, &receipt.message_id, &receipt.logical_id,
            receipt.seq, &receipt.message_type, receipt.status, details, raw.clone(),
        );
        self.send_domain_payload(source, KernelToDomainFrame::Receipt(receipt), raw);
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
        }, None, "kernel", None);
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
    fn handle_stream_chunk(&self, domain: &str, generation: u64, chunk: StreamChunk, raw: Option<Payload>) {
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
            pipe.send_payload(KernelToDomainFrame::StreamChunk(StreamResult { chunk, seq }), false, raw)
                .err().map(|error| json!({"error": "stream_output_unavailable", "reason": error.0}))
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
        let associations = self.association_generation_gate(domain_id);
        let _association = associations.lock();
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
        let associations = self.association_generation_gate(domain_id);
        let _association = associations.lock();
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
    pub(crate) fn send_to_instance(&self, domain: &str, instance: Option<u64>, frame: KernelToDomainFrame) {
        let failure = matches!(&frame, KernelToDomainFrame::Receipt(r) if self.ledger.has_unpersisted_failure(&r.message_id));
        self.send_to_instance_inner(domain, instance, frame, failure, None);
    }
    fn send_to_instance_inner(
        &self,
        domain: &str,
        instance: Option<u64>,
        frame: KernelToDomainFrame,
        unpersisted: bool,
        raw: Option<Payload>,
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
            let _ = tx.send_payload(frame, unpersisted, raw);
        }
    }
    fn send_to_domain_pipe(&self, domain_id: &str, frame: KernelToDomainFrame) {
        self.send_domain_payload(domain_id, frame, None);
    }

    fn send_domain_payload(&self, domain_id: &str, frame: KernelToDomainFrame, raw: Option<Payload>) {
        let origin = match &frame {
            KernelToDomainFrame::Receipt(r) => self.ledger.source_instance(&r.message_id),
            _ => None,
        };
        let terminal = match &frame {
            KernelToDomainFrame::Receipt(r) if r.status.is_terminal() => Some(r.clone()),
            _ => None,
        };
        let failure = terminal.as_ref().is_some_and(|r| self.ledger.has_unpersisted_failure(&r.message_id));
        self.send_to_instance_inner(domain_id, origin, frame, failure, raw);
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
        let (tx, rx) = crate::services::outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let candidate = router.attach_candidate_pipe("worker", tx);
        let registration = register(router, candidate, "new");
        let client = crate::DomainPipeClient::new("worker".into(), candidate, router.clone(), Mutex::new(rx));
        crate::receipt_fixture::registered(&client, &registration[0]);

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
        crate::receipt_fixture::registered(&old, &old.register_handlers(&[crate::handler_fixture::handler("old", &["Durable"])]));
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
        let client = crate::DomainPipeClient::new("worker".into(), candidate, k.router().clone(), Mutex::new(rx));
        crate::receipt_fixture::registered(&client, &ids[0]);
        assert!(k.router().is_candidate_ready("worker", candidate));
        assert_eq!(k.router().active_routes(), vec!["worker.old"]);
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
        crate::receipt_fixture::registered(&old, &old.register_handlers(&[crate::handler_fixture::handler("old", &["Durable"])]));
        let (tx, rx) = crate::services::outbox::channel(k.ledger().db_conn.as_ref().unwrap().clone());
        let candidate = k.router().attach_candidate_pipe("worker", tx);
        let registration = register(k.router(), candidate, "new");
        let client = crate::DomainPipeClient::new("worker".into(), candidate, k.router().clone(), Mutex::new(rx));
        crate::receipt_fixture::registered(&client, &registration[0]);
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
        crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Durable"])]));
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
