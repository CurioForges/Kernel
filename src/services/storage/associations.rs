use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use rusqlite::{Transaction, TransactionBehavior, functions::FunctionFlags};

use super::*;
use crate::core::protocol::DeliveryPolicy;

pub(crate) const MAX_MEMBERS: usize = 8;
pub(crate) const MAX_PATH: usize = 256;
pub(crate) const MAX_ID: usize = 128;
const MAX_DEPTH: usize = 16;
const MAX_GROUPS: i64 = 1024;
pub(crate) const MAX_RECORD_MEMBERS: usize = 32;
const MAX_WRITE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) const TABLES: &[(&str, &[&str])] = &[
    ("storage_associations", &["group_id", "state", "revision"]),
    (
        "storage_association_members",
        &["group_id", "domain", "record_id", "path", "protected"],
    ),
];

pub(crate) fn schema_present(conn: &Connection) -> rusqlite::Result<bool> {
    for (table, _) in TABLES {
        if table_exists(conn, table)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn initialize(conn: &mut Connection) -> Result<(), StorageError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !schema_present(&tx)? {
        tx.execute_batch(
            "CREATE TABLE storage_associations (
            group_id TEXT PRIMARY KEY, state TEXT NOT NULL, revision TEXT NOT NULL
        );
        CREATE TABLE storage_association_members (
            group_id TEXT NOT NULL, domain TEXT NOT NULL COLLATE NOCASE,
            record_id TEXT NOT NULL, path TEXT NOT NULL, protected INTEGER NOT NULL,
            PRIMARY KEY(group_id, domain, record_id, path)
        );
        CREATE UNIQUE INDEX storage_association_protected_paths
            ON storage_association_members(domain, record_id, path) WHERE protected=1;",
        )?;
    }
    for (table, columns) in TABLES {
        verify_sqlite_table_columns(&tx, table, columns)?;
    }
    tx.commit()?;
    conn.execute_batch(
        "CREATE TEMP TABLE storage_association_grants (
            group_id TEXT NOT NULL, domain TEXT NOT NULL, PRIMARY KEY(domain, group_id)
        ) WITHOUT ROWID;",
    )?;
    register_writer_function(conn)
}

pub(crate) fn register_writer_function(conn: &Connection) -> Result<(), StorageError> {
    // Compatibility triggers use this function at statement preparation.
    conn.create_scalar_function(
        "atelier_association_writer",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(1),
    )?;
    Ok(())
}

fn rejected(code: &'static str, reason: impl Into<String>) -> StorageError {
    StorageError::AssociationRejected {
        code,
        reason: reason.into(),
    }
}

fn invalid(reason: impl Into<String>) -> StorageError {
    StorageError::InvalidAssociation(reason.into())
}

fn limit(reason: &'static str) -> StorageError {
    StorageError::ResourceExhausted(reason.into())
}

fn next_revision() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Member {
    domain: String,
    record_id: String,
    path: String,
}

impl Member {
    fn validate(&self) -> Result<(), StorageError> {
        DomainStorageEngine::table_name(&self.domain)?;
        validate_id(&self.domain)?;
        validate_id(&self.record_id)?;
        if self.path.len() > MAX_PATH || !self.path.starts_with('/') {
            return Err(invalid("path must be a nonempty JSON Pointer"));
        }
        let mut parts = 0;
        for key in self.path.split('/').skip(1) {
            parts += 1;
            let mut chars = key.chars();
            while let Some(c) = chars.next() {
                if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
                    return Err(invalid("invalid JSON Pointer escape"));
                }
            }
        }
        if parts > MAX_DEPTH {
            return Err(invalid("JSON Pointer exceeds maximum depth"));
        }
        Ok(())
    }
}

fn validate_id(id: &str) -> Result<(), StorageError> {
    if id.trim().is_empty() || id.len() > MAX_ID {
        return Err(invalid("identifier is blank or too long"));
    }
    Ok(())
}

fn with_path<'a>(mut value: &'a Value, path: &str) -> Option<&'a Value> {
    for key in pointer_keys(path) {
        value = value.as_object()?.get(&key)?;
    }
    Some(value)
}

fn with_path_mut<'a>(mut value: &'a mut Value, path: &str) -> Option<&'a mut Value> {
    for key in pointer_keys(path) {
        value = value.as_object_mut()?.get_mut(&key)?;
    }
    Some(value)
}

fn pointer_keys(path: &str) -> impl Iterator<Item = String> {
    path.split('/')
        .skip(1)
        .map(|key| key.replace("~1", "/").replace("~0", "~"))
}

fn paths_overlap(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|tail| tail.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|tail| tail.starts_with('/'))
}

fn protect_table(conn: &Connection, table: &str) -> Result<(), StorageError> {
    for operation in ["INSERT", "UPDATE", "DELETE"] {
        conn.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS assoc_guard_{table}_{operation}
             BEFORE {operation} ON {table} WHEN 0 BEGIN SELECT atelier_association_writer(); END;"
        ))?;
    }
    Ok(())
}

fn protect_host(conn: &Connection) -> Result<(), StorageError> {
    if table_exists(conn, "objects")? {
        // The legacy host always prepares an updated_at migration while opening
        // its object catalog, even for an empty catalog. Reject that host before
        // startup publishes domain routes. Existing table columns stay intact.
        conn.execute_batch(
            "CREATE TRIGGER IF NOT EXISTS assoc_guard_legacy_host
             BEFORE UPDATE OF updated_at ON objects WHEN 0
             BEGIN SELECT atelier_association_writer(); END;",
        )?;
    }
    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1 COLLATE NOCASE)",
        [table],
        |row| row.get(0),
    )
}

pub(super) fn protect_new_table(
    conn: &Connection,
    domain: &str,
    table: &str,
) -> Result<(), StorageError> {
    // The no-association case is a single indexed lookup. Existing triggers are
    // installed when the member is declared; this also covers a table created later.
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM storage_association_members WHERE domain=?1 AND protected=1)
           AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?2 COLLATE NOCASE)",
        params![domain, format!("assoc_guard_{table}_INSERT")],
        |row| row.get::<_, bool>(0),
    )? {
        protect_table(conn, table)?;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    group_id: String,
    members: Vec<Member>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupRef {
    group_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssociationWarning {
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub reason: String,
    pub state: String,
}

const PREPARED: u8 = 0;
const CONFIRMED: u8 = 1;
const SUPERSEDED: u8 = 2;

/// A declaration belongs to a candidate or an installed generation. It carries no grant.
pub(crate) struct PreparedAssociationDeclaration {
    requests: Result<BTreeMap<String, Register>, StorageError>,
    group_ids: BTreeSet<String>,
    state: AtomicU8,
    predecessor_pending: AtomicBool,
}

impl PreparedAssociationDeclaration {
    pub(crate) fn new(domain: &str, declaration: Option<&Value>) -> Self {
        let group_ids = declaration
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_RECORD_MEMBERS)
            .filter_map(|value| value.get("group_id")?.as_str())
            .filter(|id| validate_id(id).is_ok())
            .map(str::to_owned)
            .collect();
        Self {
            requests: prepare_requests(domain, declaration),
            group_ids,
            state: AtomicU8::new(PREPARED),
            predecessor_pending: AtomicBool::new(false),
        }
    }

    pub(crate) fn supersede(&self) -> bool {
        self.state.swap(SUPERSEDED, Ordering::AcqRel) == PREPARED
    }

    pub(crate) fn serialize_with_predecessor(&self) {
        self.predecessor_pending.store(true, Ordering::Release);
    }

    fn owned_members<'a>(&'a self, domain: &'a str) -> impl Iterator<Item = (&'a str, &'a Member)> {
        self.requests
            .as_ref()
            .ok()
            .into_iter()
            .filter(|_| self.pending())
            .flat_map(BTreeMap::values)
            .flat_map(move |request| {
                request
                    .members
                    .iter()
                    .filter(move |member| member.domain == domain)
                    .map(|member| (request.group_id.as_str(), member))
            })
    }

    fn pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == PREPARED
    }

    fn confirm(&self) {
        let _ =
            self.state
                .compare_exchange(PREPARED, CONFIRMED, Ordering::Release, Ordering::Relaxed);
    }
}

struct GroupMember {
    member: Member,
    protected: bool,
    granted: bool,
}

struct Group {
    state: String,
    revision: String,
    members: Vec<GroupMember>,
}

impl Group {
    fn load(conn: &Connection, id: &str) -> Result<Option<Self>, StorageError> {
        let row = conn
            .query_row(
                "SELECT state, revision FROM storage_associations WHERE group_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((state, revision)) = row else {
            return Ok(None);
        };
        let mut stmt = conn.prepare_cached(
            "SELECT m.domain, m.record_id, m.path, m.protected, g.domain IS NOT NULL
             FROM storage_association_members m
             LEFT JOIN storage_association_grants g
             ON g.domain=m.domain COLLATE BINARY AND g.group_id=m.group_id
             WHERE m.group_id=?1 ORDER BY m.domain COLLATE BINARY, m.record_id, m.path",
        )?;
        let members = stmt
            .query_map([id], |row| {
                Ok(GroupMember {
                    member: Member {
                        domain: row.get(0)?,
                        record_id: row.get(1)?,
                        path: row.get(2)?,
                    },
                    protected: row.get(3)?,
                    granted: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(Self {
            state,
            revision,
            members,
        }))
    }

    fn all_granted(&self) -> bool {
        self.members.iter().all(|m| m.granted)
    }

    fn effective_members(&self) -> impl Iterator<Item = &Member> {
        self.members
            .iter()
            .filter(|m| m.protected)
            .map(|m| &m.member)
    }

    fn state(&self) -> &str {
        if self.state == "active" && self.members.iter().any(|m| m.protected && !m.granted) {
            "suspended"
        } else {
            &self.state
        }
    }

    fn view(&self, id: &str) -> Value {
        let members: Vec<_> = self
            .members
            .iter()
            .map(|entry| {
                let m = &entry.member;
                json!({"domain":m.domain,"record_id":m.record_id,"path":m.path,
                   "authorized":entry.granted})
            })
            .collect();
        json!({"group_id":id, "state":self.state(), "revision":self.revision, "members":members})
    }
}

fn require_group(conn: &Connection, id: &str) -> Result<Group, StorageError> {
    Group::load(conn, id)?
        .ok_or_else(|| rejected("association_not_found", "association group not found"))
}

impl DomainStorageEngine {
    pub(crate) fn confirm_associations(
        &self,
        domain: &str,
        declaration: &PreparedAssociationDeclaration,
    ) -> Vec<AssociationWarning> {
        if !declaration.pending() {
            return Vec::new();
        }
        // An older startup worker can still be finishing its already-started write.
        // In that case the read-only connection would see an older committed snapshot.
        if !declaration.predecessor_pending.load(Ordering::Acquire)
            && declaration.requests.as_ref().is_ok_and(BTreeMap::is_empty)
        {
            let reader = self.page_reader.as_ref().unwrap_or(&self.conn).lock();
            if protected_groups(&reader, domain).is_ok_and(|groups| groups.is_empty()) {
                declaration.confirm();
                return Vec::new();
            }
        }
        let mut conn = self.conn.lock();
        if !declaration.pending() {
            return Vec::new();
        }
        let result = match &declaration.requests {
            Ok(requests) => apply_difference(&mut conn, domain, requests),
            Err(error) => {
                return declaration_warnings(&conn, domain, &declaration.group_ids, error);
            }
        };
        match result {
            Ok(warnings) => {
                declaration.confirm();
                warnings
            }
            Err(error) => declaration_warnings(&conn, domain, &declaration.group_ids, &error),
        }
    }

    pub(super) fn association_message(&self, msg: &KernelMessage) -> Result<Value, StorageError> {
        if !msg.data.as_object().is_some_and(|data| data.is_empty()) {
            return Err(invalid("data must be an empty object"));
        }
        let conn = self.conn.lock();
        let GroupRef { group_id } = parse(&msg.params)?;
        let group = authorized_group(&conn, &group_id, &msg.source_domain)?;
        Ok(group.view(&group_id))
    }
}

fn warning(
    domain: &str,
    group_id: Option<String>,
    reason: &str,
    state: &str,
) -> AssociationWarning {
    AssociationWarning {
        domain: domain.into(),
        group_id,
        reason: reason.into(),
        state: state.into(),
    }
}

fn declaration_warnings(
    conn: &Connection,
    domain: &str,
    declared: &BTreeSet<String>,
    error: &StorageError,
) -> Vec<AssociationWarning> {
    let reason = match error {
        StorageError::AssociationRejected { code, .. } => code,
        StorageError::InvalidAssociation(_) => "invalid_storage_association",
        StorageError::ResourceExhausted(_) => "resource_exhausted",
        _ => "association_declaration_failed",
    };
    let mut groups = declared.clone();
    groups.extend(protected_groups(conn, domain).unwrap_or_default());
    if groups.is_empty() {
        return vec![warning(domain, None, reason, "unknown")];
    }
    groups
        .into_iter()
        .map(|id| {
            let state = match Group::load(conn, &id) {
                Ok(Some(group)) => group.state().to_owned(),
                Ok(None) => "not_declared".into(),
                Err(_) => "unknown".into(),
            };
            warning(domain, Some(id), reason, &state)
        })
        .collect()
}

fn protected_groups(conn: &Connection, domain: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare_cached(
        "SELECT DISTINCT group_id FROM storage_association_members
        WHERE domain=?1 AND domain=?1 COLLATE BINARY AND protected=1",
    )?
    .query_map([domain], |r| r.get(0))?
    .collect()
}

fn apply_difference(
    conn: &mut Connection,
    domain: &str,
    requests: &BTreeMap<String, Register>,
) -> Result<Vec<AssociationWarning>, StorageError> {
    let old = protected_groups(conn, domain)?;
    let mut added = Vec::new();
    for (id, request) in requests {
        match Group::load(conn, id)? {
            Some(group) => {
                if !group.members.iter().map(|m| &m.member).eq(&request.members) {
                    return Err(rejected(
                        "association_conflict",
                        "association member list differs",
                    ));
                }
                if !group
                    .members
                    .iter()
                    .filter(|m| m.member.domain == domain)
                    .all(|m| m.granted)
                {
                    added.push(request);
                }
            }
            None => added.push(request),
        }
    }
    let removed: Vec<_> = old
        .iter()
        .filter(|id| !requests.contains_key(*id))
        .collect();
    if added.is_empty() && removed.is_empty() {
        return Ok(Vec::new());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut warnings = Vec::new();
    for id in removed {
        tx.execute(
            "DELETE FROM storage_association_grants WHERE domain=?1 AND group_id=?2",
            params![domain, id],
        )?;
        tx.execute(
            "UPDATE storage_association_members SET protected=0
                    WHERE domain=?1 AND domain=?1 COLLATE BINARY AND group_id=?2 AND protected=1",
            params![domain, id],
        )?;
        let (state, _) = refresh_group(&tx, id)?;
        warnings.push(warning(
            domain,
            Some(id.clone()),
            "association_omitted_at_startup",
            state,
        ));
    }
    let mut replicas = BTreeMap::new();
    let mut loaded = 0;
    let mut expanded = 0usize;
    for request in &added {
        let id = &request.group_id;
        if let Some(group) = Group::load(&tx, id)?
            && group.state() == "active"
        {
            let Some(Ok(value)) = read_member_value(&tx, group.effective_members())? else {
                return Err(rejected(
                    "association_conflict",
                    "effective association values cannot be inherited",
                ));
            };
            let value_bytes = serde_json::to_vec(&value)?.len();
            for entry in group
                .members
                .iter()
                .filter(|m| m.member.domain == domain && !m.protected)
            {
                let member = &entry.member;
                let data = replica_data(&tx, &mut replicas, &mut loaded, member)?;
                let Some((parent, key)) = member.path.rsplit_once('/') else {
                    unreachable!()
                };
                let parent = if parent.is_empty() {
                    Some(data)
                } else {
                    with_path_mut(data, parent)
                };
                let object = parent.and_then(Value::as_object_mut).ok_or_else(|| {
                    rejected(
                        "association_inactive",
                        "new member parent object is missing",
                    )
                })?;
                let key = key.replace("~1", "/").replace("~0", "~");
                expanded = expanded.saturating_add(value_bytes);
                if expanded > MAX_WRITE_BYTES {
                    return Err(limit("expanded association write exceeds byte budget"));
                }
                object.insert(key, value.clone());
            }
        }
        declare(&tx, domain, request)?;
    }
    write_replicas(&tx, replicas, now_millis(), expanded)?;
    for request in added {
        let (state, reason) = refresh_group(&tx, &request.group_id)?;
        if let Some(reason) = reason {
            warnings.push(warning(
                domain,
                Some(request.group_id.clone()),
                reason,
                state,
            ));
        }
    }
    if protected_groups(&tx, domain)?.is_empty() {
        let table = DomainStorageEngine::table_name(domain)?;
        for operation in ["INSERT", "UPDATE", "DELETE"] {
            tx.execute_batch(&format!(
                "DROP TRIGGER IF EXISTS assoc_guard_{table}_{operation};"
            ))?;
        }
    }
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM storage_associations)",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        tx.execute_batch("DROP TRIGGER IF EXISTS assoc_guard_legacy_host;")?;
    }
    tx.commit()?;
    Ok(warnings)
}

fn refresh_group(
    tx: &Transaction,
    id: &str,
) -> Result<(&'static str, Option<&'static str>), StorageError> {
    let group = require_group(tx, id)?;
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM storage_association_members WHERE group_id=?1 AND protected=1)",
        [id], |row| row.get::<_, bool>(0))? {
        tx.execute("DELETE FROM storage_association_members WHERE group_id=?1", [id])?;
        tx.execute("DELETE FROM storage_associations WHERE group_id=?1", [id])?;
        return Ok(("released", None));
    }
    let (state, warning) = if group.state == "active" && group.state() != "active" {
        // Persist the established relationship across restart while its grants are restored.
        ("active", Some("association_declaration_inactive"))
    } else if group.state == "active" || group.all_granted() {
        match read_member_value(tx, group.effective_members())? {
            Some(Ok(_)) => ("active", None),
            Some(Err(())) => ("suspended", Some("association_initial_values_differ")),
            None => ("pending", None),
        }
    } else if group.state == "pending" {
        ("pending", None)
    } else {
        ("suspended", Some("association_declaration_inactive"))
    };
    tx.execute(
        "UPDATE storage_associations SET state=?1, revision=?2 WHERE group_id=?3",
        params![state, next_revision(), id],
    )?;
    Ok((
        if warning == Some("association_declaration_inactive") {
            "suspended"
        } else {
            state
        },
        warning,
    ))
}

fn parse<T: serde::de::DeserializeOwned>(params: &Value) -> Result<T, StorageError> {
    serde_json::from_value(params.clone())
        .map_err(|_| invalid("parameters do not match the association contract"))
}

fn authorized_group(conn: &Connection, id: &str, domain: &str) -> Result<Group, StorageError> {
    validate_id(id)?;
    let group = require_group(conn, id)?;
    if !group.members.iter().any(|m| m.member.domain == domain) {
        return Err(rejected(
            "association_not_authorized",
            "caller is not a member of the association",
        ));
    }
    Ok(group)
}

fn read_data(
    conn: &Connection,
    table: &str,
    record_id: &str,
) -> Result<Option<String>, StorageError> {
    Ok(conn
        .prepare_cached(&format!("SELECT data FROM {table} WHERE record_id=?1"))?
        .query_row([record_id], |r| r.get(0))
        .optional()?)
}

fn prepare_requests(
    domain: &str,
    declaration: Option<&Value>,
) -> Result<BTreeMap<String, Register>, StorageError> {
    let mut prepared = BTreeMap::new();
    let Some(declaration) = declaration else {
        return Ok(prepared);
    };
    let items = declaration
        .as_array()
        .ok_or_else(|| invalid("startup associations must be an array"))?;
    if items.len() > MAX_RECORD_MEMBERS {
        return Err(limit("too many startup association groups"));
    }
    for item in items {
        let mut request: Register = parse(item)?;
        validate_declaration(domain, &mut request)?;
        if prepared.insert(request.group_id.clone(), request).is_some() {
            return Err(invalid("duplicate group in startup declarations"));
        }
    }
    Ok(prepared)
}

fn validate_declaration(domain: &str, request: &mut Register) -> Result<(), StorageError> {
    let Register { group_id, members } = request;
    validate_id(group_id)?;
    if !(2..=MAX_MEMBERS).contains(&members.len()) {
        return Err(invalid("association requires 2 to 8 members"));
    }
    if !members.iter().any(|m| m.domain == domain) {
        return Err(rejected(
            "association_not_authorized",
            "caller must be in the member list",
        ));
    }
    if members.iter().all(|m| m.domain == domain) {
        return Err(invalid(
            "association requires members from different domains",
        ));
    }
    for (i, member) in members.iter().enumerate() {
        member.validate()?;
        for other in &members[..i] {
            if other.domain.eq_ignore_ascii_case(&member.domain)
                && (other.domain != member.domain
                    || (other.record_id == member.record_id
                        && paths_overlap(&other.path, &member.path)))
            {
                return Err(invalid(
                    "association members have overlapping paths or store names",
                ));
            }
        }
    }
    members.sort_unstable();
    Ok(())
}

fn declare(tx: &Transaction, domain: &str, request: &Register) -> Result<(), StorageError> {
    let Register { group_id, members } = request;
    if Group::load(tx, group_id)?.is_none() {
        let group_count: i64 =
            tx.query_row("SELECT count(*) FROM storage_associations", [], |r| {
                r.get(0)
            })?;
        if group_count >= MAX_GROUPS {
            return Err(limit("storage association group limit reached"));
        }
        protect_host(tx)?;
        tx.execute(
            "INSERT INTO storage_associations VALUES (?1,'pending','')",
            [&group_id],
        )?;
        for member in members {
            tx.execute(
                "INSERT INTO storage_association_members VALUES (?1,?2,?3,?4,0)",
                params![group_id, member.domain, member.record_id, member.path],
            )?;
        }
    }
    for member in members.iter().filter(|member| member.domain == domain) {
        let paths = record_members(tx, domain, &member.record_id)?;
        if paths
            .iter()
            .any(|m| m.group == *group_id && m.path == member.path)
        {
            continue;
        }
        if paths.len() >= MAX_RECORD_MEMBERS {
            return Err(limit("storage association record member limit reached"));
        }
        if paths
            .iter()
            .any(|m| m.domain != member.domain || paths_overlap(&m.path, &member.path))
        {
            return Err(rejected(
                "association_conflict",
                "association overlaps an existing member",
            ));
        }
        tx.execute(
            "UPDATE storage_association_members SET protected=1
                    WHERE group_id=?1 AND domain=?2 COLLATE BINARY AND record_id=?3 AND path=?4",
            params![group_id, domain, member.record_id, member.path],
        )?;
    }
    let table = DomainStorageEngine::table_name(domain)?;
    if table_exists(tx, &table)? {
        protect_new_table(tx, domain, &table)?;
    }
    tx.execute(
        "INSERT INTO storage_association_grants VALUES (?1,?2)",
        params![group_id, domain],
    )?;
    Ok(())
}

fn read_member_value<'a>(
    tx: &Transaction,
    members: impl Iterator<Item = &'a Member>,
) -> Result<Option<Result<Value, ()>>, StorageError> {
    let mut first = None;
    for member in members {
        let table = DomainStorageEngine::table_name(&member.domain)?;
        if !table_exists(tx, &table)? {
            return Ok(None);
        }
        let Some(raw) = read_data(tx, &table, &member.record_id)? else {
            return Ok(None);
        };
        let data =
            DomainStorageEngine::decode_record_json(&table, &member.record_id, "data", 0, &raw)?;
        let Some(value) = with_path(&data, &member.path) else {
            return Ok(None);
        };
        if let Some(reference) = &first {
            if reference != value {
                return Ok(Some(Err(())));
            }
        } else {
            first = Some(value.clone());
        }
    }
    Ok(first.map(Ok))
}

fn replica_data<'a>(
    tx: &Transaction,
    replicas: &'a mut BTreeMap<(String, String), Value>,
    loaded: &mut usize,
    member: &Member,
) -> Result<&'a mut Value, StorageError> {
    let key = (
        DomainStorageEngine::table_name(&member.domain)?,
        member.record_id.clone(),
    );
    match replicas.entry(key) {
        std::collections::btree_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let (table, id) = entry.key();
            let raw = read_data(tx, table, id)?
                .ok_or_else(|| rejected("association_inactive", "replica record is missing"))?;
            *loaded = loaded.saturating_add(raw.len());
            if *loaded > MAX_WRITE_BYTES {
                return Err(limit("association replica reads exceed byte budget"));
            }
            let data = DomainStorageEngine::decode_record_json(table, id, "data", 0, &raw)?;
            Ok(entry.insert(data))
        }
    }
}

fn write_replicas(
    tx: &Transaction,
    replicas: BTreeMap<(String, String), Value>,
    now: i64,
    mut bytes: usize,
) -> Result<(), StorageError> {
    for ((table, id), data) in replicas {
        let encoded = serde_json::to_string(&data)?;
        bytes = bytes.saturating_add(encoded.len());
        if bytes > MAX_WRITE_BYTES {
            return Err(limit("expanded association write exceeds byte budget"));
        }
        tx.execute(
            &format!("UPDATE {table} SET data=?1, updated_at=?2 WHERE record_id=?3"),
            params![encoded, now, id],
        )?;
        indexes::discover_write(tx, &table, &data, None)?;
    }
    Ok(())
}

struct RecordMember {
    group: String,
    domain: String,
    path: String,
    granted: bool,
}

fn record_members(
    conn: &Connection,
    domain: &str,
    record_id: &str,
) -> Result<Vec<RecordMember>, StorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT m.group_id, m.domain, m.path, g.domain IS NOT NULL
         FROM storage_association_members m LEFT JOIN storage_association_grants g
             ON g.domain=m.domain COLLATE BINARY AND g.group_id=m.group_id
         WHERE m.domain=?1 AND m.record_id=?2 AND m.protected=1 ORDER BY m.path",
    )?;
    let members = stmt
        .query_map(params![domain, record_id], |row| {
            Ok(RecordMember {
                group: row.get(0)?,
                domain: row.get(1)?,
                path: row.get(2)?,
                granted: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(members)
}

pub(super) fn reject_delete(
    tx: &Transaction,
    domain: &str,
    table: &str,
    record_id: Option<&str>,
    category: Option<&str>,
    declaration: Option<&PreparedAssociationDeclaration>,
) -> Result<(), StorageError> {
    let matched = if let Some(id) = record_id {
        tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM storage_association_members m
            JOIN {table} t ON t.record_id=m.record_id WHERE m.domain=?1 AND m.record_id=?2 AND m.protected=1)"
            ),
            params![domain, id],
            |r| r.get(0),
        )?
    } else if let Some(category) = category {
        tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM storage_association_members m
            JOIN {table} t ON t.record_id=m.record_id WHERE m.domain=?1 AND t.category=?2 AND m.protected=1)"
            ),
            params![domain, category],
            |r| r.get(0),
        )?
    } else {
        false
    };
    if matched {
        return Err(rejected(
            "association_bound_record",
            "release the association before deleting a member record",
        ));
    }
    if let Some(declaration) = declaration {
        for (_, member) in declaration.owned_members(domain) {
            let pending = if let Some(id) = record_id {
                id == member.record_id && read_data(tx, table, id)?.is_some()
            } else if let Some(category) = category {
                tx.query_row(
                    &format!(
                        "SELECT EXISTS(SELECT 1 FROM {table} WHERE record_id=?1 AND category=?2)"
                    ),
                    params![member.record_id, category],
                    |r| r.get::<_, bool>(0),
                )?
            } else {
                false
            };
            if pending {
                return Err(rejected(
                    "association_inactive",
                    "member declaration is awaiting confirmation",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(crate) struct AssociationWriteContext<'a> {
    pub current_generation: bool,
    pub declaration: Option<&'a PreparedAssociationDeclaration>,
}

pub(super) fn synchronize(
    tx: &Transaction,
    msg: &KernelMessage,
    record_id: &str,
    old: Option<&str>,
    proposed: &mut Value,
    now: i64,
    context: AssociationWriteContext<'_>,
) -> Result<BTreeSet<String>, StorageError> {
    let source = &msg.source_domain;
    let members = record_members(tx, source, record_id)?;
    let pending_paths: Vec<_> = context
        .declaration
        .into_iter()
        .flat_map(|declaration| declaration.owned_members(source))
        .filter(|(group, member)| {
            member.record_id == record_id
                && !members
                    .iter()
                    .any(|old| old.granted && old.group == *group && old.path == member.path)
        })
        .map(|(_, member)| member.path.as_str())
        .collect();
    if members.is_empty()
        && pending_paths.is_empty()
        && msg.params.get("expected_revision").is_none()
        && msg.params.get("initialize_associations").is_none()
    {
        return Ok(BTreeSet::new());
    }
    let previous_data = if members.is_empty() && pending_paths.is_empty() {
        None
    } else {
        old.map(|raw| serde_json::from_str::<Value>(raw))
            .transpose()?
    };
    for path in pending_paths {
        if previous_data
            .as_ref()
            .and_then(|value| with_path(value, path))
            != with_path(proposed, path)
        {
            return Err(rejected(
                "association_inactive",
                "member declaration is awaiting confirmation",
            ));
        }
    }
    let revisions: BTreeMap<String, String> = msg
        .params
        .get("expected_revision")
        .map(parse)
        .transpose()?
        .unwrap_or_default();
    let initialize = match msg.params.get("initialize_associations") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| invalid("initialize_associations must be boolean"))?,
    };
    if revisions.len() > MAX_RECORD_MEMBERS {
        return Err(invalid("too many expected revisions"));
    }
    let mut groups = BTreeMap::new();
    let mut changes = BTreeMap::new();
    let mut initialized = BTreeSet::new();
    let mut revised = BTreeSet::new();
    for (id, revision) in revisions {
        if !members.iter().any(|m| m.group == id && m.domain == *source) {
            return Err(rejected(
                "association_revision_conflict",
                "expected revision is not for a group on this record",
            ));
        }
        let group = require_group(tx, &id)?;
        if group.revision != revision {
            return Err(rejected(
                "association_revision_conflict",
                "association revision has changed",
            ));
        }
        groups.insert(id, group);
    }
    for member in members {
        let previous = previous_data
            .as_ref()
            .and_then(|v| with_path(v, &member.path));
        let next = with_path(proposed, &member.path);
        if previous == next {
            continue;
        }
        if !context.current_generation
            || member.domain != *source
            || msg.delivery == DeliveryPolicy::Ephemeral
        {
            return Err(rejected(
                "association_not_authorized",
                "association writes require the exact member domain and a tracked delivery",
            ));
        }
        let Some(next) = next else {
            return Err(rejected(
                "association_conflict",
                "an associated path cannot be removed",
            ));
        };
        if let Some(previous) = previous
            && std::mem::discriminant(previous) != std::mem::discriminant(next)
        {
            return Err(rejected(
                "association_conflict",
                "an associated path cannot change JSON type",
            ));
        }
        let group = match groups.entry(member.group.clone()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(require_group(tx, &member.group)?)
            }
        };
        if group.state() != "active" {
            if initialize && previous.is_none() && member.granted {
                initialized.insert(member.group);
                continue;
            }
            return Err(rejected(
                "association_inactive",
                "associated fields require an active group",
            ));
        }
        if let Some(other) = changes.insert(member.group, next.clone())
            && other != *next
        {
            return Err(rejected(
                "association_conflict",
                "one write proposed different values for a group",
            ));
        }
    }
    let mut replicas = BTreeMap::new();
    let mut expanded_bytes = 0usize;
    let mut loaded_bytes = 0usize;
    for (id, value) in changes {
        expanded_bytes = expanded_bytes.saturating_add(
            serde_json::to_vec(&value)?
                .len()
                .saturating_mul(groups[&id].effective_members().count()),
        );
        if expanded_bytes > MAX_WRITE_BYTES {
            return Err(limit("expanded association write exceeds byte budget"));
        }
        for m in groups[&id].effective_members() {
            let data = if m.domain == *source && m.record_id == record_id {
                &mut *proposed
            } else {
                replica_data(tx, &mut replicas, &mut loaded_bytes, m)?
            };
            *with_path_mut(data, &m.path)
                .ok_or_else(|| rejected("association_inactive", "replica path is missing"))? =
                value.clone();
        }
        revised.insert(id);
    }
    write_replicas(tx, replicas, now, expanded_bytes)?;
    for id in revised {
        tx.execute(
            "UPDATE storage_associations SET revision=?1 WHERE group_id=?2",
            params![next_revision(), id],
        )?;
    }
    Ok(initialized)
}

pub(super) fn complete_initialization(
    tx: &Transaction,
    groups: BTreeSet<String>,
) -> Result<(), StorageError> {
    for group in groups {
        refresh_group(tx, &group)?;
    }
    Ok(())
}
