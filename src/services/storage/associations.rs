use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use rusqlite::{Transaction, TransactionBehavior, functions::FunctionFlags};

use super::*;
use crate::core::protocol::DeliveryPolicy;
use crate::services::events::{Fact, ObjectState};

pub(crate) const MAX_PATH: usize = 256;
pub(crate) const MAX_ID: usize = 128;
const MAX_DEPTH: usize = 16;
const MAX_WRITE_BYTES: usize = 32 * 1024 * 1024;

pub(crate) const TABLES: &[(&str, &[&str])] = &[
    (
        "storage_associations",
        &[
            "group_id",
            "state",
            "revision",
            "authority_json",
            "empty_cycle",
            "empty_restart_count",
        ],
    ),
    (
        "storage_association_members",
        &["group_id", "domain", "record_id", "path"],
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

pub(super) fn initialize(conn: &mut Connection, schema_checked: bool) -> Result<(), StorageError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !schema_present(&tx)? {
        tx.execute_batch(
            "CREATE TABLE storage_associations (
            group_id TEXT PRIMARY KEY, state TEXT NOT NULL, revision TEXT NOT NULL,
            authority_json TEXT NOT NULL, empty_cycle INTEGER NOT NULL, empty_restart_count INTEGER NOT NULL
        );
        CREATE TABLE storage_association_members (
            group_id TEXT NOT NULL, domain TEXT NOT NULL COLLATE NOCASE,
            record_id TEXT NOT NULL, path TEXT NOT NULL,
            PRIMARY KEY(group_id, domain, record_id, path)
        );
        CREATE UNIQUE INDEX storage_association_protected_paths
            ON storage_association_members(domain, record_id, path);",
        )?;
    } else if !schema_checked {
        for (table, columns) in TABLES {
            verify_sqlite_table_columns(&tx, table, columns)?;
        }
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

pub(crate) fn protect_host(conn: &Connection) -> Result<(), StorageError> {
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
    if table_needs_protection(conn, domain, table)? {
        protect_table(conn, table)?;
    }
    Ok(())
}

pub(super) fn table_needs_protection(
    conn: &Connection,
    domain: &str,
    table: &str,
) -> rusqlite::Result<bool> {
    // The no-association case is a single indexed lookup. Existing triggers are
    // installed when the member is declared; this also covers a table created later.
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM storage_association_members WHERE domain=?1)
           AND NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?2 COLLATE NOCASE)",
        params![domain, format!("assoc_guard_{table}_INSERT")],
        |row| row.get::<_, bool>(0),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalDeclaration {
    group_id: String,
    record_id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupRef {
    group_id: Option<String>,
}

#[derive(Serialize)]
struct AssociationMetadata {
    group_id: String,
    state: String,
    revision: String,
    members: Vec<AssociationMemberMetadata>,
}

#[derive(Serialize)]
struct AssociationMemberMetadata {
    #[serde(flatten)]
    member: Member,
    authorized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssociationWarning {
    pub domain: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub reason: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

const PREPARED: u8 = 0;
const CONFIRMED: u8 = 1;
const SUPERSEDED: u8 = 2;
const COMMITTING: u8 = 3;

/// A declaration belongs to a candidate or an installed generation. It carries no grant.
pub(crate) struct PreparedAssociationDeclaration {
    requests: Result<BTreeMap<String, Vec<Member>>, StorageError>,
    group_ids: BTreeSet<String>,
    pub(crate) explicit: bool,
    state: AtomicU8,
    predecessor_pending: AtomicBool,
}

impl PreparedAssociationDeclaration {
    pub(crate) fn new(domain: &str, declaration: Option<&Value>) -> Self {
        let group_ids = declaration
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|value| value.get("group_id")?.as_str())
            .filter(|id| validate_id(id).is_ok())
            .map(str::to_owned)
            .collect();
        Self {
            requests: prepare_requests(domain, declaration),
            group_ids,
            explicit: declaration.is_some(),
            state: AtomicU8::new(PREPARED),
            predecessor_pending: AtomicBool::new(false),
        }
    }

    pub(crate) fn supersede(&self) -> bool {
        matches!(
            self.state.swap(SUPERSEDED, Ordering::AcqRel),
            PREPARED | COMMITTING
        )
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
            .flat_map(BTreeMap::iter)
            .flat_map(move |(group, members)| {
                members
                    .iter()
                    .filter(move |member| member.domain == domain)
                    .map(move |member| (group.as_str(), member))
            })
    }

    pub(crate) fn claim_commit(&self) -> bool {
        self.state
            .compare_exchange(PREPARED, COMMITTING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn pending(&self) -> bool {
        self.state.load(Ordering::Acquire) == PREPARED
    }

    pub(crate) fn confirm(&self) {
        let _ = self
            .state
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state != SUPERSEDED).then_some(CONFIRMED)
            });
    }
}

#[derive(PartialEq, Eq)]
struct GroupMember {
    member: Member,
    granted: bool,
}

struct Group {
    state: String,
    revision: String,
    authority: Value,
    members: Vec<GroupMember>,
}

impl Group {
    fn load(conn: &Connection, id: &str) -> Result<Option<Self>, StorageError> {
        let row = conn
            .query_row(
                "SELECT state, revision, authority_json FROM storage_associations WHERE group_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?)),
            )
            .optional()?;
        let Some((state, revision, authority)) = row else {
            return Ok(None);
        };
        let mut stmt = conn.prepare_cached(
            "SELECT m.domain, m.record_id, m.path, g.domain IS NOT NULL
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
                    granted: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(Self {
            state,
            revision,
            authority: serde_json::from_str(&authority)?,
            members,
        }))
    }

    fn state(&self) -> &str {
        &self.state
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
    ) -> Option<(bool, Vec<AssociationWarning>)> {
        if !declaration.pending() {
            return None;
        }
        // A predecessor may have already claimed its commit. In that case
        // the read-only connection cannot decide an empty replacement.
        if !declaration.predecessor_pending.load(Ordering::Acquire)
            && declaration.requests.as_ref().is_ok_and(BTreeMap::is_empty)
        {
            let reader = self.page_reader.as_ref().unwrap_or(&self.conn).lock();
            if protected_groups(&reader, domain).is_ok_and(|groups| groups.is_empty()) {
                return declaration.claim_commit().then(|| {
                    declaration.confirm();
                    (true, Vec::new())
                });
            }
        }
        let mut conn = self.conn.lock();
        if !declaration.pending() {
            return None;
        }
        let result = match &declaration.requests {
            Ok(requests) => self.apply_difference(&mut conn, domain, requests, declaration),
            Err(error) => {
                declaration.confirm();
                return Some((
                    false,
                    declaration_warnings(&conn, domain, &declaration.group_ids, error),
                ));
            }
        };
        declaration.confirm();
        match result {
            Ok(outcome) => outcome.map(|warnings| (true, warnings)),
            Err(error) => Some((
                false,
                declaration_warnings(&conn, domain, &declaration.group_ids, &error),
            )),
        }
    }

    pub(super) fn association_message(&self, msg: &KernelMessage) -> Result<Value, StorageError> {
        if !msg.data.as_object().is_some_and(|data| data.is_empty()) {
            return Err(invalid("data must be an empty object"));
        }
        let GroupRef { group_id } = parse(&msg.params)?;
        if let Some(id) = group_id.as_deref() {
            validate_id(id)?;
        }
        let mut groups = self.association_metadata(group_id.as_deref())?;
        if group_id.is_some() {
            let group = groups
                .pop()
                .ok_or_else(|| rejected("association_not_found", "association group not found"))?;
            Ok(serde_json::to_value(group)?)
        } else {
            Ok(json!({"groups": groups}))
        }
    }

    fn association_metadata(
        &self,
        group_id: Option<&str>,
    ) -> Result<Vec<AssociationMetadata>, StorageError> {
        let filter = if group_id.is_some() {
            "WHERE a.group_id=?1"
        } else {
            ""
        };
        // One statement reads committed topology and the grants on their owning connection.
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT a.group_id, a.state, a.revision, m.domain, m.record_id, m.path,
                    g.domain IS NOT NULL
             FROM storage_associations a
             LEFT JOIN storage_association_members m ON m.group_id=a.group_id
             LEFT JOIN storage_association_grants g
                 ON g.domain=m.domain COLLATE BINARY AND g.group_id=m.group_id
             {filter}
             ORDER BY a.group_id, m.domain COLLATE BINARY, m.record_id, m.path",
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(group_id))?;
        let mut groups: Vec<AssociationMetadata> = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let group = match groups.last_mut() {
                Some(group) if group.group_id == id => group,
                _ => {
                    groups.push(AssociationMetadata {
                        group_id: id,
                        state: row.get(1)?,
                        revision: row.get(2)?,
                        members: Vec::new(),
                    });
                    groups.last_mut().unwrap()
                }
            };
            if let Some(domain) = row.get::<_, Option<String>>(3)? {
                group.members.push(AssociationMemberMetadata {
                    member: Member {
                        domain,
                        record_id: row.get(4)?,
                        path: row.get(5)?,
                    },
                    authorized: row.get(6)?,
                });
            }
        }
        Ok(groups)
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
        record_id: None,
        path: None,
        detail: None,
    }
}

fn declaration_warnings(
    conn: &Connection,
    domain: &str,
    declared: &BTreeSet<String>,
    error: &StorageError,
) -> Vec<AssociationWarning> {
    if let StorageError::AssociationDeclarationMember {
        code,
        group_id,
        record_id,
        path,
        reason,
    } = error
    {
        let state = Group::load(conn, group_id).map_or_else(
            |_| "unknown".into(),
            |group| group.map_or_else(|| "not_declared".into(), |g| g.state),
        );
        let mut result = warning(domain, Some(group_id.clone()), code, &state);
        result.record_id = Some(record_id.clone());
        result.path = Some(path.clone());
        result.detail = Some(reason.clone());
        return vec![result];
    }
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
        WHERE domain=?1 AND domain=?1 COLLATE BINARY",
    )?
    .query_map([domain], |r| r.get(0))?
    .collect()
}

impl DomainStorageEngine {
    fn apply_difference(
        &self,
        conn: &mut Connection,
        domain: &str,
        requests: &BTreeMap<String, Vec<Member>>,
        declaration: &PreparedAssociationDeclaration,
    ) -> Result<Option<Vec<AssociationWarning>>, StorageError> {
        let mut affected = BTreeMap::new();
        let ids: BTreeSet<_> = protected_groups(conn, domain)?
            .into_iter()
            .chain(requests.keys().cloned())
            .collect();
        for id in ids {
            let old = Group::load(conn, &id)?;
            let requested = requests.get(&id).map_or(&[][..], Vec::as_slice);
            if let Some(group) = &old {
                let local: Vec<_> = group
                    .members
                    .iter()
                    .filter(|m| m.member.domain == domain)
                    .collect();
                if local.iter().all(|m| m.granted)
                    && local.iter().map(|m| &m.member).eq(requested.iter())
                {
                    continue;
                }
            }
            affected.insert(id, old);
        }
        if affected.is_empty() {
            return Ok(declaration.claim_commit().then(Vec::new));
        }

        let (_publication, mut writer) = self.association_write();
        let now = self.now();
        self.attach_today(conn, now)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut warnings = Vec::new();
        if affected.values().any(Option::is_none) {
            protect_host(&tx)?;
        }
        let table = Self::table_name(domain)?;
        let table_exists = table_exists(&tx, &table)?;

        // Release omitted locations across the whole declaration before claiming new
        // ones. The same transaction rolls both sides back if any claim fails.
        for (id, old) in &affected {
            let requested = requests.get(id).map_or(&[][..], Vec::as_slice);
            for member in old
                .iter()
                .flat_map(|group| &group.members)
                .map(|entry| &entry.member)
                .filter(|entry| entry.domain == domain)
            {
                if requested.binary_search(member).is_err() {
                    tx.execute(
                        "DELETE FROM storage_association_members
                     WHERE group_id=?1 AND domain=?2 COLLATE BINARY AND record_id=?3 AND path=?4",
                        params![id, domain, member.record_id, member.path],
                    )?;
                }
            }
            if requested.is_empty() {
                tx.execute(
                    "DELETE FROM storage_association_grants WHERE group_id=?1 AND domain=?2",
                    params![id, domain],
                )?;
                let state = refresh_group(&tx, id, false)?;
                warnings.push(warning(
                    domain,
                    Some(id.clone()),
                    "association_omitted_at_startup",
                    state,
                ));
            }
        }

        let mut replicas = BTreeMap::new();
        let mut lookup_bytes = 0;
        let mut expansion_bytes = 0;
        let mut changed_records = BTreeSet::new();
        let mut existing_positions = BTreeMap::new();
        for (id, old) in &affected {
            let Some(requested) = requests.get(id) else {
                continue;
            };
            let mut seed = old.as_ref().map(|group| group.authority.clone());
            for member in requested {
                let already_bound = old
                    .as_ref()
                    .is_some_and(|group| group.members.iter().any(|m| m.member == *member));
                if !already_bound {
                    let existing = match existing_positions.entry(member.record_id.as_str()) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(record_members(&tx, domain, &member.record_id)?)
                        }
                    };
                    for existing in existing {
                        if existing.domain != member.domain
                            || paths_overlap(&existing.path, &member.path)
                        {
                            return Err(member_error(
                                id,
                                member,
                                "association_conflict",
                                "the position overlaps an existing member",
                            ));
                        }
                    }
                }
                if !table_exists {
                    return Err(member_error(
                        id,
                        member,
                        "association_missing_record",
                        "the domain table is missing",
                    ));
                }
                let data = replica_data(&tx, &mut replicas, &mut lookup_bytes, member, now).map_err(
                    |error| match error {
                        StorageError::AssociationRejected {
                            code: "association_inactive",
                            ..
                        } => member_error(
                            id,
                            member,
                            "association_missing_record",
                            "the record is missing",
                        ),
                        error => error,
                    },
                )?;
                let (parent, key) = member.path.rsplit_once('/').expect("validated pointer");
                let parent = if parent.is_empty() {
                    Some(data)
                } else {
                    with_path_mut(data, parent)
                };
                let parent = parent.and_then(Value::as_object_mut).ok_or_else(|| {
                    member_error(
                        id,
                        member,
                        "association_missing_parent",
                        "the field parent is missing or is not an object",
                    )
                })?;
                let key = key.replace("~1", "/").replace("~0", "~");
                let value = parent.get_mut(&key).ok_or_else(|| {
                    member_error(
                        id,
                        member,
                        "association_missing_field",
                        "the declared field is missing",
                    )
                })?;
                if let Some(authority) = &seed {
                    if old.is_none() && authority != value {
                        return Err(member_error(
                            id,
                            member,
                            "association_conflict",
                            "initial values in this declaration differ",
                        ));
                    }
                    if std::mem::discriminant(authority) != std::mem::discriminant(value) {
                        return Err(member_error(
                            id,
                            member,
                            "association_conflict",
                            "the field and authority have different JSON types",
                        ));
                    }
                    if authority != value {
                        expansion_bytes += serde_json::to_vec(authority)?.len();
                        if expansion_bytes > MAX_WRITE_BYTES {
                            return Err(limit("expanded association write exceeds byte budget"));
                        }
                        *value = authority.clone();
                        changed_records.insert((table.clone(), member.record_id.clone()));
                    }
                } else {
                    seed = Some(value.clone());
                }
                if !already_bound {
                    tx.execute(
                    "INSERT INTO storage_association_members (group_id,domain,record_id,path) VALUES (?1,?2,?3,?4)",
                    params![id, domain, member.record_id, member.path],
                )?;
                }
            }

            if let Some(authority) = seed.filter(|_| old.is_none()) {
                tx.execute(
                    "INSERT INTO storage_associations VALUES (?1,'active',?2,?3,0,0)",
                    params![id, next_revision(), serde_json::to_string(&authority)?],
                )?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO storage_association_grants VALUES (?1,?2)",
                params![id, domain],
            )?;
            if old.is_some() {
                refresh_group(&tx, id, true)?;
            }
        }

        replicas.retain(|key, _| changed_records.contains(key));
        write_replicas(&tx, replicas, now, expansion_bytes)?;
        if protected_groups(&tx, domain)?.is_empty() {
            drop_table_protection(&tx, &table)?;
        } else {
            protect_new_table(&tx, domain, &table)?;
        }
        let mut facts = Vec::new();
        for (id, before) in &affected {
            let after = require_group(&tx, id)?;
            facts.extend(binding_facts(id, before.as_ref(), &after));
        }
        if !self.commit_association_facts(tx, &mut writer, facts, Some((domain, declaration)))? {
            return Ok(None);
        }
        Ok(Some(warnings))
    }
}

fn refresh_group(
    tx: &Transaction,
    id: &str,
    confirmed: bool,
) -> Result<&'static str, StorageError> {
    let active: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM storage_association_members m
            JOIN storage_association_grants g ON g.group_id=m.group_id AND g.domain=m.domain COLLATE BINARY
            WHERE m.group_id=?1)",
        [id], |row| row.get(0),
    )?;
    let state = if active { "active" } else { "suspended" };
    tx.execute(
        "UPDATE storage_associations SET state=?1, revision=?2,
         empty_cycle=CASE WHEN ?3 THEN 0 ELSE empty_cycle END WHERE group_id=?4",
        params![state, next_revision(), confirmed, id],
    )?;
    Ok(state)
}

fn member_error(id: &str, member: &Member, code: &'static str, reason: &str) -> StorageError {
    StorageError::AssociationDeclarationMember {
        code,
        group_id: id.into(),
        record_id: member.record_id.clone(),
        path: member.path.clone(),
        reason: reason.into(),
    }
}

fn drop_table_protection(conn: &Connection, table: &str) -> rusqlite::Result<()> {
    for operation in ["INSERT", "UPDATE", "DELETE"] {
        conn.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS assoc_guard_{table}_{operation};"
        ))?;
    }
    Ok(())
}

fn parse<T: serde::de::DeserializeOwned>(params: &Value) -> Result<T, StorageError> {
    serde_json::from_value(params.clone())
        .map_err(|_| invalid("parameters do not match the association contract"))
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
) -> Result<BTreeMap<String, Vec<Member>>, StorageError> {
    let mut prepared: BTreeMap<String, Vec<Member>> = BTreeMap::new();
    let Some(declaration) = declaration else {
        return Ok(prepared);
    };
    let items = declaration
        .as_array()
        .ok_or_else(|| invalid("startup associations must be an array"))?;
    let mut positions = BTreeMap::<String, BTreeSet<String>>::new();
    for item in items {
        let LocalDeclaration {
            group_id,
            record_id,
            path,
        } = parse(item)?;
        validate_id(&group_id)?;
        let member = Member {
            domain: domain.into(),
            record_id,
            path,
        };
        member.validate()?;
        let paths = positions.entry(member.record_id.clone()).or_default();
        if !paths.insert(member.path.clone()) {
            return Err(member_error(
                &group_id,
                &member,
                "association_conflict",
                "duplicate declared position",
            ));
        }
        prepared.entry(group_id).or_default().push(member);
    }
    for paths in positions.values() {
        for path in paths {
            if path
                .match_indices('/')
                .skip(1)
                .any(|(offset, _)| paths.contains(&path[..offset]))
            {
                return Err(rejected(
                    "association_conflict",
                    "startup association paths overlap",
                ));
            }
        }
    }
    for members in prepared.values_mut() {
        members.sort_unstable();
    }
    Ok(prepared)
}

fn replica_data<'a>(
    tx: &Transaction,
    replicas: &'a mut BTreeMap<(String, String), Value>,
    loaded: &mut usize,
    member: &Member,
    now: i64,
) -> Result<&'a mut Value, StorageError> {
    let key = (
        DomainStorageEngine::table_name(&member.domain)?,
        member.record_id.clone(),
    );
    match replicas.entry(key) {
        std::collections::btree_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
        std::collections::btree_map::Entry::Vacant(entry) => {
            let (table, id) = entry.key();
            let physical = lifecycle::record_table(tx, table, id, now)?;
            let raw = match physical {
                Some(physical) => read_data(tx, &physical, id)?,
                None => None,
            }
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
        let physical = lifecycle::record_table(tx, &table, &id, now)?
            .ok_or_else(|| rejected("association_inactive", "replica record is missing"))?;
        let physical = lifecycle::write_table(tx, &table, &id, now, Some(&physical), false)?;
        tx.execute(
            &format!("UPDATE {physical} SET data=?1, updated_at=?2 WHERE record_id=?3"),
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
         WHERE m.domain=?1 AND m.record_id=?2 ORDER BY m.path",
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
            JOIN {table} t ON t.record_id=m.record_id WHERE m.domain=?1 AND m.record_id=?2)"
            ),
            params![domain, id],
            |r| r.get(0),
        )?
    } else if let Some(category) = category {
        tx.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM storage_association_members m
            JOIN {table} t ON t.record_id=m.record_id WHERE m.domain=?1 AND t.category=?2)"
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
    pub can_write_values: bool,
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
) -> Result<Vec<AssociationFact>, StorageError> {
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
    {
        return Ok(Vec::new());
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
    let mut groups = BTreeMap::new();
    let mut changes = BTreeMap::new();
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
        if !context.can_write_values
            || member.domain != *source
            || msg.delivery == DeliveryPolicy::Ephemeral
        {
            return Err(rejected(
                "association_not_authorized",
                "association writes require an active or draining generation of the exact member domain and a tracked delivery",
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
        if !member.granted || group.state() != "active" {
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
    let mut facts = Vec::new();
    for (id, value) in changes {
        expanded_bytes = expanded_bytes.saturating_add(
            serde_json::to_vec(&value)?
                .len()
                .saturating_mul(groups[&id].members.len()),
        );
        if expanded_bytes > MAX_WRITE_BYTES {
            return Err(limit("expanded association write exceeds byte budget"));
        }
        for m in groups[&id].members.iter().map(|entry| &entry.member) {
            let data = if m.domain == *source && m.record_id == record_id {
                &mut *proposed
            } else {
                replica_data(tx, &mut replicas, &mut loaded_bytes, m, now)?
            };
            *with_path_mut(data, &m.path)
                .ok_or_else(|| rejected("association_inactive", "replica path is missing"))? =
                value.clone();
        }
        let group = groups.get_mut(&id).unwrap();
        group.revision = next_revision();
        tx.execute(
            "UPDATE storage_associations SET authority_json=?1, revision=?2 WHERE group_id=?3",
            params![serde_json::to_string(&value)?, group.revision, id],
        )?;
        facts.push(association_fact(
            &id,
            group,
            None,
            "AssociatedDataChanged",
            "authority_value_changed",
        ));
    }
    write_replicas(tx, replicas, now, expanded_bytes)?;
    Ok(facts)
}

// Settle the previous host cycle once, before any domain can confirm a binding.
impl DomainStorageEngine {
    pub(crate) fn begin_association_cycle(&self) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let (_publication, mut writer) = self.association_write();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expired_ids = {
            let mut query = tx.prepare(
                "SELECT group_id FROM storage_associations
                 WHERE empty_cycle=1 AND empty_restart_count=4 ORDER BY group_id",
            )?;
            query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut facts = Vec::new();
        for id in expired_ids {
            let mut group = require_group(&tx, &id)?;
            group.state = "destroyed".into();
            facts.push(association_fact(
                &id,
                &group,
                None,
                "AssociationDestroyed",
                "empty_cycles_elapsed",
            ));
        }
        let expired_domains = {
            let mut query = tx.prepare(
                "SELECT DISTINCT domain FROM storage_association_members
                 WHERE group_id IN (SELECT group_id FROM storage_associations
                     WHERE empty_cycle=1 AND empty_restart_count=4)",
            )?;
            query
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        tx.execute_batch(
            "DELETE FROM storage_association_members
             WHERE group_id IN (SELECT group_id FROM storage_associations
                 WHERE empty_cycle=1 AND empty_restart_count=4);
             DELETE FROM storage_associations WHERE empty_cycle=1 AND empty_restart_count=4;
             UPDATE storage_associations SET
                 empty_restart_count=CASE WHEN empty_cycle THEN empty_restart_count+1 ELSE 0 END,
                 empty_cycle=1, state='suspended';
             DELETE FROM storage_association_grants;",
        )?;
        for domain in expired_domains {
            if protected_groups(&tx, &domain)?.is_empty() {
                drop_table_protection(&tx, &Self::table_name(&domain)?)?;
            }
        }
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM storage_associations)",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            tx.execute_batch("DROP TRIGGER IF EXISTS assoc_guard_legacy_host;")?;
        }
        self.commit_association_facts(tx, &mut writer, facts, None).map(|_| ())
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct AssociationTestHooks {
    pub(crate) writer_waiting: Option<Box<dyn FnOnce() + Send>>,
    pub(crate) committed: Option<Box<dyn FnOnce() + Send>>,
    pub(crate) reader_waiting: Option<Box<dyn FnOnce() + Send>>,
    pub(crate) snapshot_read: Option<Box<dyn FnOnce() + Send>>,
}

pub(crate) struct AssociationFact {
    pub(crate) domains: BTreeSet<String>,
    pub(crate) fact: Fact,
}

fn association_object(id: &str, state: &str, revision: &str) -> ObjectState {
    ObjectState {
        object_type: "storage_association",
        id: json!(id),
        state: json!({"group_id":id,"state":state,"revision":revision}),
    }
}

fn association_fact(
    id: &str,
    group: &Group,
    previous: Option<&Group>,
    event_type: &'static str,
    cause: &'static str,
) -> AssociationFact {
    let domains = group
        .members
        .iter()
        .chain(previous.into_iter().flat_map(|g| &g.members))
        .map(|member| member.member.domain.clone())
        .collect();
    AssociationFact {
        domains,
        fact: Fact {
            object: association_object(id, &group.state, &group.revision),
            event_type,
            cause,
        },
    }
}

fn binding_facts(id: &str, previous: Option<&Group>, after: &Group) -> Vec<AssociationFact> {
    let Some(before) = previous else {
        return vec![association_fact(
            id,
            after,
            None,
            "AssociationCreated",
            "first_member_committed",
        )];
    };
    let mut facts = Vec::new();
    let restored = before.state == "suspended" && after.state == "active";
    let locations_changed = !before
        .members
        .iter()
        .map(|m| &m.member)
        .eq(after.members.iter().map(|m| &m.member));
    if locations_changed || (!restored && before.members != after.members) {
        facts.push(association_fact(
            id,
            after,
            previous,
            "AssociationChanged",
            "membership_changed",
        ));
    }
    if restored {
        facts.push(association_fact(
            id,
            after,
            previous,
            "AssociationRestored",
            "member_confirmed",
        ));
    } else if before.state == "active" && after.state == "suspended" {
        facts.push(association_fact(
            id,
            after,
            previous,
            "AssociationSuspended",
            "last_member_released",
        ));
    }
    facts
}

impl DomainStorageEngine {
    pub(crate) fn attach_association_router(&self, router: Weak<KernelRouter>) {
        let _ = self.association_router.set(router);
    }

    // The caller holds the storage connection, as in the snapshot path.
    // Wait for publication before joining the database writer queue: a
    // snapshot may hand off to an Outbox with an earlier writer waiting.
    pub(super) fn association_write(&self) -> (parking_lot::MutexGuard<'_, ()>, Option<WritePermit<'_>>) {
        #[cfg(test)]
        {
            let hook = self.association_hooks.lock().writer_waiting.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let publication = self.association_publication.lock();
        (publication, acquire_writer(self._owner.as_deref()))
    }

    pub(super) fn commit_association_facts(
        &self,
        tx: Transaction<'_>,
        writer: &mut Option<WritePermit<'_>>,
        facts: Vec<AssociationFact>,
        declaration: Option<(&str, &PreparedAssociationDeclaration)>,
    ) -> Result<bool, StorageError> {
        if facts.is_empty() && declaration.is_none() {
            tx.commit()?;
            drop(writer.take());
            return Ok(true);
        }
        let router = self.association_router.get().and_then(Weak::upgrade);
        if let Some((domain, declaration)) = declaration {
            let claimed = match &router {
                Some(router) => router.claim_association_commit(domain, declaration),
                None => declaration.claim_commit(),
            };
            if !claimed {
                return Ok(false);
            }
        }
        tx.commit()?;
        drop(writer.take());
        #[cfg(test)]
        {
            let hook = self.association_hooks.lock().committed.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        if let Some(router) = router {
            router.publish_association_facts(facts);
        }
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) fn association_test_sql(&self, sql: &str) -> rusqlite::Result<()> {
        let conn = self.conn.lock();
        let _writer = acquire_writer(self._owner.as_deref());
        conn.execute_batch(sql)
    }

    // Acquire the reader before the publication guard. Read only committed
    // metadata, then drop the reader before entering the Router's memory locks.
    pub(crate) fn with_association_snapshot<T>(
        &self,
        domain: &str,
        handoff: impl FnOnce(Result<Vec<ObjectState>, StorageError>) -> T,
    ) -> T {
        let reader = self.read_connection().lock();
        #[cfg(test)]
        {
            let hook = self.association_hooks.lock().reader_waiting.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let _publication = self.association_publication.lock();
        let snapshot = (|| {
            let mut stmt = reader.prepare_cached(
                "SELECT DISTINCT a.group_id, a.state, a.revision
                 FROM storage_association_members m JOIN storage_associations a ON a.group_id=m.group_id
                 WHERE m.domain=?1 AND m.domain=?1 COLLATE BINARY ORDER BY a.group_id",
            )?;
            let objects = stmt
                .query_map([domain], |row| {
                    let id: String = row.get(0)?;
                    let state: String = row.get(1)?;
                    let revision: String = row.get(2)?;
                    Ok(association_object(&id, &state, &revision))
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(objects)
        })();
        drop(reader);
        #[cfg(test)]
        {
            let hook = self.association_hooks.lock().snapshot_read.take();
            if let Some(hook) = hook {
                hook();
            }
        }
        handoff(snapshot)
    }
}
