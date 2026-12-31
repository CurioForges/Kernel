//! Passive ownership of undelivered business messages. Only route publication,
//! source retirement and target deassembly drive this container.
use super::*;

#[derive(Clone)]
pub(super) struct Pending {
    message: KernelMessage,
    source_generation: u64,
    seq: u64,
    accepts_stream: bool,
    session: Option<SessionOperation>,
    payload: Payload,
}

#[derive(Default)]
pub(super) struct PendingPool(HashMap<String, Vec<Pending>>);

impl PendingPool {
    pub(super) fn remove(&mut self, target: &str, id: &str) -> Option<Pending> {
        let entries = self.0.get_mut(target)?;
        let index = entries.iter().position(|p| p.message.message_id == id)?;
        let result = entries.remove(index);
        if entries.is_empty() {
            self.0.remove(target);
        }
        Some(result)
    }

    fn matching(&self, predicate: impl Fn(&Pending) -> bool) -> Vec<(String, String)> {
        self.0
            .iter()
            .flat_map(|(target, entries)| {
                entries
                    .iter()
                    .filter(|entry| predicate(entry))
                    .map(|entry| (target.clone(), entry.message.message_id.clone()))
            })
            .collect()
    }
}

impl KernelRouter {
    pub(super) fn try_park(
        &self,
        message: &KernelMessage,
        seq: u64,
        accepts_stream: bool,
        session: Option<&SessionOperation>,
        payload: &Payload,
    ) -> bool {
        let Some((target, _)) = parse_target_address(&message.target) else {
            return false;
        };
        if target == crate::core::protocol::KERNEL_DOMAIN_ID {
            return false;
        }
        if self
            .domains
            .read()
            .get(target)
            .is_some_and(|entry| entry.status == DomainStatus::Active && entry.pipe_tx.is_some())
        {
            return false;
        }
        let Some(supervisor) = self.supervisor() else {
            return false;
        };
        let Some(origin) = self.ledger.source_instance(&message.message_id) else {
            return false;
        };
        let gate = self.ledger.message_gate(&message.message_id);
        let _publication = gate.lock();
        let admitted = supervisor.inspect_domain(target, |state| {
            if !state.is_some_and(|state| state.accepts_offline_messages()) {
                return None;
            }
            let domains = self.domains.read();
            if domains.get(target).is_some_and(|entry| {
                entry.status == DomainStatus::Active && entry.pipe_tx.is_some()
            }) {
                return None;
            }
            if !domains
                .get(&message.source_domain)
                .is_some_and(|entry| entry.owns_pending_source(origin))
            {
                return Some(false);
            }
            self.pending
                .lock()
                .0
                .entry(target.to_owned())
                .or_default()
                .push(Pending {
                    message: message.clone(),
                    source_generation: origin,
                    seq,
                    accepts_stream,
                    session: session.cloned(),
                    payload: payload.clone(),
                });
            Some(true)
        });
        let Some(admitted) = admitted else {
            return false;
        };
        let (record, created) = self.ledger.record_initial_target_state_locked(
            &message.message_id, &message.logical_id, seq, &message.source_domain,
            &message.target, &message.message_type, message.delivery,
            if admitted { ContractStatus::Sent } else { ContractStatus::ExecutionFailed },
            (!admitted).then(|| json!({"error":"source_generation_replaced","execution_outcome":"not_dispatched"})),
        );
        if admitted && (!created || record.status != ContractStatus::Sent) {
            self.pending.lock().remove(target, &message.message_id);
        }
        let receipt = record.to_receipt();
        self.publish_pending_receipt(&message.source_domain, receipt);
        true
    }

    fn publish_pending_receipt(&self, source: &str, receipt: MessageReceipt) {
        self.observer.emit(
            source,
            &receipt.target,
            &receipt.message_id,
            &receipt.logical_id,
            receipt.seq,
            &receipt.message_type,
            receipt.status,
            receipt.data.clone(),
        );
        self.send_receipt(source, receipt);
    }

    pub(super) fn finish_pending(
        &self,
        message: &KernelMessage,
        status: ContractStatus,
        data: Value,
    ) {
        let (target, _) = parse_target_address(&message.target).expect("parked target address");
        if let ReceiptTransition::Advanced {
            source_domain,
            receipt,
        } = self.ledger.advance_status_locked(
            target,
            &message.message_id,
            &message.target,
            status,
            Some(data),
            &mut None,
        ) {
            self.publish_pending_receipt(&source_domain, receipt);
        }
    }

    pub(crate) fn deliver_pending_target(&self, target: &str, generation: u64) {
        // No work is scheduled independently of an actual publication event.
        if self.domain_instance_id(target) != Some(generation) {
            return;
        }
        let entries = self
            .pending
            .lock()
            .0
            .get(target)
            .cloned()
            .unwrap_or_default();
        for entry in entries {
            let gate = self.domain_gate(&entry.message.source_domain);
            let _source = gate.lock();
            let mut request: Request =
                serde_json::from_str(&entry.payload).expect("accepted request JSON");
            self.dispatch_domain_target(
                &entry.message.source_domain.clone(),
                entry.seq,
                entry.message,
                entry.accepts_stream,
                entry.session.as_ref(),
                &mut request,
                &entry.payload,
                Some(entry.source_generation),
            );
        }
    }

    fn fail_pending_matching(&self, predicate: impl Fn(&Pending) -> bool, reason: &str) {
        let ids = self.pending.lock().matching(&predicate);
        for (target, id) in ids {
            let gate = self.ledger.message_gate(&id);
            let _publication = gate.lock();
            let pending = self.pending.lock().remove(&target, &id);
            if let Some(entry) = pending {
                self.finish_pending(
                    &entry.message,
                    ContractStatus::ExecutionFailed,
                    json!({"error":reason,"execution_outcome":"not_dispatched"}),
                );
            }
        }
    }

    pub(crate) fn fail_pending_source(&self, domain: &str, generation: u64, reason: &str) {
        self.fail_pending_matching(
            |p| p.message.source_domain == domain && p.source_generation == generation,
            reason,
        );
    }

    pub(super) fn fail_pending_target(&self, target: &str, reason: &str) {
        self.fail_pending_matching(
            |p| parse_target_address(&p.message.target).is_some_and(|(d, _)| d == target),
            reason,
        );
    }

    /// Caller already owns the message gate.
    pub(super) fn cancel_pending_id(&self, source: &str, generation: u64, id: &str) -> bool {
        let target = self
            .pending
            .lock()
            .matching(|p| {
                p.message.message_id == id
                    && p.source_generation == generation
                    && p.message.source_domain == source
            })
            .into_iter()
            .next()
            .map(|(target, _)| target);
        let Some(target) = target else {
            return false;
        };
        let pending = self.pending.lock().remove(&target, id);
        if let Some(entry) = pending {
            self.finish_pending(
                &entry.message,
                ContractStatus::ExecutionFailed,
                json!({"error":"invocation_cancelled","execution_outcome":"not_dispatched"}),
            );
            true
        } else {
            false
        }
    }
}
