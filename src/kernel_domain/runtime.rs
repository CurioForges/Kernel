use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use serde_json::{Value, json};

impl KernelHandlers {
    pub(super) fn runtime(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;

        match msg.message_type.as_str() {
            MSG_QUERY_RUNTIME | MSG_QUERY_DOMAIN_ASSEMBLY => {}
            _ => {
                return (
                    ContractStatus::ContractInvalid,
                    Some(json!({
                        "error": "unknown_message_type",
                        "reason": format!("kernel.runtime does not support {}", msg.message_type),
                    })),
                );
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
            None => self.router.domain_ids(),
        };
        let supervisor = self.router.supervisor();
        let mut domain_list = Vec::new();
        for id in ids {
            let read = |state: Option<&crate::supervisor::DomainState>| {
                let (status, instance_id, handlers) = self.router.domain_handler_details(&id)?;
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
            "ledger": self.router.ledger().retention_counts(),
            "observations": {"dropped_total": self.router.observer().dropped_total()},
            "logging": {"persistence_error":self.router.logger().persistence_error(), "records_missed":self.router.logger().missed()},
        });

        return (ContractStatus::Completed, Some(response_data));
    }
}
