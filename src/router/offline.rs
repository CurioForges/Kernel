//! A source generation owns its passive pool; only the existing domain
//! directory protects the container, with no independent queue lock or worker.
use super::*;

#[derive(Clone)]
pub(super) struct Pending {
    message: KernelMessage,
    seq: u64,
    accepts_stream: bool,
    session: Option<SessionOperation>,
    payload: Payload,
}

#[derive(Clone, Default)]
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

    fn remove_id(&mut self, id: &str) -> Option<Pending> {
        let target = self.0.iter().find(|(_, entries)| entries.iter()
            .any(|entry| entry.message.message_id == id))?.0.clone();
        self.remove(&target, id)
    }

    fn for_target(&self, target: &str) -> &[Pending] {
        self.0.get(target).map(Vec::as_slice).unwrap_or_default()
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
            let mut domains = self.domains.write();
            if domains.get(target).is_some_and(|entry| {
                entry.status == DomainStatus::Active && entry.pipe_tx.is_some()
            }) {
                return None;
            }
            let Some(pool) = domains.get_mut(&message.source_domain)
                .and_then(|entry| entry.pending_for_generation_mut(origin)) else {
                return Some(false);
            };
            pool.0.entry(target.to_owned()).or_default().push(Pending {
                message: message.clone(),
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
            if let Some(pool) = self.domains.write().get_mut(&message.source_domain)
                .and_then(|entry| entry.pending_for_generation_mut(origin))
            {
                pool.remove(target, &message.message_id);
            }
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
        // Publication visits the registered source generations and performs
        // one target lookup per pool. It never searches unrelated messages.
        let entries: Vec<_> = {
            let domains = self.domains.read();
            domains.values().flat_map(|source| {
                let active = source.pending.for_target(target).iter()
                    .cloned().map(|pending| (source.instance_id, pending));
                let candidate = source.candidate.iter().flat_map(|candidate| {
                    candidate.pending.for_target(target).iter().cloned()
                        .map(|pending| (candidate.instance_id, pending))
                });
                active.chain(candidate)
            }).collect()
        };
        for (origin, entry) in entries {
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
                Some(origin),
            );
        }
    }

    fn fail_pending_entries(&self, entries: impl IntoIterator<Item = Pending>, reason: &str) {
        for entry in entries {
            let gate = self.ledger.message_gate(&entry.message.message_id);
            let _publication = gate.lock();
            self.finish_pending(
                &entry.message,
                ContractStatus::ExecutionFailed,
                json!({"error":reason,"execution_outcome":"not_dispatched"}),
            );
        }
    }

    /// Retirement consumes the exact source generation's container.
    pub(super) fn fail_pending_pool(&self, pool: PendingPool, reason: &str) {
        self.fail_pending_entries(pool.0.into_values().flatten(), reason);
    }

    pub(super) fn fail_pending_target(&self, target: &str, reason: &str) {
        let entries = {
            let mut domains = self.domains.write();
            let mut entries = Vec::new();
            for source in domains.values_mut() {
                if let Some(bucket) = source.pending.0.remove(target) {
                    entries.extend(bucket);
                }
                if let Some(candidate) = source.candidate.as_mut()
                    && let Some(bucket) = candidate.pending.0.remove(target)
                {
                    entries.extend(bucket);
                }
            }
            entries
        };
        self.fail_pending_entries(entries, reason);
    }

    /// Caller already owns the source ingress and message gates.
    pub(super) fn cancel_pending_id(&self, source: &str, generation: u64, id: &str) -> bool {
        let pending = self.domains.write().get_mut(source)
            .and_then(|entry| entry.pending_for_generation_mut(generation))
            .and_then(|pool| pool.remove_id(id));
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
