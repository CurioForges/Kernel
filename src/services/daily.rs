//! SQLite files named by UTC day. Callers hold their existing database lock
//! while using an attachment or removing a closed file.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::Connection;

use super::storage::StorageError;

pub(crate) const DAY_MS: i64 = 86_400_000;
pub(crate) const RETENTION_MS: i64 = 3 * DAY_MS;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Day(i64);

impl Day {
    pub(crate) fn at(timestamp: i64) -> Self {
        Self(timestamp.div_euclid(DAY_MS))
    }

    pub(crate) fn schema(self) -> String {
        if self.0 < 0 {
            format!("day_n{}", self.0.unsigned_abs())
        } else {
            format!("day_{}", self.0)
        }
    }

    pub(crate) fn start(self) -> i64 {
        self.0.saturating_mul(DAY_MS)
    }

    fn date(self) -> Result<NaiveDate, StorageError> {
        DateTime::<Utc>::from_timestamp_millis(self.start())
            .map(|time| time.date_naive())
            .ok_or_else(|| std::io::Error::other("invalid UTC day for SQLite archive").into())
    }
}

pub(crate) fn service_dir(db: &Path, service: &str) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(".data");
    PathBuf::from(name).join(service)
}

pub(crate) struct Files {
    dir: PathBuf,
    pub(crate) days: BTreeSet<Day>,
}

impl Files {
    pub(crate) fn open(dir: PathBuf) -> Result<Self, StorageError> {
        fs::create_dir_all(&dir)?;
        let mut days = BTreeSet::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".sqlite")) else {
                continue;
            };
            if let Ok(date) = NaiveDate::parse_from_str(stem, "%Y-%m-%d")
                && date.to_string() == stem
                && entry.file_type()?.is_file()
            {
                days.insert(Day::at(
                    date.and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc()
                        .timestamp_millis(),
                ));
            }
        }
        Ok(Self { dir, days })
    }

    pub(crate) fn path(&self, day: Day) -> Result<PathBuf, StorageError> {
        Ok(self.dir.join(format!("{}.sqlite", day.date()?)))
    }

    pub(crate) fn attach(&mut self, conn: &Connection, day: Day) -> Result<(), StorageError> {
        self.attach_read(conn, day)?;
        let schema = day.schema();
        // SQLite's super-journal requires an on-disk main DB and rollback
        // journals for every file written by the same transaction.
        if let Err(error) = conn.execute_batch(&format!(
            "PRAGMA {schema}.journal_mode=DELETE; PRAGMA {schema}.synchronous=FULL;"
        )) {
            Self::detach(conn, day)?;
            return Err(error.into());
        }
        self.days.insert(day);
        Ok(())
    }

    pub(crate) fn attach_read(&self, conn: &Connection, day: Day) -> Result<(), StorageError> {
        let schema = day.schema();
        let path = self.path(day)?;
        let path = path
            .to_str()
            .ok_or_else(|| std::io::Error::other("non-UTF-8 SQLite path"))?;
        conn.execute(&format!("ATTACH DATABASE ?1 AS {schema}"), [path])?;
        Ok(())
    }

    pub(crate) fn detach(conn: &Connection, day: Day) -> rusqlite::Result<()> {
        conn.execute_batch(&format!("DETACH DATABASE {}", day.schema()))
    }

    pub(crate) fn remove(&mut self, day: Day) -> Result<(), StorageError> {
        fs::remove_file(self.path(day)?)?;
        self.days.remove(&day);
        Ok(())
    }

    pub(crate) fn sweep_history(
        &mut self,
        cutoff: i64,
        active: impl Fn(&Connection) -> rusqlite::Result<bool>,
    ) -> Result<(), StorageError> {
        let boundary = Day::at(cutoff);
        for day in self
            .days
            .clone()
            .into_iter()
            .take_while(|day| *day <= boundary)
        {
            let db = Connection::open(self.path(day)?)?;
            let has_rows = day == boundary && active(&db)?;
            drop(db);
            if !has_rows {
                self.remove(day)?;
            }
        }
        Ok(())
    }
}
