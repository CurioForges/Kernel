use super::*;
use crate::core::protocol::LogRecord;
use crate::services::logs::causal::{Node, Parent, Period};

/// A handler may still be unwinding after its message has reached a terminal
/// state. Only its running scope can close periods during that interval.
pub(super) struct HandlerScope {
    node: Arc<Node>,
    period: Arc<Period>,
    owner: String,
    generation: u64,
    channel: String,
    periods: HashMap<u64, (String, Arc<Period>)>,
}

impl HandlerScope {
    fn owns(&self, domain: &str, generation: u64, channel: &str) -> bool {
        self.owner == domain && self.generation == generation && self.channel == channel
    }
}

impl KernelLedger {
    pub(crate) fn bind_causal_node(&self, node: Node) {
        if let Some(binding) = self.bindings.lock().get_mut(&node.id) {
            binding.node = Some(Arc::new(node));
        }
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
        let child = context["period_instance"]
            .as_u64()
            .and_then(|key| scope.periods.get(&key).map(|(_, period)| (key, period)));
        Parent {
            attribution: "verified",
            message: Some(id.into()),
            route: Some(scope.node.target.clone()),
            context: Some(child.map_or(&scope.period, |(_, period)| period).clone()),
            period: child.map(|(key, _)| key),
        }
    }

    pub(crate) fn causal_log(
        &self,
        domain: &str,
        generation: u64,
        channel: &str,
        context: &Value,
        mut record: LogRecord,
    ) -> Option<(LogRecord, Option<Arc<Period>>)> {
        let event = context["event"].as_str();
        let Some(id) = context["message_id"].as_str() else {
            return event.is_none().then_some((record, None));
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
                        period: Period::new(node.id.clone(), node.parent.context.clone()),
                        node,
                        owner: domain.into(),
                        generation,
                        channel: channel.into(),
                        periods: HashMap::new(),
                    };
                    entry.insert(scope);
                }
            }
            return None;
        }
        let scope = scopes
            .get_mut(id)
            .filter(|s| s.owns(domain, generation, channel));
        if event.is_none() {
            if let Some(scope) = scope.filter(|_| live.is_some() && context["expired"] != true) {
                let mut meta = scope.node.log_context(&scope.owner, scope.generation);
                let mut period = &scope.period;
                if let Some(instance) = context["period_instance"].as_u64()
                    && let Some((name, child)) = scope.periods.get(&instance)
                {
                    meta["period_instance"] = json!(instance);
                    meta["period_name"] = json!(name);
                    meta["producer_route"] = json!(format!("{}.{name}", scope.node.target));
                    period = child;
                }
                meta["period_id"] = json!(period.id);
                record.causal = Some(meta);
                return Some((record, Some(period.clone())));
            }
            record.causal = Some(json!({"event":"log","attribution":"unverified"}));
            return Some((record, None));
        }
        let scope = scope?;
        let finished = matches!(
            context["status"].as_str(),
            Some("completed" | "failed" | "cancelled")
        );
        if event == Some("handler_exit") {
            if finished {
                scopes.remove(id);
            }
            return None;
        }
        let instance = context["period_instance"].as_u64().filter(|&id| id != 0)?;
        match event {
            Some("period_start") if live.is_some() => {
                let Some(name) = context["name"].as_str().filter(|name| {
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                }) else {
                    return None;
                };
                scope.periods.entry(instance).or_insert_with(|| {
                    (
                        name.into(),
                        Period::new(Period::child_id(id, instance), Some(scope.period.clone())),
                    )
                });
            }
            Some("period_finish") if finished => {
                scope.periods.remove(&instance);
            }
            _ => {}
        }
        None
    }

    pub(crate) fn retire_execution_scopes(&self, generation: u64) {
        self.scopes
            .lock()
            .retain(|_, scope| scope.generation != generation);
    }
}

#[cfg(test)]
#[path = "../../../tests/cases/logging/retirement.rs"]
mod retirement;
