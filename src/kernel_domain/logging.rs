use super::{Invocation, KernelHandlers, Outcome};
use crate::core::protocol::*;
use crate::router::LogSubscriptionFilter;
use crate::services::logs::history_groups::LogHistoryView;
use crate::services::logs::logging::LogQuery;
use serde_json::{Value, json};

impl KernelHandlers {
    pub(super) fn logger(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;

        match msg.message_type.as_str() {
            MSG_SUBSCRIBE_LOGS => {
                let level = msg.params.get("level").and_then(Value::as_str);
                let filter_domain = msg
                    .params
                    .get("source_domain")
                    .or_else(|| msg.params.get("domain"))
                    .and_then(Value::as_str);
                let filter = LogSubscriptionFilter::new(level, filter_domain);
                if !self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_LOGGER_TARGET,
                    true,
                    Some(filter),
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
                        "target": KERNEL_LOGGER_TARGET,
                    })),
                );
            }
            MSG_UNSUBSCRIBE_LOGS => {
                self.router.change_stream_subscription(
                    &msg.source_domain,
                    invocation.generation,
                    KERNEL_LOGGER_TARGET,
                    false,
                    None,
                );
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "status": "unsubscribed",
                        "target": KERNEL_LOGGER_TARGET,
                    })),
                );
            }
            MSG_QUERY_LOGS => {
                let (query, view) = match LogQuery::from_params(&msg.params).and_then(|query| {
                    LogHistoryView::from_params(&msg.params, &query).map(|view| (query, view))
                }) {
                    Ok(query) => query,
                    Err(error) => {
                        return (
                            ContractStatus::ContractInvalid,
                            Some(json!({"error":"invalid_log_query","reason":error.to_string()})),
                        );
                    }
                };
                let group_id = match view {
                    LogHistoryView::Records(group_id) => group_id,
                    LogHistoryView::Groups(listing) => {
                        return match self.router.logger().query_log_groups(&query, &listing) {
                            Ok(page) => (ContractStatus::Completed, Some(json!(page))),
                            Err(error) => (
                                ContractStatus::ExecutionFailed,
                                Some(
                                    json!({"error":"query_logs_failed","reason":error.to_string()}),
                                ),
                            ),
                        };
                    }
                };
                match self.router.logger().query_log_records(&query, group_id) {
                    Ok(page) => {
                        let related = query.message_id.is_some()
                            || query.logical_id.is_some()
                            || query.period_instance.is_some()
                            || query.source_route.is_some()
                            || query.producer_route.is_some()
                            || query.status.is_some()
                            || query.source_generation.is_some()
                            || query.producer_generation.is_some()
                            || query.execution_generation.is_some();
                        let mut meta = json!({});
                        if related {
                            match self
                                .router
                                .logger()
                                .unknown_period_ends(&page, self.router.ledger().instance_id())
                            {
                                Ok(unknown) => {
                                    meta = json!({
                                        "coverage":"observed", "records_missed":self.router.logger().missed(),
                                        "period_ends_unknown":unknown,
                                    })
                                }
                                Err(error) => {
                                    return (
                                        ContractStatus::ExecutionFailed,
                                        Some(json!({
                                            "error":"query_logs_failed","reason":error.to_string(),
                                        })),
                                    );
                                }
                            }
                        }
                        meta["logs"] = json!(page.logs);
                        meta["total"] = json!(page.total);
                        meta["has_more"] = json!(page.has_more);
                        meta["next_before_id"] = json!(page.next_before_id);
                        return (ContractStatus::Completed, Some(meta));
                    }
                    Err(err) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({
                                "error": "query_logs_failed",
                                "reason": err.to_string(),
                            })),
                        );
                    }
                }
            }
            MSG_QUERY_PROGRESS => {
                let active = self.router.logger().active_progress();
                let count = active.len();
                return (
                    ContractStatus::Completed,
                    Some(json!({
                        "progress": active,
                        "count": count,
                    })),
                );
            }
            other => {
                return (
                    ContractStatus::ExecutionFailed,
                    Some(json!({
                        "error": "unsupported_logger_message_type",
                        "message_type": other,
                    })),
                );
            }
        }
    }
}
