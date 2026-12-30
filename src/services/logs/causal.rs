//! Causal metadata belongs to accepted logs. Runtime periods point only upstream.
use parking_lot::Mutex;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Group adjacent outputs of one period while the selected parent group is unchanged.
/// Sequence numbers are local to the kernel instance.
#[derive(Clone, Copy)]
pub(super) struct Group {
    first: u64,
    parent: Option<u64>,
}

pub(crate) struct Period {
    pub(crate) id: String,
    parent: Option<Arc<Period>>,
    accepted: Mutex<Option<Group>>,
}

impl Period {
    pub(crate) fn child_id(message: &str, instance: u64) -> String {
        format!("{message}/{instance}")
    }

    pub(crate) fn new(id: String, parent: Option<Arc<Self>>) -> Arc<Self> {
        Arc::new(Self {
            id,
            parent,
            accepted: Mutex::new(None),
        })
    }

    // Called under the journal append lock, including the subsequent commit and publish.
    pub(super) fn prepare(&self, meta: &mut Value) -> Group {
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let mut ancestor = self.parent.as_deref();
        let mut parent = None;
        while let Some(period) = ancestor {
            if let Some(group) = *period.accepted.lock() {
                parent = Some(group.first);
                break;
            }
            ancestor = period.parent.as_deref();
        }
        let group = self
            .accepted
            .lock()
            .filter(|g| g.parent == parent)
            .unwrap_or(Group {
                first: sequence,
                parent,
            });
        let kernel = meta["kernel_instance"].as_str().unwrap();
        let event_id = format!("{kernel}:{sequence}");
        let group_id = format!("{kernel}:{}", group.first);
        let parent_group = parent.map(|n| format!("{kernel}:{n}"));
        meta["sequence"] = json!(sequence);
        meta["event_id"] = json!(event_id);
        meta["group_id"] = json!(group_id);
        meta["parent_group_id"] = json!(parent_group);
        meta["parent_period_id"] = json!(ancestor.map(|p| &p.id));
        group
    }

    pub(super) fn publish(&self, group: Group) {
        *self.accepted.lock() = Some(group);
    }
}

// A final descendant may hold the last references to an arbitrarily deep chain.
impl Drop for Period {
    fn drop(&mut self) {
        let mut next = self.parent.take();
        while let Some(mut parent) = next.and_then(Arc::into_inner) {
            next = parent.parent.take();
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Parent {
    pub(crate) context: Option<Arc<Period>>,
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
    pub(crate) fn log_context(&self, producer: &str, generation: u64) -> Value {
        json!({
                "event": "log",
                "message_id": self.id, "logical_id": self.logical, "kernel_instance": self.kernel,
                "attribution": self.parent.attribution, "source_message_id": self.parent.message,
                "source_route": self.parent.route, "source_period_instance": self.parent.period,
                "source_domain": self.source, "source_generation": self.source_generation,
                "target": self.target, "producer_domain": producer,
                "producer_generation": generation,
                "producer_route": self.target,
                "attempt": format!("{}:{generation}", self.id),
        })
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
    for field in ["period_id", "group_id", "parent_group_id"] {
        db.execute_batch(&format!(
            "CREATE INDEX IF NOT EXISTS idx_hub_logs_causal_{field}
             ON hub_logs(json_extract(causal,'$.{field}'),id)
             WHERE causal IS NOT NULL AND json_extract(causal,'$.group_id') IS NOT NULL;"
        ))?;
    }
    db.execute_batch(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_hub_logs_causal_event
         ON hub_logs(json_extract(causal,'$.event_id')) WHERE causal IS NOT NULL;
         DROP INDEX IF EXISTS idx_hub_logs_causal_children;",
    )
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct RelationCursor {
    anchor: String,
    relation: String,
    snapshot: i64,
    root: Option<String>,
    root_row: i64,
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
    // The earliest retained row represents its group. Never infer a parent
    // from source_message_id or from the latest state of another period.
    fn first(
        &self,
        field: &str,
        key: &str,
        after: i64,
    ) -> Result<Option<RelationNode>, crate::StorageError> {
        use rusqlite::OptionalExtension;
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT h.id,h.causal FROM hub_logs h
             WHERE h.causal IS NOT NULL AND json_extract(h.causal,'$.group_id') IS NOT NULL
             AND json_extract(h.causal,'$.{field}')=?1
             AND h.id>?2 AND h.id<=?3 AND json_extract(h.causal,'$.event')='log'
             AND h.id=(SELECT min(g.id) FROM hub_logs g WHERE g.causal IS NOT NULL
                 AND json_extract(g.causal,'$.group_id') IS NOT NULL
                 AND json_extract(g.causal,'$.group_id')=json_extract(h.causal,'$.group_id'))
             ORDER BY h.id LIMIT 1"
        ))?;
        let row = stmt
            .query_row(rusqlite::params![key, after, self.snapshot], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?;
        row.map(|(row_id, raw)| {
            Ok(RelationNode {
                row_id,
                fact: serde_json::from_str(&raw)?,
            })
        })
        .transpose()
    }

    fn node(&self, group: &str) -> Result<Option<RelationNode>, crate::StorageError> {
        self.first("group_id", group, 0)
    }

    fn view(&self, mut node: RelationNode) -> Result<Value, crate::StorageError> {
        let missing = match node.fact["parent_group_id"].as_str() {
            Some(parent) => self.node(parent)?.is_none(),
            None => false,
        };
        node.fact["missing_parent"] = json!(missing);
        node.fact["evidence_incomplete"] =
            json!(missing || node.fact["attribution"] == "unverified");
        Ok(node.fact)
    }

    fn next_root(&self, cursor: &mut RelationCursor) -> Result<(), crate::StorageError> {
        let root = self.first("period_id", &cursor.anchor, cursor.root_row)?;
        cursor.root = root
            .as_ref()
            .and_then(|r| r.fact["group_id"].as_str().map(str::to_owned));
        if let Some(root) = root {
            cursor.root_row = root.row_id;
            cursor.after = 0;
            cursor.descend = true;
            cursor.next = match cursor.relation.as_str() {
                "parent" | "ancestors" => root.fact["parent_group_id"].as_str().map(str::to_owned),
                _ => cursor.root.clone(),
            };
        }
        Ok(())
    }

    fn step(&self, cursor: &mut RelationCursor) -> Result<Option<Value>, crate::StorageError> {
        let Some(current) = cursor.next.clone() else {
            self.next_root(cursor)?;
            return Ok(None);
        };
        match cursor.relation.as_str() {
            "children" => match self.first("parent_group_id", &current, cursor.after)? {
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
                        cursor.next = node.fact["parent_group_id"].as_str().map(str::to_owned);
                    }
                    return self.view(node).map(Some);
                }
                Ok(Some(
                    json!({"group_id":current,"missing":true,"evidence_incomplete":true}),
                ))
            }
            _ if cursor.descend => {
                cursor.descend = false;
                if let Some(node) = self.node(&current)? {
                    return self.view(node).map(Some);
                }
                cursor.next = None;
                Ok(Some(
                    json!({"group_id":current,"missing":true,"evidence_incomplete":true}),
                ))
            }
            _ => {
                if let Some(child) = self.first("parent_group_id", &current, cursor.after)? {
                    cursor.next = child.fact["group_id"].as_str().map(str::to_owned);
                    cursor.after = 0;
                    cursor.descend = true;
                    return Ok(None);
                }
                if Some(&current) == cursor.root.as_ref() {
                    cursor.next = None;
                    return Ok(None);
                }
                if let Some(node) = self.node(&current)? {
                    cursor.after = node.row_id;
                    cursor.next = node.fact["parent_group_id"].as_str().map(str::to_owned);
                    return Ok(None);
                }
                cursor.next = None;
                Ok(Some(
                    json!({"group_id":current,"missing":true,"evidence_incomplete":true}),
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
    let message = query
        .message_id
        .ok_or_else(|| invalid("relation requires message_id"))?;
    let anchor = query.period_instance.map_or_else(
        || message.to_owned(),
        |n| Period::child_id(message, n as u64),
    );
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
            || cursor.root_row < 0
            || cursor.root_row > cursor.snapshot
            || cursor.after < 0
            || cursor.after > cursor.snapshot
        {
            return Err(invalid("relation_cursor does not match the query"));
        }
        cursor
    } else {
        let mut cursor = RelationCursor {
            anchor: anchor.clone(),
            relation: relation.into(),
            snapshot: current_head,
            root: None,
            root_row: 0,
            next: None,
            after: 0,
            descend: true,
        };
        RelationRead {
            db,
            snapshot: current_head,
        }
        .next_root(&mut cursor)?;
        cursor
    };
    let read = RelationRead {
        db,
        snapshot: cursor.snapshot,
    };
    let anchor_node = read.first("period_id", &anchor, 0)?;
    let mut incomplete = missed != 0
        || anchor_node
            .as_ref()
            .is_none_or(|n| n.fact["attribution"] == "unverified");
    let mut nodes = Vec::new();
    if anchor_node.is_none() && relation == "subtree" {
        nodes.push(json!({"message_id":message,"period_id":anchor,"missing":true,"evidence_incomplete":true}));
    }
    let mut bytes = 512;
    for _ in 0..LOG_PAGE_MAX_ROWS {
        if cursor.root.is_none() {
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
        .root
        .is_some()
        .then(|| serde_json::to_vec(&cursor).map(|bytes| URL_SAFE_NO_PAD.encode(bytes)))
        .transpose()?;
    Ok(json!({
        "total":nodes.len(), "nodes":nodes, "has_more":next.is_some(),
        "next_relation_cursor":next, "anchor_missing":anchor_node.is_none(),
        "evidence_incomplete":incomplete, "coverage":"observed", "records_missed":missed,
    }))
}
