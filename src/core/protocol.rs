use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const MAX_IPC_FRAME: usize = 16 * 1024 * 1024;

/// Standard Unix timestamp in seconds with fractional precision (matches Python `time.time()`).
pub fn now_secs_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn default_info_level() -> String {
    "INFO".to_string()
}

/// Outcome of an ephemeral progress update; independent of message receipts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Unified Multi-State Structured Log Record.
///
/// Supports 3 core operational patterns:
/// 1. **Hierarchical / Lifecycle Logs**: `DEBUG`, `INFO`, `WARNING`, `ERROR`, `CRITICAL` with `layer`, `component`, and `phase` execution pairing.
/// 2. **Ephemeral Progress**: `ephemeral=true` with `key`, `frac`, `waiting`, and `done`. Dispatched only in-memory / SSE, never written to SQLite `hub_logs`.
/// 3. **Console Only**: `console_only=true` (high-frequency heartbeats). Printed only to terminal, excluded from both `hub_logs` and SSE fanout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub causal: Option<Value>,
    /// Kernel-assigned correlation for supervised process output and lifecycle events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<LifecycleLog>,
    /// Kernel-bound origin; None for historical records predating this field.
    #[serde(default)]
    pub source_domain: Option<String>,
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default = "now_secs_f64")]
    pub ts: f64,
    #[serde(default = "default_info_level")]
    pub level: String,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub component: String,
    #[serde(default)]
    pub message: String,
    /// Execution lifecycle pairing marker (`"start"` / `"finish"` / `""`).
    #[serde(default)]
    pub phase: String,
    /// High-frequency telemetry visible only on console/terminal (no DB, no SSE).
    #[serde(default)]
    pub console_only: bool,
    /// Live progress/telemetry dispatched only via SSE/pub-sub (never pollutes SQLite disk tables).
    #[serde(default)]
    pub ephemeral: bool,
    /// Stable key for in-place frontend progress bar updating.
    #[serde(default)]
    pub key: Option<String>,
    /// Determinate progress fraction in range [0.0, 1.0]. None indicates indeterminate spinner.
    #[serde(default)]
    pub frac: Option<f64>,
    /// True when the task is waiting/queuing before active execution.
    #[serde(default)]
    pub waiting: bool,
    /// True when the ephemeral task is finished (signals termination, not necessarily success).
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ProgressState>,
    /// Kernel-internal owner process generation. Never serialized to domains or web clients.
    #[serde(skip)]
    pub source_instance: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LifecycleLog {
    pub operation_id: uuid::Uuid,
    pub operation: String,
    pub generation: Option<u64>,
    pub pid: Option<u32>,
    pub stage: String,
}

impl Default for LogRecord {
    fn default() -> Self {
        Self {
            causal: None,
            lifecycle: None,
            source_domain: None,
            id: None,
            ts: now_secs_f64(),
            level: "INFO".to_string(),
            layer: String::new(),
            component: String::new(),
            message: String::new(),
            phase: String::new(),
            console_only: false,
            ephemeral: false,
            key: None,
            frac: None,
            waiting: false,
            done: false,
            state: None,
            source_instance: None,
        }
    }
}

/// Payload wrapper for log frames arriving from child domains over IPC.
/// Tolerates either `{"frame_type": "log", "record": {...}}` or flattened `{"frame_type": "log", ...}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogFramePayload {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub context: Value,
    #[serde(default)]
    pub record: Option<LogRecord>,
    #[serde(flatten)]
    pub flat: Option<LogRecord>,
}

impl LogFramePayload {
    pub fn from_record(record: LogRecord) -> Self {
        Self {
            context: Value::Null,
            record: Some(record),
            flat: None,
        }
    }

    pub fn into_record(self) -> LogRecord {
        if let Some(r) = self.record {
            r
        } else if let Some(f) = self.flat {
            f
        } else {
            LogRecord::default()
        }
    }
}


/// Built-in kernel target for domain handler registration.
pub const KERNEL_REGISTRY_TARGET: &str = "kernel.registry";
pub(crate) const KERNEL_DOMAIN_ID: &str = "kernel";

// Keep the original address on the envelope and receipts. Only route selection
// uses the canonical address for the historical web_ui endpoints.
pub(crate) fn routed_target<'a>(target: &'a str, message_type: &str) -> &'a str {
    if target == "web_ui.metric_tick"
        || (target.starts_with("web_ui")
            && matches!(message_type, "MetricTick" | "StockTelemetry" | "SensorTelemetry"))
    {
        KERNEL_TELEMETRY_TARGET
    } else if target == "web_ui" || target.starts_with("web_ui.") {
        KERNEL_NOTIFY_TARGET
    } else {
        target
    }
}
/// Built-in kernel target for message-driven domain storage CRUD.
pub const KERNEL_STORAGE_TARGET: &str = "kernel.storage";
/// Built-in kernel target for querying logs and active task progress.
pub const KERNEL_LOGGER_TARGET: &str = "kernel.logger";
/// Built-in kernel target for streaming runtime telemetry and metrics.
pub const KERNEL_TELEMETRY_TARGET: &str = "kernel.telemetry";
/// Built-in kernel target for system notifications and alerts.
pub const KERNEL_NOTIFY_TARGET: &str = "kernel.notify";
/// Built-in kernel target for domain assembly and runtime state query.
pub const KERNEL_RUNTIME_TARGET: &str = "kernel.runtime";
/// Built-in kernel target for global message lifecycle observation.
pub const KERNEL_OBSERVER_TARGET: &str = "kernel.observer";
/// Built-in kernel target for domain supervisor lifecycle control.
pub const KERNEL_SUPERVISOR_TARGET: &str = "kernel.supervisor";

/// Built-in lifecycle / registry message types.
pub const MSG_REGISTER_HANDLERS: &str = "RegisterHandlers";
pub const MSG_UNREGISTER_HANDLERS: &str = "UnregisterHandlers";
pub const MSG_QUERY_HANDLERS: &str = "QueryHandlers";

/// Built-in runtime query message types.
pub const MSG_QUERY_RUNTIME: &str = "QueryRuntime";
pub const MSG_QUERY_DOMAIN_ASSEMBLY: &str = "QueryDomainAssembly";

/// Built-in observer message types.
pub const MSG_QUERY_OBSERVER: &str = "QueryObserver";
pub const MSG_SUBSCRIBE_OBSERVER: &str = "SubscribeObserver";
pub const MSG_UNSUBSCRIBE_OBSERVER: &str = "UnsubscribeObserver";
pub const MSG_SYSTEM_OBSERVER_EVENT: &str = "ObservationEvent";

/// Directed runtime facts from authoritative commits.
pub const KERNEL_EVENTS_TARGET: &str = "kernel.events";
pub const MSG_SUBSCRIBE_DOMAIN_EVENTS: &str = "SubscribeDomainEvents";
pub const MSG_UNSUBSCRIBE_DOMAIN_EVENTS: &str = "UnsubscribeDomainEvents";
pub const MSG_SYSTEM_DOMAIN_EVENT: &str = "DomainEvent";

/// Built-in supervisor control message types.
pub const MSG_START_DOMAIN: &str = "StartDomain";
pub const MSG_STOP_DOMAIN: &str = "StopDomain";
pub const MSG_RESTART_DOMAIN: &str = "RestartDomain";
pub const MSG_UPDATE_DOMAIN: &str = "UpdateDomain";

/// Built-in logging message types.
pub const MSG_QUERY_LOGS: &str = "QueryLogs";
pub const MSG_QUERY_PROGRESS: &str = "QueryProgress";
pub const MSG_SUBSCRIBE_LOGS: &str = "SubscribeLogs";
pub const MSG_UNSUBSCRIBE_LOGS: &str = "UnsubscribeLogs";

/// Built-in telemetry message types.
pub const MSG_SUBSCRIBE_TELEMETRY: &str = "SubscribeTelemetry";
pub const MSG_UNSUBSCRIBE_TELEMETRY: &str = "UnsubscribeTelemetry";

/// Built-in notification message types.
pub const MSG_SUBSCRIBE_NOTIFY: &str = "SubscribeNotify";
pub const MSG_UNSUBSCRIBE_NOTIFY: &str = "UnsubscribeNotify";

/// Built-in system event message types pushed to subscribed domain pipes.
pub const MSG_SYSTEM_LOG_EVENT: &str = "LogEvent";
pub const MSG_SYSTEM_TELEMETRY_EVENT: &str = "TelemetryEvent";
pub const MSG_SYSTEM_NOTIFY_EVENT: &str = "NotifyEvent";

/// Built-in storage CRUD message types ("Storage as Messaging").
pub const MSG_STORAGE_INSERT: &str = "StorageInsert";
pub const MSG_STORAGE_ASSOCIATION_QUERY: &str = "StorageAssociationQuery";
pub const MSG_STORAGE_QUERY: &str = "StorageQuery";
pub const MSG_STORAGE_UPDATE: &str = "StorageUpdate";
pub const MSG_STORAGE_DELETE: &str = "StorageDelete";

/// C4 存储枢纽对象接口消息类型（大文件不进管道，域只拿 object_id）。
pub const MSG_STORAGE_OBJECT_PUT: &str = "StorageObjectPut";
pub const MSG_STORAGE_OBJECT_COMMIT: &str = "StorageObjectCommit";
pub const MSG_STORAGE_OBJECT_GET: &str = "StorageObjectGet";
pub const MSG_STORAGE_OBJECT_DELETE: &str = "StorageObjectDelete";
pub const MSG_STORAGE_OBJECT_LIST: &str = "StorageObjectList";

/// Built-in domain message delivery persistence / QoS types.
pub const MSG_DELIVERY_DURABLE: &str = "Durable";
pub const MSG_DELIVERY_VOLATILE: &str = "Volatile";
pub const MSG_DELIVERY_EPHEMERAL: &str = "Ephemeral";

/// Metadata descriptor for a registered domain handler (`<domain>.<handler>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandlerDescriptor {
    /// Full route address `"<domain>.<handler>"`.
    pub target: String,
    /// Owning domain identifier.
    pub domain: String,
    /// Handler name within the domain.
    pub handler: String,
    /// Explicit producer-declared purpose.
    pub description: String,
    pub contract: Value,
    pub instance_id: u64,
    /// Current lifecycle status of the owning domain.
    pub status: DomainStatus,
}

/// Delivery persistence policy resolved from `message_type` for domain messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryPolicy {
    /// Persisted in SQLite; live metadata and explicit failures reside in memory.
    #[default]
    Durable,
    /// Tracked in the in-memory ledger and observer only; never written to SQLite `messages`.
    Volatile,
    /// High-frequency transient stream: tracked in-memory only while in-flight, never written to SQLite,
    /// and automatically evicted from the in-memory ledger upon reaching a terminal status.
    Ephemeral,
}

impl DeliveryPolicy {
    pub(crate) fn is_infrastructure_query(target: &str, message_type: &str) -> bool {
        match target {
            KERNEL_OBSERVER_TARGET => message_type == MSG_QUERY_OBSERVER,
            KERNEL_RUNTIME_TARGET => {
                matches!(message_type, MSG_QUERY_RUNTIME | MSG_QUERY_DOMAIN_ASSEMBLY)
            }
            KERNEL_REGISTRY_TARGET => message_type == MSG_QUERY_HANDLERS,
            KERNEL_STORAGE_TARGET => matches!(
                message_type, MSG_STORAGE_QUERY | MSG_STORAGE_ASSOCIATION_QUERY
            ),
            KERNEL_LOGGER_TARGET => matches!(message_type, MSG_QUERY_LOGS | MSG_QUERY_PROGRESS),
            _ => false,
        }
    }

    /// Resolves the delivery persistence policy from `target` and `message_type`.
    pub fn resolve(target: &str, message_type: &str) -> Self {
        if Self::is_infrastructure_query(target, message_type) {
            return Self::Ephemeral;
        }
        if target == KERNEL_REGISTRY_TARGET
            || target == KERNEL_STORAGE_TARGET
            || target == KERNEL_LOGGER_TARGET
            || target == KERNEL_NOTIFY_TARGET
            || target == "web_ui.push_alert"
        {
            return Self::Volatile;
        }
        if target == KERNEL_TELEMETRY_TARGET || target == "web_ui.metric_tick" {
            return Self::Ephemeral;
        }
        Self::from_message_type(message_type)
    }

    /// Maps a `message_type` string to its `DeliveryPolicy`.
    /// Defaults custom business message types to `Durable` for backwards compatibility.
    pub fn from_message_type(message_type: &str) -> Self {
        if message_type.eq_ignore_ascii_case(MSG_DELIVERY_VOLATILE) {
            Self::Volatile
        } else if message_type.eq_ignore_ascii_case(MSG_DELIVERY_EPHEMERAL) {
            Self::Ephemeral
        } else {
            Self::Durable
        }
    }
}

/// Lifecycle states of a managed Domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainStatus {
    /// Process spawned by kernel, awaiting `RegisterHandlers` message.
    Spawning,
    /// Handlers registered and ready to receive messages.
    Active,
    /// Process crashed or pipe closed unexpectedly; routes revoked.
    Faulted,
    /// Cleanly stopped by kernel supervisor.
    Stopped,
}

/// Global contract and four-stage receipt status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContractStatus {
    // --- Standard 4-Stage Lifecycle Receipts ---
    /// Stage 1: The target outbox accepted the message (or the kernel accepted it for direct handling).
    /// This does not require a physical pipe write. See Constitution C3.
    Sent,
    /// Stage 2: The target reports receipt.
    Received,
    /// Stage 3: Target domain began executing the matched handler function.
    Started,
    /// Stage 4: The successful result satisfies the serving handler contract (terminal state).
    Completed,

    // --- Global Contract Rejection & Exception Statuses (Terminal) ---
    /// Target domain or handler does not exist or is not Active (kernel does NOT send message).
    TargetInvalid,
    /// Malformed frame or invalid contract metadata.
    ContractInvalid,
    /// A handler reported success, but its result failed its declared schema.
    ResponseContractInvalid,
    /// Target handler returned an error, crashed mid-flight, or timed out.
    ExecutionFailed,
}

impl ContractStatus {
    /// Monotonic stage rank used by the kernel ledger to reject duplicate or out-of-order regressions.
    pub fn stage_rank(self) -> u8 {
        match self {
            ContractStatus::Sent => 1,
            ContractStatus::Received => 2,
            ContractStatus::Started => 3,
            ContractStatus::Completed
            | ContractStatus::TargetInvalid
            | ContractStatus::ContractInvalid
            | ContractStatus::ResponseContractInvalid
            | ContractStatus::ExecutionFailed => 4,
        }
    }

    /// Returns true if this status represents a terminal state for `message_id`.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ContractStatus::Completed
                | ContractStatus::TargetInvalid
                | ContractStatus::ContractInvalid
                | ContractStatus::ResponseContractInvalid
                | ContractStatus::ExecutionFailed
        )
    }

    /// Returns true if a target domain is allowed to report this status in an `InboundReceipt`.
    pub fn is_valid_inbound_receipt(self) -> bool {
        matches!(
            self,
            ContractStatus::Received
                | ContractStatus::Started
                | ContractStatus::Completed
                | ContractStatus::ExecutionFailed
        )
    }
}

/// Top-level JSON-Lines frame sent from a Domain (`stdout`) to the Kernel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame_type", rename_all = "snake_case")]
pub enum DomainToKernelFrame {
    /// SDK startup completion for kernel-owned ingress. Never a business message.
    Ready {
        #[serde(default)]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        storage_associations: Option<Value>,
    },
    /// Submit a new message for routing or storage.
    Send(OutboundMessage),
    /// Produce one incremental result for a running stream.
    StreamChunk(StreamChunk),
    /// Release the stream's send credit after consuming an increment.
    StreamCredit(StreamPosition),
    /// Stop an interaction belonging to this authenticated source generation and submission.
    CancelInvocation { seq: u64 },
    /// Report execution progress/completion receipt for a delivered message.
    Receipt(InboundReceipt),
    /// Structured multi-state log frame or ephemeral progress telemetry.
    Log(LogFramePayload),
}

/// Top-level JSON-Lines frame sent from the Kernel to a Domain (`stdin`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame_type", rename_all = "snake_case")]
pub enum KernelToDomainFrame {
    /// Outcome of the association declaration in this generation's Ready.
    ReadyResult {
        association_status: ReadyAssociationStatus,
        association_warnings: Vec<crate::AssociationWarning>,
    },
    /// Deliver a routed message to a target domain handler.
    Deliver(KernelMessage),
    /// Deliver one increment to the original calling generation.
    StreamChunk(StreamResult),
    /// Release the producing handler's send credit.
    StreamCredit(StreamPosition),
    /// Signal that the kernel has ended the stream for this executing generation.
    CancelInvocation { message_id: String, cause: String },
    /// Push a lifecycle receipt or contract status back to the sender domain.
    Receipt(MessageReceipt),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadyAssociationStatus {
    Applied,
    Rejected,
}

/// Coordinates of a stream increment within one kernel-assigned message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamPosition {
    pub message_id: String,
    pub index: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamChunk {
    #[serde(flatten)]
    pub position: StreamPosition,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamResult {
    #[serde(flatten)]
    pub chunk: StreamChunk,
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum SessionOperation {
    Open,
    Call { session_id: String },
    Close { session_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionContext {
    pub session_id: String,
    pub opening: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultMode {
    #[default]
    Single,
    Stream,
}

impl ResultMode {
    fn is_single(&self) -> bool {
        *self == Self::Single
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Outbound message submitted by a Domain (no `message_id` or `source_domain` needed).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundMessage {
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub context: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionOperation>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub accepts_stream: bool,
    /// Domain-local sequence number for pairing kernel-assigned `message_id` and submission deduplication.
    #[serde(default)]
    pub seq: u64,
    /// Target locations in `"<domain>.<handler>"` format.
    pub targets: Vec<String>,
    /// Message type (business message type or kernel storage CRUD type).
    pub message_type: String,
    /// Delivery policy declared by the SDK (business domains do not set this).
    #[serde(default)]
    pub delivery: Option<DeliveryPolicy>,
    /// Upper-layer contract parameter list (JSON Object).
    #[serde(default = "default_empty_object")]
    pub params: Value,
    /// Inner-layer actual data packet (standard JSON).
    #[serde(default = "default_empty_object")]
    pub data: Value,
}

/// Two-layer Kernel Message after the Kernel assigns `message_id` and binds `source_domain` from the pipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelMessage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionContext>,
    #[serde(default, skip_serializing_if = "ResultMode::is_single")]
    pub result_mode: ResultMode,
    /// Kernel submission identity shared by independently identified child messages.
    pub logical_id: String,
    // ========= Upper Layer: Kernel Contract Metadata =========
    /// Globally unique child message ID generated by the Kernel.
    pub message_id: String,
    /// Authenticated sender domain bound from the physical OS pipe.
    pub source_domain: String,
    /// Specific target `"<domain>.<handler>"` for this delivery.
    pub target: String,
    /// Full list of targets originally requested.
    pub targets: Vec<String>,
    /// Message type identifier.
    pub message_type: String,
    /// Delivery policy resolved at ingress (SDK-declared or inferred fallback).
    pub delivery: DeliveryPolicy,
    /// Parameter list (JSON Object).
    pub params: Value,
    /// Kernel ingress timestamp (Unix milliseconds).
    pub timestamp: i64,

    // ========= Inner Layer: Standard JSON Data Packet =========
    /// Actual business data payload. Domain schema changes only affect this inner JSON.
    pub data: Value,
}

/// Receipt frame reported by a target Domain back to the Kernel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboundReceipt {
    /// Kernel-assigned child message ID.
    pub message_id: String,
    /// Target `"<domain>.<handler>"` reporting this status.
    pub target: String,
    /// Reported stage (`Received`, `Started`, `Completed`, or `ExecutionFailed`).
    pub status: ContractStatus,
    /// Optional return data packet (when `Completed`) or error diagnostic JSON (when `ExecutionFailed`).
    #[serde(default)]
    pub data: Option<Value>,
}

/// Standardized receipt frame delivered by the Kernel to the sender Domain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageReceipt {
    /// Kernel submission identity shared by independently identified child messages.
    pub logical_id: String,
    /// Kernel-assigned child message ID.
    pub message_id: String,
    /// Sender's original `seq` number for correlation.
    pub seq: u64,
    /// Specific target `"<domain>.<handler>"` that produced this status.
    pub target: String,
    /// Message type of the original message.
    pub message_type: String,
    /// Delivery policy of the original message (so terminal cleanup does not re-infer it).
    #[serde(default)]
    pub policy: DeliveryPolicy,
    /// Current contract or lifecycle status.
    pub status: ContractStatus,
    /// Optional response payload or error diagnostic JSON.
    pub data: Option<Value>,
    /// Kernel timestamp when this receipt was recorded (Unix milliseconds).
    pub timestamp: i64,
}

impl MessageReceipt {
    pub(crate) fn fit_ipc_frame(self) -> Self {
        struct ByteCount(usize);
        impl std::io::Write for ByteCount {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0 += bytes.len();
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        // Count the actual kernel envelope, including the newline, without buffering a second copy.
        let frame = KernelToDomainFrame::Receipt(self);
        let mut bytes = ByteCount(1);
        let oversized =
            serde_json::to_writer(&mut bytes, &frame).is_ok() && bytes.0 > MAX_IPC_FRAME;
        let KernelToDomainFrame::Receipt(mut receipt) = frame else {
            unreachable!();
        };
        if oversized {
            receipt.status = ContractStatus::ExecutionFailed;
            receipt.data = Some(serde_json::json!({
                "error": "response_too_large",
                "actual_bytes": bytes.0,
                "limit_bytes": MAX_IPC_FRAME,
            }));
        }
        receipt
    }
}

/// Real-time event emitted by the dedicated `KernelObserver` component.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObservationEvent {
    /// Kernel submission identity shared by independently identified child messages.
    pub logical_id: String,
    /// Monotonically increasing observation event sequence ID.
    pub event_id: u64,
    /// Event timestamp (Unix milliseconds).
    pub timestamp: i64,
    /// Authenticated sender domain.
    pub source_domain: String,
    /// Target `"<domain>.<handler>"`.
    pub target: String,
    /// Kernel-generated child message ID.
    pub message_id: String,
    /// Sender sequence number.
    pub seq: u64,
    /// Message type.
    pub message_type: String,
    /// Observed contract / lifecycle status.
    pub status: ContractStatus,
    /// Optional payload or diagnostic details.
    pub details: Option<Value>,
}

fn default_empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// Splits a `"<domain>.<handler>"` target string into `(domain, handler)`.
pub fn parse_target_address(target: &str) -> Option<(&str, &str)> {
    let (domain, handler) = target.split_once('.')?;
    if domain.trim().is_empty() || handler.trim().is_empty() || handler.contains('.') {
        return None;
    }
    Some((domain, handler))
}

/// Returns current Unix timestamp in milliseconds.
pub fn now_millis() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
