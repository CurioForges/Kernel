use std::{
    collections::HashSet,
    path::Path,
    sync::{Arc, OnceLock, Weak},
};

use parking_lot::{Mutex, RwLock};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
    params_from_iter, types::Value as SqlValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::core::protocol::{
    KernelMessage, MSG_STORAGE_ASSOCIATION_QUERY, MSG_STORAGE_DELETE, MSG_STORAGE_INSERT, MSG_STORAGE_QUERY,
    MSG_STORAGE_UPDATE, now_millis,
};
use crate::router::KernelRouter;
use super::database::{DatabaseOwner, WritePermit, acquire_database_owner, acquire_writer};
use super::daily::{Day, RETENTION_MS, service_dir};
use crate::transactions::commit_after;

mod indexes;
mod lifecycle;
mod pagination;
pub(crate) mod associations;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("invalid storage query: {0}")]
    InvalidStorageQuery(String),
    #[error("{reason}")]
    AssociationDeclarationMember {
        code: &'static str,
        group_id: String,
        record_id: String,
        path: String,
        reason: String,
    },
    #[error("invalid storage association request: {0}")]
    InvalidAssociation(String),
    #[error("{reason}")]
    AssociationRejected { code: &'static str, reason: String },
    #[error("invalid log query: {0}")]
    InvalidLogQuery(String),
    #[error("kernel resource exhausted: {0}")]
    ResourceExhausted(String),
    #[error(
        "stale submission for '{key}': seq {seq} is at or below the high-water mark {high}; \
         no accepted submission identity exists for this sequence"
    )]
    StaleSubmission { key: String, seq: u64, high: u64 },
    #[error("log persistence failure: {0}")]
    LogPersistence(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("corrupt kernel ledger record '{0}': invalid status or JSON payload")]
    CorruptLedgerRecord(String),
    #[error("invalid record in kernel domain assembly")]
    CorruptAssemblyRecord,
    #[error("invalid domain identifier for table creation: {0}")]
    InvalidDomainName(String),
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported storage message_type '{0}'")]
    UnsupportedStorageOperation(String),
    #[error("missing required parameter '{0}' for storage operation")]
    MissingParameter(&'static str),
    #[error("StorageInsert upsert must be a boolean")]
    InvalidUpsert,
    #[error("storage permanent must be a boolean")]
    InvalidPermanent,
    #[error("record '{0}' already exists in domain '{1}'")]
    DuplicateRecord(String, String),
    #[error("cross-domain write forbidden: domain '{0}' cannot modify storage of domain '{1}'")]
    CrossDomainWriteForbidden(String, String),
    #[error(
        "[M7] storage schema drift on table '{table}': expected columns {expected:?}, found {actual:?}"
    )]
    SchemaDrift {
        table: String,
        expected: Vec<String>,
        actual: Vec<String>,
    },
}

pub const DOMAIN_TABLE_COLUMNS: &[&str] = &[
    "record_id",
    "message_id",
    "category",
    "message_type",
    "params",
    "data",
    "created_at",
    "updated_at",
];

/// Verifies that an existing SQLite table's columns match `expected_cols` (Rule M7: No Schema Drift).
pub fn verify_sqlite_table_columns(
    conn: &Connection,
    table: &str,
    expected_cols: &[&str],
) -> Result<(), StorageError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let actual: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let expected: Vec<String> = expected_cols.iter().map(|s| (*s).to_string()).collect();
    if actual != expected {
        return Err(StorageError::SchemaDrift {
            table: table.to_string(),
            expected,
            actual,
        });
    }
    Ok(())
}

pub(crate) fn sqlite_journal_settings(conn: &Connection) -> rusqlite::Result<(String, i64)> {
    let mode = conn.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    let sync = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    Ok((mode, sync))
}

/// Stored row representation returned by `StorageQuery`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredRecord {
    pub record_id: String,
    pub message_id: String,
    pub category: String,
    pub message_type: String,
    pub params: Value,
    pub data: Value,
    pub created_at: i64,
    pub updated_at: i64,
}

enum Aggregate {
    Count,
    Exists,
}

impl Aggregate {
    fn from_params(params: &Value) -> Result<Option<Self>, StorageError> {
        let mode = match params.get("aggregate") {
            None => return Ok(None),
            Some(value) if value == "count" => Self::Count,
            Some(value) if value == "exists" => Self::Exists,
            _ => {
                return Err(StorageError::InvalidStorageQuery(
                    "aggregate must be count or exists".into(),
                ));
            }
        };
        for key in ["limit", "page", "order_by", "cursor"] {
            if params.get(key).is_some() {
                return Err(StorageError::InvalidStorageQuery(format!(
                    "{key} is incompatible with aggregate"
                )));
            }
        }
        Ok(Some(mode))
    }
}

/// Per-Domain SQLite Storage Engine implementing "Storage as Messaging".
///
/// Upper-layer contract metadata defines the fixed table structure (`store_<domain>`),
/// while the inner `data` packet is stored as standard JSON so business data structure
/// evolution never alters kernel behavior or database schema.
///
/// Access policy:
/// - **Write isolation**: `StorageInsert`, `StorageUpdate`, and `StorageDelete` can ONLY modify
///   the sender's own table (`store_<source_domain>`). Attempting to specify another domain in
///   `params.domain` or `params.target_domain` is rejected with `CrossDomainWriteForbidden`.
/// - **Read sharing**: `StorageQuery` defaults to `store_<source_domain>`, but allows reading
///   another domain's table by specifying `params.domain` or `params.target_domain`.
pub struct DomainStorageEngine {
    conn: Mutex<Connection>,
    page_reader: Option<Mutex<Connection>>,
    lifecycle: Option<Mutex<lifecycle::Lifecycle>>,
    expiration: RwLock<()>,
    renewal_writer: Mutex<()>,
    pending_renewals: Mutex<Vec<lifecycle::Renewal>>,
    association_publication: Mutex<()>,
    association_router: OnceLock<Weak<KernelRouter>>,
    #[cfg(test)]
    pub(crate) association_hooks: Mutex<associations::AssociationTestHooks>,
    #[cfg(test)]
    clock: Mutex<Option<i64>>,
    #[cfg(test)]
    renewal_commits: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    query_plans: Mutex<Option<Vec<String>>>,
    cursor_signing_key: String,
    warned_missing_orders: Mutex<HashSet<String>>,
    // Drop both SQLite connections before releasing the database owner.
    _owner: Option<Arc<DatabaseOwner>>,
    _host_owner: Option<Arc<DatabaseOwner>>,
}

impl DomainStorageEngine {
    /// Opens an in-memory SQLite storage engine.
    pub fn new_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init_connection(conn, None, None, false)
    }

    /// Opens a file-backed SQLite storage engine at `db_path`.
    pub fn open_file(db_path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open_at(db_path.as_ref(), None, false)
    }

    pub(crate) fn open_file_with_owner(
        db_path: &Path,
        host_owner: Option<Arc<DatabaseOwner>>,
    ) -> Result<Self, StorageError> {
        let path = service_dir(db_path, "business").join("permanent.sqlite");
        let (path, owner) = acquire_database_owner(&path)?;
        let mut storage = Self::open_at(&path, Some(Arc::new(owner)), true)?;
        storage._host_owner = host_owner;
        Ok(storage)
    }

    fn open_at(db_path: &Path, owner: Option<Arc<DatabaseOwner>>, daily: bool) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(db_path)?;
        Self::init_connection(conn, Some(db_path), owner, daily)
    }

    fn init_connection(
        mut conn: Connection,
        path: Option<&Path>,
        owner: Option<Arc<DatabaseOwner>>,
        daily: bool,
    ) -> Result<Self, StorageError> {
        let writer = acquire_writer(owner.as_deref());
        conn.execute_batch(if daily {
            "PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;"
        } else {
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA busy_timeout=5000;"
        })?;
        if daily {
            crate::diag::discipline::check_existing_sqlite_structure(&conn, |_, result| result)?;
        }
        conn.execute_batch(indexes::SCHEMA)?;
        associations::initialize(&mut conn, owner.is_some())?;
        let cursor_signing_key = pagination::signing_key(&mut conn)?;
        let lifecycle = if daily {
            Some(Mutex::new(lifecycle::Lifecycle::open(path.unwrap(), &conn, now_millis())?))
        } else {
            None
        };
        drop(writer);
        let page_reader = path
            .map(|path| {
                let reader = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                reader.busy_timeout(std::time::Duration::from_secs(5))?;
                Ok::<_, rusqlite::Error>(Mutex::new(reader))
            })
            .transpose()?;
        Ok(Self {
            conn: Mutex::new(conn),
            page_reader,
            lifecycle,
            expiration: RwLock::default(),
            renewal_writer: Mutex::default(),
            pending_renewals: Mutex::default(),
            association_publication: Mutex::new(()),
            association_router: OnceLock::new(),
            #[cfg(test)]
            association_hooks: Mutex::default(),
            #[cfg(test)]
            clock: Mutex::default(),
            #[cfg(test)]
            renewal_commits: std::sync::atomic::AtomicUsize::default(),
            #[cfg(test)]
            query_plans: Mutex::default(),
            cursor_signing_key,
            warned_missing_orders: Mutex::new(HashSet::new()),
            _owner: owner,
            _host_owner: None,
        })
    }

    pub(crate) fn journal_settings(&self) -> rusqlite::Result<(String, i64)> {
        sqlite_journal_settings(&self.conn.lock())
    }

    /// Backfills field discovery and builds outstanding expression indexes during maintenance.
    pub fn rebuild_file_indexes(db_path: impl AsRef<Path>) -> Result<usize, StorageError> {
        let (path, owner) = acquire_database_owner(db_path.as_ref())?;
        let physical = service_dir(&path, "business").join("permanent.sqlite");
        if !physical.try_exists()? {
            let engine = Self::open_file(path)?;
            return indexes::rebuild(&mut engine.conn.into_inner());
        }
        let engine = Self::open_file_with_owner(&path, Some(Arc::new(owner)))?;
        let mut db = engine.conn.lock();
        let mut created = indexes::rebuild(&mut db)?;
        for (_, schema) in engine.lifecycle.as_ref().unwrap().lock().schemas() {
            created += indexes::rebuild_in(&mut db, &schema)?;
        }
        Ok(created)
    }

    /// Ensures the dedicated storage table `store_<domain>` exists for `domain` and verifies M7 schema integrity.
    pub fn ensure_domain_table(&self, domain: &str) -> Result<String, StorageError> {
        let table = Self::table_name(domain)?;
        {
            let reader = self.read_connection().lock();
            let indexes_ready = reader.prepare_cached(
                "SELECT count(*) = 2 FROM sqlite_schema WHERE type = 'index'
                 AND name COLLATE NOCASE IN (?1, ?2)",
            )?.query_row(
                [format!("idx_{table}_category"), format!("idx_{table}_msg_id")],
                |row| row.get::<_, bool>(0),
            )?;
            if indexes_ready && !associations::table_needs_protection(&reader, domain, &table)? {
                verify_sqlite_table_columns(&reader, &table, DOMAIN_TABLE_COLUMNS)?;
                return Ok(table);
            }
        }
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {table} (
                record_id    TEXT PRIMARY KEY,
                message_id   TEXT NOT NULL,
                category     TEXT NOT NULL,
                message_type TEXT NOT NULL,
                params       TEXT NOT NULL,
                data         TEXT NOT NULL,
                created_at   INTEGER NOT NULL,
                updated_at   INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_{table}_category ON {table}(category);
            CREATE INDEX IF NOT EXISTS idx_{table}_msg_id ON {table}(message_id);"
        );
        let conn = self.conn.lock();
        let _writer = acquire_writer(self._owner.as_deref());
        conn.execute_batch(&ddl)?;
        verify_sqlite_table_columns(&conn, &table, DOMAIN_TABLE_COLUMNS)?;
        associations::protect_new_table(&conn, domain, &table)?;
        Ok(table)
    }

    fn read_connection(&self) -> &Mutex<Connection> {
        self.page_reader.as_ref().unwrap_or(&self.conn)
    }

    fn attach_today(&self, conn: &Connection, now: i64) -> Result<(), StorageError> {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.lock().attach(conn, Day::at(now))?;
        }
        Ok(())
    }

    pub(crate) fn collect_expired(&self, now: i64) -> Result<(), StorageError> {
        if let Some(lifecycle) = &self.lifecycle {
            let _expiration = self.expiration.write();
            let reader = self.page_reader.as_ref().unwrap().lock();
            let conn = self.conn.lock();
            lifecycle.lock().sweep(&conn, Some(&reader), now)?;
        }
        Ok(())
    }

    fn renew_records(&self, table: &str, records: Vec<(String, String)>, now: i64) -> Result<(), StorageError> {
        let (reply, outcome) = std::sync::mpsc::channel();
        self.pending_renewals.lock().push(lifecycle::Renewal { table: table.to_owned(), records, now, reply });
        // A caller already waiting on the business writer can commit the other
        // finished reads in the same transaction. No extra loop or delay is needed.
        let _group = self.renewal_writer.lock();
        if let Ok(result) = outcome.try_recv() {
            return result;
        }
        let mut writer = self.conn.lock();
        let _permit = acquire_writer(self._owner.as_deref());
        let group = std::mem::take(&mut *self.pending_renewals.lock());
        match self.commit_renewals(&mut writer, &group) {
            Ok(results) => {
                for (renewal, result) in group.into_iter().zip(results) {
                    let _ = renewal.reply.send(result);
                }
            }
            Err(error) => {
                let reason = error.to_string();
                for renewal in group {
                    let _ = renewal.reply.send(Err(std::io::Error::other(reason.clone()).into()));
                }
            }
        }
        outcome.recv().expect("renewal transaction always replies")
    }

    fn commit_renewals(&self, writer: &mut Connection, group: &[lifecycle::Renewal]) -> Result<Vec<Result<(), StorageError>>, StorageError> {
        for renewal in group {
            self.attach_today(writer, renewal.now)?;
        }
        let mut tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut results = Vec::with_capacity(group.len());
        for renewal in group {
            let savepoint = tx.savepoint()?;
            let result = renewal.records.iter().try_for_each(|(id, message_id)| {
                lifecycle::renew(&savepoint, &renewal.table, id, message_id, renewal.now)
            });
            if result.is_ok() {
                savepoint.commit()?;
            } else {
                savepoint.finish()?;
            }
            results.push(result);
        }
        tx.commit()?;
        #[cfg(test)]
        self.renewal_commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(results)
    }

    fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = *self.clock.lock() {
            return now;
        }
        now_millis()
    }

    fn permanent(msg: &KernelMessage) -> Result<bool, StorageError> {
        msg.params.get("permanent").map_or(Ok(false), |value| {
            value.as_bool().ok_or(StorageError::InvalidPermanent)
        })
    }

    fn sources(db: &Connection, table: &str, now: i64, schemas: impl IntoIterator<Item = (Day, String)>) -> Result<Vec<(String, String)>, StorageError> {
        let mut sources = vec![(format!("main.{table}"), String::new())];
        for (day, schema) in schemas {
                if lifecycle::has_table(db, &schema, table)? {
                    let membership = format!(
                        "EXISTS(SELECT 1 FROM main.storage_tmp AS loc WHERE loc.table_name='{table}' AND loc.record_id={schema}.{table}.record_id AND loc.day={} AND loc.activity>{})",
                        day.start(), now - RETENTION_MS,
                    );
                    sources.push((format!("{schema}.{table}"), membership));
                }
        }
        Ok(sources)
    }

    fn union_source(sources: &[(String, String)]) -> String {
        if sources.len() == 1 {
            return sources[0].0.clone();
        }
        let selects: Vec<_> = sources.iter().map(|(table, predicate)| {
            if predicate.is_empty() {
                format!("SELECT * FROM {table}")
            } else {
                format!("SELECT * FROM {table} WHERE {predicate}")
            }
        }).collect();
        format!("({})", selects.join(" UNION ALL "))
    }

    fn filter_source(source: &mut String, predicate: &mut String, terms: Vec<(String, String)>, paged: bool) {
        if paged && terms.len() > 1 {
            // A key can match either JSON column. UNION returns each record once.
            let ids = terms.iter().map(|(index, term)| {
                format!("SELECT record_id FROM {source} INDEXED BY {index} WHERE {term}")
            }).collect::<Vec<_>>().join(" UNION ");
            *source = format!("({ids}) CROSS JOIN {source} USING (record_id)");
            return;
        }
        if paged {
            source.push_str(&format!(" INDEXED BY {}", terms[0].0));
        }
        let conditions: Vec<_> = terms.into_iter().map(|(_, condition)| condition).collect();
        if !predicate.is_empty() {
            predicate.push_str(" AND ");
        }
        predicate.push_str(&format!("({})", conditions.join(" OR ")));
    }

    /// Executes a CRUD message sent to `kernel.storage`.
    ///
    /// - `StorageQuery` allows reading either the sender's own table or another domain's table
    ///   specified via `params.domain` / `params.target_domain`.
    /// - `StorageInsert`, `StorageUpdate`, and `StorageDelete` strictly enforce write isolation
    ///   to `msg.source_domain`.
    pub fn execute_message(&self, msg: &KernelMessage) -> Result<Value, StorageError> {
        self.execute_message_with_context(msg, associations::AssociationWriteContext {
            can_write_values: true, declaration: None,
        })
    }

    pub(crate) fn execute_message_for_generation(
        &self, router: &crate::KernelRouter, msg: &KernelMessage, generation: u64,
    ) -> Result<Value, StorageError> {
        if !matches!(msg.message_type.as_str(), MSG_STORAGE_INSERT | MSG_STORAGE_UPDATE | MSG_STORAGE_DELETE) {
            return self.execute_message(msg);
        }
        // Keep this domain's association authority stable through the SQL
        // transaction, independently of frame ingress and the route directory.
        let gate = router.association_generation_gate(&msg.source_domain);
        let _generation = gate.lock();
        let (can_write_values, declaration) = router.association_write_context(&msg.source_domain, generation);
        self.execute_message_with_context(msg, associations::AssociationWriteContext {
            can_write_values, declaration: declaration.as_deref(),
        })
    }

    fn execute_message_with_context(
        &self, msg: &KernelMessage, context: associations::AssociationWriteContext<'_>,
    ) -> Result<Value, StorageError> {
        let source_domain = &msg.source_domain;
        let requested_domain = Self::requested_target_domain(msg);

        match msg.message_type.as_str() {
            MSG_STORAGE_ASSOCIATION_QUERY => self.association_message(msg),
            MSG_STORAGE_QUERY => {
                let query_domain = requested_domain.unwrap_or(source_domain);
                self.handle_query(query_domain, msg)
            }
            MSG_STORAGE_INSERT | MSG_STORAGE_UPDATE | MSG_STORAGE_DELETE => {
                if let Some(target_domain) = requested_domain
                    && target_domain != source_domain
                {
                    return Err(StorageError::CrossDomainWriteForbidden(
                        source_domain.clone(),
                        target_domain.to_string(),
                    ));
                }
                let table = self.ensure_domain_table(source_domain)?;
                match msg.message_type.as_str() {
                    MSG_STORAGE_INSERT => self.handle_insert(source_domain, &table, msg, context),
                    MSG_STORAGE_UPDATE => self.handle_update(&table, msg, context),
                    MSG_STORAGE_DELETE => self.handle_delete(&table, msg, context.declaration),
                    _ => unreachable!(),
                }
            }
            other => Err(StorageError::UnsupportedStorageOperation(other.to_string())),
        }
    }

    fn requested_target_domain(msg: &KernelMessage) -> Option<&str> {
        msg.params
            .get("target_domain")
            .or_else(|| msg.params.get("domain"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    fn handle_insert(
        &self,
        domain: &str,
        table: &str,
        msg: &KernelMessage,
        context: associations::AssociationWriteContext<'_>,
    ) -> Result<Value, StorageError> {
        let record_id = msg
            .params
            .get("record_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&msg.message_id);

        let category = msg
            .params
            .get("category")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&msg.message_type);

        let upsert = match msg.params.get("upsert") {
            Some(value) => value.as_bool().ok_or(StorageError::InvalidUpsert)?,
            None => true,
        };

        let params_str = serde_json::to_string(&msg.params)?;
        let permanent = Self::permanent(msg)?;
        let now = self.now();

        let mut conn = self.conn.lock();
        let (_publication, mut writer) = self.association_write();
        self.attach_today(&conn, now)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Check existing record for idempotency on `message_id` or `record_id`.
        let previous_table = lifecycle::record_table(&tx, table, record_id, now)?;
        let existing: Option<(String, String)> = if let Some(previous_table) = &previous_table { tx
            .query_row(
                &format!("SELECT message_id, data FROM {previous_table} WHERE record_id = ?1"),
                params![record_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()? } else { None };

        let previous_data = if let Some((prev_msg_id, previous_data)) = existing {
            if prev_msg_id == msg.message_id {
                return Ok(json!({
                    "domain": domain,
                    "record_id": record_id,
                    "inserted": false,
                    "idempotent_replay": true,
                }));
            }
            if !upsert {
                return Err(StorageError::DuplicateRecord(
                    record_id.to_string(),
                    domain.to_string(),
                ));
            }
            Some(previous_data)
        } else {
            None
        };
        let mut data = msg.data.clone();
        let facts = associations::synchronize(
            &tx,
            msg,
            record_id,
            previous_data.as_deref(),
            &mut data,
            now,
            context,
        )?;
        let upserted = previous_data.is_some();
        let destination = lifecycle::write_table(&tx, table, record_id, now,
            previous_table.as_deref().filter(|_| upserted), permanent)?;
        if upserted {
            tx.execute(
                &format!(
                    "UPDATE {destination}
                     SET message_id = ?1, category = ?2, message_type = ?3, params = ?4, data = ?5, updated_at = ?6
                     WHERE record_id = ?7"
                ),
                params![
                    msg.message_id,
                    category,
                    msg.message_type,
                    params_str,
                    serde_json::to_string(&data)?,
                    now,
                    record_id
                ],
            )?;
        } else {
            tx.execute(
                &format!(
                    "INSERT INTO {destination} (record_id, message_id, category, message_type, params, data, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
                ),
                params![
                    record_id,
                    msg.message_id,
                    category,
                    msg.message_type,
                    params_str,
                    serde_json::to_string(&data)?,
                    now,
                    now
                ],
            )?;
        }
        self.commit_record_write(tx, &mut writer, table, &data, Some(&msg.params), facts, true)?;
        if upserted {
            return Ok(json!({
                "domain": domain,
                "record_id": record_id,
                "inserted": false,
                "upserted": true,
            }));
        }

        Ok(json!({
            "domain": domain,
            "record_id": record_id,
            "category": category,
            "inserted": true,
        }))
    }

    fn handle_query(&self, domain: &str, msg: &KernelMessage) -> Result<Value, StorageError> {
        let record_id = msg.params.get("record_id").and_then(Value::as_str);
        let category = msg.params.get("category").and_then(Value::as_str);
        let filter = msg.params.get("filter").and_then(Value::as_object);
        let aggregate = Aggregate::from_params(&msg.params)?;
        let mut page = if aggregate.is_some() {
            validate_selectors(&msg.params, record_id, category, filter, "an aggregate")?;
            None
        } else {
            pagination::Page::from_params(
                &msg.params,
                domain,
                record_id,
                category,
                filter,
                &self.cursor_signing_key,
            )?
        };
        let snapshot = page.is_some() || aggregate.is_some();
        let table = self
            .ensure_domain_table(domain)
            .map_err(|error| match error {
                StorageError::InvalidDomainName(_) if snapshot => {
                    StorageError::InvalidStorageQuery(error.to_string())
                }
                _ => error,
            })?;
        let table = table.as_str();

        let mut conditions = Vec::new();
        let mut bindings = Vec::new();
        for (column, value) in [("record_id", record_id), ("category", category)] {
            if let Some(value) = value {
                conditions.push(format!("{column} = ?{}", bindings.len() + 1));
                bindings.push(SqlValue::Text(value.to_owned()));
            }
        }
        let _expiration = self.lifecycle.as_ref().map(|_| self.expiration.read());
        let conn = self.read_connection().lock();
        let now = self.now();
        let renew = self.lifecycle.is_some() && aggregate.is_none();
        let (tx, schemas) = if let Some(lifecycle) = &self.lifecycle {
            let mut lifecycle = lifecycle.lock();
            let schemas = lifecycle.sync_reader(&conn)?;
            // Establish the catalog snapshot while the file directory is stable.
            // A writer cannot publish a newly attached day's contents past this view.
            let tx = conn.unchecked_transaction()?;
            tx.query_row("SELECT count(*) FROM (SELECT 1 FROM main.storage_tmp LIMIT 1)", [], |_| Ok(()))?;
            (Some(tx), schemas)
        } else {
            ((snapshot || self.page_reader.is_some()).then(|| conn.unchecked_transaction()).transpose()?, Vec::new())
        };
        let db = tx.as_deref().unwrap_or(&conn);
        let mut sort_column = String::new();
        let mut sources = Self::sources(db, table, now, schemas)?;
        let mut candidates = Vec::with_capacity(sources.len());
        let mut next_binding = bindings.len() + 1;
        for (source, _) in &sources {
            let candidate = if record_id.is_none() && let Some(filter) = filter {
                let (schema, _) = source.split_once('.').unwrap();
                indexes::candidate_in(db, schema, table, filter, next_binding)?
            } else {
                None
            };
            next_binding += usize::from(candidate.is_some());
            candidates.push(candidate);
        }
        let mut ordered = false;
        let mut missing_order = None;
        let mut pending_order = None;
        let ranges = if let Some(page) = &mut page {
            let (expression, predicate) = page.index.expression();
            if let Some(predicate) = predicate {
                conditions.push(predicate);
            }
            sort_column = format!(", {expression}");
            if record_id.is_none() {
                let name = page.index.name(table)?;
                let mut missing = false;
                for ((source, _), candidate) in sources.iter_mut().zip(&candidates) {
                    let (schema, _) = source.split_once('.').unwrap();
                    if indexes::exists_in(db, schema, &name)? {
                        if candidate.is_none() {
                            source.push_str(&format!(" INDEXED BY {name}"));
                        }
                    } else {
                        missing = true;
                    }
                }
                ordered = !missing && candidates.iter().all(Option::is_none);
                if missing {
                    let key = page.index.registry_key()?;
                    if indexes::order_field_discovered(db, table, &page.index)? {
                        let registered = indexes::has_order(db, table, &key)?;
                        missing_order = Some((name, (!registered).then_some(key)));
                    } else if indexes::can_queue_order(db, table, &key)? {
                        pending_order = Some((name, key));
                    }
                }
            }
            Some(page.take_ranges(&expression, ordered))
        } else {
            None
        };
        for ((source, predicate), candidate) in sources.iter_mut().zip(candidates) {
            if let Some(indexes::Candidate { terms, binding }) = candidate {
                Self::filter_source(source, predicate, terms, page.is_some());
                bindings.push(binding);
            }
        }
        if sources.len() == 1 && !sources[0].1.is_empty() {
            conditions.push(std::mem::take(&mut sources[0].1));
        }
        let source = Self::union_source(&sources);
        let where_clause = |boundary: &str| {
            let conditions = conditions
                .iter()
                .map(String::as_str)
                .chain((!boundary.is_empty()).then_some(boundary));
            let predicates = conditions.collect::<Vec<_>>().join(" AND ");
            if predicates.is_empty() {
                String::new()
            } else {
                format!("WHERE {predicates}")
            }
        };
        if let Some(mode) = aggregate {
            let where_sql = where_clause("");
            // Even an unfiltered count must diagnose corrupt stored JSON. Decode
            // only the two payloads and the identifier needed for diagnostics.
            let mut stmt = db.prepare(&format!(
                "SELECT record_id, params, data FROM {source} {where_sql}"
            ))?;
            let mut rows = stmt.query(params_from_iter(&bindings))?;
            let mut count = 0_u64;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let (params, data) = Self::decode_payload(table, &id, row, 1)?;
                if let Some(filter) = filter
                    && !matches_json_filter(&params, &data, filter)
                {
                    continue;
                }
                if matches!(mode, Aggregate::Exists) {
                    return Ok(json!({"domain":domain, "exists":true}));
                }
                count += 1;
            }
            return Ok(match mode {
                Aggregate::Count => json!({"domain":domain, "count":count}),
                Aggregate::Exists => json!({"domain":domain, "exists":false}),
            });
        }
        let legacy_limit = msg
            .params
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(500) as usize;

        let ranges = ranges.unwrap_or_else(|| {
            vec![pagination::ScanRange {
                order_by: "created_at ASC, record_id ASC".into(),
                ..Default::default()
            }]
        });
        let mut matched = Vec::new();
        let mut result = page
            .as_ref()
            .map(|page| pagination::PageResult::new(domain, page))
            .transpose()?;
        let mut has_more = false;
        'ranges: for pagination::ScanRange {
            boundary,
            bindings: values,
            order_by,
        } in ranges
        {
            let where_sql = where_clause(&boundary);
            let sql = format!(
                "SELECT record_id, message_id, category, message_type, params, data, created_at, updated_at{sort_column}
                 FROM {source} {where_sql}
                 ORDER BY {order_by}"
            );
            #[cfg(test)]
            if let Some(plans) = self.query_plans.lock().as_mut() {
                let mut plan = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                plans.extend(plan.query_map(params_from_iter(bindings.iter().chain(&values)), |row| row.get::<_, String>(3))?
                    .collect::<Result<Vec<_>, _>>()?);
            }
            let mut stmt = db.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(bindings.iter().chain(&values)))?;
            while let Some(row) = rows.next()? {
                let record = Self::decode_record(table, row)?;
                if let Some(filter_map) = filter
                    && !matches_json_filter(&record.params, &record.data, filter_map)
                {
                    continue;
                }
                if let Some(result) = &mut result {
                    if !result.push(record, row.get(8)?)? {
                        has_more = true;
                        break 'ranges;
                    }
                } else {
                    matched.push(record);
                    if matched.len() >= legacy_limit {
                        break 'ranges;
                    }
                }
            }
        }
        let payload = match result {
            Some(result) => result.finish(has_more)?,
            None => json!({"domain": domain, "count": matched.len(), "items": matched}),
        };
        let mut renewals = Vec::new();
        if renew {
            for item in payload["items"].as_array().unwrap() {
                let id = item["record_id"].as_str().unwrap();
                if lifecycle::needs_renewal(db, table, id, now)? {
                    renewals.push((id.to_owned(), item["message_id"].as_str().unwrap().to_owned()));
                }
            }
        }
        drop(tx);
        drop(conn);
        if !renewals.is_empty() {
            self.renew_records(table, renewals, now)?;
        }
        if let Some((name, key)) = pending_order {
            let registration = {
                let conn = self.conn.lock();
                let _writer = acquire_writer(self._owner.as_deref());
                indexes::queue_order(&conn, table, &key)
            };
            if let Err(error) = registration
                && self
                    .warned_missing_orders
                    .lock()
                    .insert(format!("{table}:pending_order"))
            {
                eprintln!("Could not register pending StorageQuery ordering index {name}: {error}");
            }
        }
        if let Some((name, key)) = missing_order {
            let registration = key.map(|key| {
                let conn = self.conn.lock();
                let _writer = acquire_writer(self._owner.as_deref());
                indexes::register_order(&conn, table, &key)
            });
            if self.warned_missing_orders.lock().insert(name.clone()) {
                if let Some(Err(error)) = registration {
                    eprintln!("Could not register StorageQuery ordering index {name}: {error}");
                } else {
                    eprintln!(
                        "StorageQuery on {table} is missing ordering index {name}; run --rebuild-storage-indexes during maintenance"
                    );
                }
            }
        }
        Ok(payload)
    }

    fn decode_payload(
        table: &str,
        record_id: &str,
        row: &rusqlite::Row<'_>,
        offset: usize,
    ) -> rusqlite::Result<(Value, Value)> {
        let decode = |field, index: usize| {
            let raw: String = row.get(index)?;
            Self::decode_record_json(table, record_id, field, index, &raw)
        };
        Ok((decode("params", offset)?, decode("data", offset + 1)?))
    }

    fn decode_record(table: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRecord> {
        let record_id: String = row.get(0)?;
        let (params, data) = Self::decode_payload(table, &record_id, row, 4)?;
        Ok(StoredRecord {
            message_id: row.get(1)?,
            category: row.get(2)?,
            message_type: row.get(3)?,
            params,
            data,
            record_id,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    }

    fn handle_update(
        &self, table: &str, msg: &KernelMessage, context: associations::AssociationWriteContext<'_>,
    ) -> Result<Value, StorageError> {
        let record_id = msg
            .params
            .get("record_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or(StorageError::MissingParameter("record_id"))?;

        let patch_mode = msg
            .params
            .get("patch")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let permanent = Self::permanent(msg)?;
        let now = self.now();

        let mut conn = self.conn.lock();
        let (_publication, mut writer) = self.association_write();
        self.attach_today(&conn, now)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous_table = lifecycle::record_table(&tx, table, record_id, now)?;
        let existing_data: Option<String> = if let Some(previous_table) = &previous_table { tx
            .query_row(
                &format!("SELECT data FROM {previous_table} WHERE record_id = ?1"),
                params![record_id],
                |row| row.get(0),
            )
            .optional()? } else { None };

        let Some(existing_raw) = existing_data else {
            if msg.params.get("expected_revision").is_some() {
                return Err(StorageError::AssociationRejected {
                    code: "association_revision_conflict",
                    reason: "conditional update requires an existing record".into(),
                });
            }
            return Ok(json!({
                "record_id": record_id,
                "updated_count": 0,
            }));
        };

        let mut final_data = if patch_mode {
            let mut value = Self::decode_record_json(table, record_id, "data", 0, &existing_raw)?;
            merge_json_objects(&mut value, &msg.data);
            value
        } else {
            msg.data.clone()
        };

        let facts = associations::synchronize(&tx, msg, record_id, Some(&existing_raw), &mut final_data, now, context)?;
        let destination = lifecycle::write_table(&tx, table, record_id, now, previous_table.as_deref(), permanent)?;
        let updated = tx.execute(
            &format!(
                "UPDATE {destination}
                 SET message_id = ?1, data = ?2, updated_at = ?3
                 WHERE record_id = ?4"
            ),
            params![msg.message_id, serde_json::to_string(&final_data)?, now, record_id],
        )?;
        self.commit_record_write(tx, &mut writer, table, &final_data, None, facts, updated != 0)?;

        Ok(json!({
            "record_id": record_id,
            "updated_count": updated,
            "data": final_data,
        }))
    }

    fn commit_record_write(
        &self,
        tx: Transaction<'_>,
        writer: &mut Option<WritePermit<'_>>,
        table: &str,
        data: &Value,
        params: Option<&Value>,
        facts: Vec<associations::AssociationFact>,
        written: bool,
    ) -> Result<(), StorageError> {
        let discover = |tx: &Transaction<'_>| indexes::discover_write(tx, table, data, params);
        let steps = [discover];
        commit_after(
            tx,
            if written { &steps } else { &[] },
            |tx| self.commit_association_facts(tx, writer, facts, None).map(|_| ()),
        )
    }

    fn handle_delete(
        &self, table: &str, msg: &KernelMessage,
        declaration: Option<&associations::PreparedAssociationDeclaration>,
    ) -> Result<Value, StorageError> {
        let record_id = msg.params.get("record_id").and_then(Value::as_str);
        let category = msg.params.get("category").and_then(Value::as_str);

        let mut conn = self.conn.lock();
        let _writer = acquire_writer(self._owner.as_deref());
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let schemas = self.lifecycle.as_ref().map(|lifecycle| lifecycle.lock().schemas().collect::<Vec<_>>()).unwrap_or_default();
        let sources = Self::sources(&tx, table, self.now(), schemas)?;
        let source = Self::union_source(&sources);
        associations::reject_delete(&tx, &msg.source_domain, &source, record_id, category, declaration)?;
        let (column, value) = if let Some(rid) = record_id {
            ("record_id", rid)
        } else if let Some(cat) = category {
            ("category", cat)
        } else {
            return Err(StorageError::MissingParameter("record_id or category"));
        };
        let mut deleted = 0;
        for (physical, membership) in sources {
            if membership.is_empty() {
                deleted += tx.execute(&format!("DELETE FROM {physical} WHERE {column}=?1"), [value])?;
            } else {
                let mut delete = tx.prepare(&format!(
                    "DELETE FROM {physical} WHERE {column}=?1 AND {membership} RETURNING record_id"
                ))?;
                let mut rows = delete.query([value])?;
                while let Some(row) = rows.next()? {
                    lifecycle::forget(&tx, table, &row.get::<_, String>(0)?)?;
                    deleted += 1;
                }
            }
        }
        tx.commit()?;

        Ok(json!({
            "deleted_count": deleted,
        }))
    }

    fn decode_record_json(
        table: &str,
        record: &str,
        field: &str,
        index: usize,
        raw: &str,
    ) -> rusqlite::Result<Value> {
        serde_json::from_str(raw).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("corrupt JSON in {table} record {record:?} field {field}: {error}"),
                )),
            )
        })
    }
    fn table_name(domain: &str) -> Result<String, StorageError> {
        if domain.is_empty()
            || !domain
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(StorageError::InvalidDomainName(domain.to_string()));
        }
        Ok(format!("store_{domain}"))
    }
}

#[cfg(test)]
#[path = "../../tests/cases/reliability/storage_lifecycle.rs"]
mod lifecycle_tests;

fn validate_selectors(
    params: &Value,
    record_id: Option<&str>,
    category: Option<&str>,
    filter: Option<&serde_json::Map<String, Value>>,
    kind: &str,
) -> Result<(), StorageError> {
    for name in ["domain", "target_domain"] {
        if let Some(value) = params.get(name)
            && !value
                .as_str()
                .is_some_and(|domain| !domain.trim().is_empty())
        {
            return Err(StorageError::InvalidStorageQuery(format!(
                "invalid {name} for {kind} query"
            )));
        }
    }
    for (name, valid) in [
        ("record_id", record_id.is_some()),
        ("category", category.is_some()),
        ("filter", filter.is_some()),
    ] {
        if params.get(name).is_some() && !valid {
            return Err(StorageError::InvalidStorageQuery(format!(
                "invalid {name} for {kind} query"
            )));
        }
    }
    Ok(())
}

fn matches_json_filter(
    params: &Value,
    data: &Value,
    filter: &serde_json::Map<String, Value>,
) -> bool {
    for (k, expected) in filter {
        let in_data = data.get(k) == Some(expected);
        let in_params = params.get(k) == Some(expected);
        if !in_data && !in_params {
            return false;
        }
    }
    true
}

fn merge_json_objects(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t_map), Value::Object(p_map)) => {
            for (k, v) in p_map {
                merge_json_objects(t_map.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (t, p) => {
            *t = p.clone();
        }
    }
}
