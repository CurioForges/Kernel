use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use crate::{handler_contracts, handler_discovery};
use serde_json::json;

impl KernelHandlers {
    pub(super) fn registry(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let domain = msg.source_domain.as_str();
        let generation = invocation.generation;
        match msg.message_type.as_str() {
            MSG_REGISTER_HANDLERS => {
                let diagnostics = self.router.process_diagnostics(domain, generation);
                let handlers = match handler_contracts::compile(domain, &msg.params["handlers"], &self.objects) {
                    Ok(handlers) => handlers,
                    Err(error) => {
                        self.router
                            .reject_candidate_registration(domain, generation);
                        if let Some(diagnostics) = &diagnostics {
                            diagnostics.record(
                                "registration",
                                json!({"code":error["error"]}),
                                true,
                            );
                        }
                        return (ContractStatus::ContractInvalid, Some(error));
                    }
                };
                if let Err(error) = self.router.storage().ensure_domain_table(domain) {
                    if let Some(diagnostics) = &diagnostics {
                        diagnostics.record_error("registration", &error, true);
                    }
                    return (
                        ContractStatus::ExecutionFailed,
                        Some(json!({
                            "error":"domain_storage_unavailable", "reason":error.to_string(),
                        })),
                    );
                }
                let mut names: Vec<_> = handlers.keys().collect();
                names.sort();
                let registered_routes: Vec<_> = names
                    .iter()
                    .map(|name| format!("{domain}.{name}"))
                    .collect();
                let registered_handlers: Vec<_> = names
                    .into_iter()
                    .zip(&registered_routes)
                    .map(|(name, target)| {
                        json!({
                            "target":target, "domain":domain, "handler":name,
                            "description":handler_discovery::purpose(&handlers[name].definition),
                        })
                    })
                    .collect();
                match self
                    .router
                    .register_handlers_for_generation(domain, generation, handlers)
                {
                    Ok(status) => (
                        ContractStatus::Completed,
                        Some(json!({
                            "domain":domain, "status":status,
                            "registered_routes":registered_routes, "handlers":registered_handlers,
                        })),
                    ),
                    Err(code) => {
                        if let Some(diagnostics) = diagnostics {
                            diagnostics.record("registration", json!({"code":code}), true);
                        }
                        (
                            ContractStatus::ContractInvalid,
                            Some(handler_contracts::error(code, domain, None, "handlers", "")),
                        )
                    }
                }
            }
            MSG_UNREGISTER_HANDLERS => (
                ContractStatus::Completed,
                Some(json!({
                    "domain":domain,
                    "unregistered_routes":self.router.unregister_handlers_for_generation(domain, generation),
                })),
            ),
            MSG_QUERY_HANDLERS => match self.router.query_handlers(&msg.params) {
                Ok(data) => (ContractStatus::Completed, Some(data)),
                Err(code) => (
                    ContractStatus::ContractInvalid,
                    Some(json!({
                        "error":code, "reason":handler_discovery::error_message(code),
                    })),
                ),
            },
            other => (
                ContractStatus::ExecutionFailed,
                Some(json!({
                    "error":"unsupported_registry_message_type", "message_type":other,
                })),
            ),
        }
    }
}
