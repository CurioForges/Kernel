//! Ledger facade. Nucleus owns live messages and submission identities.
//! The durable database owns audited outcomes. The generation-scoped temporary
//! database owns settled submission identities without storing their outcomes.

mod causal;
mod history;
mod persistence;
use super::database::{DatabaseOwner, acquire_database_owner};
use persistence::{Persistence, Write};
pub(crate) use persistence::GROUP_SIZE as DELIVERY_GROUP_SIZE;
use crate::services::logs::causal::Node;

use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::core::packet::Payload;
use crate::core::nucleus::{AuditRecord, Message, Nucleus, SubmissionEntry};
use crate::core::protocol::{
    ContractStatus, DeliveryPolicy, InboundReceipt, KernelMessage,
    MessageReceipt, SessionContext, StreamChunk, StreamPosition, now_millis, parse_target_address,
};
use crate::services::logs::logging::KernelLogHub;
use crate::services::storage::StorageError;

/// 权威活消息表（唯一表名，M7 检查用）。
pub const KERNEL_LEDGER_TABLE: &str = "messages";
pub const KERNEL_LEDGER_COLUMNS: &[&str] = &[
    "message_id",
    "logical_id",
    "seq",
    "source_domain",
    "target",
    "message_type",
    "policy",
    "status",
    "data",
    "created_at",
    "updated_at",
];
/// Durable 终态审计表（只增）。
pub const AUDIT_TABLE: &str = "audit";
pub const AUDIT_COLUMNS: &[&str] = &[
    "id",
    "message_id",
    "logical_id",
    "seq",
    "source_domain",
    "target",
    "message_type",
    "policy",
    "status",
    "data",
    "created_at",
];


const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS messages(
  message_id TEXT PRIMARY KEY,logical_id TEXT NOT NULL,seq INTEGER NOT NULL,source_domain TEXT NOT NULL,
  target TEXT NOT NULL,message_type TEXT NOT NULL,policy TEXT NOT NULL DEFAULT 'durable',status TEXT NOT NULL,
  data TEXT,created_at INTEGER NOT NULL,updated_at INTEGER NOT NULL);
  CREATE INDEX IF NOT EXISTS idx_messages_logical ON messages(logical_id);
  CREATE INDEX IF NOT EXISTS idx_messages_status ON messages(status);";

const AUDIT_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS audit(
    id INTEGER PRIMARY KEY AUTOINCREMENT,message_id TEXT NOT NULL,logical_id TEXT NOT NULL,seq INTEGER NOT NULL,
    source_domain TEXT NOT NULL,target TEXT NOT NULL,message_type TEXT NOT NULL,policy TEXT NOT NULL,
    status TEXT NOT NULL,data TEXT,created_at INTEGER NOT NULL);
  CREATE INDEX IF NOT EXISTS idx_audit_message ON audit(message_id);
  CREATE INDEX IF NOT EXISTS idx_audit_logical ON audit(logical_id);";

fn policy_str(p: DeliveryPolicy) -> &'static str {
    match p {
        DeliveryPolicy::Durable => "durable",
        DeliveryPolicy::Volatile => "volatile",
        DeliveryPolicy::Ephemeral => "ephemeral",
    }
}

fn status_str(s: ContractStatus) -> &'static str {
    match s {
        ContractStatus::AwaitingTarget => "awaiting_target",
        ContractStatus::Sent => "sent",
        ContractStatus::Received => "received",
        ContractStatus::Started => "started",
        ContractStatus::Completed => "completed",
        ContractStatus::TargetInvalid => "target_invalid",
        ContractStatus::ContractInvalid => "contract_invalid",
        ContractStatus::ResponseContractInvalid => "response_contract_invalid",
        ContractStatus::ExecutionFailed => "execution_failed",
    }
}

fn parse_policy(raw: &str) -> Result<DeliveryPolicy, StorageError> {
    serde_json::from_value(Value::String(raw.to_string()))
        .map_err(|e| StorageError::CorruptLedgerRecord(e.to_string()))
}

fn parse_status(raw: &str) -> Result<ContractStatus, StorageError> {
    serde_json::from_value(Value::String(raw.to_string()))
        .map_err(|e| StorageError::CorruptLedgerRecord(e.to_string()))
}

/// Authoritative per-target delivery record (the facade's public row view).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub logical_id: String,
    pub message_id: String,
    pub seq: u64,
    pub source_domain: String,
    pub target: String,
    pub message_type: String,
    #[serde(default)]
    pub policy: DeliveryPolicy,
    pub status: ContractStatus,
    pub data: Option<Value>,
    pub created_at: i64,
    pub updated_at: i64,
}

pub(crate) struct DeliveryAdmission {
    record: DeliveryRecord,
    staged: bool,
    write: Option<Write>,
}

impl DeliveryRecord {
    pub fn to_receipt(&self) -> MessageReceipt {
        MessageReceipt {
            logical_id: self.logical_id.clone(),
            message_id: self.message_id.clone(),
            seq: self.seq,
            target: self.target.clone(),
            message_type: self.message_type.clone(),
            policy: self.policy,
            status: self.status,
            data: self.data.clone(),
            timestamp: self.updated_at,
        }
    }
}

/// Outcome of advancing a `message_id` record via an inbound receipt.
#[derive(Debug, Clone)]
pub enum ReceiptTransition {
    Advanced {
        source_domain: String,
        receipt: MessageReceipt,
    },
    DuplicateOrStale,
    UnknownDelivery,
    UnauthorizedTarget,
}

pub(crate) enum StreamChunkTransition {
    Forward {
        source: String,
        source_instance: u64,
        seq: u64,
    },
    Invalid(InboundReceipt),
}

#[derive(Clone)]
struct StreamBinding {
    next_index: u64,
    awaiting_credit: bool,
}

pub(crate) struct CancelledDelivery {
    pub(crate) source: String,
    pub(crate) receipt: MessageReceipt,
    pub(crate) target_instance: u64,
    pub(crate) channel_seq: u64,
    pub(crate) cause: &'static str,
    pub(crate) streaming: bool,
    pub(crate) session: bool,
}

/// 代际绑定（路由推导，非状态机的一部分）：origin=进程代际，channel=目标管道。
#[derive(Default, Clone)]
struct Binding {
    node: Option<Arc<Node>>,
    logical_id: String,
    origin: u64,
    channel: Option<String>,
    contract: Option<Arc<crate::handler_contracts::MessageContract>>,
    stream: Option<StreamBinding>,
    session: Option<SessionContext>,
    target_instance: u64,
    channel_seq: u64,
    persistence_failed: bool,
    /// 该 id 已提交终态。写入时标记，代际退役据此清理，不需要回查历史。
    terminal: bool,
}

#[derive(Default)]
struct LedgerState {
    nucleus: Nucleus<Payload>,
    // Each connection owns the history of exactly one source generation.
    submission_history: HashMap<String, Connection>,
    #[cfg(test)]
    open_submission_history: Option<fn() -> rusqlite::Result<Connection>>,
}

pub struct KernelLedger {
    next_id_seq: AtomicU64,
    instance_id: String,
    state: Mutex<LedgerState>,
    logger: OnceLock<Weak<KernelLogHub>>,
    bindings: Mutex<HashMap<String, Binding>>,
    scopes: Mutex<HashMap<String, causal::HandlerScope>>,
    persistence: Persistence,
    history: Option<Arc<Mutex<crate::services::daily::Files>>>,
    pub(crate) db_conn: Option<Arc<Mutex<Connection>>>,
    gates: Mutex<HashMap<String, std::sync::Weak<Mutex<()>>>>,
    evicted: AtomicU64,
    /// 累计提交的消息数（成功分配身份的目标数，不含过期重放）。
    sent_total: AtomicU64,
    /// 累计进入终态的消息数。
    terminal_total: AtomicU64,
    owner: Option<Arc<DatabaseOwner>>,
}

impl Default for KernelLedger {
    fn default() -> Self {
        Self::new()
    }
}

fn live_data(value: &Value) -> Payload {
    Arc::new(serde_json::to_string(value).expect("JSON value"))
}

fn record_from_message(m: &Message<Payload>) -> DeliveryRecord {
    let mut record = message_metadata(m);
    record.data = m.data.as_ref().map(|raw| serde_json::from_str(raw).expect("live JSON"));
    record
}

fn message_metadata(m: &Message<Payload>) -> DeliveryRecord {
    DeliveryRecord {
        logical_id: m.logical_id.clone(),
        message_id: m.message_id.clone(),
        seq: m.seq,
        source_domain: m.source.clone(),
        target: m.target.clone(),
        message_type: m.message_type.clone(),
        policy: m.policy,
        status: m.status,
        data: None,
        created_at: m.created_at,
        updated_at: m.updated_at,
    }
}

fn record_from_audit(a: &AuditRecord) -> DeliveryRecord {
    DeliveryRecord {
        logical_id: a.logical_id.clone(),
        message_id: a.message_id.clone(),
        seq: a.seq,
        source_domain: a.source.clone(),
        target: a.target.clone(),
        message_type: a.message_type.clone(),
        policy: a.policy,
        status: a.status,
        data: a.data.clone(),
        created_at: a.created_at,
        updated_at: a.created_at,
    }
}

impl KernelLedger {
    pub fn new() -> Self {
        Self::open_with_db(None).expect("cannot initialize kernel ledger")
    }

    pub fn open_with_db(path: Option<&Path>) -> Result<Self, StorageError> {
        Self::open(path, false)
    }

    pub(crate) fn open_sharded(path: &Path) -> Result<Self, StorageError> {
        Self::open(Some(path), true)
    }

    fn open(path: Option<&Path>, sharded: bool) -> Result<Self, StorageError> {
        let prepared = path.map(acquire_database_owner).transpose()?;

        if let Some((path, _)) = &prepared {
            let flags = if sharded { rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE } else { rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY };
            let db = Connection::open_with_flags(path, flags)?;
            crate::diag::discipline::check_existing_sqlite_structure(&db, |_, result| result)?;
            crate::services::logs::log_spool::check_existing_structure(path)?;
            if sharded && ["hub_logs", "audit", "storage_associations"].iter().any(|table| table_present(&db, table)) {
                return Err(std::io::Error::other("existing database uses the previous layout; select a new database path").into());
            }
            if sharded {
                crate::diag::discipline::check_sharded_sqlite(path, false)?;
            }
        }
        let mut db = match prepared.as_ref().map(|(path, _)| path) {
            Some(p) => {
                if let Some(parent) = p.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)?;
                }
                Connection::open(p)?
            }
            None => Connection::open_in_memory()?,
        };
        db.execute_batch(if sharded {
            "PRAGMA journal_mode=DELETE;PRAGMA synchronous=FULL;PRAGMA busy_timeout=5000;"
        } else {
            "PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;PRAGMA busy_timeout=5000;"
        })?;
        db.execute_batch(SCHEMA)?;
        if !sharded {
            db.execute_batch(AUDIT_SCHEMA)?;
        }
        crate::services::storage::associations::register_writer_function(&db)?;
        crate::services::outbox::initialize(&db)?;

        // 损坏的持久传输在启动清理前显式拒绝（沿用协议解码器，不维护第二套 JSON schema）。
        {
            let mut statement =
                db.prepare("SELECT id,delivery_id,priority,frame FROM kernel_outbox ORDER BY id")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let delivery: Option<String> = row.get(1)?;
                let priority: i64 = row.get(2)?;
                let raw: String = row.get(3)?;
                let frame = crate::core::packet::Packet::recovery_frame(&raw).and_then(|frame| {
                    crate::services::outbox::check_persistent_frame(
                        &frame,
                        delivery.as_deref(),
                        priority,
                    )
                });
                if frame.is_err() {
                    return Err(StorageError::CorruptLedgerRecord(format!("outbox:{id}")));
                }
            }
        }

        // 损坏显式拒绝（C3）：非法状态或 JSON 直接报错，不回退为 Sent。
        // 只查 `messages`（在途行，启动本来就要逐行读它）。
        // 历史 `audit` 的坏行校验**不在启动路径上**：那会把每次启动变成一次全历史遍历，
        // 与 C3:54「历史按需读取」冲突；改由 `--check` 调 `verify_row_integrity` 负责。
        if let Some(id) = live_row_violation(&db)? {
            return Err(StorageError::CorruptLedgerRecord(id));
        }

        // 启动恢复（旧出口 5 坍缩为一个事务）：活消息按终态/非终态收敛进 audit，messages 清空。
        // "留日志不留状态"——历史终态结果保留于 audit，非终态明确终结为 ExecutionFailed。
        let kernel_instance = uuid::Uuid::new_v4().simple().to_string();
        let now = now_millis();
        let rows = {
            let mut stmt = db.prepare(
                "SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,updated_at FROM messages",
            )?;
            stmt
                .query_map([], messages_row_to_record)?
                .collect::<Result<Vec<_>, _>>()?
        };
        let mut history = if let Some((path, _)) = prepared.as_ref().filter(|_| sharded) {
            Some(crate::services::daily::Files::open(crate::services::daily::service_dir(path, "receipts"))?)
        } else {
            None
        };
        let days = rows.iter().map(|record| {
            if record.status.is_terminal() { record.updated_at } else { now }
        }).filter(|time| *time > now - crate::services::daily::RETENTION_MS).collect::<Vec<_>>();
        history::with_days(&mut db, history.as_mut(), days, |db, daily, attached| {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            history::initialize(&tx, attached)?;
            for mut rec in rows {
                if !rec.status.is_terminal() {
                    rec.status = ContractStatus::ExecutionFailed;
                    rec.updated_at = now;
                    rec.data = Some(json!({
                        "error": "kernel_restarted_with_inflight_delivery",
                        "execution_outcome": "unknown",
                        "reason": "previous process generation disconnected; no automatic replay"
                    }));
                }
                tx.execute("DELETE FROM messages WHERE message_id=?1", [&rec.message_id])?;
                if !daily || rec.updated_at > now - crate::services::daily::RETENTION_MS {
                    insert_audit_tx(&tx, &rec, None, daily)?;
                }
            }
            // These deliveries belong to disconnected generations, including historical orphans.
            tx.execute("DELETE FROM kernel_outbox WHERE delivery_id IS NOT NULL", [])?;
            tx.commit()?;
            Ok(())
        })?;
        let db_conn = Arc::new(Mutex::new(db));
        let owner = prepared.map(|(_, owner)| Arc::new(owner));
        let history = history.map(|files| Arc::new(Mutex::new(files)));
        let persistence = Persistence::start(db_conn.clone(), owner.clone(), history.clone())?;
        Ok(Self {
            next_id_seq: AtomicU64::new(1),
            instance_id: kernel_instance,
            state: Mutex::new(LedgerState::default()),
            logger: OnceLock::new(),
            bindings: Mutex::new(HashMap::new()),
            scopes: Mutex::new(HashMap::new()),
            persistence,
            history,
            db_conn: Some(db_conn),
            gates: Mutex::new(HashMap::new()),
            evicted: AtomicU64::new(0),
            sent_total: AtomicU64::new(0),
            terminal_total: AtomicU64::new(0),
            owner,
        })
    }

    pub(crate) fn finish_persistence(&self) {
        self.persistence.finish();
    }

    pub(crate) fn collect_expired(&self, now: i64) -> Result<(), StorageError> {
        if let Some(history) = &self.history {
            let _db = self.db_conn.as_ref().unwrap().lock();
            history::sweep(&mut history.lock(), now)?;
        }
        Ok(())
    }

    pub(crate) fn set_logger(&self, logger: &Arc<KernelLogHub>) {
        let _ = self.logger.set(Arc::downgrade(logger));
    }

    pub(crate) fn database_owner(&self) -> Option<Arc<DatabaseOwner>> {
        self.owner.clone()
    }

    pub(crate) fn database_path(&self) -> Option<std::path::PathBuf> {
        self.db_conn
            .as_ref()
            .unwrap()
            .lock()
            .path()
            .map(std::path::PathBuf::from)
    }

    pub(crate) fn message_gate(&self, id: &str) -> Arc<Mutex<()>> {
        let mut gates = self.gates.lock();
        if let Some(gate) = gates.get(id).and_then(|w| w.upgrade()) {
            return gate;
        }
        if gates.len() >= 1024 {
            gates.retain(|_, w| w.strong_count() > 0);
        }
        let gate = Arc::new(Mutex::new(()));
        gates.insert(id.into(), Arc::downgrade(&gate));
        gate
    }

    /// 不加锁的累计计数快照：可随每条观察事件附带，成本仅为原子读。
    pub fn counters(&self) -> (u64, u64) {
        (
            self.sent_total.load(Ordering::Relaxed),
            self.terminal_total.load(Ordering::Relaxed),
        )
    }

    /// 内核本次启动的实例标识：累计计数在重启后归零，消费方据此重置基线。
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    pub fn generate_message_id(&self) -> String {
        format!(
            "msg_{}_{}_{:020}",
            now_millis(),
            self.instance_id,
            self.next_id_seq.fetch_add(1, Ordering::Relaxed)
        )
    }

    pub fn allocate_submission(
        &self,
        source: &str,
        seq: u64,
        count: usize,
    ) -> (String, Vec<String>, bool) {
        self.try_allocate_submission(source, seq, count, true)
            .expect("stale kernel submission")
    }

    /// `dedup_required` 为真时启用高水位过期判定（Durable/Volatile 及混合提交）；
    /// 纯 Ephemeral 提交不启用：宪法 C3:56 允许同序号重放作为新的瞬态投递。
    pub(crate) fn try_allocate_submission(
        &self,
        source: &str,
        seq: u64,
        count: usize,
        dedup_required: bool,
    ) -> Result<(String, Vec<String>, bool), StorageError> {
        let mut state = self.state.lock();
        if let Some(identity) = state.nucleus.submission_identity(source, seq) {
            return Ok((identity.logical_id, identity.ids, true));
        }
        if seq != 0 {
            if let Some(db) = state.submission_history.get(source) {
                let row: Option<(String, String)> = db
                    .query_row(
                        "SELECT logical_id, child_ids FROM submissions WHERE seq = ?1",
                        [seq as i64],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((logical_id, child_ids)) = row {
                    return Ok((logical_id, serde_json::from_str(&child_ids)?, true));
                }
            }
            if let Some(high) = state.nucleus.stale_high_water(source, seq, dedup_required) {
                return Err(StorageError::StaleSubmission {
                    key: source.to_owned(),
                    seq,
                    high,
                });
            }
        }

        let logical_id = self.generate_message_id().replacen("msg_", "logical_", 1);
        let ids: Vec<_> = (0..count).map(|_| self.generate_message_id()).collect();
        state.nucleus.register_submission(
            source,
            seq,
            logical_id.clone(),
            ids.clone(),
            dedup_required,
        );
        self.sent_total.fetch_add(count as u64, Ordering::Relaxed);
        Ok((logical_id, ids, false))
    }

    fn finish_submission_child(&self, record: &DeliveryRecord) {
        let failure = {
            let mut state = self.state.lock();
            let open = || Connection::open("");
            #[cfg(test)]
            let open = state.open_submission_history.unwrap_or(open);
            let LedgerState {
                nucleus,
                submission_history,
                ..
            } = &mut *state;
            let Some(entry) =
                nucleus.finish_child(&record.logical_id, &record.message_id, record.policy)
            else {
                return;
            };
            match write_submission_identity(submission_history, &record.logical_id, entry, open) {
                Ok(()) => {
                    nucleus.release_submission(&record.logical_id);
                    return;
                }
                Err(error) => format!(
                    "source_generation={} seq={} logical_id={}: {error}",
                    entry.source_key, entry.seq, record.logical_id
                ),
            }
        };
        if let Some(logger) = self.logger.get().and_then(Weak::upgrade) {
            logger.phase(
                "ERROR",
                "KERNEL",
                "ledger",
                "submission_identity_write",
                failure,
            );
        } else {
            eprintln!("submission_identity_write: {failure}");
        }
    }

    pub(crate) fn bind_origin(&self, ids: &[String], instance: u64) {
        let mut b = self.bindings.lock();
        for id in ids {
            b.entry(id.clone()).or_default().origin = instance;
        }
    }

    pub(crate) fn source_instance(&self, id: &str) -> Option<u64> {
        self.bindings.lock().get(id).map(|b| b.origin)
    }

    pub(crate) fn accepts_channel(&self, id: &str, channel: &str) -> bool {
        self.bindings
            .lock()
            .get(id)
            .is_some_and(|b| b.channel.as_deref() == Some(channel))
    }

    /// Admit the next increment under the same per-message gate as terminal publication.
    pub(crate) fn accept_stream_chunk_locked(
        &self,
        channel: &str,
        chunk: &StreamChunk,
    ) -> Option<StreamChunkTransition> {
        let id = &chunk.position.message_id;
        let (source_instance, contract, has_credit) = {
            let bindings = self.bindings.lock();
            let binding = bindings.get(id)?;
            let stream = binding.stream.as_ref()?;
            if binding.channel.as_deref() != Some(channel) {
                return None;
            }
            (
                binding.origin,
                binding.contract.as_ref()?.clone(),
                !stream.awaiting_credit && stream.next_index == chunk.position.index,
            )
        };
        let (source, seq, target, message_type) = {
            let nucleus = &self.state.lock().nucleus;
            let live = nucleus.get(id)?;
            (live.source.clone(), live.seq, live.target.clone(), live.message_type.clone())
        };
        let invalid = |code, path: &str| StreamChunkTransition::Invalid(InboundReceipt {
            message_id: id.clone(),
            target: target.clone(),
            status: ContractStatus::ExecutionFailed,
            data: Some(crate::handler_contracts::error(
                code, &target, Some(&message_type), "chunk", path,
            )),
        });
        if !has_credit {
            return Some(invalid("invalid_stream_position", ""));
        }
        #[cfg(test)]
        let _check = crate::payload_tests::sample("schema");
        if let Err(error) = contract.chunk.as_ref()?.validate(&chunk.data) {
            return Some(invalid("invalid_stream_chunk", &error.schema_path().to_string()));
        }
        self.bindings.lock().get_mut(id)?.stream.as_mut()?.awaiting_credit = true;
        Some(StreamChunkTransition::Forward { source, source_instance, seq })
    }

    pub(crate) fn release_stream_credit_locked(
        &self,
        source: &str,
        source_instance: u64,
        position: &StreamPosition,
    ) -> Option<(String, u64)> {
        let target = {
            let nucleus = &self.state.lock().nucleus;
            let live = nucleus.get(&position.message_id)?;
            if live.source != source {
                return None;
            }
            live.target.clone()
        };
        let mut bindings = self.bindings.lock();
        let binding = bindings.get_mut(&position.message_id)?;
        if binding.origin != source_instance {
            return None;
        }
        let stream = binding.stream.as_mut()?;
        if !stream.awaiting_credit || stream.next_index != position.index {
            return None;
        }
        stream.awaiting_credit = false;
        stream.next_index += 1;
        Some((target, binding.target_instance))
    }

    pub(crate) fn active_submission_ids(&self, source: &str, generation: u64, seq: u64) -> Vec<String> {
        self.state.lock().nucleus.active_submission_ids(source, generation, seq)
    }

    pub(crate) fn session_context(&self, id: &str) -> Option<SessionContext> {
        self.bindings.lock().get(id)?.session.clone()
    }

    pub(crate) fn stream_is_live(&self, id: &str) -> bool {
        self.bindings.lock().get(id).is_some_and(|binding| binding.stream.is_some())
    }

    pub(crate) fn session_deliveries(&self, session_ids: &HashSet<&str>) -> Vec<(String, String)> {
        self.bindings.lock().iter()
            .filter_map(|(id, binding)| {
                let session = binding.session.as_ref()?;
                session_ids.contains(session.session_id.as_str())
                    .then(|| (id.clone(), session.session_id.clone()))
            })
            .collect()
    }

    pub(crate) fn cancel_interaction_locked(
        &self,
        id: &str,
        origin: Option<u64>,
        cause: &'static str,
        data: Value,
    ) -> Option<CancelledDelivery> {
        let (target_instance, channel_seq, streaming, session) = {
            let bindings = self.bindings.lock();
            let binding = bindings.get(id)?;
            if let Some(instance) = origin {
                if binding.origin != instance {
                    return None;
                }
            }
            if binding.stream.is_none() && binding.session.is_none() {
                return None;
            }
            (binding.target_instance, binding.channel_seq, binding.stream.is_some(), binding.session.is_some())
        };
        let record = message_metadata(self.state.lock().nucleus.get(id)?);
        let terminal = self.commit_advance(id, &record, ContractStatus::ExecutionFailed, Some(data), &mut None);
        Some(CancelledDelivery {
            source: terminal.source_domain.clone(),
            receipt: terminal.to_receipt(),
            target_instance,
            channel_seq,
            cause,
            streaming,
            session,
        })
    }

    pub(crate) fn has_unpersisted_failure(&self, id: &str) -> bool {
        self.bindings
            .lock()
            .get(id)
            .is_some_and(|b| b.persistence_failed)
    }

    pub(crate) fn finish_publication(&self, r: &MessageReceipt) {
        if !r.status.is_terminal() {
            return;
        }
        // 未持久化失败的活行身份保留：源仍活着时，后续回执需要它重放失败结果；
        // 由 clear_session_dedup_for_domain 在代际退役时清理。
        if self.has_unpersisted_failure(&r.message_id) {
            return;
        }
        // 回执已发布：活行身份随终态回收，Durable 结果留在 audit，不依赖任何已删除行。
        self.bindings.lock().remove(&r.message_id);
    }

    pub fn clear_session_dedup_for_domain(&self, source: &str) {
        {
            let mut state = self.state.lock();
            state.nucleus.retire_dedup(source);
            state.submission_history.remove(source);
        }
        let generation = source
            .rsplit_once('#')
            .and_then(|(_, g)| g.parse::<u64>().ok());
        let Some(g) = generation else {
            return;
        };
        // 只清理"未持久化失败"或"已终态"的绑定；在途/孤儿绑定保留，杜绝旧回执误入新代际。
        let snapshot: Vec<(String, Binding)> = {
            let b = self.bindings.lock();
            b.iter()
                .filter(|(_, bind)| bind.origin == g)
                .map(|(id, bind)| (id.clone(), bind.clone()))
                .collect()
        };
        let mut to_remove = HashSet::new();
        for (id, bind) in snapshot {
            // 终态标记在提交时写好，退役时零回查。
            if bind.persistence_failed || bind.terminal {
                to_remove.insert(id);
            }
        }
        self.bindings.lock().retain(|id, _| !to_remove.contains(id));
    }

    pub fn retention_counts(&self) -> Value {
        let state = self.state.lock();
        let n = &state.nucleus;
        let (active, submissions) = n.retention();
        let mut durable = 0usize;
        let mut volatile = 0usize;
        let mut ephemeral = 0usize;
        let mut logical_groups = HashSet::new();
        for m in n.active_snapshot() {
            logical_groups.insert(m.logical_id.clone());
            match m.policy {
                DeliveryPolicy::Durable => durable += 1,
                DeliveryPolicy::Volatile => volatile += 1,
                DeliveryPolicy::Ephemeral => {
                    if !m.status.is_terminal() {
                        ephemeral += 1;
                    }
                }
            }
        }
        let child_links = self.bindings.lock().len();
        json!({
            "sent_total": self.sent_total.load(Ordering::Relaxed),
            "terminal_total": self.terminal_total.load(Ordering::Relaxed),
            "resident_records": active,
            "record_capacity": active,
            "durable_records": durable,
            "volatile_records": volatile,
            "ephemeral_inflight": ephemeral,
            "nonpersistent_evicted": self.evicted.load(Ordering::Relaxed),
            "submissions": submissions,
            "submission_capacity": Value::Null,
            "logical_groups": logical_groups.len(),
            "logical_capacity": child_links,
            "child_links": child_links,
            "child_capacity": child_links,
        })
    }

    pub fn record_initial_target_state(
        &self,
        id: &str,
        logical_id: &str,
        seq: u64,
        source: &str,
        target: &str,
        kind: &str,
        status: ContractStatus,
        data: Option<Value>,
    ) -> (DeliveryRecord, bool) {
        let gate = self.message_gate(id);
        let _mutation = gate.lock();
        let policy = DeliveryPolicy::resolve(target, kind);
        self.record_initial_target_state_locked(
            id, logical_id, seq, source, target, kind, policy, status, data,
        )
    }

    pub(crate) fn record_initial_target_state_locked(
        &self,
        id: &str,
        logical_id: &str,
        seq: u64,
        source: &str,
        target: &str,
        kind: &str,
        policy: DeliveryPolicy,
        status: ContractStatus,
        data: Option<Value>,
    ) -> (DeliveryRecord, bool) {
        // 同 `record_delivery`：新建态只可能是新 id，因此用 O(1) 的 active 守卫，
        // 不扫描审计历史（这条路径上 kernel.registry/kernel.storage/kernel.logger
        // 等内核内部目标每个消息都会走到，扫历史会直接拖垮日志与存储吞吐）。
        let existing = self.state.lock().nucleus.get(id).cloned();
        if let Some(existing) = existing {
            if existing.status == ContractStatus::AwaitingTarget && status.is_terminal() {
                let old = message_metadata(&existing);
                let record = self.commit_advance(id, &old, status, data, &mut None);
                return (record, true);
            }
            return (record_from_message(&existing), false);
        }
        let now = now_millis();
        let r = DeliveryRecord {
            logical_id: logical_id.to_string(),
            message_id: id.into(),
            seq,
            source_domain: source.into(),
            target: target.into(),
            message_type: kind.into(),
            policy,
            status,
            data: data.clone(),
            created_at: now,
            updated_at: now,
        };
        {
            let mut b = self.bindings.lock();
            let binding = b.entry(id.to_string()).or_default();
            binding.logical_id = r.logical_id.clone();
            // 入口即终态时在这里就打上标记，退役清理不必回查。
            binding.terminal = r.status.is_terminal();
        }

        if r.status.is_terminal() {
            // 入口即终态（TargetInvalid / ContractInvalid）：不建活跃行，只在盘上留历史。
            if r.policy == DeliveryPolicy::Durable {
                if let Err(e) = self.persistence.commit(Write::Rejected(r.clone())) {
                    self.set_persistence_failed(id);
                    let failed = Self::failure(&r, e);
                    self.finish_submission_child(&failed);
                    return (failed, false);
                }
            }
            self.finish_submission_child(&r);
            self.maybe_retire_binding(id);
            return (r, true);
        }

        self.state.lock().nucleus.put(
            id.to_string(),
            r.logical_id.clone(),
            source.to_string(),
            seq,
            target.to_string(),
            kind.to_string(),
            policy,
            status,
            data.as_ref().map(live_data),
        );
        if r.policy == DeliveryPolicy::Durable {
            if let Err(e) = self.persistence.commit(Write::Live(r.clone())) {
                return (self.mark_unpersisted_failure(&r, e), false);
            }
        }
        (r, true)
    }

    pub(crate) fn prepare_delivery(
        &self,
        msg: &KernelMessage,
        seq: u64,
        channel: &str,
        channel_seq: u64,
        contract: Arc<crate::handler_contracts::MessageContract>,
        target_instance: u64,
        frame: &crate::core::packet::Packet,
    ) -> Result<DeliveryAdmission, DeliveryRecord> {
        let now = now_millis();
        let mut r = DeliveryRecord {
            logical_id: msg.logical_id.clone(),
            message_id: msg.message_id.clone(),
            seq,
            source_domain: msg.source_domain.clone(),
            target: msg.target.clone(),
            message_type: msg.message_type.clone(),
            policy: msg.delivery,
            status: ContractStatus::Sent,
            data: None,
            created_at: now,
            updated_at: now,
        };
        let existing = self.state.lock().nucleus.get(&msg.message_id).map(message_metadata);
        let staged = if let Some(existing) = existing {
            if existing.status != ContractStatus::AwaitingTarget {
                return Err(existing);
            }
            r.created_at = existing.created_at;
            true
        } else {
            false
        };
        let streaming = contract.chunk.is_some();
        {
            let mut b = self.bindings.lock();
            let binding = b.entry(msg.message_id.clone()).or_default();
            binding.channel = Some(channel.to_string());
            binding.target_instance = target_instance;
            binding.channel_seq = channel_seq;
            binding.session = msg.session.clone();
            binding.stream = streaming.then_some(StreamBinding {
                next_index: 0,
                awaiting_credit: false,
            });
            binding.contract = Some(contract);
            binding.logical_id = msg.logical_id.clone();
        }
        if !staged {
            self.state.lock().nucleus.put(
                msg.message_id.clone(),
                msg.logical_id.clone(),
                msg.source_domain.clone(),
                seq,
                msg.target.clone(),
                msg.message_type.clone(),
                msg.delivery,
                ContractStatus::Sent,
                None,
            );
        }
        let write = (msg.delivery == DeliveryPolicy::Durable).then(|| Write::Admit {
            record: r.clone(),
            channel: channel.into(),
            seq: channel_seq,
            frame: frame.clone(),
            staged,
        });
        Ok(DeliveryAdmission { record: r, staged, write })
    }

    pub(crate) fn commit_delivery(&self, mut admission: DeliveryAdmission) -> (DeliveryRecord, bool) {
        let result = if let Some(write) = admission.write.take() {
            #[cfg(test)]
            let _persist = crate::payload_tests::sample("admit");
            // 持久化成功先于投递（C3）：账本行与完整信封同一事务落盘。
            self.persistence.commit(write)
        } else {
            Ok(())
        };
        self.finish_delivery(admission, result)
    }

    pub(crate) fn commit_deliveries(
        &self,
        mut admissions: Vec<DeliveryAdmission>,
    ) -> Vec<(DeliveryRecord, bool)> {
        let results = self.persistence.commit_many(admissions.iter_mut().map(|admission| {
            admission.write.take().expect("durable delivery admission")
        }));
        admissions.into_iter().zip(results).map(|(admission, result)| {
            self.finish_delivery(admission, result)
        }).collect()
    }

    fn finish_delivery(
        &self,
        admission: DeliveryAdmission,
        result: Result<(), StorageError>,
    ) -> (DeliveryRecord, bool) {
        let DeliveryAdmission { record, staged, .. } = admission;
        if let Err(error) = result {
            return (self.mark_unpersisted_failure(&record, error), false);
        }
        if staged {
            self.state.lock().nucleus.advance_message(&record.message_id, ContractStatus::Sent, None);
        }
        (record, true)
    }

    pub(crate) fn fail_waiting_locked(
        &self, id: &str, status: ContractStatus, details: Value,
    ) -> Option<DeliveryRecord> {
        let old = self.state.lock().nucleus.get(id).map(message_metadata)?;
        if old.status != ContractStatus::AwaitingTarget {
            return None;
        }
        Some(self.commit_advance(id, &old, status, Some(details), &mut None))
    }

    pub fn advance_status(
        &self,
        domain: &str,
        id: &str,
        target: &str,
        status: ContractStatus,
        data: Option<Value>,
    ) -> ReceiptTransition {
        let gate = self.message_gate(id);
        let _mutation = gate.lock();
        let mut inherited = None;
        let mut transition = self.advance_status_locked(domain, id, target, status, data, &mut inherited);
        if let (ReceiptTransition::Advanced { receipt, .. }, Some(body)) = (&mut transition, inherited) {
            receipt.data = serde_json::from_str(&body).expect("live JSON");
        }
        transition
    }

    pub(crate) fn advance_status_locked(
        &self,
        domain: &str,
        id: &str,
        target: &str,
        status: ContractStatus,
        data: Option<Value>,
        raw: &mut Option<Payload>,
    ) -> ReceiptTransition {
        let live = self.state.lock().nucleus.get(id).cloned();
        let Some(old) = live.as_ref().map(message_metadata).or_else(|| self.read_audit_payload(id).map(|(meta, _)| meta)) else {
            return ReceiptTransition::UnknownDelivery;
        };
        if old.target != target || !self.delivery_owned_by(&old, domain) {
            return ReceiptTransition::UnauthorizedTarget;
        }
        if old.status.is_terminal() || status.stage_rank() <= old.status.stage_rank() {
            return ReceiptTransition::DuplicateOrStale;
        }
        let reported_status = status;
        let (status, data) = if status == ContractStatus::Completed {
            let (contract, awaiting_credit, session) = self.bindings.lock().get(id).map_or(
                (None, false, None),
                |binding| (
                    binding.contract.clone(),
                    binding.stream.as_ref().is_some_and(|stream| stream.awaiting_credit),
                    binding.session.clone(),
                ),
            );
            if awaiting_credit {
                (ContractStatus::ExecutionFailed, Some(json!({"error": "stream_completed_before_consumption"})))
            } else if let Some(contract) = contract {
                let value = data.unwrap_or(Value::Null);
                #[cfg(test)]
                let _check = crate::payload_tests::sample("schema");
                match contract.result.validate(&value) {
                    Ok(()) => {
                        let result = match session.filter(|session| session.opening) {
                            Some(session) => {
                                *raw = None;
                                json!({"session_id": session.session_id, "result": value})
                            }
                            None => value,
                        };
                        (status, Some(result))
                    }
                    Err(e) => {
                        let mut details = crate::handler_contracts::error(
                            "invalid_handler_result",
                            target,
                            Some(&old.message_type),
                            "result",
                            &e.schema_path().to_string(),
                        );
                        details["execution"] = json!("handler_reported_success");
                        (ContractStatus::ResponseContractInvalid, Some(details))
                    }
                }
            } else {
                (status, data)
            }
        } else {
            (status, data)
        };
        if data.is_none() {
            // Absent data (including JSON null on intermediate receipts) retains the live value.
            *raw = live.and_then(|message| message.data);
        } else if reported_status != status {
            *raw = None;
        }
        let r = self.commit_advance(id, &old, status, data, raw);
        ReceiptTransition::Advanced {
            source_domain: r.source_domain.clone(),
            receipt: r.to_receipt(),
        }
    }

    /// 推进权威消息状态，子消息终态时结算所属提交。
    fn commit_advance(
        &self,
        id: &str,
        old: &DeliveryRecord,
        status: ContractStatus,
        data: Option<Value>,
        raw: &mut Option<Payload>,
    ) -> DeliveryRecord {
        let mut r = old.clone();
        r.status = status;
        r.updated_at = now_millis();
        if raw.is_some() {
            r.data = None;
        } else if data.is_some() {
            r.data = data;
        }
        if old.policy == DeliveryPolicy::Durable {
            #[cfg(test)]
            let _persist = crate::payload_tests::sample("advance");
            let result = if status.is_terminal() {
                self.persistence.commit(Write::Terminal(r.clone(), raw.clone()))
            } else {
                self.persistence.project(&r, raw.as_ref())
            };
            if let Err(e) = result {
                *raw = None;
                return self.mark_unpersisted_failure(&r, e);
            }
        }
        let live = if status.is_terminal() { None } else {
            raw.clone().or_else(|| r.data.as_ref().map(live_data))
        };
        self.state.lock().nucleus.advance_message(id, r.status, live);
        if r.status.is_terminal() {
            self.finish_submission_child(&r);
            // 终态已提交：写入时就地打标记，代际退役时零回查（历史在盘上，不该为清理去翻它）。
            self.terminal_total.fetch_add(1, Ordering::Relaxed);
            self.mark_binding_terminal(id);
            // 独立账本使用（无路由器 origin 绑定）时，终态即回收活行身份。
            self.maybe_retire_binding(id);
        }
        r
    }

    fn mark_binding_terminal(&self, id: &str) {
        if let Some(b) = self.bindings.lock().get_mut(id) {
            b.terminal = true;
            b.node = None;
            b.contract = None;
            b.stream = None;
            b.session = None;
        }
    }

    fn maybe_retire_binding(&self, id: &str) {
        if self.source_instance(id).unwrap_or(0) == 0 {
            self.bindings.lock().remove(id);
        }
    }

    pub fn get_record(&self, id: &str, target: &str) -> Option<DeliveryRecord> {
        self.record_for_message(id).filter(|r| r.target == target)
    }

    pub fn get_persisted_record(&self, id: &str) -> Option<DeliveryRecord> {
        self.read_disk(id)
    }

    pub fn persisted_count(&self) -> usize {
        let db = self.db_conn.as_ref().unwrap().lock();
        let messages: i64 = db
            .query_row("SELECT count(*) FROM messages", [], |r| r.get(0))
            .unwrap_or(0);
        let mut audit: i64 = 0;
        if let Some(files) = &self.history {
            let _ = history::visit::<()>(&files.lock(), now_millis(), |db, cutoff| {
                audit += db.query_row("SELECT count(*) FROM audit WHERE settled_at>?1", [cutoff], |row| row.get::<_, i64>(0))?;
                Ok(None)
            });
        } else {
            audit = db.query_row("SELECT count(*) FROM audit", [], |r| r.get(0)).unwrap_or(0);
        }
        (messages + audit) as usize
    }

    pub fn receipts_for_message(&self, id: &str) -> Vec<MessageReceipt> {
        self.record_for_message(id)
            .filter(|record| record.status != ContractStatus::AwaitingTarget)
            .map(|r| vec![r.to_receipt()])
            .unwrap_or_default()
    }

    /// Called with the child's publication gate held. A reserved child may
    /// still be waiting for its first dispatch when the submission is replayed.
    pub(crate) fn receipts_for_replay(
        &self,
        logical_id: &str,
        id: &str,
    ) -> Option<Vec<(MessageReceipt, Option<Payload>)>> {
        let live = self.state.lock().nucleus.get(id).cloned();
        if let Some((record, raw)) = live.map(|m| (message_metadata(&m), m.data))
            .or_else(|| self.read_audit_payload(id))
        {
            if record.status == ContractStatus::AwaitingTarget {
                return None;
            }
            return Some(vec![(record.to_receipt(), raw)]);
        }
        if self.state.lock().nucleus.pending_child(logical_id, id) {
            return None;
        }
        Some(Vec::new())
    }

    pub fn receipts_for_logical(&self, logical: &str) -> Vec<MessageReceipt> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        // 在途（含 Volatile/Ephemeral，它们不落 messages 表）来自核；终态历史来自 SQLite。
        {
            let state = self.state.lock();
            for m in state.nucleus.active_snapshot() {
                if m.logical_id == logical && m.status != ContractStatus::AwaitingTarget
                    && seen.insert(m.message_id.clone()) {
                    out.push(record_from_message(&m).to_receipt());
                }
            }
        }
        if let Some(db) = self.db_conn.as_ref() {
            let db = db.lock();
            for table in ["messages", "audit"].into_iter().filter(|&table| table == "messages" || self.history.is_none()) {
                let mut stmt = db
                    .prepare(&format!(
                        "SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,{} FROM {table} WHERE logical_id=?1 AND status!='awaiting_target'",
                        if table == "messages" { "updated_at" } else { "created_at" }
                    ))
                    .ok();
                if let Some(mut s) = stmt.take() {
                    let rows = s
                        .query_map([logical], |row| {
                            if table == "messages" {
                                messages_row_to_record(row)
                            } else {
                                audit_row_to_record(row).map(|a| record_from_audit(&a))
                            }
                        })
                        .ok();
                    if let Some(rows) = rows {
                        for item in rows.flatten() {
                            if seen.insert(item.message_id.clone()) {
                                out.push(item.to_receipt());
                            }
                        }
                    }
                }
            }
            if let Some(files) = &self.history {
                let _ = history::visit::<()>(&files.lock(), now_millis(), |db, cutoff| {
                    let mut stmt = db.prepare("SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at FROM audit WHERE logical_id=?1 AND settled_at>?2")?;
                    for item in stmt.query_map(params![logical, cutoff], audit_row_to_record)?.flatten() {
                        if seen.insert(item.message_id.clone()) {
                            out.push(record_from_audit(&item).to_receipt());
                        }
                    }
                    Ok(None)
                });
            }
        }
        out
    }

    pub fn fail_inflight_for_domain(
        &self,
        domain: &str,
        reason: &str,
    ) -> Vec<(String, MessageReceipt)> {
        self.fail_live(domain, None, None, reason, |_| {})
    }

    pub(crate) fn fail_inflight_for_generation(
        &self,
        domain: &str,
        generation: u64,
        channel: &str,
        reason: &str,
        report_cancelled: impl FnMut(CancelledDelivery),
    ) -> Vec<(String, MessageReceipt)> {
        self.fail_live(domain, Some(channel), Some(generation), reason, report_cancelled)
    }

    fn fail_live(
        &self,
        domain: &str,
        channel: Option<&str>,
        source_generation: Option<u64>,
        reason: &str,
        mut report_cancelled: impl FnMut(CancelledDelivery),
    ) -> Vec<(String, MessageReceipt)> {
        let ids: Vec<_> = {
            let b = self.bindings.lock();
            b.iter().filter_map(|(id, binding)| {
                let lost_stream_source = binding.stream.is_some() && source_generation == Some(binding.origin);
                let target_matches = channel.is_none_or(|c| binding.channel.as_deref() == Some(c));
                (lost_stream_source || target_matches).then(|| (id.clone(), lost_stream_source))
            }).collect()
        };
        let mut notifications = Vec::new();
        for (id, lost_stream_source) in ids {
            let gate = self.message_gate(&id);
            let _guard = gate.lock();
            if lost_stream_source {
                let details = json!({
                    "error": "stream_source_disconnected",
                    "domain": domain,
                    "reason": reason,
                    "execution_outcome": "unknown",
                });
                if let Some(cancelled) = self.cancel_interaction_locked(
                    &id, source_generation, "stream_source_disconnected", details,
                ) {
                    report_cancelled(cancelled);
                }
                continue;
            }
            let Some(old) = self.state.lock().nucleus.get(&id).map(message_metadata) else {
                continue;
            };
            if old.status.is_terminal() || old.status == ContractStatus::AwaitingTarget {
                continue;
            }
            if !self.delivery_owned_by(&old, domain) {
                continue;
            }
            let data = Some(json!({
                "error": "target_domain_faulted",
                "domain": domain,
                "reason": reason,
                "execution_outcome": "unknown"
            }));
            let r = self.commit_advance(&id, &old, ContractStatus::ExecutionFailed, data, &mut None);
            notifications.push((r.source_domain.clone(), r.to_receipt()));
        }
        notifications
    }

    fn delivery_owned_by(&self, record: &DeliveryRecord, reporting_domain: &str) -> bool {
        parse_target_address(&record.target).is_some_and(|(owner, _)| owner == reporting_domain)
    }

    /// 统一读路径：在途看核，终态看盘。
    ///
    /// 一个 id 只有一个权威来源——活跃行在核内，终态历史在 SQLite 的 `audit` 表。
    /// I1 保证二者互斥（终态事务里 `DELETE messages` + `INSERT audit` 原子发生），
    /// 所以这里不存在"两个来源给出不同答案"的可能。
    fn record_for_message(&self, id: &str) -> Option<DeliveryRecord> {
        {
            let state = self.state.lock();
            if let Some(m) = state.nucleus.get(id) {
                return Some(record_from_message(m));
            }
        }
        self.read_audit(id)
    }

    /// 按 message_id 对终态历史做索引点查（`idx_audit_message`）。
    /// 宪法 C3:54：历史结果只在盘上，按需取载荷，不建内存索引。
    fn read_audit(&self, id: &str) -> Option<DeliveryRecord> {
        let (mut record, body) = self.read_audit_payload(id)?;
        record.data = body.map(|raw| serde_json::from_str(&raw)).transpose().ok()?;
        Some(record)
    }

    fn read_audit_payload(&self, id: &str) -> Option<(DeliveryRecord, Option<Payload>)> {
        let db = self.db_conn.as_ref()?.lock();
        self.read_audit_under_lock(&db, id)
    }

    fn read_audit_under_lock(&self, db: &Connection, id: &str) -> Option<(DeliveryRecord, Option<Payload>)> {
        let decode = |row: &rusqlite::Row<'_>| Ok((record_from_audit(&audit_metadata(row)?), row.get::<_, Option<String>>(8)?.map(Arc::new)));
        if let Some(files) = &self.history {
            return history::visit(&files.lock(), now_millis(), |db, cutoff| {
                Ok(db.query_row(
                    "SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at FROM audit WHERE message_id=?1 AND settled_at>?2 LIMIT 1",
                    params![id, cutoff], decode,
                ).optional()?)
            }).ok().flatten();
        }
        db.query_row(
            "SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at FROM audit WHERE message_id=?1 LIMIT 1",
            [id],
            decode,
        )
        .optional()
        .ok()
        .flatten()
    }

    fn read_disk(&self, id: &str) -> Option<DeliveryRecord> {
        let db = self.db_conn.as_ref()?.lock();
        let msg: Option<DeliveryRecord> = db
            .query_row(
                "SELECT message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,updated_at FROM messages WHERE message_id=?1",
                [id],
                messages_row_to_record,
            )
            .optional()
            .ok()
            .flatten();
        if msg.is_some() {
            return msg;
        }
        let (mut record, body) = self.read_audit_under_lock(&db, id)?;
        record.data = body.map(|raw| serde_json::from_str(&raw)).transpose().ok()?;
        Some(record)
    }

    fn set_persistence_failed(&self, id: &str) {
        if let Some(b) = self.bindings.lock().get_mut(id) {
            b.persistence_failed = true;
            b.node = None;
            b.stream = None;
            b.session = None;
        }
    }

    fn mark_unpersisted_failure(&self, r: &DeliveryRecord, e: impl ToString) -> DeliveryRecord {
        let failed = Self::failure(r, e);
        self.set_persistence_failed(&r.message_id);
        // 就地标记为失败但保留活行：结果没有落盘，所以它不是历史（不进 audit），
        // 但仍须可读，否则来源域连这次失败都无法重放。
        self.state.lock().nucleus.mark_live_failure(&r.message_id, failed.data.as_ref().map(live_data));
        self.finish_submission_child(&failed);
        failed
    }

    fn failure(r: &DeliveryRecord, error: impl ToString) -> DeliveryRecord {
        let mut failed = r.clone();
        failed.status = ContractStatus::ExecutionFailed;
        failed.updated_at = now_millis();
        failed.data = Some(json!({
            "error": "kernel_persistence_failed",
            "reason": error.to_string().chars().take(2048).collect::<String>(),
            "persisted": false,
            "previous_status": r.status,
            "execution_outcome": "unknown"
        }));
        failed
    }
}

fn write_submission_identity(
    history: &mut HashMap<String, Connection>,
    logical_id: &str,
    entry: &SubmissionEntry,
    open: impl FnOnce() -> rusqlite::Result<Connection>,
) -> Result<(), StorageError> {
    let ids = serde_json::to_string(&entry.ids)?;
    let insert = |db: &Connection| {
        db.execute(
            "INSERT INTO submissions(seq, logical_id, child_ids) VALUES (?1, ?2, ?3)",
            params![entry.seq as i64, logical_id, ids],
        )
    };
    match history.entry(entry.source_key.clone()) {
        Entry::Occupied(slot) => {
            insert(slot.get())?;
        }
        Entry::Vacant(slot) => {
            let db = open()?;
            db.execute_batch(
                "CREATE TABLE submissions(seq INTEGER PRIMARY KEY, logical_id TEXT NOT NULL, child_ids TEXT NOT NULL)",
            )?;
            insert(&db)?;
            slot.insert(db);
        }
    }
    Ok(())
}

fn table_present(db: &Connection, table: &str) -> bool {
    db.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .map(|c| c > 0)
    .unwrap_or(false)
}

/// 在途行（`messages`）的坏行探测：非法 status 或非法 JSON。表不存在时视为无坏行。
fn live_row_violation(db: &Connection) -> Result<Option<String>, StorageError> {
    if !table_present(db, "messages") {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT message_id FROM messages WHERE (data IS NOT NULL AND NOT json_valid(data)) \
             OR status NOT IN ('awaiting_target','sent','received','started','completed','target_invalid','contract_invalid','response_contract_invalid','execution_failed') LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// 历史行（`audit`）的坏行探测。表不存在时视为无坏行。
fn audit_row_violation(db: &Connection) -> Result<Option<String>, StorageError> {
    if !table_present(db, "audit") {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT message_id FROM audit WHERE (data IS NOT NULL AND NOT json_valid(data)) \
             OR status NOT IN ('completed','target_invalid','contract_invalid','response_contract_invalid','execution_failed') LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?)
}

/// 行级完整性校验（供 `--check` 使用）：坏行必须显式暴露，不能被静默重解释。
///
/// 启动路径只校验在途行；历史行在这里按需遍历，因此不会拖慢每次启动
/// （宪法 C3:54：历史终态结果按需读取，不建立全量内存索引）。
pub fn verify_row_integrity(db: &Connection) -> Result<(), StorageError> {
    if let Some(id) = live_row_violation(db)? {
        return Err(StorageError::CorruptLedgerRecord(id));
    }
    if let Some(id) = audit_row_violation(db)? {
        return Err(StorageError::CorruptLedgerRecord(id));
    }
    Ok(())
}

fn messages_row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRecord> {
    let status: String = row.get(7)?;
    let policy: String = row.get(6)?;
    let data: Option<String> = row.get(8)?;
    Ok(DeliveryRecord {
        message_id: row.get(0)?,
        logical_id: row.get(1)?,
        seq: row.get::<_, i64>(2)? as u64,
        source_domain: row.get(3)?,
        target: row.get(4)?,
        message_type: row.get(5)?,
        policy: parse_policy(&policy).map_err(to_sql_error)?,
        status: parse_status(&status).map_err(to_sql_error)?,
        data: data
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(to_sql_json_error)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn audit_row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditRecord> {
    let mut record = audit_metadata(row)?;
    let data: Option<String> = row.get(8)?;
    record.data = data.map(|s| serde_json::from_str(&s)).transpose().map_err(to_sql_json_error)?;
    Ok(record)
}

fn audit_metadata(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditRecord> {
    let status: String = row.get(7)?;
    let policy: String = row.get(6)?;
    Ok(AuditRecord {
        message_id: row.get(0)?,
        logical_id: row.get(1)?,
        seq: row.get::<_, i64>(2)? as u64,
        source: row.get(3)?,
        target: row.get(4)?,
        message_type: row.get(5)?,
        policy: parse_policy(&policy).map_err(to_sql_error)?,
        status: parse_status(&status).map_err(to_sql_error)?,
        data: None,
        created_at: row.get(9)?,
    })
}

fn to_sql_error(e: StorageError) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
}

fn to_sql_json_error(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
}

fn write_messages_tx(db: &Connection, r: &DeliveryRecord) -> Result<(), StorageError> {
    // 只用于**首次**落盘。同一 message_id 重复写入必须显式失败（主键冲突），
    // 不允许用 upsert 静默覆盖一条已经存在的账本行：那会掩盖重复投递。
    // 后续在途状态由回执写入线程批量 UPDATE。
    db.execute(
        "INSERT INTO messages(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at,updated_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            r.message_id,
            r.logical_id,
            r.seq as i64,
            r.source_domain,
            r.target,
            r.message_type,
            policy_str(r.policy),
            status_str(r.status),
            r.data.as_ref().map(serde_json::to_string).transpose()?,
            r.created_at,
            r.updated_at
        ],
    )?;
    Ok(())
}

fn encoded_data<'a>(r: &DeliveryRecord, raw: Option<&'a Payload>) -> serde_json::Result<Option<std::borrow::Cow<'a, str>>> {
    match raw {
        Some(body) => Ok(Some(std::borrow::Cow::Borrowed(body.as_str()))),
        None => Ok(r.data.as_ref().map(serde_json::to_string).transpose()?.map(std::borrow::Cow::Owned)),
    }
}

fn insert_audit_tx(db: &Connection, r: &DeliveryRecord, raw: Option<&Payload>, daily: bool) -> Result<(), StorageError> {
    let schema = if daily { crate::services::daily::Day::at(r.updated_at).schema() } else { "main".into() };
    let columns = if daily { ", settled_at" } else { "" };
    let placeholder = if daily { ", ?11" } else { "" };
    let mut stmt = db.prepare_cached(&format!(
        "INSERT INTO {schema}.audit(message_id,logical_id,seq,source_domain,target,message_type,policy,status,data,created_at{columns})
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10{placeholder})"
    ))?;
    let encoded = encoded_data(r, raw)?;
    let seq = r.seq as i64;
    let policy = policy_str(r.policy);
    let status = status_str(r.status);
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::from(params![r.message_id,r.logical_id,seq,r.source_domain,r.target,r.message_type,
        policy,status,encoded,r.created_at]);
    if daily {
        values.push(&r.updated_at);
    }
    stmt.execute(values.as_slice())?;
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/cases/reliability/receipt_generation.rs"]
mod receipt_generation;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::protocol::KernelToDomainFrame;

    #[test]
    fn live_ledger_crosses_the_old_admission_limit_and_reclaims_terminal_rows() {
        let ledger = KernelLedger::new();
        let count = 65_536;
        let (logical, ids, _) = ledger.allocate_submission("sender#1", 1, count);
        let admit = |logical_id: &str, seq, ids: &[String]| {
            for id in ids {
                let (_, created) = ledger.record_initial_target_state_locked(
                    id, logical_id, seq, "sender", "worker.run", "Volatile",
                    DeliveryPolicy::Volatile, ContractStatus::Sent, None,
                );
                assert!(created);
            }
        };
        admit(&logical, 1, &ids);
        assert_eq!(ledger.state.lock().nucleus.retention().0, count);
        let (next_logical, next_ids, duplicate) = ledger.allocate_submission("sender#1", 2, 1);
        assert!(!duplicate);
        admit(&next_logical, 2, &next_ids);
        assert_eq!(ledger.state.lock().nucleus.retention().0, count + 1);
        assert_eq!(ledger.allocate_submission("sender#1", 1, count), (logical, ids.clone(), true));
        for id in ids.iter().chain(&next_ids) {
            assert!(matches!(ledger.advance_status(
                "worker", id, "worker.run", ContractStatus::Completed, None,
            ), ReceiptTransition::Advanced { .. }));
        }
        assert_eq!(ledger.state.lock().nucleus.retention().0, 0);
        ledger.clear_session_dedup_for_domain("sender#1");
        assert_eq!(ledger.state.lock().nucleus.retention(), (0, 0));
    }

    #[test]
    fn terminal_ingress_durable_lands_in_audit_only() {
        let ledger = KernelLedger::new();
        let (logical, ids, dup) = ledger.allocate_submission("sender#1", 1, 1);
        assert!(!dup);
        ledger.bind_origin(&ids, 1);
        let (rec, created) = ledger.record_initial_target_state_locked(
            &ids[0],
            &logical,
            1,
            "sender",
            "worker.missing",
            "Run",
            DeliveryPolicy::Durable,
            ContractStatus::TargetInvalid,
            Some(json!({"error": "target_not_found"})),
        );
        assert!(created);
        assert_eq!(rec.status, ContractStatus::TargetInvalid);
        // 不占活跃行，只在审计里
        assert_eq!(ledger.retention_counts()["resident_records"], 0);
        assert_eq!(
            ledger.get_persisted_record(&ids[0]).unwrap().logical_id,
            logical
        );
    }

    #[test]
    fn ephemeral_submission_retires_dedup_after_all_terminal() {
        let ledger = KernelLedger::new();
        for seq in 1..=100u64 {
            let (logical, ids, dup) = ledger.allocate_submission("sender#1", seq, 2);
            assert!(!dup);
            ledger.bind_origin(&ids, 1);
            for id in &ids {
                ledger.record_initial_target_state_locked(
                    id, &logical, seq, "sender", "worker.run", "Ephemeral",
                    DeliveryPolicy::Ephemeral, ContractStatus::Sent, None,
                );
            }
            for id in &ids {
                assert!(matches!(
                    ledger.advance_status("worker", id, "worker.run", ContractStatus::Completed, Some(json!({"ok": true}))),
                    ReceiptTransition::Advanced { .. }
                ));
            }
            assert_eq!(ledger.retention_counts()["resident_records"], 0);
            let _ = logical;
        }
        // 终态 Ephemeral 去重已回收
        assert_eq!(ledger.retention_counts()["submissions"], 0);
    }

    #[test]
    fn durable_replay_survives_terminal_and_reads_audit() {
        let ledger = KernelLedger::new();
        let (logical, ids, _) = ledger.allocate_submission("sender#1", 1, 1);
        ledger.bind_origin(&ids, 1);
        ledger.record_initial_target_state_locked(
            &ids[0], &logical, 1, "sender", "worker.run", "Run",
            DeliveryPolicy::Durable, ContractStatus::Sent, None,
        );
        ledger.advance_status("worker", &ids[0], "worker.run", ContractStatus::Completed, Some(json!({"kept": true})));
        // Durable 终态从审计读回，唯一且不可覆盖
        let replay = ledger.receipts_for_message(&ids[0]);
        assert_eq!(replay.len(), 1);
        assert_eq!(replay[0].status, ContractStatus::Completed);
        assert_eq!(replay[0].data, Some(json!({"kept": true})));
        assert_eq!(replay[0].logical_id, logical);
    }

    fn terminal_at_ingress(
        ledger: &KernelLedger,
        logical_id: &str,
        id: &str,
        seq: u64,
        policy: DeliveryPolicy,
    ) -> DeliveryRecord {
        ledger
            .record_initial_target_state_locked(
                id,
                logical_id,
                seq,
                "sender",
                "missing.run",
                "Run",
                policy,
                ContractStatus::TargetInvalid,
                None,
            )
            .0
    }

    #[test]
    fn issue69_registration_and_mixed_terminal_order() {
        for first_policy in [DeliveryPolicy::Durable, DeliveryPolicy::Ephemeral] {
            let last_policy = if first_policy == DeliveryPolicy::Durable {
                DeliveryPolicy::Ephemeral
            } else {
                DeliveryPolicy::Durable
            };
            let ledger = KernelLedger::new();
            let (logical, ids, _) = ledger
                .try_allocate_submission("sender#1", 7, 2, true)
                .unwrap();
            terminal_at_ingress(&ledger, &logical, &ids[0], 7, first_policy);
            assert_eq!(ledger.retention_counts()["submissions"], 1);
            assert!(ledger.receipts_for_replay(&logical, &ids[1]).is_none());
            assert!(ledger.state.lock().submission_history.is_empty());
            assert_eq!(
                ledger
                    .try_allocate_submission("sender#1", 7, 2, true)
                    .unwrap(),
                (logical.clone(), ids.clone(), true),
            );

            terminal_at_ingress(&ledger, &logical, &ids[1], 7, last_policy);
            assert_eq!(ledger.retention_counts()["submissions"], 0);
            assert!(ledger.receipts_for_replay(&logical, &ids[1]).is_some());
            assert_eq!(
                ledger
                    .try_allocate_submission("sender#1", 7, 2, false)
                    .unwrap(),
                (logical, ids, true),
            );
        }
    }

    #[test]
    fn issue69_registered_but_undispatched_children_do_not_get_expired_receipts() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let sender = kernel.attach_domain("sender");
        let source = format!("sender#{}", sender.instance_id());
        let (logical, ids, _) = kernel
            .ledger()
            .try_allocate_submission(&source, 7, 2, true)
            .unwrap();
        terminal_at_ingress(
            kernel.ledger(),
            &logical,
            &ids[0],
            7,
            DeliveryPolicy::Durable,
        );
        let replay_ids = sender.send_with_seq(
            7,
            vec!["missing.run".into(), "pending.run".into()],
            "Run",
            json!({}),
            json!({}),
        );
        assert_eq!(ids, replay_ids);
        let frames = sender.drain_frames();
        let [KernelToDomainFrame::Receipt(receipt)] = frames.as_slice() else {
            panic!("only the already completed child has a receipt: {frames:?}");
        };
        assert_eq!(receipt.message_id, ids[0]);
        assert_eq!(receipt.status, ContractStatus::TargetInvalid);
        terminal_at_ingress(
            kernel.ledger(),
            &logical,
            &ids[1],
            7,
            DeliveryPolicy::Durable,
        );
    }

    #[test]
    fn issue69_history_open_and_initialization_failures_keep_identity() {
        let fail_open: fn() -> rusqlite::Result<Connection> =
            || Err(rusqlite::Error::InvalidPath("fixture database path".into()));
        let fail_create: fn() -> rusqlite::Result<Connection> = || {
            let db = Connection::open("")?;
            db.execute_batch("PRAGMA query_only = ON")?;
            Ok(db)
        };
        for open in [fail_open, fail_create] {
            let ledger = KernelLedger::new();
            ledger.state.lock().open_submission_history = Some(open);
            let (logical, ids, _) = ledger
                .try_allocate_submission("sender#1", 1, 1, true)
                .unwrap();
            let receipt =
                terminal_at_ingress(&ledger, &logical, &ids[0], 1, DeliveryPolicy::Volatile);
            assert_eq!(receipt.status, ContractStatus::TargetInvalid);
            assert!(ledger.state.lock().submission_history.is_empty());
            assert_eq!(ledger.retention_counts()["submissions"], 1);
            assert_eq!(
                ledger
                    .try_allocate_submission("sender#1", 1, 1, true)
                    .unwrap(),
                (logical, ids, true),
            );
            ledger.clear_session_dedup_for_domain("sender#1");
            assert_eq!(ledger.retention_counts()["submissions"], 0);
        }
    }

    #[test]
    fn issue69_retired_candidate_and_draining_source_drop_only_their_history() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let ledger = kernel.ledger();
        let router = kernel.router();
        let active = kernel.attach_domain("sender");
        let source = |generation| format!("sender#{generation}");
        let seed = |generation| {
            let key = source(generation);
            let (logical, ids, _) = ledger.try_allocate_submission(&key, 1, 1, true).unwrap();
            terminal_at_ingress(ledger, &logical, &ids[0], 1, DeliveryPolicy::Durable);
            (logical, ids)
        };
        let (old_logical, old_ids) = seed(active.instance_id());
        let (tx, _rx) = crate::services::outbox::channel(ledger.db_conn.as_ref().unwrap().clone());
        let candidate = router.attach_candidate_pipe("sender", tx);
        seed(candidate);
        assert!(router.abort_candidate("sender", candidate));
        {
            let state = ledger.state.lock();
            assert!(!state.submission_history.contains_key(&source(candidate)));
            assert_eq!(
                state.nucleus.stale_high_water(&source(candidate), 1, true),
                None
            );
        }
        assert_eq!(
            ledger
                .try_allocate_submission(&source(active.instance_id()), 1, 1, true)
                .unwrap(),
            (old_logical, old_ids, true),
        );

        let (tx, rx) = crate::services::outbox::channel(ledger.db_conn.as_ref().unwrap().clone());
        let candidate = router.attach_candidate_pipe("sender", tx);
        let (new_logical, new_ids) = seed(candidate);
        let registration = crate::core::protocol::DomainToKernelFrame::Send(
            crate::core::protocol::OutboundMessage {
                context: serde_json::Value::Null,
                seq: 2,
                targets: vec!["kernel.registry".into()],
                message_type: "RegisterHandlers".into(),
                params: json!({"handlers":[crate::handler_fixture::handler("run", &["Run"])]}),
                data: json!({}),
                delivery: None,
                accepts_stream: false,
                session: None,
            },
        );
        assert!(
            router
                .handle_frame_for_instance("sender", candidate, registration)
                .is_some()
        );
        let client = crate::DomainPipeClient::new("sender".into(), candidate, router.clone(), Mutex::new(rx));
        assert_eq!(crate::receipt_fixture::terminal(&client, None).status, ContractStatus::Completed);
        assert!(router.commit_candidate("sender", candidate));
        router.cleanup_draining_instance("sender", active.instance_id());
        {
            let state = ledger.state.lock();
            assert!(
                !state
                    .submission_history
                    .contains_key(&source(active.instance_id()))
            );
            assert_eq!(
                state
                    .nucleus
                    .stale_high_water(&source(active.instance_id()), 1, true),
                None
            );
        }
        assert_eq!(
            ledger
                .try_allocate_submission(&source(candidate), 1, 1, true)
                .unwrap(),
            (new_logical, new_ids, true),
        );
    }

    #[test]
    fn issue69_temporary_identity_does_not_reopen_with_durable_audit() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("ledger.db");
        let (logical, ids) = {
            let ledger = KernelLedger::open_with_db(Some(&db)).unwrap();
            let (logical, ids, _) = ledger
                .try_allocate_submission("sender#1", 1, 1, true)
                .unwrap();
            terminal_at_ingress(&ledger, &logical, &ids[0], 1, DeliveryPolicy::Durable);
            assert!(
                ledger
                    .state
                    .lock()
                    .submission_history
                    .contains_key("sender#1")
            );
            (logical, ids)
        };
        let reopened = KernelLedger::open_with_db(Some(&db)).unwrap();
        assert!(reopened.state.lock().submission_history.is_empty());
        let original = reopened.get_persisted_record(&ids[0]).unwrap();
        assert_eq!(original.status, ContractStatus::TargetInvalid);
        assert_eq!(original.logical_id, logical);
        let (fresh_logical, fresh_ids, replayed) = reopened
            .try_allocate_submission("sender#1", 1, 1, true)
            .unwrap();
        assert!(!replayed);
        assert_ne!(fresh_logical, logical);
        assert_ne!(fresh_ids, ids);
    }

    #[test]
    fn issue69_write_failure_keeps_identity_and_reports_without_replacing_audit() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let sender = kernel.attach_domain("sender");
        let source = format!("sender#{}", sender.instance_id());
        let ledger = kernel.ledger();
        let (seed, seed_ids, _) = ledger.try_allocate_submission(&source, 1, 1, true).unwrap();
        terminal_at_ingress(ledger, &seed, &seed_ids[0], 1, DeliveryPolicy::Durable);
        ledger.state.lock().submission_history[&source]
            .execute_batch(
                "CREATE TRIGGER fail_write BEFORE INSERT ON submissions
             BEGIN SELECT RAISE(ABORT, 'identity write fixture'); END;",
            )
            .unwrap();
        let log_rx = kernel.logger().subscribe();
        let first =
            sender.send_with_seq(2, vec!["missing.run".into()], "Run", json!({}), json!({}));
        let frames = sender.drain_frames();
        let [KernelToDomainFrame::Receipt(receipt)] = frames.as_slice() else {
            panic!("expected one original business receipt: {frames:?}");
        };
        assert_eq!(receipt.status, ContractStatus::TargetInvalid);
        let log = log_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(log.level, "ERROR");
        assert_eq!(log.phase, "submission_identity_write");
        for expected in [
            &source,
            "seq=2",
            &receipt.logical_id,
            "identity write fixture",
        ] {
            assert!(log.message.contains(expected), "{log:?}");
        }

        assert_eq!(ledger.retention_counts()["submissions"], 1);
        let before = ledger.counters();
        assert_eq!(
            sender.send_with_seq(2, vec!["missing.run".into()], "Run", json!({}), json!({})),
            first
        );
        assert_eq!(ledger.counters(), before);
        assert_eq!(
            ledger.get_persisted_record(&first[0]).unwrap().status,
            ContractStatus::TargetInvalid
        );
        assert!(
            log_rx.try_iter().all(|record| record.phase != "submission_identity_write"),
            "replay must not retry the write"
        );

        let new_sender = kernel.attach_domain("sender");
        assert_ne!(sender.instance_id(), new_sender.instance_id());
        assert_eq!(ledger.retention_counts()["submissions"], 0);
        assert!(!ledger.state.lock().submission_history.contains_key(&source));
        assert_eq!(
            ledger
                .state
                .lock()
                .nucleus
                .stale_high_water(&source, 2, true),
            None
        );
        assert_eq!(
            ledger.get_persisted_record(&first[0]).unwrap().status,
            ContractStatus::TargetInvalid
        );
    }

    #[test]
    fn issue69_read_failure_is_rejected_without_allocating_or_dispatching() {
        let kernel = crate::AtelierKernel::new_in_memory().unwrap();
        let sender = kernel.attach_domain("sender");
        let worker = kernel.attach_domain("worker");
        let registration = worker.register_handlers(&[crate::handler_fixture::handler(
            "run",
            &["Run", "Ephemeral"],
        )]);
        crate::receipt_fixture::registered(&worker, &registration);
        let source = format!("sender#{}", sender.instance_id());
        let ledger = kernel.ledger();
        let (logical, ids, _) = ledger.try_allocate_submission(&source, 3, 1, true).unwrap();
        terminal_at_ingress(ledger, &logical, &ids[0], 3, DeliveryPolicy::Durable);
        let active = ledger.try_allocate_submission(&source, 4, 1, true).unwrap();
        ledger.state.lock().submission_history[&source]
            .execute_batch("ALTER TABLE submissions RENAME TO fixture_unavailable")
            .unwrap();
        let before = ledger.counters();
        for (seq, kind) in [(2, "Run"), (3, "Run"), (5, "Run"), (5, "Ephemeral")] {
            let rejected =
                sender.send_with_seq(seq, vec!["worker.run".into()], kind, json!({}), json!({}));
            let frames = sender.drain_frames();
            let [KernelToDomainFrame::Receipt(receipt)] = frames.as_slice() else {
                panic!("expected one rejection: {frames:?}");
            };
            assert_eq!(rejected, vec![receipt.message_id.clone()]);
            assert_eq!(receipt.status, ContractStatus::ExecutionFailed);
            let details = receipt.data.as_ref().unwrap();
            assert_eq!(details["error"], "kernel_persistence_failed");
            assert_eq!(details["phase"], "submission_identity_lookup");
            assert_eq!(details["persisted"], false);
            assert!(ledger.receipts_for_message(&receipt.message_id).is_empty());
        }
        assert!(worker.drain_frames().is_empty());
        assert_eq!(ledger.counters(), before);
        let same_active = ledger.try_allocate_submission(&source, 4, 1, true).unwrap();
        assert_eq!(same_active, (active.0, active.1, true));
        ledger.state.lock().submission_history[&source]
            .execute_batch(
                "ALTER TABLE fixture_unavailable RENAME TO submissions;
             UPDATE submissions SET child_ids='invalid json' WHERE seq=3;",
            )
            .unwrap();
        assert!(matches!(
            ledger.try_allocate_submission(&source, 3, 1, true),
            Err(StorageError::Json(_))
        ));
        ledger.state.lock().submission_history[&source]
            .execute(
                "UPDATE submissions SET child_ids=?1 WHERE seq=3",
                [serde_json::to_string(&ids).unwrap()],
            )
            .unwrap();
        assert_eq!(
            ledger.try_allocate_submission(&source, 3, 1, true).unwrap(),
            (logical, ids, true)
        );
        assert!(matches!(
            ledger.try_allocate_submission(&source, 2, 1, true),
            Err(StorageError::StaleSubmission { high: 4, .. })
        ));
    }

    #[test]
    fn issue69_durable_failures_at_ingress_record_and_advance_settle_identity() {
        for failure_point in ["ingress", "record", "advance"] {
            let kernel = crate::AtelierKernel::new_in_memory().unwrap();
            let sender = kernel.attach_domain("sender");
            let worker = kernel.attach_domain("worker");
            crate::receipt_fixture::registered(&worker, &worker.register_handlers(&[crate::handler_fixture::handler("run", &["Run"])]));
            let ledger = kernel.ledger();
            let source = format!("sender#{}", sender.instance_id());
            let table = if failure_point == "record" {
                "messages"
            } else {
                "audit"
            };
            ledger
                .db_conn
                .as_ref()
                .unwrap()
                .lock()
                .execute_batch(&format!(
                    "CREATE TRIGGER fail_durable BEFORE INSERT ON {table}
                 BEGIN SELECT RAISE(ABORT, 'durable write fixture'); END;"
                ))
                .unwrap();
            let target = if failure_point == "ingress" {
                "missing.run"
            } else {
                "worker.run"
            };
            let ids = sender.send_with_seq(1, vec![target.into()], "Run", json!({}), json!({}));
            if failure_point == "advance" {
                let frames = worker.drain_frames();
                assert!(
                    matches!(frames.as_slice(), [KernelToDomainFrame::Deliver(msg)] if msg.message_id == ids[0])
                );
                worker.report_receipt(&ids[0], target, ContractStatus::Completed, Some(json!({})));
            } else {
                assert!(worker.drain_frames().is_empty());
            }
            let frames = sender.drain_frames();
            assert!(
                frames
                    .iter()
                    .any(|frame| matches!(frame, KernelToDomainFrame::Receipt(r)
                if r.message_id == ids[0] && r.status == ContractStatus::ExecutionFailed
                && r.data.as_ref().unwrap()["error"] == "kernel_persistence_failed"))
            );
            assert_eq!(
                ledger.retention_counts()["submissions"],
                0,
                "{failure_point}"
            );
            assert_eq!(
                ledger.state.lock().submission_history[&source]
                    .query_row("SELECT child_ids FROM submissions WHERE seq=1", [], |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap(),
                serde_json::to_string(&ids).unwrap()
            );
            assert!(ledger.read_audit(&ids[0]).is_none());
            assert_eq!(
                sender.send_with_seq(1, vec![target.into()], "Run", json!({}), json!({})),
                ids
            );
            assert!(worker.drain_frames().is_empty());
        }
    }

    #[test]
    fn issue69_transfer_lookup_and_retirement_are_serialized() {
        use std::sync::Barrier;
        let ledger = KernelLedger::new();
        let source = "sender#1";
        let allocate = |seq| {
            ledger
                .try_allocate_submission(source, seq, 1, true)
                .unwrap()
        };
        let (logical, ids, _) = allocate(1);
        let (other_logical, other_ids, _) = ledger
            .try_allocate_submission("sender#2", 1, 1, true)
            .unwrap();
        terminal_at_ingress(
            &ledger,
            &other_logical,
            &other_ids[0],
            1,
            DeliveryPolicy::Durable,
        );
        let gate = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                gate.wait();
                terminal_at_ingress(&ledger, &logical, &ids[0], 1, DeliveryPolicy::Durable);
            });
            gate.wait();
            assert_eq!(allocate(1), (logical.clone(), ids.clone(), true));
        });
        assert_eq!(allocate(1), (logical, ids, true));
        let (late_logical, late_ids, _) = allocate(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                gate.wait();
                terminal_at_ingress(
                    &ledger,
                    &late_logical,
                    &late_ids[0],
                    2,
                    DeliveryPolicy::Durable,
                );
            });
            gate.wait();
            ledger.clear_session_dedup_for_domain(source);
        });
        let state = ledger.state.lock();
        assert!(!state.submission_history.contains_key(source));
        assert!(state.nucleus.submission_identity(source, 2).is_none());
        assert!(state.nucleus.stale_high_water(source, 2, true).is_none());
        drop(state);
        assert_eq!(
            ledger
                .try_allocate_submission("sender#2", 1, 1, true)
                .unwrap(),
            (other_logical, other_ids, true),
        );
        assert!(ledger.read_audit(&late_ids[0]).is_some());
    }

    #[test]
    fn domain_receipt_cannot_claim_internal_delivery_without_channel() {
        let ledger = KernelLedger::new();
        let (logical, ids, _) = ledger.allocate_submission("sender#1", 1, 1);
        ledger.record_initial_target_state(
            &ids[0], &logical, 1, "sender", "kernel.supervisor", "RestartDomain",
            ContractStatus::Sent, None,
        );
        assert!(!ledger.accepts_channel(&ids[0], "unrelated-domain-pipe"));
    }
}
