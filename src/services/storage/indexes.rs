use std::collections::HashSet;
use std::fmt::Write;

use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;

use super::{DomainStorageEngine, StorageError};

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

#[derive(Clone, Copy)]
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

    pub(super) fn present(self, key: &str) -> String {
        let path = path_literal(key);
        format!("json_type({}, {path}) IS NOT NULL", self.sql_name())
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
                    // Each DDL statement commits independently, so a retry starts at the missing index.
                    conn.execute_batch(&format!(
                        "CREATE INDEX {name} ON {table} ({expression}) WHERE {present}"
                    ))?;
                    created += 1;
                }
            }
        }
    }
    Ok(created)
}

fn backfill(conn: &mut Connection, table: &str) -> Result<(), StorageError> {
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM kernel_storage_index_backfilled WHERE table_name = ?)",
        [table],
        |row| row.get::<_, bool>(0),
    )? {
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
