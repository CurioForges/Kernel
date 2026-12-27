//! Subscription and ordering for committed runtime facts. Producers own
//! object state and hold its publication lock through the in-memory handoff.
use std::collections::{HashMap, hash_map::Entry};
use std::sync::mpsc::Sender;

use parking_lot::Mutex;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::core::protocol::{
    DeliveryPolicy, KERNEL_EVENTS_TARGET, KernelMessage, KernelToDomainFrame,
    MSG_SYSTEM_DOMAIN_EVENT, now_millis,
};
use crate::services::outbox::PipeSender;

pub(crate) struct ObjectState {
    pub object_type: &'static str,
    pub id: Value,
    pub state: Value,
}

pub(crate) struct Fact {
    pub event_type: &'static str,
    pub cause: &'static str,
    pub object: ObjectState,
}

pub(crate) struct DomainEvents {
    outbound: Sender<(PipeSender, KernelToDomainFrame)>,
    subscribers: Mutex<HashMap<String, HashMap<u64, Subscription>>>,
}

struct Subscription {
    id: Uuid,
    pipe: PipeSender,
    sequence: u64,
}

impl DomainEvents {
    pub(crate) fn new(outbound: Sender<(PipeSender, KernelToDomainFrame)>) -> Self {
        Self {
            outbound,
            subscribers: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn is_active(&self, domain: &str, instance: u64) -> bool {
        self.subscribers.lock().get(domain).and_then(|instances| instances.get(&instance))
            .is_some_and(|subscription| subscription.sequence != 0)
    }

    pub(crate) fn is_pending(&self, domain: &str, instance: u64) -> bool {
        self.subscribers.lock().get(domain).and_then(|instances| instances.get(&instance))
            .is_some_and(|subscription| subscription.sequence == 0)
    }

    pub(crate) fn fail_snapshot(&self, domain: &str, instance: u64, reason: &str) {
        let mut subscribers = self.subscribers.lock();
        if let Entry::Occupied(mut entry) = subscribers.entry(domain.to_owned()) {
            if let Some(mut subscription) = entry.get_mut().remove(&instance) {
                self.send(domain, instance, &mut subscription, Uuid::new_v4(), now_millis(),
                    json!({"kind":"snapshot_failed", "reason":reason}));
            }
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    /// The caller keeps the snapshot's authority locked through this handoff.
    /// A rolling candidate gets its snapshot only after it is installed.
    pub(crate) fn subscribe(
        &self,
        domain: &str,
        instance: u64,
        pipe: PipeSender,
        snapshot: Option<impl FnOnce() -> Vec<ObjectState>>,
    ) -> Uuid {
        let mut subscribers = self.subscribers.lock();
        match subscribers
            .entry(domain.to_owned())
            .or_default()
            .entry(instance)
        {
            Entry::Occupied(entry) => entry.get().id,
            Entry::Vacant(entry) => {
                let subscription = entry.insert(Subscription {
                    id: Uuid::new_v4(),
                    pipe,
                    sequence: 0,
                });
                if let Some(snapshot) = snapshot {
                    self.snapshot(domain, instance, subscription, snapshot());
                }
                subscription.id
            }
        }
    }

    pub(crate) fn activate(
        &self,
        domain: &str,
        instance: u64,
        snapshot: impl FnOnce() -> Vec<ObjectState>,
    ) {
        if let Some(subscription) = self
            .subscribers
            .lock()
            .get_mut(domain)
            .and_then(|instances| instances.get_mut(&instance))
            .filter(|subscription| subscription.sequence == 0)
        {
            self.snapshot(domain, instance, subscription, snapshot());
        }
    }

    pub(crate) fn unsubscribe(&self, domain: &str, instance: u64) {
        let mut subscribers = self.subscribers.lock();
        if let Entry::Occupied(mut entry) = subscribers.entry(domain.to_owned()) {
            entry.get_mut().remove(&instance);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub(crate) fn publish(&self, recipients: &[(&str, u64)], fact: Fact) {
        let mut subscribers = self.subscribers.lock();
        let event_id = Uuid::new_v4();
        let timestamp = now_millis();
        for &(domain, instance) in recipients {
            if let Some(subscription) = subscribers
                .get_mut(domain)
                .and_then(|instances| instances.get_mut(&instance))
                .filter(|subscription| subscription.sequence != 0)
            {
                self.send(
                    domain,
                    instance,
                    subscription,
                    event_id,
                    timestamp,
                    json!({
                        "kind": "change",
                        "event_type": fact.event_type,
                        "cause": fact.cause,
                        "object": {"type": fact.object.object_type, "id": fact.object.id},
                        "state": fact.object.state,
                    }),
                );
            }
        }
    }

    fn snapshot(
        &self,
        domain: &str,
        instance: u64,
        subscription: &mut Subscription,
        snapshot: Vec<ObjectState>,
    ) {
        let timestamp = now_millis();
        for object in snapshot {
            self.send(
                domain,
                instance,
                subscription,
                Uuid::new_v4(),
                timestamp,
                json!({
                    "kind": "snapshot_item",
                    "object": {"type": object.object_type, "id": object.id},
                    "state": object.state,
                }),
            );
        }
        self.send(
            domain,
            instance,
            subscription,
            Uuid::new_v4(),
            timestamp,
            json!({
                "kind": "snapshot_complete",
            }),
        );
    }

    fn send(
        &self,
        domain: &str,
        instance: u64,
        subscription: &mut Subscription,
        event_id: Uuid,
        timestamp: i64,
        mut data: Value,
    ) {
        subscription.sequence += 1;
        data["event_id"] = json!(event_id);
        data["subscription_id"] = json!(subscription.id);
        data["sequence"] = json!(subscription.sequence);
        data["timestamp"] = json!(timestamp);
        data["recipient"] = json!({"domain_id": domain, "instance_id": instance});
        let frame = KernelToDomainFrame::Deliver(KernelMessage {
            session: None,
            result_mode: Default::default(),
            logical_id: String::new(),
            message_id: event_id.to_string(),
            source_domain: "kernel".into(),
            target: KERNEL_EVENTS_TARGET.into(),
            targets: vec![KERNEL_EVENTS_TARGET.into()],
            message_type: MSG_SYSTEM_DOMAIN_EVENT.into(),
            delivery: DeliveryPolicy::Ephemeral,
            params: json!({}),
            timestamp,
            data,
        });
        if self
            .outbound
            .send((subscription.pipe.clone(), frame))
            .is_err()
        {
            subscription
                .pipe
                .fail("kernel system frame handoff disconnected");
        }
    }
}
