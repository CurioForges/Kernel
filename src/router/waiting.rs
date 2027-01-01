//! A waiting location owned by each sending generation.
use super::*;

pub(super) struct WaitingMessage {
    pub seq: u64,
    pub message: KernelMessage,
    pub accepts_stream: bool,
    pub operation: Option<SessionOperation>,
    pub payload: Payload,
}

#[derive(Default)]
pub(super) struct WaitingMessages(HashMap<String, Vec<WaitingMessage>>);

impl WaitingMessages {
    pub fn push(&mut self, domain: &str, pending: WaitingMessage) {
        self.0.entry(domain.into()).or_default().push(pending);
    }

    pub fn remove(&mut self, domain: &str, id: &str) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.0.entry(domain.into())
        {
            entry
                .get_mut()
                .retain(|pending| pending.message.message_id != id);
            if entry.get().is_empty() {
                entry.remove();
            }
        }
    }

    pub fn take_all(&mut self) -> Vec<WaitingMessage> {
        self.0.drain().flat_map(|(_, messages)| messages).collect()
    }
}

impl DomainEntry {
    pub(super) fn waiting_for(&self, generation: u64) -> Option<&Arc<Mutex<WaitingMessages>>> {
        if self.instance_id == generation && self.pipe_tx.is_some() {
            Some(&self.waiting)
        } else {
            self.candidate
                .as_ref()
                .filter(|candidate| candidate.instance_id == generation)
                .map(|candidate| &candidate.waiting)
        }
    }

    fn waiting_containers(&self) -> impl Iterator<Item = &Arc<Mutex<WaitingMessages>>> {
        std::iter::once(&self.waiting)
            .chain(self.candidate.iter().map(|candidate| &candidate.waiting))
    }

    pub(super) fn take_waiting_for<'a>(
        &'a self,
        target: &'a str,
    ) -> impl Iterator<Item = WaitingMessage> + 'a {
        self.waiting_containers()
            .flat_map(move |waiting| waiting.lock().0.remove(target).unwrap_or_default())
    }
}

impl KernelRouter {
    pub(crate) fn is_assembled(&self, domain: &str) -> bool {
        self.domains
            .read()
            .get(domain)
            .is_some_and(|entry| entry.assembled)
    }

    pub(crate) fn restore_assembled_domain(&self, domain: &str) {
        self.domains
            .write()
            .entry(domain.into())
            .or_default()
            .assembled = true;
    }

    /// Called after the ready generation's route publication and lock release.
    pub(crate) fn deliver_waiting_for_target(&self, target: &str) {
        let sources: Vec<_> = self
            .domains
            .read()
            .iter()
            .filter(|(_, entry)| {
                entry
                    .waiting_containers()
                    .any(|waiting| waiting.lock().0.contains_key(target))
            })
            .map(|(source, _)| source.clone())
            .collect();

        for source in sources {
            let gate = self.domain_gate(&source);
            let _ingress = gate.lock();
            let waiting: Vec<_> = {
                let domains = self.domains.read();
                if !domains
                    .get(target)
                    .is_some_and(|entry| entry.status == DomainStatus::Active)
                {
                    break;
                }
                domains
                    .get(&source)
                    .into_iter()
                    .flat_map(|entry| entry.take_waiting_for(target))
                    .collect()
            };
            for WaitingMessage {
                seq,
                message,
                accepts_stream,
                operation,
                payload,
            } in waiting
            {
                let mut request =
                    serde_json::from_str(&payload).expect("validated request encoding");
                self.dispatch_domain_target(
                    &source,
                    seq,
                    message,
                    accepts_stream,
                    operation.as_ref(),
                    &mut request,
                    &payload,
                    false,
                    None,
                );
            }
        }
    }

    pub(super) fn fail_waiting(&self, waiting: Vec<WaitingMessage>, cause: &'static str) {
        let status = if cause == "target_unassembled" {
            ContractStatus::TargetInvalid
        } else {
            ContractStatus::ExecutionFailed
        };
        for pending in waiting {
            let msg = pending.message;
            let gate = self.ledger.message_gate(&msg.message_id);
            let _publication = gate.lock();
            if let Some(record) = self.ledger.fail_waiting_locked(
                &msg.message_id,
                status,
                json!({"error": cause, "execution_outcome": "not_started"}),
            ) {
                self.publish_delivery_receipt(&msg.source_domain, record.to_receipt());
            }
        }
    }

    pub(super) fn cancel_waiting_invocation(&self, source: &str, generation: u64, seq: u64) {
        let waiting = {
            let domains = self.domains.read();
            let Some(container) = domains
                .get(source)
                .and_then(|entry| entry.waiting_for(generation))
            else {
                return;
            };
            let mut cancelled = Vec::new();
            container.lock().0.retain(|_, messages| {
                cancelled.extend(messages.extract_if(.., |pending| {
                    pending.seq == seq && (pending.accepts_stream || pending.operation.is_some())
                }));
                !messages.is_empty()
            });
            cancelled
        };
        self.fail_waiting(waiting, "invocation_cancelled");
    }
}
