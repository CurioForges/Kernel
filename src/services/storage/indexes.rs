use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params, types::Value as SqlValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{DomainStorageEngine, StorageError, pagination::SortIndex};

const PAGE_ORDER: &str = "page_order";
const MAX_PENDING_ORDERS: i64 = 64;
// With a usable ordering index, sorting 500 equality hits still won in the
// release benchmark, while sorting 2,000 already cost more than an ordered seek.
const SMALL_SORT_CANDIDATES: i64 = 500;

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS kernel_storage_index_fields (
        table_name TEXT COLLATE NOCASE NOT NULL,
        field_key TEXT NOT NULL,
        field_column TEXT NOT NULL,
        PRIMARY KEY (table_name, field_key, field_column)
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS kernel_storage_index_backfilled (
        table_name TEXT COLLATE NOCASE PRIMARY KEY
    ) WITHOUT ROWID;";

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum JsonColumn {
    Data,
    Params,
}

impl JsonColumn {
    const ALL: [Self; 2] = [Self::Data, Self::Params];

    pub(super) fn sql_name(self) -> &'static str {
        match self {
            Self::Data => "data",
            Self::Params => "params",
        }
    }

    pub(super) fn expression(self, key: &str) -> String {
        let path = path_literal(key);
        format!("json_extract({}, {path})", self.sql_name())
    }

    pub(super) fn json_type(self, key: &str) -> String {
        let path = path_literal(key);
        format!("json_type({}, {path})", self.sql_name())
    }

    pub(super) fn present(self, key: &str) -> String {
        format!("{} IS NOT NULL", self.json_type(key))
    }

    pub(super) fn index_name(self, table: &str, key: &str) -> String {
        // The encoded table and key keep names distinct even in SQLite's case-insensitive namespace.
        let mut name = String::from("idx_storage_json_");
        for byte in table.bytes() {
            write!(name, "{:02x}", byte.to_ascii_lowercase()).unwrap();
        }
        write!(name, "_{}_", self.sql_name()).unwrap();
        for byte in key.bytes() {
            write!(name, "{byte:02x}").unwrap();
        }
        name
    }
}

fn path_literal(key: &str) -> String {
    // A quoted JSON key selects a single top-level key, even with dots or brackets.
    let segment = Value::String(key.to_owned()).to_string();
    format!("'$.{}'", segment.replace('\'', "''"))
}

fn keys(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_object()
        .into_iter()
        .flat_map(|object| object.keys().map(String::as_str))
}

fn record_fields<'a>(
    conn: &Connection,
    table: &str,
    fields: impl IntoIterator<Item = (JsonColumn, &'a str)>,
) -> Result<(), StorageError> {
    let mut stmt = conn.prepare_cached(
        "INSERT INTO kernel_storage_index_fields (table_name, field_key, field_column)
         VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?;
    for (column, key) in fields {
        stmt.execute(params![table, key, column.sql_name()])?;
    }
    Ok(())
}

pub(super) fn discover_write(
    conn: &Connection,
    table: &str,
    data: &Value,
    params: Option<&Value>,
) -> Result<(), StorageError> {
    let fields = keys(data).map(|key| (JsonColumn::Data, key)).chain(
        params
            .into_iter()
            .flat_map(keys)
            .map(|key| (JsonColumn::Params, key)),
    );
    record_fields(conn, table, fields)
}

pub(super) fn rebuild(conn: &mut Connection) -> Result<usize, StorageError> {
    let tables = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name GLOB 'store_*' ORDER BY name")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut created = 0;
    for table in tables {
        let table = DomainStorageEngine::table_name(&table["store_".len()..])?;
        backfill(conn, &table)?;
        let existing = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'index' AND tbl_name = ? COLLATE NOCASE")?
            .query_map([&table], |row| row.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?;
        let category_index = format!("idx_{table}_category");
        let mut analyze_category = existing
            .iter()
            .find(|name| name.eq_ignore_ascii_case(&category_index));
        for column in JsonColumn::ALL {
            let keys = conn
                .prepare(
                    "SELECT field_key FROM kernel_storage_index_fields
                     WHERE table_name = ?1 AND field_column = ?2 ORDER BY field_key",
                )?
                .query_map(params![table, column.sql_name()], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for key in keys {
                let name = column.index_name(&table, &key);
                if !existing.contains(&name) {
                    let expression = column.expression(&key);
                    let present = column.present(&key);
                    // Publish each index together with its native selectivity statistics.
                    let tx = conn.transaction()?;
                    tx.execute_batch(&format!(
                        "CREATE INDEX {name} ON {table} ({expression}) WHERE {present};
                         ANALYZE {name}"
                    ))?;
                    if let Some(category_index) = analyze_category.take() {
                        // Give SQLite a comparable estimate when a query also filters by category.
                        tx.execute_batch(&format!("ANALYZE {category_index}"))?;
                    }
                    tx.commit()?;
                    created += 1;
                }
            }
        }
        let pending = pending_order_namespace(&table);
        let requested = conn
            .prepare("SELECT field_key, max(table_name = ?2) FROM kernel_storage_index_fields
                      WHERE table_name IN (?1, ?2) AND field_column = ?3
                      GROUP BY field_key ORDER BY field_key")?
            .query_map(params![table, pending, PAGE_ORDER], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (key, was_pending) in requested {
            let order: SortIndex = serde_json::from_str(&key)?;
            if !order_field_discovered(conn, &table, &order)? {
                continue;
            }

            let name = order.name(&table)?;
            let missing = !existing.contains(&name);
            if missing || was_pending {
                let tx = conn.transaction()?;
                if missing {
                    let (expression, predicate) = order.expression();
                    let predicate = predicate.map(|p| format!(" WHERE {p}")).unwrap_or_default();
                    let columns = order.columns(&expression);
                    tx.execute_batch(&format!(
                        "CREATE INDEX {name} ON {table} ({columns}){predicate}; ANALYZE {name}"
                    ))?;
                    created += 1;
                }
                if was_pending {
                    register_order(&tx, &table, &key)?;
                    tx.execute(
                        "DELETE FROM kernel_storage_index_fields
                         WHERE table_name = ?1 AND field_key = ?2 AND field_column = ?3",
                        params![pending, key, PAGE_ORDER],
                    )?;
                }
                tx.commit()?;
            }
        }
    }
    Ok(created)
}

pub(super) fn exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = ?)")?
        .query_row([name], |row| row.get(0))
}

pub(super) fn order_field_discovered(
    conn: &Connection,
    table: &str,
    order: &SortIndex,
) -> rusqlite::Result<bool> {
    match order.json_field() {
        Some((column, key)) => field_registered(conn, table, key, column.sql_name()),
        None => Ok(true),
    }
}

pub(super) fn has_order(conn: &Connection, table: &str, key: &str) -> rusqlite::Result<bool> {
    field_registered(conn, table, key, PAGE_ORDER)
}

fn field_registered(
    conn: &Connection,
    table: &str,
    key: &str,
    column: &str,
) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM kernel_storage_index_fields
         WHERE table_name = ?1 AND field_key = ?2 AND field_column = ?3)",
    )?.query_row(params![table, key, column], |row| row.get(0))
}

pub(super) fn register_order(conn: &Connection, table: &str, key: &str) -> rusqlite::Result<bool> {
    Ok(conn.prepare_cached(
        "INSERT INTO kernel_storage_index_fields VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
    )?.execute(params![table, key, PAGE_ORDER])? != 0)
}

fn pending_order_namespace(table: &str) -> String {
    // A suffix outside the domain identifier alphabet keeps pending requests in
    // a separate primary-key range of the existing registry.
    format!("{table}:pending_order")
}

pub(super) fn can_queue_order(conn: &Connection, table: &str, key: &str) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT NOT EXISTS(SELECT 1 FROM kernel_storage_index_fields
                           WHERE table_name = ?1 AND field_key = ?2 AND field_column = ?3)
                AND (SELECT count(*) FROM kernel_storage_index_fields WHERE table_name = ?1) < ?4",
    )?.query_row(params![pending_order_namespace(table), key, PAGE_ORDER, MAX_PENDING_ORDERS], |row| row.get(0))
}

pub(super) fn queue_order(conn: &Connection, table: &str, key: &str) -> rusqlite::Result<()> {
    // Concurrent reads can both see capacity, so enforce the same budget on insert.
    conn.prepare_cached(
        "INSERT INTO kernel_storage_index_fields
         SELECT ?1, ?2, ?3 WHERE (SELECT count(*) FROM kernel_storage_index_fields WHERE table_name = ?1) < ?4
         ON CONFLICT DO NOTHING",
    )?.execute(params![pending_order_namespace(table), key, PAGE_ORDER, MAX_PENDING_ORDERS])?;
    Ok(())
}

fn backfill(conn: &mut Connection, table: &str) -> Result<(), StorageError> {
    if is_backfilled(conn, table)? {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut fields = [HashSet::<String>::new(), HashSet::new()];
    {
        let mut stmt = tx.prepare(&format!("SELECT record_id, data, params FROM {table}"))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let record_id: String = row.get(0)?;
            for ((column, index), field_set) in
                JsonColumn::ALL.into_iter().zip(1..=2).zip(&mut fields)
            {
                let raw: String = row.get(index)?;
                let value = DomainStorageEngine::decode_record_json(
                    table,
                    &record_id,
                    column.sql_name(),
                    index,
                    &raw,
                )?;
                for key in keys(&value) {
                    if !field_set.contains(key) {
                        field_set.insert(key.to_owned());
                    }
                }
            }
        }
    }
    for (column, keys) in JsonColumn::ALL.into_iter().zip(&fields) {
        record_fields(&tx, table, keys.iter().map(|key| (column, key.as_str())))?;
    }
    tx.execute(
        "INSERT INTO kernel_storage_index_backfilled (table_name) VALUES (?)",
        [table],
    )?;
    tx.commit()?;
    Ok(())
}

fn is_backfilled(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM kernel_storage_index_backfilled WHERE table_name = ?)",
        [table],
        |row| row.get(0),
    )
}

fn estimated_index_matches(
    conn: &Connection,
    table: &str,
) -> rusqlite::Result<HashMap<String, u64>> {
    let has_stats = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'sqlite_stat1')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !has_stats {
        return Ok(HashMap::new());
    }
    conn.prepare_cached(
        "SELECT idx, stat FROM sqlite_stat1 WHERE tbl = ? COLLATE NOCASE AND idx IS NOT NULL",
    )?
    .query_map([table], |row| {
        let stats: String = row.get(1)?;
        let average = stats
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|value| value.parse().ok());
        Ok((row.get::<_, String>(0)?, average.unwrap_or(u64::MAX)))
    })?
    .collect()
}

/// One indexed key is enough for a candidate superset. The caller applies the full JSON filter.
pub(super) fn candidate(
    conn: &Connection,
    table: &str,
    filter: &Map<String, Value>,
    bindings: &[SqlValue],
    conditions: &[String],
    ordered: Option<&[super::pagination::ScanRange]>,
) -> Result<Option<(String, SqlValue)>, StorageError> {
    let parameter = bindings.len() + 1;
    if filter.is_empty() || !is_backfilled(conn, table)? {
        return Ok(None);
    }
    let mut coverage = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'index' AND name = ?4)
         FROM kernel_storage_index_fields
         WHERE table_name = ?1 AND field_key = ?2 AND field_column = ?3",
    )?;
    let estimates = if filter.len() > 1 {
        estimated_index_matches(conn, table)?
    } else {
        HashMap::new()
    };
    let mut best = None;
    'keys: for (key, expected) in filter {
        let binding = match expected {
            Value::Null => SqlValue::Null,
            Value::Bool(value) => SqlValue::Integer(i64::from(*value)),
            Value::String(value) => SqlValue::Text(value.clone()),
            Value::Number(number) => match number.as_i64() {
                Some(integer) => SqlValue::Integer(integer),
                None => continue,
            },
            _ => continue,
        };
        let mut terms = Vec::new();
        let mut estimate = 0u64;
        for column in JsonColumn::ALL {
            let name = column.index_name(table, key);
            let indexed: Option<bool> = coverage
                .query_row(params![table, key, column.sql_name(), name], |row| {
                    row.get(0)
                })
                .optional()?;
            match indexed {
                None => continue,
                // A new key or missing index on either column could contain matching rows.
                Some(false) => continue 'keys,
                Some(true) => {
                    estimate =
                        estimate.saturating_add(estimates.get(&name).copied().unwrap_or(u64::MAX));
                    let condition = format!(
                        "({} AND {} IS ?{parameter})",
                        column.present(key),
                        column.expression(key),
                    );
                    terms.push((name, condition));
                }
            }
        }
        if !terms.is_empty()
            && best
                .as_ref()
                .is_none_or(|(previous, _, _)| estimate < *previous)
        {
            best = Some((estimate, terms, binding));
            if estimates.is_empty() || estimate == 1 {
                break;
            }
        }
    }
    let Some((_, terms, binding)) = best else {
        return Ok(None);
    };
    if let Some(ranges) = ordered {
        // One record can contribute two equality hits. Bound raw index work
        // before applying category, sort eligibility or cursor predicates.
        const OVERFLOW: i64 = SMALL_SORT_CANDIDATES + 1;
        let probes = |projection: &str| {
            terms
                .iter()
                .map(|(index, term)| {
                    format!(
                        "SELECT {projection} AS hit FROM {table} INDEXED BY {index} WHERE {term}"
                    )
                })
                .collect::<Vec<_>>()
                .join(" UNION ALL ")
        };
        let excess: i64 = conn
            .prepare_cached(&format!(
                "SELECT count(*) FROM ({probes} LIMIT {OVERFLOW} OFFSET {SMALL_SORT_CANDIDATES})",
                probes = probes("1"),
            ))?
            .query_row(
                rusqlite::params_from_iter(bindings.iter().chain([&binding])),
                |row| row.get(0),
            )?;
        if excess == OVERFLOW {
            return Ok(None);
        }
        if excess > 0 {
            // Only the ambiguous band needs record identities. The primary key
            // also works for existing WITHOUT ROWID stores.
            let mut predicates = conditions.to_vec();
            let bounds: Vec<_> = ranges
                .iter()
                .map(|r| r.boundary.as_str())
                .filter(|b| !b.is_empty())
                .collect();
            if !bounds.is_empty() {
                predicates.push(format!("({})", bounds.join(" OR ")));
            }
            let scope = if predicates.is_empty() {
                String::new()
            } else {
                format!("WHERE {}", predicates.join(" AND "))
            };
            let sql = format!(
                "SELECT 1 FROM (SELECT DISTINCT hit FROM ({probes} LIMIT {max_hits})) AS hits
                 CROSS JOIN {table} ON {table}.record_id = hits.hit
                 {scope} LIMIT 1 OFFSET {SMALL_SORT_CANDIDATES}",
                probes = probes("record_id"),
                max_hits = 2 * SMALL_SORT_CANDIDATES,
            );
            let values = bindings
                .iter()
                .chain([&binding])
                .chain(ranges.iter().flat_map(|r| &r.bindings));
            if conn
                .prepare_cached(&sql)?
                .exists(rusqlite::params_from_iter(values))?
            {
                return Ok(None);
            }
        }
    }
    let conditions: Vec<_> = terms.into_iter().map(|(_, term)| term).collect();
    Ok(Some((format!("({})", conditions.join(" OR ")), binding)))
}
