use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use serde_json::json;

impl KernelHandlers {
    pub(super) fn events(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let domain = &msg.source_domain;
        let generation = invocation.generation;
        let result = match msg.message_type.as_str() {
            MSG_SUBSCRIBE_DOMAIN_EVENTS => self.router.subscribe_domain_events_for_generation(domain, generation)
                .map(|id| json!({"target":KERNEL_EVENTS_TARGET, "status":"subscribed", "subscription_id":id})),
            MSG_UNSUBSCRIBE_DOMAIN_EVENTS => {
                if self.router.unsubscribe_domain_events_for_generation(domain, generation) {
                    Ok(json!({"target":KERNEL_EVENTS_TARGET, "status":"unsubscribed"}))
                } else {
                    Err(json!({"error":"domain_has_sessions"}))
                }
            }
            _ => Err(json!({"error":"unknown_message_type"})),
        };
        match result {
            Ok(data) => (ContractStatus::Completed, Some(data)),
            Err(error) => (ContractStatus::ExecutionFailed, Some(error)),
        }
    }
}
