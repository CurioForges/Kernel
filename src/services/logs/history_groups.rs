//! A one-level view of the retained group facts in hub_logs.
use super::logging::{LOG_COLUMNS, LogQuery, LogStore, history_page, history_source, read_log};
use crate::core::protocol::LogRecord;
use crate::services::storage::StorageError;
use rusqlite::ToSql;
use serde::Serialize;
use serde_json::Value;

const GROUP_ID: &str = "json_extract(causal,'$.group_id')";
const PARENT_GROUP_ID: &str = "json_extract(causal,'$.parent_group_id')";

pub(super) fn create_indexes(db: &rusqlite::Connection, schema: &str) -> rusqlite::Result<()> {
    db.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS {schema}.idx_hub_logs_causal_group_id
         ON hub_logs({GROUP_ID},id) WHERE causal IS NOT NULL;
         CREATE INDEX IF NOT EXISTS {schema}.idx_hub_logs_causal_parent_group_id
         ON hub_logs({PARENT_GROUP_ID},{GROUP_ID}) WHERE causal IS NOT NULL;"
    ))
}

pub(crate) struct LogGroupListing<'a> {
    parent_group_id: Option<&'a str>,
    before_group_id: Option<&'a str>,
}

pub(crate) enum LogHistoryView<'a> {
    Records(Option<&'a str>),
    Groups(LogGroupListing<'a>),
}

impl<'a> LogHistoryView<'a> {
    pub(crate) fn from_params(
        params: &'a Value,
        query: &LogQuery<'_>,
    ) -> Result<Self, StorageError> {
        let string = |name, value: &'a Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    StorageError::InvalidLogQuery(format!("{name} must be a nonempty string"))
                })
        };
        let group_id = match params.get("group_id") {
            None | Some(Value::Null) => None,
            Some(value) => Some(string("group_id", value)?),
        };
        let before_group_id = match params.get("before_group_id") {
            None | Some(Value::Null) => None,
            Some(value) => Some(string("before_group_id", value)?),
        };
        if query.ungrouped_only && (group_id.is_some() || params.get("parent_group_id").is_some()
            || before_group_id.is_some())
        {
            return Err(StorageError::InvalidLogQuery(
                "ungrouped_only cannot be combined with group_id, parent_group_id or before_group_id".into(),
            ));
        }
        let Some(parent) = params.get("parent_group_id") else {
            if before_group_id.is_some() {
                return Err(StorageError::InvalidLogQuery(
                    "before_group_id requires parent_group_id".into(),
                ));
            }
            return Ok(Self::Records(group_id));
        };
        if group_id.is_some() || query.before_id.is_some() {
            return Err(StorageError::InvalidLogQuery(
                "parent_group_id cannot be combined with group_id or before_id".into(),
            ));
        }
        let parent_group_id = match parent {
            Value::Null => None,
            value => Some(string("parent_group_id", value)?),
        };
        Ok(Self::Groups(LogGroupListing {
            parent_group_id,
            before_group_id,
        }))
    }
}

#[derive(Serialize)]
struct LogGroup {
    group_id: String,
    parent_group_id: Option<String>,
    parent_missing: bool,
    summary: LogRecord,
    log_count: i64,
    child_group_count: i64,
}

#[derive(Default, Serialize)]
pub(crate) struct LogGroupPage {
    groups: Vec<LogGroup>,
    total: usize,
    has_more: bool,
    next_before_group_id: Option<String>,
}

impl LogStore {
    pub(super) fn query_group_page(
        &self,
        query: &LogQuery<'_>,
        listing: &LogGroupListing<'_>,
    ) -> Result<LogGroupPage, StorageError> {
        let limit = query.page_limit()?;
        // Parent presence uses the entire retained history, even when the page
        // has a time or content filter. Keep all retained day files available.
        self.with_history(None, |db, tables, retention| {
            let source = history_source(tables);
            let (filters, filter_parameters) = query.history_predicate(retention, None);
            let mut parameters: Vec<&dyn ToSql> = filter_parameters.iter().map(|p| p.as_ref()).collect();
            let mut selection = String::new();
            let visibility = if let Some(parent) = &listing.parent_group_id {
                selection.push_str(&format!(" AND {PARENT_GROUP_ID} = ?"));
                parameters.push(parent);
                ""
            } else {
                "WHERE candidates.parent_group_id IS NULL OR present_parents.group_id IS NULL"
            };
            if let Some(cursor) = &listing.before_group_id {
                selection.push_str(&format!(" AND {GROUP_ID} < ?"));
                parameters.push(cursor);
            }
            let retained = if retention.is_some() { " AND ts > ?" } else { "" };
            let parent_arms: Vec<_> = tables.iter().map(|table| {
                if let Some(cutoff) = &retention {
                    parameters.push(cutoff);
                }
                format!(
                    "SELECT 1 FROM {table} WHERE causal IS NOT NULL
                            AND {GROUP_ID} = parent_keys.group_id {retained}"
                )
            }).collect();
            let parent_lookup = parent_arms.join(" UNION ALL ");
            let lookahead = (limit + 1) as i64;
            parameters.push(&lookahead);
            // The selected page drives an indexed child lookup in each day.
            let child_arms: Vec<_> = tables.iter().map(|table| {
                parameters.extend(filter_parameters.iter().map(|p| p.as_ref()));
                format!(
                    "SELECT page.group_id AS parent_group_id, {GROUP_ID} AS child_group_id
                     FROM page CROSS JOIN {table}
                     WHERE {filters} AND causal IS NOT NULL AND {PARENT_GROUP_ID} = page.group_id"
                )
            }).collect();
            let child_lookup = child_arms.join(" UNION ALL ");

            // Collapse across day files before pagination. Read immediate child
            // counts and summary records in sets keyed by the selected page.
            let columns = LOG_COLUMNS.join(", ");
            let sql = format!(
                "WITH candidates AS MATERIALIZED (
                     SELECT {GROUP_ID} AS group_id, {PARENT_GROUP_ID} AS parent_group_id,
                            MAX(id) AS summary_id, COUNT(*) AS log_count
                     FROM {source}
                     WHERE {filters} AND causal IS NOT NULL AND {GROUP_ID} IS NOT NULL {selection}
                     GROUP BY group_id, parent_group_id
                 ), parent_keys AS (
                     SELECT DISTINCT parent_group_id AS group_id FROM candidates
                     WHERE parent_group_id IS NOT NULL
                 ), present_parents AS MATERIALIZED (
                     SELECT group_id FROM parent_keys WHERE EXISTS ({parent_lookup})
                 ), page AS MATERIALIZED (
                     SELECT candidates.*,
                            candidates.parent_group_id IS NOT NULL AND present_parents.group_id IS NULL
                                AS parent_missing
                     FROM candidates LEFT JOIN present_parents
                          ON present_parents.group_id = candidates.parent_group_id
                     {visibility}
                     ORDER BY candidates.group_id DESC LIMIT ?
                 ), children AS (
                     SELECT parent_group_id, COUNT(DISTINCT child_group_id) AS child_count
                     FROM ({child_lookup})
                     GROUP BY parent_group_id
                 ), summaries AS (
                     SELECT {columns} FROM {source} WHERE id IN (SELECT summary_id FROM page)
                 )
                 SELECT summaries.*, page.group_id, page.parent_group_id, page.parent_missing,
                        page.log_count, COALESCE(children.child_count, 0)
                 FROM page JOIN summaries ON summaries.id = page.summary_id
                 LEFT JOIN children ON children.parent_group_id = page.group_id
                 ORDER BY page.group_id DESC"
            );
            let mut statement = db.prepare(&sql)?;
            let rows = statement.query_map(parameters.as_slice(), |row| {
                let offset = LOG_COLUMNS.len();
                Ok(LogGroup {
                    summary: read_log(row)?,
                    group_id: row.get(offset)?,
                    parent_group_id: row.get(offset + 1)?,
                    parent_missing: row.get(offset + 2)?,
                    log_count: row.get(offset + 3)?,
                    child_group_count: row.get(offset + 4)?,
                })
            })?;
            let (groups, has_more) = history_page(rows, limit, 256, |group| {
                format!("log group {}", group.group_id)
            })?;
            let next_before_group_id = if has_more {
                groups.last().map(|group| group.group_id.clone())
            } else {
                None
            };
            Ok(LogGroupPage { total: groups.len(), groups, has_more, next_before_group_id })
        })
    }
}
