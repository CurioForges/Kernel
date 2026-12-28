use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use crate::diag::process_diagnostics::ProcessDiagnostics;
use serde_json::{Value, json};
use std::time::Duration;

impl KernelHandlers {
    pub(super) fn supervisor(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;

        let sup = match self.router.supervisor() {
            Some(s) => s,
            None => {
                return (
                    ContractStatus::ExecutionFailed,
                    Some(json!({
                        "error": "supervisor_unavailable",
                        "reason": "Kernel supervisor component is not attached",
                    })),
                );
            }
        };

        let target_domain = msg
            .params
            .get("domain")
            .or_else(|| msg.params.get("domain_id"))
            .or_else(|| msg.data.get("domain"))
            .or_else(|| msg.data.get("domain_id"))
            .and_then(Value::as_str);

        if target_domain == Some(KERNEL_DOMAIN_ID) {
            return (
                ContractStatus::ExecutionFailed,
                Some(json!({"error":"kernel_domain_managed_by_host"})),
            );
        }

        let operation = match msg.message_type.as_str() {
            MSG_START_DOMAIN => "start",
            MSG_STOP_DOMAIN => "stop",
            MSG_RESTART_DOMAIN => "restart",
            _ => "update",
        };
        let diagnostics =
            ProcessDiagnostics::operation(self.router.logger(), operation, target_domain);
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
                        return (
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record(
                                    "validation",
                                    json!({"message":"domain parameter required"}),
                                    true,
                                );
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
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
                            return (
                                ContractStatus::ExecutionFailed,
                                Some({
                                    diagnostics.record(
                                        "validation",
                                        json!({"message":"invalid process specification"}),
                                        true,
                                    );
                                    json!({"error":"invalid_spec","reason":"invalid process specification","diagnostics":diagnostics.receipt(false)})
                                }),
                            );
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
                        return (ContractStatus::Completed, Some(data));
                    }
                    Err(e) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(
                                json!({ "error": e.assembly_code().unwrap_or("spawn_failed"), "reason": e.to_string(), "diagnostics":failure("start", &e) }),
                            ),
                        );
                    }
                }
            }
            MSG_STOP_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record(
                                    "validation",
                                    json!({"message":"domain parameter required"}),
                                    true,
                                );
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                    }
                };
                let stopped = sup.stop_operation(domain_id, &diagnostics);
                let mut data = json!({"domain_id":domain_id,"status":"stopped","was_running":stopped,"operation_id":diagnostics.id});
                if diagnostics.has_fault() {
                    data["diagnostics"] = diagnostics.receipt(false);
                }
                return (ContractStatus::Completed, Some(data));
            }
            MSG_RESTART_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record(
                                    "validation",
                                    json!({"message":"domain parameter required"}),
                                    true,
                                );
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
                    }
                };
                match sup.respawn_operation(domain_id, &diagnostics) {
                    Ok(pid) => {
                        return (
                            ContractStatus::Completed,
                            Some(
                                json!({ "domain_id": domain_id, "pid": pid, "status": "restarted", "operation_id":diagnostics.id }),
                            ),
                        );
                    }
                    Err(e) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(
                                json!({ "error": e.assembly_code().unwrap_or("restart_failed"), "reason": e.to_string(), "diagnostics":failure("restart", &e) }),
                            ),
                        );
                    }
                }
            }
            MSG_UPDATE_DOMAIN => {
                let domain_id = match target_domain {
                    Some(d) => d,
                    None => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some({
                                diagnostics.record(
                                    "validation",
                                    json!({"message":"domain parameter required"}),
                                    true,
                                );
                                json!({"error":"missing_domain","reason":"domain parameter required","diagnostics":diagnostics.receipt(false)})
                            }),
                        );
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
                            return (
                                ContractStatus::ExecutionFailed,
                                Some({
                                    diagnostics.record(
                                        "validation",
                                        json!({"message":"invalid process specification"}),
                                        true,
                                    );
                                    json!({"error":"invalid_spec","reason":"invalid process specification","diagnostics":diagnostics.receipt(false)})
                                }),
                            );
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
                        return (ContractStatus::Completed, Some(data));
                    }
                    Err(e) => {
                        return (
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
                return (
                    ContractStatus::ContractInvalid,
                    Some(json!({
                        "error": "unknown_message_type",
                        "reason": format!("kernel.supervisor does not support {}", msg.message_type),
                    })),
                );
            }
        }
    }
}
