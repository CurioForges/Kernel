use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::core::protocol::{
    ContractStatus, DomainToKernelFrame, InboundReceipt, KERNEL_REGISTRY_TARGET,
    KERNEL_STORAGE_TARGET, KernelToDomainFrame, LogFramePayload, MSG_REGISTER_HANDLERS, MSG_STORAGE_DELETE,
    MSG_STORAGE_INSERT, MSG_STORAGE_QUERY, MSG_STORAGE_UPDATE, OutboundMessage,
};
use crate::core::packet::{Packet, Payload};
use crate::router::KernelRouter;
use crate::services::outbox::PipeReceiver;

thread_local! {
    static HANDLER_CONTEXT: RefCell<Option<(*const DomainPipeClient, String)>> = const { RefCell::new(None) };
}

pub struct DomainPipeClient {
    domain_id: String,
    instance_id: u64,
    router: Arc<KernelRouter>,
    inbox: Mutex<PipeReceiver>,
    next_seq: std::sync::atomic::AtomicU64,
    submit: Mutex<()>,
}

impl DomainPipeClient {
    pub(crate) fn new(
        domain_id: String,
        instance_id: u64,
        router: Arc<KernelRouter>,
        inbox: Mutex<PipeReceiver>,
    ) -> Self {
        Self {
            domain_id,
            instance_id,
            router,
            inbox,
            next_seq: std::sync::atomic::AtomicU64::new(1),
            submit: Mutex::new(()),
        }
    }

    pub fn domain_id(&self) -> &str {
        &self.domain_id
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn next_seq(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::Relaxed)
    }

    /// Primitive 1: Registers the list of message handlers this domain can process.
    pub fn register_handlers(&self, handlers: &[Value]) -> String {
        self.send_one(
            vec![KERNEL_REGISTRY_TARGET.to_string()],
            MSG_REGISTER_HANDLERS,
            json!({ "handlers": handlers }),
            json!({}),
        )
    }

    /// Primitive 2: Sends a two-layer message to one or more `"<domain>.<handler>"` targets.
    /// Returns ordered kernel-assigned child `message_id`s.
    pub fn send(
        &self,
        targets: Vec<String>,
        message_type: impl Into<String>,
        params: Value,
        data: Value,
    ) -> Vec<String> {
        let _submission = self.submit.lock();
        let seq = self.next_seq();
        self.send_with_seq(seq, targets, message_type, params, data)
    }

    /// Sends a message using an explicit domain-local sequence number `seq` (for testing idempotency).
    pub fn send_with_seq(
        &self,
        seq: u64,
        targets: Vec<String>,
        message_type: impl Into<String>,
        params: Value,
        data: Value,
    ) -> Vec<String> {
        self.send_with_seq_and_delivery(seq, targets, message_type, params, data, Default::default())
    }

    /// Submits with an explicit business delivery intent.
    pub fn send_with_seq_and_delivery(
        &self, seq: u64, targets: Vec<String>, message_type: impl Into<String>, params: Value,
        data: Value, delivery: crate::MessageDelivery,
    ) -> Vec<String> {
        let context = HANDLER_CONTEXT.with_borrow(|active| {
            active.as_ref().filter(|(client, _)| std::ptr::eq(*client, self))
                .map_or_else(|| json!({"root":true}), |(_, id)| json!({"message_id": id}))
        });
        let outbound = OutboundMessage {
            context,
            session: None,
            accepts_stream: false,
            seq,
            targets,
            message_type: message_type.into(),
            delivery: Some(delivery),
            params,
            data,
        };
        self.submit_frame(DomainToKernelFrame::Send(outbound))
            .unwrap_or_default()
    }

    pub(crate) fn submit_frame(&self, frame: DomainToKernelFrame) -> Option<Vec<String>> {
        self.submit_packet(frame, None)
    }

    pub(crate) fn submit_packet(&self, frame: DomainToKernelFrame, payload: Option<Payload>) -> Option<Vec<String>> {
        self.router.handle_packet_for_instance(&self.domain_id, self.instance_id, frame, payload)
    }

    /// Convenience for an explicitly single-target submission.
    pub fn send_one(
        &self,
        targets: Vec<String>,
        message_type: impl Into<String>,
        params: Value,
        data: Value,
    ) -> String {
        assert_eq!(targets.len(), 1, "send_one requires one target");
        self.send(targets, message_type, params, data)
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    pub fn send_one_with_seq(
        &self,
        seq: u64,
        targets: Vec<String>,
        message_type: impl Into<String>,
        params: Value,
        data: Value,
    ) -> String {
        assert_eq!(targets.len(), 1, "send_one_with_seq requires one target");
        self.send_with_seq(seq, targets, message_type, params, data)
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    /// Submits to one target with an explicit business delivery intent.
    pub fn send_one_with_delivery(
        &self, targets: Vec<String>, message_type: impl Into<String>, params: Value,
        data: Value, delivery: crate::MessageDelivery,
    ) -> String {
        assert_eq!(targets.len(), 1, "send_one_with_delivery requires one target");
        let _submission = self.submit.lock();
        self.send_with_seq_and_delivery(self.next_seq(), targets, message_type, params, data, delivery)
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    /// Primitive 3: Reports a lifecycle receipt (`Received`, `Started`, `Completed`, `ExecutionFailed`) back to the Kernel.
    pub fn report_receipt(
        &self,
        message_id: impl Into<String>,
        target: impl Into<String>,
        status: ContractStatus,
        data: Option<Value>,
    ) {
        self.report_execution(message_id, target, status, data);
    }

    pub(crate) fn report_execution(
        &self,
        message_id: impl Into<String>,
        target: impl Into<String>,
        status: ContractStatus,
        data: Option<Value>,
    ) -> bool {
        self.router.handle_inbound_receipt_for_instance(&self.domain_id, self.instance_id, InboundReceipt {
            message_id: message_id.into(),
            target: target.into(),
            status,
            data,
        })
    }

    pub(crate) fn execute_handler(
        &self, id: &str, execute: impl FnOnce() -> (ContractStatus, Option<Value>),
    ) -> (ContractStatus, Option<Value>) {
        let mark = |context| self.submit_frame(DomainToKernelFrame::Log(LogFramePayload {
            context, record: None, flat: None,
        }));
        mark(json!({"event":"handler_enter", "message_id":id}));
        let previous = HANDLER_CONTEXT.replace(Some((self, id.into())));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(execute));
        HANDLER_CONTEXT.replace(previous);
        let result = result.unwrap_or_else(|_| (ContractStatus::ExecutionFailed, Some(json!({"error":"handler_panicked"}))));
        let status = if result.0 == ContractStatus::Completed { "completed" } else { "failed" };
        mark(json!({"event":"handler_exit", "message_id":id, "status":status}));
        result
    }

    /// Helper: Sends a `StorageInsert` message to `kernel.storage`.
    pub fn storage_insert(&self, params: Value, data: Value) -> String {
        self.send_one(
            vec![KERNEL_STORAGE_TARGET.to_string()],
            MSG_STORAGE_INSERT,
            params,
            data,
        )
    }

    /// Helper: Sends a `StorageQuery` message to `kernel.storage`.
    pub fn storage_query(&self, params: Value) -> String {
        self.send_one(
            vec![KERNEL_STORAGE_TARGET.to_string()],
            MSG_STORAGE_QUERY,
            params,
            json!({}),
        )
    }

    /// Helper: Sends a `StorageUpdate` message to `kernel.storage`.
    pub fn storage_update(&self, params: Value, data: Value) -> String {
        self.send_one(
            vec![KERNEL_STORAGE_TARGET.to_string()],
            MSG_STORAGE_UPDATE,
            params,
            data,
        )
    }

    /// Helper: Sends a `StorageDelete` message to `kernel.storage`.
    pub fn storage_delete(&self, params: Value) -> String {
        self.send_one(
            vec![KERNEL_STORAGE_TARGET.to_string()],
            MSG_STORAGE_DELETE,
            params,
            json!({}),
        )
    }

    /// Receives the next frame (`Deliver(KernelMessage)` or `Receipt(MessageReceipt)`) from the Kernel pipe.
    pub fn recv_frame(&self) -> Result<KernelToDomainFrame, mpsc::RecvError> {
        let inbox = self.inbox.lock();
        loop {
            let frame = inbox.recv()?;
            let deliver = self.router.delivery_is_live(&frame);
            inbox.acknowledge().map_err(|_| mpsc::RecvError)?;
            if deliver {
                return Ok(frame);
            }
        }
    }

    /// Receives the next frame with a timeout.
    pub fn recv_frame_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<KernelToDomainFrame, mpsc::RecvTimeoutError> {
        self.recv_packet(timeout)?.materialize().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
    }

    pub(crate) fn recv_packet(&self, timeout: std::time::Duration) -> Result<Packet, mpsc::RecvTimeoutError> {
        let inbox = self.inbox.lock();
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let frame = inbox.recv_packet(deadline.saturating_duration_since(std::time::Instant::now()))?;
            let deliver = self.router.delivery_is_live(&frame.frame);
            inbox.acknowledge().map_err(|_| mpsc::RecvTimeoutError::Disconnected)?;
            if deliver {
                return Ok(frame);
            }
        }
    }

    /// Drains all currently queued frames from this domain's pipe without blocking.
    pub fn drain_frames(&self) -> Vec<KernelToDomainFrame> {
        let mut out = Vec::new();
        let inbox = self.inbox.lock();
        while let Ok(frame) = inbox.try_recv() {
            let deliver = self.router.delivery_is_live(&frame);
            if inbox.acknowledge().is_err() {
                break;
            }
            if deliver {
                out.push(frame);
            }
        }
        out
    }
}
