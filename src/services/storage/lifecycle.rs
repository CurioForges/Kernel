use std::path::Path;
use std::sync::mpsc;

use rusqlite::{Connection, OptionalExtension, params};

use crate::services::daily::{Day, Files, RETENTION_MS};

use super::{StorageError, indexes};

pub(super) struct Lifecycle {
    files: Files,
    attached: std::collections::BTreeSet<Day>,
    reader_attached: std::collections::BTreeSet<Day>,
}

pub(super) struct Renewal {
    pub(super) table: String,
    pub(super) records: Vec<(String, String)>,
    pub(super) now: i64,
    pub(super) reply: mpsc::Sender<Result<(), StorageError>>,
}

const CATALOG: &str = "CREATE TABLE IF NOT EXISTS storage_tmp (
    table_name TEXT NOT NULL COLLATE NOCASE, record_id TEXT NOT NULL,
    day INTEGER NOT NULL, activity INTEGER NOT NULL,
    PRIMARY KEY(table_name, record_id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS storage_tmp_expiration ON storage_tmp(day, activity);";

impl Lifecycle {
    pub(super) fn open(path: &Path, db: &Connection, now: i64) -> Result<Self, StorageError> {
        db.execute_batch(CATALOG)?;
        let mut this = Self {
            files: Files::open(path.parent().unwrap().to_owned())?,
            attached: Default::default(),
            reader_attached: Default::default(),
        };
        this.sweep(db, None, now)?;
        for day in this.files.days.clone() {
            this.attach(db, day)?;
        }
        Ok(this)
    }

    pub(super) fn attach(&mut self, db: &Connection, day: Day) -> Result<(), StorageError> {
        if !self.attached.contains(&day) {
            self.files.attach(db, day)?;
            self.attached.insert(day);
        }
        Ok(())
    }

    pub(super) fn sync_reader(
        &mut self,
        db: &Connection,
    ) -> Result<Vec<(Day, String)>, StorageError> {
        let missing: Vec<_> = self
            .attached
            .difference(&self.reader_attached)
            .copied()
            .collect();
        for day in missing {
            self.files.attach_read(db, day)?;
            self.reader_attached.insert(day);
        }
        Ok(self
            .reader_attached
            .iter()
            .map(|&day| (day, day.schema()))
            .collect())
    }

    pub(super) fn sweep(
        &mut self,
        db: &Connection,
        reader: Option<&Connection>,
        now: i64,
    ) -> Result<(), StorageError> {
        let cutoff = now - RETENTION_MS;
        for day in self
            .files
            .days
            .clone()
            .into_iter()
            .take_while(|day| *day <= Day::at(cutoff))
        {
            let active: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM storage_tmp WHERE day=?1 AND activity>?2)",
                params![day.start(), cutoff],
                |row| row.get(0),
            )?;
            if !active {
                db.execute("DELETE FROM storage_tmp WHERE day=?1", [day.start()])?;
                if self.reader_attached.contains(&day) {
                    Files::detach(reader.expect("service reader is open"), day)?;
                    self.reader_attached.remove(&day);
                }
                if self.attached.contains(&day) {
                    Files::detach(db, day)?;
                    self.attached.remove(&day);
                }
                // Open first so SQLite settles any journal left by an interrupted host.
                drop(Connection::open(self.files.path(day)?)?);
                self.files.remove(day)?;
            }
        }
        Ok(())
    }

    pub(super) fn schemas(&self) -> impl Iterator<Item = (Day, String)> + '_ {
        self.attached.iter().map(|&day| (day, day.schema()))
    }
}

pub(super) fn ensure_table(db: &Connection, schema: &str, table: &str) -> rusqlite::Result<()> {
    if has_table(db, schema, table)? {
        return Ok(());
    }
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {schema}.{table} (
            record_id TEXT PRIMARY KEY, message_id TEXT NOT NULL, category TEXT NOT NULL,
            message_type TEXT NOT NULL, params TEXT NOT NULL, data TEXT NOT NULL,
            created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS {schema}.idx_{table}_category ON {table}(category);
        CREATE INDEX IF NOT EXISTS {schema}.idx_{table}_msg_id ON {table}(message_id);"
    ))?;
    if schema != "main" {
        indexes::inherit(db, schema, table)?;
    }
    Ok(())
}

pub(super) fn has_table(db: &Connection, schema: &str, table: &str) -> rusqlite::Result<bool> {
    db.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema WHERE type='table' AND name=?1 COLLATE NOCASE)"),
        [table], |row| row.get(0),
    )
}

fn location(db: &Connection, table: &str, id: &str) -> rusqlite::Result<Option<(Day, i64)>> {
    db.prepare_cached(
        "SELECT day, activity FROM main.storage_tmp WHERE table_name=?1 AND record_id=?2",
    )?
    .query_row(params![table, id], |row| {
        Ok((Day::at(row.get(0)?), row.get(1)?))
    })
    .optional()
}

pub(super) fn needs_renewal(
    db: &Connection,
    table: &str,
    id: &str,
    now: i64,
) -> rusqlite::Result<bool> {
    Ok(location(db, table, id)?.is_some_and(|(_, activity)| activity < now))
}

pub(super) fn record_table(
    db: &Connection,
    table: &str,
    id: &str,
    now: i64,
) -> Result<Option<String>, StorageError> {
    if !has_table(db, "main", "storage_tmp")? {
        return Ok(Some(format!("main.{table}")));
    }
    Ok(match location(db, table, id)? {
        Some((day, activity)) if activity > now - RETENTION_MS => {
            Some(format!("{}.{table}", day.schema()))
        }
        Some(_) => None,
        None => Some(format!("main.{table}")),
    })
}

fn move_record(
    db: &Connection,
    table: &str,
    id: &str,
    from: &str,
    to: &str,
) -> Result<(), StorageError> {
    ensure_table(db, to, table)?;
    db.execute(
        &format!("INSERT INTO {to}.{table} SELECT * FROM {from}.{table} WHERE record_id=?1"),
        [id],
    )?;
    db.execute(
        &format!("DELETE FROM {from}.{table} WHERE record_id=?1"),
        [id],
    )?;
    Ok(())
}

pub(super) fn write_table(
    db: &Connection,
    table: &str,
    id: &str,
    now: i64,
    existing: Option<&str>,
    permanent: bool,
) -> Result<String, StorageError> {
    if !has_table(db, "main", "storage_tmp")? {
        return Ok(format!("main.{table}"));
    }
    let previous = location(db, table, id)?;
    if permanent || existing.is_some_and(|table| table.starts_with("main.")) {
        if let Some((day, _)) = previous {
            if existing.is_some() {
                move_record(db, table, id, &day.schema(), "main")?;
            } else {
                db.execute(
                    &format!("DELETE FROM {}.{table} WHERE record_id=?1", day.schema()),
                    [id],
                )?;
            }
            forget(db, table, id)?;
        }
        return Ok(format!("main.{table}"));
    }
    let activity = previous
        .filter(|_| existing.is_some())
        .map_or(now, |(_, previous)| previous.max(now));
    let day = Day::at(activity);
    let schema = day.schema();
    if let Some((old, _)) = previous {
        if existing.is_some() {
            if old != day {
                move_record(db, table, id, &old.schema(), &schema)?;
            }
        } else {
            db.execute(
                &format!("DELETE FROM {}.{table} WHERE record_id=?1", old.schema()),
                [id],
            )?;
        }
    }
    db.prepare_cached(
        "INSERT INTO main.storage_tmp VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(table_name,record_id) DO UPDATE SET day=excluded.day, activity=excluded.activity
         WHERE activity<>excluded.activity",
    )?.execute(params![table, id, day.start(), activity])?;
    if existing.is_none() {
        ensure_table(db, &schema, table)?;
    }
    Ok(format!("{schema}.{table}"))
}

pub(super) fn renew(
    db: &Connection,
    table: &str,
    id: &str,
    message_id: &str,
    now: i64,
) -> Result<(), StorageError> {
    if let Some((old, activity)) = location(db, table, id)?
        && now > activity
    {
        let unchanged: bool = db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {}.{table} WHERE record_id=?1 AND message_id=?2)",
                old.schema()
            ),
            params![id, message_id],
            |row| row.get(0),
        )?;
        if !unchanged {
            return Ok(());
        }
        let day = Day::at(now);
        if day != old {
            move_record(db, table, id, &old.schema(), &day.schema())?;
        }
        db.prepare_cached(
            "UPDATE main.storage_tmp SET day=?1,activity=?2 WHERE table_name=?3 AND record_id=?4",
        )?
        .execute(params![day.start(), now, table, id])?;
    }
    Ok(())
}

pub(super) fn forget(db: &Connection, table: &str, id: &str) -> rusqlite::Result<()> {
    db.prepare_cached("DELETE FROM main.storage_tmp WHERE table_name=?1 AND record_id=?2")?
        .execute(params![table, id])?;
    Ok(())
}
