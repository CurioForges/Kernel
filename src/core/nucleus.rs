//! Nucleus —— 内核的最小核（kernel-within-the-kernel）。
//!
//! 只保证一条规则：
//! > 每条消息有且仅有一行权威状态；状态单调推进；终态即离开活跃集合（声明 Durable 则转审计）；活跃集合有界。
//!
//! 核只有三个基础操作，且全部是全函数（任意输入都有确定输出、无副作用泄漏）：
//!   - `admit`     —— 收进活跃集合（活跃提交命中则复用原 id）
//!   - `advance`   —— 单调推进；推进到终态即移除活跃行
//!   - `retire_source` —— 退役一个 source 的活跃行（代际退役的批量收敛）
//!
//! 一切外围能力（传输 outbox、存储 C4、observer、supervisor）都是对这三个操作的
//! 确定性组合与只读投影。**只有核能改消息状态。**

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::core::protocol::{ContractStatus, DeliveryPolicy, now_millis};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message<T = serde_json::Value> {
    pub message_id: String,
    pub logical_id: String,
    pub source: String, // 纯域 id（不是去重键）
    pub seq: u64,
    pub target: String,
    pub message_type: String,
    pub policy: DeliveryPolicy,
    pub status: ContractStatus,
    pub data: Option<T>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    pub message_id: String,
    pub logical_id: String,
    pub source: String,
    pub seq: u64,
    pub target: String,
    pub message_type: String,
    pub policy: DeliveryPolicy,
    pub status: ContractStatus,
    pub data: Option<serde_json::Value>,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct Submission {
    pub logical_id: String,
    pub ids: Vec<String>,
    /// `true` 表示命中已有身份，复用原 id，未产生新活跃行。
    pub replayed: bool,
}

pub enum Advance<T = serde_json::Value> {
    /// 状态推进（含终态），返回回执来源域与回执数据。
    Advanced { source: String, status: ContractStatus, data: Option<T>, target: String },
    /// 回退、重复或已在终态，被幂等吸收。
    DuplicateOrStale,
    /// 未知 id。
    Unknown,
}

/// 一次提交身份分配的结果。
pub enum Allocation {
    New { logical_id: String, ids: Vec<String> },
    Replay { logical_id: String, ids: Vec<String> },
    /// 没有可复用的身份，且序号不高于高水位。
    Stale { high_water: u64 },
}

pub(crate) struct SubmissionEntry {
    pub(crate) source_key: String,
    pub(crate) seq: u64,
    pub(crate) ids: Vec<String>,
    pending: HashSet<String>,
    retain_history: bool,
}

/// 内存提交身份与高水位。全部子 ID 在派发前一次登记。
pub struct SubmissionCache {
    by_source: HashMap<String, BTreeMap<u64, String>>,
    by_logical: HashMap<String, SubmissionEntry>,
    high_water: BTreeMap<String, u64>,
    next_id: u64,
}

impl Default for SubmissionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SubmissionCache {
    pub fn new() -> Self {
        Self {
            by_source: HashMap::new(),
            by_logical: HashMap::new(),
            high_water: BTreeMap::new(),
            next_id: 1,
        }
    }

    fn generate_id(&mut self) -> String {
        let id = format!("msg_{}", self.next_id);
        self.next_id += 1;
        id
    }

    fn identity(&self, key: &str, seq: u64) -> Option<Submission> {
        let logical_id = self.by_source.get(key)?.get(&seq)?;
        let entry = &self.by_logical[logical_id];
        Some(Submission {
            logical_id: logical_id.clone(),
            ids: entry.ids.clone(),
            replayed: true,
        })
    }

    fn stale_high_water(&self, key: &str, seq: u64, dedup_required: bool) -> Option<u64> {
        if seq == 0 || !dedup_required {
            return None;
        }
        self.high_water
            .get(key)
            .copied()
            .filter(|&high| seq <= high)
    }

    fn replay(&self, key: &str, seq: u64, dedup_required: bool) -> Option<Allocation> {
        if let Some(identity) = self.identity(key, seq) {
            return Some(Allocation::Replay {
                logical_id: identity.logical_id,
                ids: identity.ids,
            });
        }
        self.stale_high_water(key, seq, dedup_required)
            .map(|high_water| Allocation::Stale { high_water })
    }

    /// 分配提交身份：命中则复用原身份，否则分配新 id。
    /// `seq == 0` 表示调用方不提供序号去重，每次都分配新身份（旧 `try_allocate_submission` 语义）。
    pub fn allocate(
        &mut self,
        dedup_key: &str,
        seq: u64,
        count: usize,
        dedup_required: bool,
    ) -> Allocation {
        if let Some(settled) = self.replay(dedup_key, seq, dedup_required) {
            return settled;
        }
        let logical_id = self.generate_id().replacen("msg_", "logical_", 1);
        let ids: Vec<String> = (0..count).map(|_| self.generate_id()).collect();
        self.insert_submission(dedup_key, seq, logical_id.clone(), ids.clone(), dedup_required);
        Allocation::New { logical_id, ids }
    }

    /// 用调用方预生成的全局唯一 id 分配（facade 走这条路径，id 由 `KernelLedger::generate_message_id` 生成）。
    pub fn allocate_with(
        &mut self,
        dedup_key: &str,
        seq: u64,
        logical_id: String,
        ids: Vec<String>,
        dedup_required: bool,
    ) -> Allocation {
        if let Some(settled) = self.replay(dedup_key, seq, dedup_required) {
            return settled;
        }
        self.insert_submission(dedup_key, seq, logical_id.clone(), ids.clone(), dedup_required);
        Allocation::New { logical_id, ids }
    }

    fn insert_submission(
        &mut self,
        dedup_key: &str,
        seq: u64,
        logical_id: String,
        ids: Vec<String>,
        dedup_required: bool,
    ) {
        if seq == 0 {
            return;
        }
        self.by_source
            .entry(dedup_key.to_owned())
            .or_default()
            .insert(seq, logical_id.clone());
        self.by_logical.insert(
            logical_id,
            SubmissionEntry {
                source_key: dedup_key.to_owned(),
                seq,
                pending: ids.iter().cloned().collect(),
                ids,
                retain_history: false,
            },
        );
        if dedup_required {
            self.high_water
                .entry(dedup_key.to_owned())
                .and_modify(|h| *h = (*h).max(seq))
                .or_insert(seq);
        }
    }

    /// Only registered children can settle, including during registration.
    fn finish_child(&mut self, logical_id: &str, message_id: &str, policy: DeliveryPolicy) -> bool {
        let Some(entry) = self.by_logical.get_mut(logical_id) else {
            return false;
        };
        if !entry.pending.remove(message_id) {
            return false;
        }
        entry.retain_history |= policy != DeliveryPolicy::Ephemeral;
        if !entry.pending.is_empty() {
            return false;
        }
        if entry.retain_history {
            return true;
        }
        self.reclaim_logical(logical_id);
        false
    }

    pub fn reclaim_logical(&mut self, logical_id: &str) {
        if let Some(entry) = self.by_logical.remove(logical_id) {
            let source = self.by_source.get_mut(&entry.source_key).unwrap();
            source.remove(&entry.seq);
            if source.is_empty() {
                self.by_source.remove(&entry.source_key);
            }
        }
    }

    pub fn retire(&mut self, dedup_key: &str) {
        if let Some(submissions) = self.by_source.remove(dedup_key) {
            for logical_id in submissions.values() {
                self.by_logical.remove(logical_id);
            }
        }
        self.high_water.remove(dedup_key);
    }

    pub fn len(&self) -> usize {
        self.by_logical.len()
    }
}

/// 权威活跃状态。SQLite 历史与持久化由 Ledger 负责。
pub struct Nucleus<T = serde_json::Value> {
    active: BTreeMap<String, Message<T>>,
    cache: SubmissionCache,
}

impl<T> Default for Nucleus<T> {
    fn default() -> Self {
        Nucleus { active: BTreeMap::new(), cache: SubmissionCache::new() }
    }
}

impl Nucleus {
    pub fn new() -> Self {
        Self::default()
    }
}

impl<T: Clone> Nucleus<T> {
    /// 消息级基础操作：收进一条消息的活跃行。
    /// 这是核的最小粒度——提交（多 target、去重、重放）在 `admit` 里组合它。
    /// 换骨时旧 API 的 `record_initial_target_state` 就映射到这里（解法 B）。
    pub fn put(
        &mut self,
        message_id: String,
        logical_id: String,
        source: String,
        seq: u64,
        target: String,
        message_type: String,
        policy: DeliveryPolicy,
        status: ContractStatus,
        data: Option<T>,
    ) {
        let now = now_millis();
        self.active.insert(
            message_id.clone(),
            Message {
                message_id,
                logical_id,
                source,
                seq,
                target,
                message_type,
                policy,
                status,
                data,
                created_at: now,
                updated_at: now,
            },
        );
    }

    /// 只分配提交身份，不建活跃行（旧 `allocate_submission` 的核级映射）。
    pub fn allocate_submission(
        &mut self,
        dedup_key: &str,
        seq: u64,
        count: usize,
        dedup_required: bool,
    ) -> Allocation {
        self.cache.allocate(dedup_key, seq, count, dedup_required)
    }

    /// 用调用方预生成的全局唯一 id 分配（facade 的 `try_allocate_submission` 走这里）。
    pub fn allocate_submission_with_ids(
        &mut self,
        dedup_key: &str,
        seq: u64,
        logical_id: String,
        ids: Vec<String>,
        dedup_required: bool,
    ) -> Allocation {
        self.cache.allocate_with(dedup_key, seq, logical_id, ids, dedup_required)
    }

    pub(crate) fn submission_identity(&self, key: &str, seq: u64) -> Option<Submission> {
        self.cache.identity(key, seq)
    }

    pub(crate) fn stale_high_water(
        &self,
        key: &str,
        seq: u64,
        dedup_required: bool,
    ) -> Option<u64> {
        self.cache.stale_high_water(key, seq, dedup_required)
    }

    /// Ledger has resolved both identity sources and the high-water mark under the same lock.
    pub(crate) fn register_submission(
        &mut self,
        key: &str,
        seq: u64,
        logical_id: String,
        ids: Vec<String>,
        dedup_required: bool,
    ) {
        self.cache
            .insert_submission(key, seq, logical_id, ids, dedup_required);
    }

    pub(crate) fn pending_child(&self, logical_id: &str, message_id: &str) -> bool {
        self.cache
            .by_logical
            .get(logical_id)
            .is_some_and(|entry| entry.pending.contains(message_id))
    }

    pub(crate) fn finish_child(
        &mut self,
        logical_id: &str,
        message_id: &str,
        policy: DeliveryPolicy,
    ) -> Option<&SubmissionEntry> {
        self.cache
            .finish_child(logical_id, message_id, policy)
            .then(|| &self.cache.by_logical[logical_id])
    }

    pub(crate) fn release_submission(&mut self, logical_id: &str) {
        self.cache.reclaim_logical(logical_id);
    }

    /// 把一条活行就地标记为失败，但**保留在活跃集合**。
    ///
    /// 用于"持久化失败"：这条结果没有落盘，所以它不是历史（不能进 `audit`），
    /// 但它必须继续可读，否则来源域连失败都无法重放（宪法 C3:48：显式失败，不静默兜底）。
    /// 退役时由 `retire_source` 显式清除，避免驻留泄漏。
    pub fn mark_live_failure(&mut self, message_id: &str, data: Option<T>) -> bool {
        let Some(current) = self.active.get_mut(message_id) else {
            return false;
        };
        current.status = ContractStatus::ExecutionFailed;
        current.updated_at = now_millis();
        if data.is_some() {
            current.data = data;
        }
        true
    }

    /// 由子消息 id 反查提交 logical_id。
    pub fn logical_id_for(&self, message_id: &str) -> Option<String> {
        self.cache
            .by_logical
            .iter()
            .find(|(_, s)| s.ids.iter().any(|id| id == message_id))
            .map(|(logical_id, _)| logical_id.clone())
    }

    pub fn active_snapshot(&self) -> Vec<Message<T>> {
        self.active.values().cloned().collect()
    }

    /// 退役去重键（只清提交身份/高水位，不动消息状态）。
    pub fn retire_dedup(&mut self, dedup_key: &str) {
        self.cache.retire(dedup_key);
    }

    /// 收进一个提交。`dedup_key` 是 source 的去重键（`{domain}#{generation}`），
    /// `source` 是纯域 id；二者显式分离，绝不混用。
    ///
    /// `Err(high_water)` 表示这是一次无法找到身份的旧序号重放：调用方必须显式拒绝，
    /// 不能把它当作新提交重新执行。
    pub fn admit(
        &mut self,
        dedup_key: &str,
        source: &str,
        seq: u64,
        targets: &[String],
        message_type: &str,
        policy: DeliveryPolicy,
        data: Option<T>,
    ) -> Result<Submission, u64> {
        let dedup_required = policy != DeliveryPolicy::Ephemeral;
        let (logical_id, ids) =
            match self.cache.allocate(dedup_key, seq, targets.len(), dedup_required) {
                Allocation::New { logical_id, ids } => (logical_id, ids),
                Allocation::Replay { logical_id, ids } => {
                    return Ok(Submission { logical_id, ids, replayed: true });
                }
                Allocation::Stale { high_water } => return Err(high_water),
            };
        for (target, id) in targets.iter().zip(&ids) {
            self.put(
                id.clone(),
                logical_id.clone(),
                source.to_string(),
                seq,
                target.clone(),
                message_type.to_string(),
                policy,
                ContractStatus::Sent,
                data.clone(),
            );
        }
        Ok(Submission { logical_id, ids, replayed: false })
    }

    /// 直接调用者在内存推进状态。运行期 Ledger 接续非瞬态身份转存。
    pub fn advance(
        &mut self,
        message_id: &str,
        status: ContractStatus,
        data: Option<T>,
    ) -> Advance<T> {
        let terminal = self
            .active
            .get(message_id)
            .filter(|_| status.is_terminal())
            .map(|message| (message.logical_id.clone(), message.policy));
        let advance = self.advance_message(message_id, status, data);
        if let (Advance::Advanced { .. }, Some((logical_id, policy))) = (&advance, terminal) {
            self.finish_child(&logical_id, message_id, policy);
        }
        advance
    }

    pub(crate) fn advance_message(
        &mut self,
        message_id: &str,
        status: ContractStatus,
        data: Option<T>,
    ) -> Advance<T> {
        let Some(current) = self.active.get(message_id).cloned() else {
            return Advance::Unknown;
        };
        if current.status.is_terminal() || status.stage_rank() <= current.status.stage_rank() {
            return Advance::DuplicateOrStale;
        }
        let mut next = current.clone();
        next.status = status;
        next.updated_at = now_millis();
        if data.is_some() {
            next.data = data;
        }
        if status.is_terminal() {
            // 终态：活行立即清除。Durable 的历史结果由 facade 在同一个事务里写入 `audit` 表，
            // 核内不保留任何历史副本（权威唯一性：核只存活跃，盘只存历史）。
            self.active.remove(message_id);
        } else {
            self.active.insert(message_id.to_string(), next.clone());
        }
        Advance::Advanced {
            source: next.source.clone(),
            status,
            data: next.data.clone(),
            target: next.target.clone(),
        }
    }

    /// 退役一个 source（去重键）：其活跃行批量收敛为终态。
    pub fn retire_source(&mut self, dedup_key: &str) where T: From<serde_json::Value> {
        let ids: Vec<String> = self
            .active
            .iter()
            .filter(|(_, m)| m.source == dedup_key)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            let _ = self.advance(
                &id,
                ContractStatus::ExecutionFailed,
                Some(serde_json::json!({"error":"source_retired","execution_outcome":"unknown"}).into()),
            );
            // 未落盘的失败行可能已经是终态、无法再被 advance 推进；退役时必须显式清掉。
            self.active.remove(&id);
        }
        self.cache.retire(dedup_key);
    }

    /// 读活跃行（历史结果不在这里，按需查 SQLite）。
    pub fn get(&self, message_id: &str) -> Option<&Message<T>> {
        self.active.get(message_id)
    }

    pub(crate) fn active_submission_ids(&self, source: &str, generation: u64, seq: u64) -> Vec<String> {
        if let Some(identity) = self.cache.identity(&format!("{source}#{generation}"), seq) {
            return identity.ids;
        }
        self.active.values()
            .filter(|message| message.source == source && message.seq == seq)
            .map(|message| message.message_id.clone())
            .collect()
    }

    /// 有界性诊断（I3）：(活跃行, 提交身份)。
    pub fn retention(&self) -> (usize, usize) {
        (self.active.len(), self.cache.len())
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn target(name: &str) -> String {
        name.to_string()
    }

    #[test]
    fn i1_terminal_removes_the_active_row() {
        let mut n = Nucleus::new();
        let sub = n.admit("d#1", "d", 1, &[target("w.run")], "Run", DeliveryPolicy::Durable, None).unwrap();
        let id = &sub.ids[0];
        assert!(n.get(id).is_some());
        n.advance(id, ContractStatus::Completed, Some(json!({"ok":true})));
        // 终态：活行立即离开核。历史结果由 facade 写盘，核内不留副本。
        assert!(n.get(id).is_none());
        assert_eq!(n.retention().0, 0);
    }

    #[test]
    fn i2_monotonic_terminal_once() {
        let mut n = Nucleus::new();
        let sub = n.admit("d#1", "d", 1, &[target("w.run")], "Run", DeliveryPolicy::Durable, None).unwrap();
        let id = &sub.ids[0];
        assert!(matches!(n.advance(id, ContractStatus::Received, None), Advance::Advanced { .. }));
        // 回退被吸收
        assert!(matches!(n.advance(id, ContractStatus::Received, None), Advance::DuplicateOrStale));
        assert!(matches!(n.advance(id, ContractStatus::Completed, Some(json!({"ok":true}))), Advance::Advanced { .. }));
        // 终态后再推进：消息已离开活跃集合，不会再次推进（Unknown 与 DuplicateOrStale 都表示"无状态变更"）。
        assert!(!matches!(n.advance(id, ContractStatus::ExecutionFailed, None), Advance::Advanced { .. }));
        assert!(n.get(id).is_none());
    }

    #[test]
    fn i3_ephemeral_identity_is_resident_until_terminal() {
        let mut n = Nucleus::new();
        let targets = [target("w.run")];
        let first = n
            .admit(
                "d#1",
                "d",
                1,
                &targets,
                "Run",
                DeliveryPolicy::Ephemeral,
                None,
            )
            .unwrap();
        for seq in 2..=2_050 {
            let sub = n
                .admit(
                    "d#1",
                    "d",
                    seq,
                    &targets,
                    "Run",
                    DeliveryPolicy::Ephemeral,
                    None,
                )
                .unwrap();
            n.advance(&sub.ids[0], ContractStatus::Completed, None);
        }
        assert_eq!(n.retention(), (1, 1));
        let replay = n
            .admit(
                "d#1",
                "d",
                1,
                &targets,
                "Run",
                DeliveryPolicy::Ephemeral,
                None,
            )
            .unwrap();
        assert!(replay.replayed);
        assert_eq!(first.ids, replay.ids);
        n.advance(&first.ids[0], ContractStatus::Completed, None);
        assert_eq!(n.retention(), (0, 0));
        let fresh = n
            .admit(
                "d#1",
                "d",
                1,
                &targets,
                "Run",
                DeliveryPolicy::Ephemeral,
                None,
            )
            .unwrap();
        assert!(!fresh.replayed);
        assert_ne!(first.ids, fresh.ids);
    }

    #[test]
    fn unknown_sequence_below_high_water_is_stale() {
        let mut n = Nucleus::new();
        let targets = [target("w.run")];
        let first = n
            .admit(
                "d#1",
                "d",
                3,
                &targets,
                "Run",
                DeliveryPolicy::Durable,
                None,
            )
            .unwrap();
        let replay = n
            .admit(
                "d#1",
                "d",
                3,
                &targets,
                "Run",
                DeliveryPolicy::Durable,
                None,
            )
            .unwrap();
        assert!(replay.replayed);
        assert_eq!(first.ids, replay.ids);
        assert!(matches!(
            n.admit(
                "d#1",
                "d",
                1,
                &targets,
                "Run",
                DeliveryPolicy::Durable,
                None
            ),
            Err(3)
        ));
        assert!(
            n.admit(
                "d#1",
                "d",
                1,
                &targets,
                "Run",
                DeliveryPolicy::Ephemeral,
                None
            )
            .is_ok()
        );
    }
}
