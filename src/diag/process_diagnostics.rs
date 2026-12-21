//! Bounded lifecycle evidence from the existing process and log collectors.
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

const CLEANUP_ERRORS: &[&str] = &[
    "tree_terminate",
    "child_kill",
    "child_wait",
    "worker_join",
    "ingress_cleanup",
];

#[derive(Default)]
struct Evidence {
    stages: HashMap<&'static str, Value>,
    first_fault: Option<Value>,
    stderr: VecDeque<String>,
    stdout: VecDeque<String>,
    stderr_omitted: bool,
    stdout_omitted: bool,
}

/// The process owns its launch operation. Administrative cleanup has its own
/// operation and can identify the target without changing that launch identity.
pub(crate) struct ProcessDiagnostics {
    pub(crate) id: uuid::Uuid,
    operation: &'static str,
    domain: Option<String>,
    process: OnceLock<(u32, u64)>,
    connections: AtomicU8,
    secrets: OnceLock<Vec<String>>,
    evidence: Mutex<Evidence>,
}

impl ProcessDiagnostics {
    pub(crate) fn operation(operation: &'static str, domain: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            id: uuid::Uuid::new_v4(),
            operation,
            domain: domain.map(bounded),
            process: OnceLock::new(),
            connections: AtomicU8::new(0),
            secrets: OnceLock::new(),
            evidence: Mutex::new(Evidence::default()),
        })
    }

    #[cfg(test)]
    pub(crate) fn new(domain: &str, pid: u32, generation: u64) -> Self {
        let diagnostics = Self::operation("start", Some(domain));
        diagnostics.bind(pid, generation);
        Arc::try_unwrap(diagnostics).ok().unwrap()
    }

    pub(crate) fn retirement(&self) -> Arc<Self> {
        Arc::new(Self {
            id: self.id,
            operation: "update_retirement",
            domain: self.domain.clone(),
            process: OnceLock::new(),
            connections: AtomicU8::new(0),
            secrets: OnceLock::new(),
            evidence: Mutex::new(Evidence::default()),
        })
    }

    pub(crate) fn connected(&self, writer: bool) {
        self.connections
            .fetch_or(if writer { 1 } else { 2 }, Ordering::Relaxed);
    }

    pub(crate) fn generation(&self) -> Option<u64> {
        self.process.get().map(|(_, generation)| *generation)
    }

    pub(crate) fn bind(&self, pid: u32, generation: u64) {
        let _ = self.process.set((pid, generation));
        self.connections.fetch_or(4, Ordering::Relaxed);
    }

    pub(crate) fn set_secrets(&self, spec: &crate::supervisor::DomainProcessSpec) {
        let secrets = spec
            .env
            .iter()
            .filter(|(key, value)| sensitive(key) && !value.is_empty())
            .map(|(_, value)| value.clone())
            .chain(std::env::vars_os().filter_map(|(key, value)| {
                if sensitive(&key.to_string_lossy()) && !value.is_empty() {
                    Some(value.to_string_lossy().into_owned())
                } else {
                    None
                }
            }))
            .collect();
        let _ = self.secrets.set(secrets);
    }

    pub(crate) fn failure_summary(&self) -> Value {
        let evidence = self.evidence.lock();
        json!({
            "first_fault": evidence.first_fault,
            "application_startup": evidence.stages.get("application_startup"),
            "exit": evidence.stages.get("child_exit").map(|event| &event["details"]),
        })
    }

    pub(crate) fn cleanup_failed(&self, pid: u32, generation: u64, error: Option<&std::io::Error>) {
        // A detach can encounter more than one generation. Preserve its first
        // failing target. Subsequent failures have their own process events.
        if self.process.set((pid, generation)).is_ok() {
            if let Some(error) = error {
                self.record_error("child_wait", error, true);
            } else {
                self.record("cleanup_incomplete", json!({}), true);
            }
        }
    }

    pub(crate) fn has_fault(&self) -> bool {
        self.evidence.lock().first_fault.is_some()
    }

    pub(crate) fn has_evidence(&self) -> bool {
        let evidence = self.evidence.lock();
        evidence.first_fault.is_some()
            || CLEANUP_ERRORS
                .iter()
                .any(|stage| evidence.stages.contains_key(stage))
    }

    pub(crate) fn snapshot(&self, include_output: bool) -> Value {
        let evidence = self.evidence.lock();
        let (pid, generation) = self.process.get().copied().unzip();
        let fault = evidence.first_fault.as_ref();
        let stage = fault.and_then(|fault| fault["stage"].as_str());
        let connections = self.connections.load(Ordering::Relaxed);
        let mut result = json!({
            "ipc_connected": if connections & 4 != 0 {
                json!({"tx":connections & 1 != 0, "rx":connections & 2 != 0})
            } else { Value::Null },
            "operation_id": self.id, "operation": self.operation,
            "domain_id": self.domain, "generation": generation, "pid": pid,
            "stage": stage, "first_fault": fault,
            "exit": evidence.stages.get("child_exit").map(|event| &event["details"]),
            "cleanup_exit": evidence.stages.get("child_exit_after_cleanup").map(|event| &event["details"]),
            "cleanup_errors": (CLEANUP_ERRORS.iter().filter_map(|stage| evidence.stages.get(stage)).collect::<Vec<_>>()),
        });
        if include_output {
            result["startup"] = json!(
                ["registration", "application_startup"]
                    .into_iter()
                    .filter_map(|stage| evidence.stages.get(stage))
                    .collect::<Vec<_>>()
            );
            result["transport"] = json!(
                [
                    "tx_accept",
                    "rx_accept",
                    "tx_write",
                    "tx_acknowledge",
                    "outbox",
                    "rx_read",
                    "rx_drain"
                ]
                .into_iter()
                .filter_map(|stage| evidence.stages.get(stage))
                .collect::<Vec<_>>()
            );
            result["stderr_tail"] = json!(evidence.stderr);
            result["stdout_tail"] = json!(evidence.stdout);
            result["stderr_omitted"] = json!(evidence.stderr_omitted);
            result["stdout_omitted"] = json!(evidence.stdout_omitted);
            result["output_status"] = json!(if pid.is_none() {
                "no_process"
            } else if evidence.stderr.is_empty() && evidence.stdout.is_empty() {
                "not_observed"
            } else {
                "observed"
            });
        } else {
            // Child text remains on host control; domain receipts expose operational metadata.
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

    pub(crate) fn log_line(&self, label: &str, text: &str, truncated: bool) -> String {
        let text = if truncated {
            "[truncated subprocess line]".into()
        } else {
            self.redact(text)
        };
        if text.is_empty() {
            return text;
        }
        let mut evidence = self.evidence.lock();
        let Evidence {
            stderr,
            stdout,
            stderr_omitted,
            stdout_omitted,
            ..
        } = &mut *evidence;
        let (tail, omitted, limit) = if label == "stderr" {
            (stderr, stderr_omitted, 8)
        } else {
            (stdout, stdout_omitted, 2)
        };
        if tail.len() == limit {
            tail.pop_front();
            *omitted = true;
        }
        *omitted |= truncated;
        tail.push_back(text.clone());
        text
    }

    pub(crate) fn redact(&self, text: &str) -> String {
        if sensitive(text)
            || text.contains("://") && text.contains('@')
            || self
                .secrets
                .get()
                .is_some_and(|secrets| secrets.iter().any(|secret| text.contains(secret)))
        {
            return "[redacted]".into();
        }
        bounded(text)
    }

    pub(crate) fn record_error(
        &self,
        stage: &'static str,
        error: &(dyn std::error::Error + 'static),
        fault: bool,
    ) {
        let mut chain = Vec::new();
        let mut source = Some(error);
        while let Some(error) = source.filter(|_| chain.len() < 8) {
            let details = if let Some(io) = error.downcast_ref::<std::io::Error>() {
                json!({"kind":format!("{:?}",io.kind()),"raw_os_error":io.raw_os_error(),"message":self.redact(&io.to_string())})
            } else {
                json!({"message":self.redact(&error.to_string())})
            };
            chain.push(details);
            source = error
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::get_ref)
                .map(|source| source as &dyn std::error::Error)
                .or_else(|| error.source());
        }
        self.record(
            stage,
            json!({"error_chain":chain,"chain_truncated":source.is_some()}),
            fault,
        );
    }

    pub(crate) fn record(&self, stage: &'static str, details: Value, fault: bool) {
        self.record_inner(stage, details, fault, false);
    }

    pub(crate) fn record_logged(&self, stage: &'static str, details: Value, fault: bool) {
        self.record_inner(stage, details, fault, true);
    }

    fn record_inner(&self, stage: &'static str, mut details: Value, fault: bool, emit: bool) {
        if let Some(message) = details.get("message").and_then(Value::as_str) {
            details["message"] = json!(self.redact(message));
        }
        let (pid, generation) = self.process.get().copied().unzip();
        let (event, first_fault) = {
            let mut evidence = self.evidence.lock();
            if evidence.stages.contains_key(stage) {
                return;
            }
            let event = json!({"event":"kernel_process_diagnostic", "domain_id":self.domain,
                "operation_id":self.id,"operation":self.operation,
                "pid":pid,"generation":generation,"stage":stage,
                "ts":crate::core::protocol::now_secs_f64(),"details":details});
            evidence.stages.insert(stage, event.clone());
            if fault && evidence.first_fault.is_none() {
                evidence.first_fault = Some(event.clone());
            }
            (event, evidence.first_fault.clone())
        };
        if emit {
            let _ = writeln!(
                std::io::stderr().lock(),
                "{}",
                json!({"diagnostic":event,"first_observed_fault":first_fault})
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
        self.record_logged(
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

fn sensitive(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "authorization",
        "credential",
        "api_key",
        "access_key",
        "access-key",
        "connection_string",
        "cookie",
        "api-key",
        "apikey",
        "private_key",
        "private key",
        "bearer ",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

pub(crate) fn bounded(text: impl std::fmt::Display) -> String {
    let mut text = text.to_string();
    if let Some((index, _)) = text.char_indices().nth(1024) {
        text.truncate(index);
        text.push_str(" [truncated]");
    }
    text
}

pub(crate) fn io_error(error: &std::io::Error) -> Value {
    json!({"kind":format!("{:?}",error.kind()),"raw_os_error":error.raw_os_error(),"message":bounded(error)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_fault_is_retained_and_repeated_stage_is_bounded() {
        let d = ProcessDiagnostics::new("probe", 42, 7);
        d.record("tx_write", json!({"kind":"BrokenPipe"}), true);
        for _ in 0..1000 {
            d.record("tx_write", json!({"kind":"replacement"}), true);
        }
        d.record("rx_drain", json!({"message":"transport ended"}), false);
        let e = d.evidence.lock();
        assert_eq!(e.stages.len(), 2);
        assert_eq!(
            e.first_fault.as_ref().unwrap()["details"]["kind"],
            "BrokenPipe"
        );
        assert_eq!(e.first_fault.as_ref().unwrap()["generation"], 7);
        assert!(bounded("界".repeat(5000)).ends_with(" [truncated]"));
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
        assert!(d.evidence.lock().stages.contains_key("child_exit"));
        assert_eq!(
            d.evidence.lock().stages["child_exit"]["details"]["code"],
            23
        );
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
        assert_eq!(d.evidence.lock().stages.len(), 2);
        let e = d.evidence.lock();
        assert_eq!(e.stages["child_exit"]["details"]["signal"], 15);
        assert_eq!(
            e.stages["child_exit_after_cleanup"]["details"]["after_cleanup_request"],
            true
        );
        assert_eq!(e.first_fault.as_ref().unwrap()["stage"], "child_exit");
    }
}
