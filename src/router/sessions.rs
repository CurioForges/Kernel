use std::collections::HashMap;

use serde_json::json;

use crate::services::events::{DomainEvents, Fact, ObjectState};

#[derive(PartialEq, Eq)]
pub(super) struct Participant {
    pub(super) domain: String,
    pub(super) generation: u64,
}

pub(super) struct Session {
    pub(super) id: String,
    pub(super) source: Participant,
    pub(super) execution: Participant,
    pub(super) target: String,
    pub(super) opened: bool,
}

impl Session {
    pub(super) fn participants(&self) -> [(&str, u64); 2] {
        [
            (&self.source.domain, self.source.generation),
            (&self.execution.domain, self.execution.generation),
        ]
    }

    pub(super) fn includes(&self, generation: u64) -> bool {
        self.source.generation == generation || self.execution.generation == generation
    }

    pub(super) fn object(&self, status: &'static str) -> ObjectState {
        ObjectState {
            object_type: "session",
            id: json!(self.id),
            state: json!({
                "status": status,
                "target": self.target,
                "source": {"domain_id": self.source.domain, "instance_id": self.source.generation},
                "execution": {"domain_id": self.execution.domain, "instance_id": self.execution.generation},
            }),
        }
    }

    pub(super) fn publish(
        &self,
        events: &DomainEvents,
        event_type: &'static str,
        cause: &'static str,
        status: &'static str,
    ) {
        let peers = self.participants();
        let recipients = if self.source == self.execution {
            &peers[..1]
        } else {
            &peers[..]
        };
        events.publish(
            recipients,
            Fact {
                event_type,
                cause,
                object: self.object(status),
            },
        );
    }
}

pub(super) type Sessions = HashMap<String, Session>;

pub(super) fn snapshot(sessions: &Sessions, generation: u64) -> Vec<ObjectState> {
    let mut visible: Vec<_> = sessions
        .values()
        .filter(|session| session.opened && session.includes(generation))
        .collect();
    visible.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    visible
        .into_iter()
        .map(|session| session.object("active"))
        .collect()
}
