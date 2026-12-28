use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use serde_json::{Value, json};

const OBSERVER_QUERY_LIMIT_MAX: u64 = 1_000;

impl KernelHandlers {
    pub(super) fn observer(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let source_domain = msg.source_domain.as_str();

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_OBSERVER => {
                if !self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_OBSERVER_TARGET,
                    true,
                    None,
                ) {
                    return (
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error":"domain_generation_retired"})),
                    );
                }
                let event = self.router.observer().domain_state_snapshot();
                self.router.send_to_instance(
                    source_domain,
                    Some(invocation.generation),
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
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_OBSERVER_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_OBSERVER => {
                self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_OBSERVER_TARGET,
                    false,
                    None,
                );
                return (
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

                let all_events = self.router.observer().snapshot();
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

                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "count": filtered.len(),
                        "events": filtered,
                    })),
                );
            }
        }
    }
}
