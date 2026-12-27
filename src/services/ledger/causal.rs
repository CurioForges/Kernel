use super::*;
use crate::core::protocol::LogRecord;
use crate::services::logs::causal::{self, Node, Parent};

/// A handler may still be unwinding after its message has reached a terminal
/// state. Only its running scope can close periods during that interval.
pub(super) struct HandlerScope {
    node: Arc<Node>,
    owner: String,
    generation: u64,
    channel: String,
    periods: HashMap<u64, String>,
}

impl HandlerScope {
    fn owns(&self, domain: &str, generation: u64, channel: &str) -> bool {
        self.owner == domain && self.generation == generation && self.channel == channel
    }

    fn fact(&self, event: &str) -> LogRecord {
        self.node.fact(event, &self.owner, Some(self.generation))
    }

    fn period_fields(&self, record: &mut LogRecord, instance: u64, name: &str) {
        if let Some(meta) = record.causal.as_mut() {
            meta["period_instance"] = json!(instance);
            meta["period_name"] = json!(name);
            meta["producer_route"] = json!(format!("{}.{name}", self.node.target));
        }
    }

    fn finish(mut self, status: &str, event: &str) {
        for (instance, name) in std::mem::take(&mut self.periods) {
            let mut record = self.fact("period_interrupted");
            self.period_fields(&mut record, instance, &name);
            record.causal.as_mut().unwrap()["scope_status"] = json!("interrupted");
            causal::record(record);
        }
        let mut record = self.fact(event);
        record.causal.as_mut().unwrap()["scope_status"] = json!(status);
        causal::record(record);
    }
}

impl KernelLedger {
    pub(crate) fn bind_causal_node(&self, node: Node) {
        let record = node.fact("submission", "kernel", None);
        if let Some(binding) = self.bindings.lock().get_mut(&node.id) {
            binding.node = Some(Arc::new(node));
        }
        causal::record(record);
    }

    fn live_execution(&self, id: &str, channel: &str, generation: u64) -> Option<Arc<Node>> {
        let node = {
            let entries = self.bindings.lock();
            let binding = entries.get(id)?;
            if binding.terminal
                || binding.persistence_failed
                || binding.target_instance != generation
                || binding.channel.as_deref() != Some(channel)
            {
                return None;
            }
            binding.node.clone()?
        };
        let state = self.state.lock();
        (state.nucleus.get(id)?.status == ContractStatus::Started).then_some(node)
    }

    pub(crate) fn causal_parent(
        &self,
        domain: &str,
        generation: u64,
        channel: &str,
        context: &Value,
    ) -> Parent {
        let Some(id) = context["message_id"].as_str() else {
            return Parent::unresolved(context);
        };
        let gate = self.message_gate(id);
        let _gate = gate.lock();
        let unverified = || Parent {
            attribution: "unverified",
            ..Parent::default()
        };
        if context["expired"] == true || self.live_execution(id, channel, generation).is_none() {
            return unverified();
        }
        let scopes = self.scopes.lock();
        let Some(scope) = scopes
            .get(id)
            .filter(|s| s.owns(domain, generation, channel))
        else {
            return unverified();
        };
        let period = context["period_instance"]
            .as_u64()
            .filter(|instance| scope.periods.contains_key(instance));
        Parent {
            attribution: "verified",
            message: Some(id.into()),
            route: Some(scope.node.target.clone()),
            period,
        }
    }

    pub(crate) fn causal_log(
        &self,
        domain: &str,
        generation: u64,
        channel: &str,
        context: &Value,
        mut record: LogRecord,
    ) {
        let event = context["event"].as_str();
        let Some(id) = context["message_id"].as_str() else {
            if event.is_none() {
                causal::record(record);
            }
            return;
        };
        let gate = self.message_gate(id);
        let _gate = gate.lock();
        let live = self.live_execution(id, channel, generation);
        let mut scopes = self.scopes.lock();
        if event == Some("handler_enter") {
            if let Some(node) = live {
                let entry = scopes.entry(id.to_owned());
                if let std::collections::hash_map::Entry::Vacant(entry) = entry {
                    let scope = HandlerScope {
                        node,
                        owner: domain.into(),
                        generation,
                        channel: channel.into(),
                        periods: HashMap::new(),
                    };
                    causal::record(scope.fact("handler_enter"));
                    entry.insert(scope);
                }
            }
            return;
        }
        let scope = scopes
            .get_mut(id)
            .filter(|s| s.owns(domain, generation, channel));
        if event.is_none() {
            if let Some(scope) = scope.filter(|_| live.is_some() && context["expired"] != true) {
                let mut fact = scope.fact("log");
                if let Some(instance) = context["period_instance"].as_u64()
                    && let Some(name) = scope.periods.get(&instance)
                {
                    scope.period_fields(&mut fact, instance, name);
                }
                record.causal = fact.causal;
            } else {
                record.causal = Some(json!({"event":"log","attribution":"unverified"}));
            }
            causal::record(record);
            return;
        }
        let Some(scope) = scope else { return };
        let status = match context["status"].as_str() {
            Some(status @ ("completed" | "failed" | "cancelled")) => Some(status),
            _ => None,
        };
        if event == Some("handler_exit") {
            if let Some(status) = status {
                scopes.remove(id).unwrap().finish(status, "handler_exit");
            }
            return;
        }
        let Some(instance) = context["period_instance"].as_u64().filter(|&id| id != 0) else {
            return;
        };
        match event {
            Some("period_start") if live.is_some() => {
                let Some(name) = context["name"].as_str().filter(|name| {
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                }) else {
                    return;
                };
                if !scope.periods.contains_key(&instance) {
                    let mut record = scope.fact("period_start");
                    scope.period_fields(&mut record, instance, name);
                    scope.periods.insert(instance, name.into());
                    causal::record(record);
                }
            }
            Some("period_finish") => {
                if let Some(status) = status
                    && let Some(name) = scope.periods.remove(&instance)
                {
                    let mut record = scope.fact("period_finish");
                    scope.period_fields(&mut record, instance, &name);
                    record.causal.as_mut().unwrap()["scope_status"] = json!(status);
                    causal::record(record);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn retire_execution_scopes(&self, generation: u64) {
        let ids: Vec<_> = self
            .scopes
            .lock()
            .iter()
            .filter(|(_, scope)| scope.generation == generation)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let gate = self.message_gate(&id);
            let _gate = gate.lock();
            if let Some(scope) = self.scopes.lock().remove(&id) {
                scope.finish("interrupted", "handler_interrupted");
            }
        }
    }

    pub(crate) fn capture_transition(&self, delivery: &DeliveryRecord, producer: &str) {
        let bindings = self.bindings.lock();
        let Some(binding) = bindings.get(&delivery.message_id) else {
            return;
        };
        let Some(node) = binding.node.as_ref() else {
            return;
        };
        let generation = (binding.target_instance != 0).then_some(binding.target_instance);
        let record = Self::transition_fact(node, delivery, producer, generation);
        drop(bindings);
        causal::record(record);
    }

    pub(super) fn transition_fact(
        node: &Node,
        delivery: &DeliveryRecord,
        producer: &str,
        generation: Option<u64>,
    ) -> LogRecord {
        let mut record = node.fact(
            "message_status",
            producer,
            generation.filter(|_| producer != "kernel"),
        );
        let meta = record.causal.as_mut().unwrap();
        meta["status"] = json!(delivery.status);
        meta["receipt_timestamp"] = json!(delivery.updated_at);
        meta["execution_generation"] = json!(generation);
        meta["attempt"] = json!(generation.map(|generation| format!("{}:{generation}", node.id)));
        if producer == "kernel" {
            meta["cause"] = json!(
                delivery
                    .data
                    .as_ref()
                    .and_then(|value| value["error"].as_str())
            );
        }
        record
    }
}
