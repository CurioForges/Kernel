use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params, types::Value as SqlValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{StorageError, StoredRecord, indexes::JsonColumn};

const MAX_ROWS: usize = 2000;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const CURSOR_VERSION: u8 = 1;
type CursorMac = Hmac<Sha256>;

fn invalid(reason: &str) -> StorageError {
    StorageError::InvalidStorageQuery(reason.into())
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Column {
    CreatedAt,
    UpdatedAt,
    Data,
    Params,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Integer,
    String,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    #[default]
    Asc,
    Desc,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    column: Column,
    key: Option<String>,
    #[serde(rename = "type")]
    kind: Option<Kind>,
    #[serde(default)]
    direction: Direction,
}

impl Order {
    fn sort_key(self) -> Result<SortKey, StorageError> {
        match (self.column, self.key, self.kind) {
            (Column::CreatedAt, None, None) => Ok(SortKey::CreatedAt),
            (Column::UpdatedAt, None, None) => Ok(SortKey::UpdatedAt),
            (Column::Data, Some(key), Some(kind)) => Ok(SortKey::Json(JsonColumn::Data, key, kind)),
            (Column::Params, Some(key), Some(kind)) => {
                Ok(SortKey::Json(JsonColumn::Params, key, kind))
            }
            _ => Err(invalid(
                "JSON order requires key and type; timestamp order uses neither",
            )),
        }
    }
}

#[derive(Serialize, Deserialize)]
enum SortKey {
    CreatedAt,
    UpdatedAt,
    Json(JsonColumn, String, Kind),
}

#[derive(Serialize, Deserialize)]
pub(super) struct SortIndex {
    key: SortKey,
    by_category: bool,
}

impl SortIndex {
    pub(super) fn json_field(&self) -> Option<(JsonColumn, &str)> {
        match &self.key {
            SortKey::Json(column, key, _) => Some((*column, key)),
            SortKey::CreatedAt | SortKey::UpdatedAt => None,
        }
    }

    pub(super) fn registry_key(&self) -> Result<String, StorageError> {
        Ok(serde_json::to_string(self)?)
    }

    pub(super) fn name(&self, table: &str) -> Result<String, StorageError> {
        let digest = Sha256::digest(self.registry_key()?);
        Ok(format!(
            "idx_storage_order_{}_{digest:x}",
            table.to_ascii_lowercase()
        ))
    }

    pub(super) fn expression(&self) -> (String, Option<String>) {
        match &self.key {
            SortKey::CreatedAt => ("created_at".into(), None),
            SortKey::UpdatedAt => ("updated_at".into(), None),
            SortKey::Json(column, key, kind) => {
                let expression = column.expression(key);
                let json_type = column.json_type(key);
                match kind {
                    Kind::Integer => {
                        // SQLite returns REAL for JSON integers outside the signed 64-bit range.
                        let predicate =
                            format!("{json_type} = 'integer' AND typeof({expression}) = 'integer'");
                        (expression, Some(predicate))
                    }
                    Kind::String => (
                        format!("{expression} COLLATE BINARY"),
                        Some(format!("{json_type} = 'text'")),
                    ),
                }
            }
        }
    }

    pub(super) fn columns(&self, expression: &str) -> String {
        let prefix = if self.by_category { "category, " } else { "" };
        format!("{prefix}{expression}, record_id")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum SortValue {
    Integer(i64),
    String(String),
}

#[derive(Serialize, Deserialize)]
struct Anchor(u8, SortValue, String);

impl SortValue {
    fn into_sql(self) -> SqlValue {
        match self {
            Self::Integer(value) => SqlValue::Integer(value),
            Self::String(value) => SqlValue::Text(value),
        }
    }
}

impl TryFrom<SqlValue> for SortValue {
    type Error = StorageError;

    fn try_from(value: SqlValue) -> Result<Self, Self::Error> {
        match value {
            SqlValue::Integer(value) => Ok(Self::Integer(value)),
            SqlValue::Text(value) => Ok(Self::String(value)),
            other => Err(rusqlite::Error::InvalidColumnType(
                8,
                "storage sort value".into(),
                other.data_type(),
            )
            .into()),
        }
    }
}

pub(super) struct Page {
    pub(super) index: SortIndex,
    pub(super) limit: usize,
    direction: Direction,
    cursor_mac: CursorMac,
    anchor: Option<Anchor>,
}

impl Page {
    pub(super) fn from_params(
        params: &Value,
        domain: &str,
        record_id: Option<&str>,
        category: Option<&str>,
        filter: Option<&Map<String, Value>>,
        signing_key: &str,
    ) -> Result<Option<Self>, StorageError> {
        match params.get("page") {
            None | Some(Value::Bool(false)) => {
                if params.get("order_by").is_some() || params.get("cursor").is_some() {
                    return Err(invalid("order_by and cursor require page: true"));
                }
                return Ok(None);
            }
            Some(Value::Bool(true)) => {}
            _ => return Err(invalid("page must be a boolean")),
        }

        let limit = match params.get("limit") {
            None => 500,
            Some(value) => value
                .as_u64()
                .filter(|value| (1..=MAX_ROWS as u64).contains(value))
                .ok_or_else(|| invalid("limit must be an integer from 1 to 2000"))?
                as usize,
        };
        for name in ["domain", "target_domain"] {
            if let Some(value) = params.get(name)
                && !value
                    .as_str()
                    .is_some_and(|domain| !domain.trim().is_empty())
            {
                return Err(invalid(&format!("invalid {name} for a paged query")));
            }
        }
        for (name, valid) in [
            ("record_id", record_id.is_some()),
            ("category", category.is_some()),
            ("filter", filter.is_some()),
        ] {
            if params.get(name).is_some() && !valid {
                return Err(invalid(&format!("invalid {name} for a paged query")));
            }
        }

        let (key, direction) = match params.get("order_by") {
            None => (SortKey::CreatedAt, Direction::Asc),
            Some(value) => {
                let order: Order = serde_json::from_value(value.clone())
                    .map_err(|error| invalid(&format!("invalid order_by: {error}")))?;
                if matches!(order.column, Column::CreatedAt | Column::UpdatedAt)
                    && (value.get("key").is_some() || value.get("type").is_some())
                {
                    return Err(invalid("timestamp order uses neither key nor type"));
                }
                let direction = order.direction;
                (order.sort_key()?, direction)
            }
        };

        let index = SortIndex {
            key,
            by_category: category.is_some(),
        };
        let filter = filter.filter(|filter| !filter.is_empty());
        let mut scope = json!([domain, record_id, category, filter, index.key, direction]);
        scope.sort_all_objects();
        let mut cursor_mac =
            CursorMac::new_from_slice(signing_key.as_bytes()).expect("HMAC accepts any key length");
        cursor_mac.update(&serde_json::to_vec(&scope)?);

        let anchor = match params.get("cursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(cursor)) => Some(Self::decode_cursor(&cursor_mac, cursor)?),
            _ => return Err(invalid("cursor must be a string or null")),
        };
        Ok(Some(Self {
            index,
            limit,
            direction,
            cursor_mac,
            anchor,
        }))
    }

    fn decode_cursor(mac: &CursorMac, cursor: &str) -> Result<Anchor, StorageError> {
        let invalid_cursor = || invalid("invalid cursor or cursor does not belong to this query");
        if cursor.len() > MAX_BYTES {
            return Err(invalid_cursor());
        }
        let (body, tag) = cursor.split_once('.').ok_or_else(invalid_cursor)?;
        if tag.len() != 43 {
            return Err(invalid_cursor());
        }
        let body = URL_SAFE_NO_PAD.decode(body).map_err(|_| invalid_cursor())?;
        let tag = URL_SAFE_NO_PAD.decode(tag).map_err(|_| invalid_cursor())?;
        let mut mac = mac.clone();
        mac.update(&body);
        mac.verify_slice(&tag).map_err(|_| invalid_cursor())?;
        let anchor: Anchor = serde_json::from_slice(&body).map_err(|_| invalid_cursor())?;
        if anchor.0 != CURSOR_VERSION {
            return Err(invalid_cursor());
        }
        Ok(anchor)
    }

    pub(super) fn take_ranges(&mut self, expression: &str, indexed: bool) -> Vec<ScanRange> {
        let (operator, direction) = match self.direction {
            Direction::Asc => (">", "ASC"),
            Direction::Desc => ("<", "DESC"),
        };
        let order_by = format!("{expression} {direction}, record_id {direction}");
        let Some(Anchor(_, value, record_id)) = self.anchor.take() else {
            return vec![ScanRange {
                order_by,
                ..Default::default()
            }];
        };
        let value = value.into_sql();
        let record_id = SqlValue::Text(record_id);
        if indexed && matches!(self.index.key, SortKey::Json(..)) {
            // SQLite cannot seek an expression index by a row-value inequality. Read
            // the remainder of the tied group, then the next values, as two index ranges.
            vec![
                ScanRange {
                    boundary: format!("{expression} = ? AND record_id {operator} ?"),
                    bindings: vec![value.clone(), record_id],
                    order_by: format!("record_id {direction}"),
                },
                ScanRange {
                    boundary: format!("{expression} {operator} ?"),
                    bindings: vec![value],
                    order_by,
                },
            ]
        } else {
            vec![ScanRange {
                boundary: format!("({expression}, record_id) {operator} (?, ?)"),
                bindings: vec![value, record_id],
                order_by,
            }]
        }
    }
}

#[derive(Default)]
pub(super) struct ScanRange {
    pub(super) boundary: String,
    pub(super) bindings: Vec<SqlValue>,
    pub(super) order_by: String,
}

pub(super) struct PageResult<'a> {
    domain: &'a str,
    page: &'a Page,
    // Sized for a full count and the longer boolean value, plus the items and cursor.
    bytes: usize,
    records: Vec<(Value, Anchor, usize)>,
}

impl<'a> PageResult<'a> {
    pub(super) fn new(domain: &'a str, page: &'a Page) -> Result<Self, StorageError> {
        let empty = json!({
            "domain": domain, "count": page.limit, "items": [],
            "has_more": false, "next_cursor": null
        });
        Ok(Self {
            domain,
            page,
            bytes: serde_json::to_vec(&empty)?.len(),
            records: Vec::new(),
        })
    }

    /// The caller has already checked exact filter membership. False denotes a lookahead match.
    pub(super) fn push(
        &mut self,
        record: StoredRecord,
        sort_value: SqlValue,
    ) -> Result<bool, StorageError> {
        if self.records.len() == self.page.limit {
            return Ok(false);
        }
        let record_id = record.record_id.clone();
        let item = serde_json::to_value(record)?;
        let bytes = serde_json::to_vec(&item)?.len() + usize::from(!self.records.is_empty());
        if self.bytes + bytes > MAX_BYTES {
            return Ok(false);
        }
        self.bytes += bytes;
        self.records.push((
            item,
            Anchor(CURSOR_VERSION, sort_value.try_into()?, record_id),
            bytes,
        ));
        Ok(true)
    }

    pub(super) fn finish(mut self, has_more: bool) -> Result<Value, StorageError> {
        let next_cursor = if has_more {
            loop {
                let (_, anchor, bytes) = self.records.last().ok_or_else(|| {
                    StorageError::ResourceExhausted(format!(
                        "StorageQuery record and required continuation exceed the {MAX_BYTES}-byte page budget"
                    ))
                })?;
                let body = serde_json::to_vec(anchor)?;
                let mut mac = self.page.cursor_mac.clone();
                mac.update(&body);
                let token = format!(
                    "{}.{}",
                    URL_SAFE_NO_PAD.encode(body),
                    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
                );
                if self.bytes - 2 + token.len() <= MAX_BYTES {
                    break Some(token);
                }
                self.bytes -= bytes;
                self.records.pop();
            }
        } else {
            None
        };
        Ok(json!({
            "domain": self.domain, "count": self.records.len(),
            "items": self.records.into_iter().map(|(item, _, _)| item).collect::<Vec<_>>(),
            "has_more": has_more, "next_cursor": next_cursor
        }))
    }
}

pub(super) fn signing_key(conn: &mut Connection) -> Result<String, StorageError> {
    // An empty table name is reserved for database metadata in the existing storage registry.
    const SELECT: &str = "SELECT field_key FROM kernel_storage_index_fields
        WHERE table_name = '' AND field_column = 'page_signing_key'";
    let load = |conn: &Connection| conn.query_row(SELECT, [], |row| row.get(0)).optional();
    if let Some(key) = load(conn)? {
        return Ok(key);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let key = match load(&tx)? {
        Some(key) => key,
        None => tx.query_row(
            "INSERT INTO kernel_storage_index_fields VALUES ('', lower(hex(randomblob(32))), 'page_signing_key')
             RETURNING field_key", params![], |row| row.get(0),
        )?,
    };
    tx.commit()?;
    Ok(key)
}
