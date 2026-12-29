//! Causal observations share the Logger's journal and history.
use std::{
    cell::RefCell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};

use rusqlite::Connection;
use serde_json::{Value, json};

use crate::core::protocol::{LogRecord, now_secs_f64};

use super::logging::KernelLogHub;

pub(super) enum Work {
    Records(Vec<LogRecord>, usize),
    MemoryPressure,
    Barrier(mpsc::Sender<()>),
    Stop,
}

pub(super) fn allocated_bytes(record: &LogRecord) -> usize {
    fn value_bytes(value: &Value) -> usize {
        std::mem::size_of::<Value>()
            + match value {
                Value::String(text) => text.capacity(),
                Value::Object(fields) => fields
                    .iter()
                    .map(|(key, value)| key.capacity() + value_bytes(value))
                    .sum::<usize>(),
                Value::Array(items) => items.iter().map(value_bytes).sum(),
                _ => 0,
            }
    }
    std::mem::size_of::<LogRecord>()
        + record.message.capacity()
        + record.level.capacity()
        + record.component.capacity()
        + record.layer.capacity()
        + record.phase.capacity()
        + record.source_domain.as_ref().map_or(0, String::capacity)
        + record.key.as_ref().map_or(0, String::capacity)
        + record.causal.as_ref().map_or(0, value_bytes)
}

thread_local! {
    static FACTS: RefCell<Option<Vec<LogRecord>>> = const { RefCell::new(None) };
}

/// Declare before taking any business lock. Nested synchronous operations add
/// to the owning caller's batch. No Logger access occurs when forming a fact.
pub(crate) struct Capture<'a> {
    hub: Option<&'a KernelLogHub>,
}

impl<'a> Capture<'a> {
    pub(crate) fn start(hub: &'a KernelLogHub) -> Self {
        let owns = FACTS.with(|facts| {
            let mut facts = facts.borrow_mut();
            if facts.is_some() {
                false
            } else {
                *facts = Some(Vec::new());
                true
            }
        });
        Self {
            hub: owns.then_some(hub),
        }
    }
}

impl Drop for Capture<'_> {
    fn drop(&mut self) {
        if let Some(hub) = self.hub {
            let records = FACTS
                .with(|facts| facts.borrow_mut().take())
                .unwrap_or_default();
            let (observations, ordinary): (Vec<_>, Vec<_>) =
                records.into_iter().partition(|record| {
                    record
                        .causal
                        .as_ref()
                        .is_some_and(|meta| meta["event"] != "log")
                });
            for record in ordinary {
                let instance = record.source_instance;
                hub.reinject_from(record, instance);
            }
            hub.handoff(observations);
        }
    }
}

pub(crate) fn record(record: LogRecord) {
    FACTS.with(|facts| {
        if let Some(facts) = facts.borrow_mut().as_mut() {
            facts.push(record);
        }
    });
}

#[derive(Clone, Default)]
pub(crate) struct Parent {
    pub(crate) attribution: &'static str,
    pub(crate) message: Option<String>,
    pub(crate) route: Option<String>,
    pub(crate) period: Option<u64>,
}

impl Parent {
    pub(crate) fn unresolved(context: &Value) -> Self {
        Self {
            attribution: if context["root"] == true {
                "root"
            } else {
                "unverified"
            },
            ..Self::default()
        }
    }
}

#[derive(Clone)]
pub(crate) struct Node {
    pub(crate) id: String,
    pub(crate) logical: String,
    pub(crate) source: String,
    pub(crate) source_generation: Option<u64>,
    pub(crate) target: String,
    pub(crate) kernel: String,
    pub(crate) parent: Arc<Parent>,
}

impl Node {
    pub(crate) fn fact(&self, event: &str, producer: &str, generation: Option<u64>) -> LogRecord {
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        LogRecord {
            ts: now_secs_f64(),
            layer: "KERNEL".into(),
            component: "message".into(),
            message: event.into(),
            source_domain: Some(producer.into()),
            causal: Some(json!({
                "event": event, "event_id": format!("{}:{sequence}", self.kernel), "sequence": sequence,
                "message_id": self.id, "logical_id": self.logical, "kernel_instance": self.kernel,
                "attribution": self.parent.attribution, "source_message_id": self.parent.message,
                "source_route": self.parent.route, "source_period_instance": self.parent.period,
                "source_domain": self.source, "source_generation": self.source_generation,
                "target": self.target, "producer_domain": producer,
                "producer_generation": generation,
                "producer_route": if producer == "kernel" && !self.target.starts_with("kernel.") {
                    None
                } else { Some(self.target.as_str()) },
                "attempt": generation.map(|generation| format!("{}:{generation}", self.id)),
            })),
            ..LogRecord::default()
        }
    }
}

pub(super) fn create_indexes(db: &Connection) -> rusqlite::Result<()> {
    for field in [
        "message_id",
        "logical_id",
        "source_route",
        "producer_route",
        "period_instance",
        "source_generation",
        "producer_generation",
        "execution_generation",
        "status",
    ] {
        db.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS idx_hub_logs_causal_{field}
             ON hub_logs(json_extract(causal,'$.{field}'),id) WHERE causal IS NOT NULL;"
        ))?;
    }
    db.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_hub_logs_causal_event
         ON hub_logs(json_extract(causal,'$.event_id')) WHERE causal IS NOT NULL;
         CREATE INDEX IF NOT EXISTS idx_hub_logs_causal_children
         ON hub_logs(json_extract(causal,'$.source_message_id'),id)
         WHERE json_extract(causal,'$.event')='submission';",
    )
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RelationCursor {
    anchor: String,
    relation: String,
    snapshot: i64,
    next: Option<String>,
    after: i64,
    descend: bool,
}

struct RelationNode {
    row_id: i64,
    fact: Value,
}

struct RelationRead<'a> {
    db: &'a Connection,
    snapshot: i64,
}

impl RelationRead<'_> {
    fn node(&self, message: &str) -> Result<Option<RelationNode>, crate::StorageError> {
        use rusqlite::OptionalExtension;
        let row = self
            .db
            .query_row(
                "SELECT id,causal FROM hub_logs
             WHERE causal IS NOT NULL AND json_extract(causal,'$.message_id')=?1
             AND json_extract(causal,'$.event') IN ('submission','submission_rejected')
             AND id<=?2 ORDER BY id LIMIT 1",
                rusqlite::params![message, self.snapshot],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        row.map(|(row_id, raw)| {
            Ok(RelationNode {
                row_id,
                fact: serde_json::from_str(&raw)?,
            })
        })
        .transpose()
    }

    fn child(&self, parent: &str, after: i64) -> Result<Option<RelationNode>, crate::StorageError> {
        use rusqlite::OptionalExtension;
        let row = self
            .db
            .query_row(
                "SELECT id,causal FROM hub_logs
             WHERE json_extract(causal,'$.event')='submission'
             AND json_extract(causal,'$.source_message_id')=?1 AND id>?2 AND id<=?3
             ORDER BY id LIMIT 1",
                rusqlite::params![parent, after, self.snapshot],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        row.map(|(row_id, raw)| {
            Ok(RelationNode {
                row_id,
                fact: serde_json::from_str(&raw)?,
            })
        })
        .transpose()
    }

    fn view(&self, mut node: RelationNode) -> Result<Value, crate::StorageError> {
        use rusqlite::OptionalExtension;
        if node.fact["event"] == "submission_rejected" {
            // The rejection is itself the conclusion. No delivery lifecycle
            // or relationship was established for this correlation ID.
            node.fact["missing_parent"] = json!(false);
            node.fact["evidence_incomplete"] = json!(false);
            return Ok(node.fact);
        }
        let id = node.fact["message_id"].as_str().unwrap_or_default();
        let status = self
            .db
            .query_row(
                "SELECT causal FROM hub_logs WHERE causal IS NOT NULL
             AND json_extract(causal,'$.message_id')=?1 AND id<=?2
             AND json_extract(causal,'$.event')='message_status'
             ORDER BY CASE json_extract(causal,'$.status')
                 WHEN 'sent' THEN 1 WHEN 'received' THEN 2 WHEN 'started' THEN 3 ELSE 4 END DESC,
                 id DESC LIMIT 1",
                rusqlite::params![id, self.snapshot],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let missing = match node.fact["source_message_id"].as_str() {
            Some(parent) => self.node(parent)?.is_none(),
            None => false,
        };
        node.fact["missing_parent"] = json!(missing);
        node.fact["evidence_incomplete"] =
            json!(missing || status.is_none() || node.fact["attribution"] == "unverified");
        if let Some(raw) = status {
            node.fact["lifecycle"] = serde_json::from_str(&raw)?;
        }
        Ok(node.fact)
    }

    fn step(&self, cursor: &mut RelationCursor) -> Result<Option<Value>, crate::StorageError> {
        let Some(current) = cursor.next.clone() else {
            return Ok(None);
        };
        match cursor.relation.as_str() {
            "children" => match self.child(&current, cursor.after)? {
                Some(node) => {
                    cursor.after = node.row_id;
                    self.view(node).map(Some)
                }
                None => {
                    cursor.next = None;
                    Ok(None)
                }
            },
            "parent" | "ancestors" => {
                cursor.next = None;
                let node = self.node(&current)?;
                if let Some(node) = node {
                    if cursor.relation == "ancestors" {
                        cursor.next = node.fact["source_message_id"].as_str().map(str::to_owned);
                    }
                    return self.view(node).map(Some);
                }
                Ok(Some(
                    json!({"message_id":current,"missing":true,"evidence_incomplete":true}),
                ))
            }
            _ if cursor.descend => {
                cursor.descend = false;
                if let Some(node) = self.node(&current)? {
                    return self.view(node).map(Some);
                }
                if current != cursor.anchor {
                    cursor.next = None;
                }
                Ok(Some(
                    json!({"message_id":current,"missing":true,"evidence_incomplete":true}),
                ))
            }
            _ => {
                if let Some(child) = self.child(&current, cursor.after)? {
                    cursor.next = child.fact["message_id"].as_str().map(str::to_owned);
                    cursor.after = 0;
                    cursor.descend = true;
                    return Ok(None);
                }
                if current == cursor.anchor {
                    cursor.next = None;
                    return Ok(None);
                }
                if let Some(node) = self.node(&current)? {
                    cursor.after = node.row_id;
                    cursor.next = node.fact["source_message_id"].as_str().map(str::to_owned);
                    return Ok(None);
                }
                cursor.next = None;
                Ok(Some(
                    json!({"message_id":current,"missing":true,"evidence_incomplete":true}),
                ))
            }
        }
    }
}

pub(super) fn query_relations(
    db: &Connection,
    params: &Value,
    missed: u64,
) -> Result<Value, crate::StorageError> {
    use super::logging::{LOG_PAGE_MAX_BYTES, LOG_PAGE_MAX_ROWS, LogQuery};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let invalid = |error: &str| crate::StorageError::InvalidLogQuery(error.into());
    let query = LogQuery::from_params(params)?;
    let anchor = query
        .message_id
        .ok_or_else(|| invalid("relation requires message_id"))?;
    let relation = params["relation"]
        .as_str()
        .filter(|name| matches!(*name, "parent" | "children" | "ancestors" | "subtree",))
        .ok_or_else(|| invalid("unknown relation"))?;

    let current_head: i64 =
        db.query_row("SELECT coalesce(max(id),0) FROM hub_logs", [], |row| {
            row.get(0)
        })?;
    let mut cursor = if let Some(value) = params
        .get("relation_cursor")
        .filter(|value| !value.is_null())
    {
        let bytes = value
            .as_str()
            .and_then(|text| URL_SAFE_NO_PAD.decode(text).ok())
            .ok_or_else(|| invalid("invalid relation_cursor"))?;
        let cursor: RelationCursor =
            serde_json::from_slice(&bytes).map_err(|_| invalid("invalid relation_cursor"))?;
        if cursor.anchor != anchor
            || cursor.relation != relation
            || cursor.snapshot < 0
            || cursor.snapshot > current_head
            || cursor.after < 0
            || cursor.after > cursor.snapshot
        {
            return Err(invalid("relation_cursor does not match the query"));
        }
        cursor
    } else {
        let read = RelationRead {
            db,
            snapshot: current_head,
        };
        let next = match relation {
            "parent" | "ancestors" => match read.node(anchor)? {
                Some(node) => node.fact["source_message_id"].as_str().map(str::to_owned),
                None => {
                    return Ok(json!({
                        "nodes": [], "total": 0, "has_more": false, "next_relation_cursor": null,
                        "anchor_missing": true, "evidence_incomplete": true, "coverage": "observed",
                    }));
                }
            },
            _ => Some(anchor.to_owned()),
        };
        RelationCursor {
            anchor: anchor.into(),
            relation: relation.into(),
            snapshot: current_head,
            next,
            after: 0,
            descend: true,
        }
    };
    let read = RelationRead {
        db,
        snapshot: cursor.snapshot,
    };
    let anchor_node = read.node(anchor)?;
    let mut incomplete = missed != 0
        || anchor_node.as_ref().is_none_or(|node| {
            node.fact["event"] != "submission_rejected" && node.fact["attribution"] == "unverified"
        });
    let mut nodes = Vec::new();
    let mut bytes = 512;
    for _ in 0..LOG_PAGE_MAX_ROWS {
        if cursor.next.is_none() {
            break;
        }
        let mut advanced = cursor.clone();
        if let Some(node) = read.step(&mut advanced)? {
            let size = serde_json::to_vec(&node)?.len() + 1;
            if nodes.len() >= query.limit || bytes + size > LOG_PAGE_MAX_BYTES {
                if nodes.is_empty() {
                    return Err(crate::StorageError::ResourceExhausted(
                        "relation node exceeds page budget".into(),
                    ));
                }
                break;
            }
            bytes += size;
            incomplete |= node["evidence_incomplete"] == true;
            nodes.push(node);
        }
        cursor = advanced;
    }
    let next = cursor
        .next
        .is_some()
        .then(|| serde_json::to_vec(&cursor).map(|bytes| URL_SAFE_NO_PAD.encode(bytes)))
        .transpose()?;
    Ok(json!({
        "total":nodes.len(), "nodes":nodes, "has_more":next.is_some(),
        "next_relation_cursor":next, "anchor_missing":anchor_node.is_none(),
        "evidence_incomplete":incomplete, "coverage":"observed", "records_missed":missed,
    }))
}
