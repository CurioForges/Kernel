use super::{DomainEntry, KernelRouter, LogSubscriptionFilter};
use crate::core::protocol::{
    DeliveryPolicy, KERNEL_LOGGER_TARGET, KERNEL_NOTIFY_TARGET, KERNEL_OBSERVER_TARGET,
    KERNEL_TELEMETRY_TARGET, KernelMessage, KernelToDomainFrame, LogRecord, MSG_SYSTEM_LOG_EVENT,
    MSG_SYSTEM_OBSERVER_EVENT, now_millis,
};
use crate::services::ledger::KernelLedger;
use crate::services::logs::logging::KernelLogHub;
use crate::services::observer::KernelObserver;
use crate::services::outbox::PipeSender;
use parking_lot::RwLock;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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

pub(super) fn start_log_fanout(
    logger: &KernelLogHub,
    log_subscribers: &Arc<RwLock<HashMap<String, LogSubscriptionFilter>>>,
    domains: &Arc<RwLock<HashMap<String, DomainEntry>>>,
    stop_log_pump: &Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let rx = logger.subscribe();
    let log_subs_worker = Arc::clone(log_subscribers);
    let domains_worker = Arc::clone(domains);
    let stop_flag = Arc::clone(stop_log_pump);

    thread::Builder::new()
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
        .ok()
}

pub(super) fn start_observer_fanout(
    observer: &Arc<KernelObserver>,
    ledger: &Arc<KernelLedger>,
    observer_subscribers: &Arc<RwLock<HashSet<String>>>,
    domains: &Arc<RwLock<HashMap<String, DomainEntry>>>,
    stop_log_pump: &Arc<AtomicBool>,
) -> (
    mpsc::Sender<(PipeSender, KernelToDomainFrame)>,
    JoinHandle<()>,
) {
    let obs_rx = observer.subscribe_encoded();
    let (system_events, system_rx) =
        std::sync::mpsc::channel::<(PipeSender, KernelToDomainFrame)>();
    let state_rx = observer.subscribe_domain_states();
    let state_observer = observer.clone();
    let counters_worker = Arc::clone(ledger);
    let obs_subs_worker = Arc::clone(observer_subscribers);
    let obs_domains_worker = Arc::clone(domains);
    let obs_stop_flag = Arc::clone(stop_log_pump);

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
    (system_events, observer_pump_handle)
}

impl KernelRouter {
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

    pub(crate) fn subscriber_pipe(&self, key: &str) -> Option<PipeSender> {
        generation_pipe(&self.domains, key)
    }

    pub(crate) fn change_stream_subscription(
        &self,
        domain: &str,
        generation: u64,
        target: &str,
        enabled: bool,
        filter: Option<LogSubscriptionFilter>,
    ) -> bool {
        let domains = self.domains.read();
        if enabled
            && domains.get(domain).is_none_or(|entry| {
                !(entry.instance_id == generation && entry.pipe_tx.is_some())
                    && !entry
                        .candidate
                        .as_ref()
                        .is_some_and(|candidate| candidate.instance_id == generation)
                    && !entry
                        .draining
                        .iter()
                        .any(|draining| draining.instance_id == generation)
            })
        {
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

    pub(super) fn remove_system_subscriptions(&self, domain: &str, generation: u64) {
        let key = format!("{domain}#{generation}");
        self.log_subscribers.write().remove(&key);
        self.telemetry_subscribers.write().remove(&key);
        self.notify_subscribers.write().remove(&key);
        self.observer_subscribers.write().remove(&key);
    }
}
