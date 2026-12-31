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

pub(super) fn create_indexes(db: &Connection, schema: &str) -> rusqlite::Result<()> {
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
            "CREATE INDEX IF NOT EXISTS {schema}.idx_hub_logs_causal_{field}
             ON hub_logs(json_extract(causal,'$.{field}'),id) WHERE causal IS NOT NULL;"
        ))?;
    }
    db.execute_batch(&format!(
        "CREATE UNIQUE INDEX IF NOT EXISTS {schema}.idx_hub_logs_causal_event
         ON hub_logs(json_extract(causal,'$.event_id')) WHERE causal IS NOT NULL;",
    ))
}
