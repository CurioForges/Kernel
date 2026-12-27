//! Operation correlation and process facts. Logger owns the log history.
use crate::core::protocol::{LifecycleLog, LogRecord};
use crate::services::logs::logging::KernelLogHub;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock, Weak};

const CLEANUP_ERRORS: &[&str] = &[
    "tree_terminate",
    "child_kill",
    "child_wait",
    "worker_join",
    "ingress_cleanup",
];

#[derive(Default)]
struct Facts {
    stages: HashMap<&'static str, Value>,
    first_fault: Option<Value>,
}

pub(crate) struct ProcessDiagnostics {
    pub(crate) id: uuid::Uuid,
    operation: &'static str,
    domain: Option<String>,
    logger: Weak<KernelLogHub>,
    process: OnceLock<(u32, u64)>,
    connections: AtomicU8,
    facts: Mutex<Facts>,
}

impl ProcessDiagnostics {
    pub(crate) fn operation(
        logger: &Arc<KernelLogHub>,
        operation: &'static str,
        domain: Option<&str>,
    ) -> Arc<Self> {
        Arc::new(Self::new_operation(
            Arc::downgrade(logger),
            uuid::Uuid::new_v4(),
            operation,
            domain,
        ))
    }

    fn new_operation(
        logger: Weak<KernelLogHub>,
        id: uuid::Uuid,
        operation: &'static str,
        domain: Option<&str>,
    ) -> Self {
        Self {
            id,
            operation,
            domain: domain.map(str::to_owned),
            logger,
            process: OnceLock::new(),
            connections: AtomicU8::new(0),
            facts: Mutex::new(Facts::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(domain: &str, pid: u32, generation: u64) -> Self {
        let diagnostics =
            Self::new_operation(Weak::new(), uuid::Uuid::new_v4(), "start", Some(domain));
        diagnostics.bind(pid, generation);
        diagnostics
    }

    pub(crate) fn for_process(&self, pid: u32, generation: u64) -> Arc<Self> {
        self.target(self.operation, pid, generation)
    }

    pub(crate) fn retirement(&self, pid: u32, generation: u64) -> Arc<Self> {
        self.target("update_retirement", pid, generation)
    }

    fn target(&self, operation: &'static str, pid: u32, generation: u64) -> Arc<Self> {
        let diagnostics = Self::new_operation(
            self.logger.clone(),
            self.id,
            operation,
            self.domain.as_deref(),
        );
        let _ = diagnostics.process.set((pid, generation));
        Arc::new(diagnostics)
    }

    pub(crate) fn connected(&self, writer: bool) {
        self.connections
            .fetch_or(if writer { 1 } else { 2 }, Ordering::Release);
    }

    #[cfg(windows)]
    pub(crate) fn rx_connected(&self) -> bool {
        self.connections.load(Ordering::Acquire) & 2 != 0
    }

    pub(crate) fn bind(&self, pid: u32, generation: u64) {
        let _ = self.process.set((pid, generation));
        self.connections.fetch_or(4, Ordering::Relaxed);
    }

    pub(crate) fn lifecycle(&self, stage: &str) -> LifecycleLog {
        let (pid, generation) = self.process.get().copied().unzip();
        LifecycleLog {
            operation_id: self.id,
            operation: self.operation.into(),
            pid,
            generation,
            stage: stage.into(),
        }
    }

    pub(crate) fn failure_summary(&self) -> Value {
        let facts = self.facts.lock();
        json!({
            "first_fault": facts.first_fault,
            "application_startup": facts.stages.get("application_startup"),
            "exit": facts.stages.get("child_exit").map(|event| &event["details"]),
        })
    }

    /// Carry the first incomplete cleanup into the receipt without writing it twice.
    pub(crate) fn adopt_cleanup_failure(&self, attempt: &Self) {
        if let Some(target) = attempt.process.get() {
            if self.process.set(*target).is_ok() {
                let mut facts = self.facts.lock();
                let attempt = attempt.facts.lock();
                facts.stages = attempt.stages.clone();
                facts.first_fault = attempt.first_fault.clone();
            }
        }
    }

    pub(crate) fn has_fault(&self) -> bool {
        self.facts.lock().first_fault.is_some()
    }

    pub(crate) fn receipt(&self, include_details: bool) -> Value {
        let facts = self.facts.lock();
        let (pid, generation) = self.process.get().copied().unzip();
        let connections = self.connections.load(Ordering::Relaxed);
        let mut result = json!({
            "ipc_connected": if connections & 4 != 0 {
                json!({"tx":connections & 1 != 0, "rx":connections & 2 != 0})
            } else { Value::Null },
            "operation_id": self.id, "operation": self.operation,
            "domain_id": self.domain, "generation": generation, "pid": pid,
            "stage": facts.first_fault.as_ref().and_then(|fault| fault["stage"].as_str()),
            "first_fault": facts.first_fault,
            "exit": facts.stages.get("child_exit").map(|event| &event["details"]),
            "cleanup_exit": facts.stages.get("child_exit_after_cleanup").map(|event| &event["details"]),
            "cleanup_errors": (CLEANUP_ERRORS.iter().filter_map(|stage| facts.stages.get(stage)).collect::<Vec<_>>()),
        });
        if !include_details {
            if let Some(fault) = result["first_fault"].as_object_mut() {
                fault.remove("details");
            }
            if let Some(errors) = result["cleanup_errors"].as_array_mut() {
                for error in errors {
                    error.as_object_mut().unwrap().remove("details");
                }
            }
        }
        result
    }

    pub(crate) fn record_error(
        &self,
        stage: &'static str,
        error: &(dyn std::error::Error + 'static),
        fault: bool,
    ) {
        let mut chain = Vec::new();
        let mut source = Some(error);
        while let Some(error) = source {
            let detail = if let Some(io) = error.downcast_ref::<std::io::Error>() {
                io_error(io)
            } else {
                json!({"message":error.to_string()})
            };
            chain.push(detail);
            source = error
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::get_ref)
                .map(|source| source as &dyn std::error::Error)
                .or_else(|| error.source());
        }
        self.record(stage, json!({"error_chain":chain}), fault);
    }

    pub(crate) fn record(&self, stage: &'static str, details: Value, fault: bool) {
        self.observe(stage, details, fault, false);
    }

    pub(crate) fn record_once(&self, stage: &'static str, details: Value, fault: bool) {
        self.observe(stage, details, fault, true);
    }

    fn observe(&self, stage: &'static str, details: Value, fault: bool, once: bool) {
        let lifecycle = self.lifecycle(stage);
        {
            let mut facts = self.facts.lock();
            if once && facts.stages.contains_key(stage) {
                return;
            }
            let event = json!({"domain_id":self.domain,"operation_id":self.id,"operation":self.operation,
                "pid":lifecycle.pid,"generation":lifecycle.generation,"stage":stage,
                "ts":crate::core::protocol::now_secs_f64(),"details":details});
            if fault && facts.first_fault.is_none() {
                facts.first_fault = Some(event.clone());
            }
            facts.stages.entry(stage).or_insert(event);
        }
        if let Some(logger) = self.logger.upgrade() {
            let generation = lifecycle.generation;
            logger.reinject_from(
                LogRecord {
                    lifecycle: Some(lifecycle),
                    source_domain: self.domain.clone(),
                    component: self.domain.clone().unwrap_or_else(|| "supervisor".into()),
                    layer: "SUPERVISOR".into(),
                    level: (if fault {
                        "ERROR"
                    } else if CLEANUP_ERRORS.contains(&stage) {
                        "WARNING"
                    } else {
                        "INFO"
                    })
                    .into(),
                    message: details.to_string(),
                    ..LogRecord::default()
                },
                generation,
            );
        }
    }

    pub(crate) fn exit(&self, status: ExitStatus, after_cleanup: bool) {
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt;
            status.signal()
        };
        #[cfg(not(unix))]
        let signal: Option<i32> = None;
        self.record_once(
            if after_cleanup {
                "child_exit_after_cleanup"
            } else {
                "child_exit"
            },
            json!({"code":status.code(),"signal":signal,"success":status.success(),
                "after_cleanup_request":after_cleanup}),
            !after_cleanup && !status.success(),
        );
    }
}

pub(crate) fn io_error(error: &std::io::Error) -> Value {
    json!({"kind":format!("{:?}",error.kind()),"raw_os_error":error.raw_os_error(),"message":error.to_string()})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_fault_is_retained_and_repeated_stage_is_bounded() {
        let d = ProcessDiagnostics::new("probe", 42, 7);
        d.record_once("tx_write", json!({"kind":"BrokenPipe"}), true);
        for _ in 0..1000 {
            d.record_once("tx_write", json!({"kind":"replacement"}), true);
        }
        d.record("rx_drain", json!({"message":"transport ended"}), false);
        let e = d.facts.lock();
        assert_eq!(e.stages.len(), 2);
        assert_eq!(
            e.first_fault.as_ref().unwrap()["details"]["kind"],
            "BrokenPipe"
        );
        assert_eq!(e.first_fault.as_ref().unwrap()["generation"], 7);
    }
    #[test]
    fn child_exit_code_is_preserved() {
        let mut cmd = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" });
        let status = cmd
            .args(["-c", "import sys;sys.exit(23)"])
            .status()
            .unwrap();
        let d = ProcessDiagnostics::new("probe", 42, 7);
        d.exit(status, false);
        assert!(d.facts.lock().stages.contains_key("child_exit"));
        assert_eq!(d.facts.lock().stages["child_exit"]["details"]["code"], 23);
        assert_eq!(status.code(), Some(23));
    }
    #[cfg(unix)]
    #[test]
    fn child_signal_is_distinct_from_cleanup() {
        use std::os::unix::process::ExitStatusExt;
        let status = ExitStatus::from_raw(15);
        assert_eq!(status.signal(), Some(15));
        let d = ProcessDiagnostics::new("probe", 42, 7);
        d.exit(status, false);
        d.exit(status, true);
        assert_eq!(d.facts.lock().stages.len(), 2);
        let e = d.facts.lock();
        assert_eq!(e.stages["child_exit"]["details"]["signal"], 15);
        assert_eq!(
            e.stages["child_exit_after_cleanup"]["details"]["after_cleanup_request"],
            true
        );
        assert_eq!(e.first_fault.as_ref().unwrap()["stage"], "child_exit");
    }
}
