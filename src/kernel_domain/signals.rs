use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};

impl KernelHandlers {
    pub(super) fn telemetry(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let source_domain = msg.source_domain.as_str();

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_TELEMETRY => {
                if !self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_TELEMETRY_TARGET,
                    true,
                    None,
                ) {
                    return (
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error":"domain_generation_retired"})),
                    );
                }
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_TELEMETRY_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_TELEMETRY => {
                self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_TELEMETRY_TARGET,
                    false,
                    None,
                );
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_TELEMETRY_TARGET,
                    })),
                );
            }
            _ => {
                self.router.push_ui_inbox(msg.clone());

                let subs: Vec<String> = self.router.stream_subscribers(KERNEL_TELEMETRY_TARGET);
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
                        if let Some(tx) = self.router.subscriber_pipe(&sub_domain) {
                            let _ = self.router.send_system_event(tx, event_msg);
                        }
                    }
                }

                return (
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

    pub(super) fn notify(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let source_domain = msg.source_domain.as_str();

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_NOTIFY => {
                if !self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_NOTIFY_TARGET,
                    true,
                    None,
                ) {
                    return (
                        ContractStatus::ExecutionFailed,
                        Some(json!({"error":"domain_generation_retired"})),
                    );
                }
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "subscribed",
                        "target": KERNEL_NOTIFY_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_NOTIFY => {
                self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_NOTIFY_TARGET,
                    false,
                    None,
                );
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_NOTIFY_TARGET,
                    })),
                );
            }
            _ => {
                self.router.push_ui_inbox(msg.clone());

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
                    "warn" | "warning" => {
                        self.router.logger().warning("NOTIFY", source_domain, text)
                    }
                    "error" | "critical" => {
                        self.router.logger().error("NOTIFY", source_domain, text)
                    }
                    _ => self.router.logger().info("NOTIFY", source_domain, text),
                }

                let subs: Vec<String> = self.router.stream_subscribers(KERNEL_NOTIFY_TARGET);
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
                        if let Some(tx) = self.router.subscriber_pipe(&sub_domain) {
                            let _ = self.router.send_system_event(tx, event_msg);
                        }
                    }
                }

                return (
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
}
