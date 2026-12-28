//! Append-only synthetic observations. Scheduled runs use their own format
//! and slot. A successful run and its snapshot are one immutable entry.
use crate::sqlite::{Connection, Value, Value::*};
use crate::{Error, Result, Slot, Store, access};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::BufWriter;
pub mod recovery;

const APP_ID: i64 = 0x4143_5331; // ACS1, distinct from the AC02 shelf
pub const SNAPSHOT_SCHEMA: i64 = 1;
const SCHEDULE_ID: i64 = 0x4143_5431; // ACT1
pub const SCHEDULE_SCHEMA: i64 = 1;

#[derive(Clone, Copy, Debug)]
struct Format {
    app_id: i64,
    schema: i64,
    tag: &'static str,
}

const SNAPSHOTS: Format = Format {
    app_id: APP_ID,
    schema: SNAPSHOT_SCHEMA,
    tag: "ac02-snapshots-v1",
};
const SCHEDULE: Format = Format {
    app_id: SCHEDULE_ID,
    schema: SCHEDULE_SCHEMA,
    tag: "ac02-schedule-v1",
};
const HEAD: &str = "CREATE TABLE head(\
singleton INTEGER PRIMARY KEY CHECK(singleton=1), slot TEXT NOT NULL, shelf TEXT NOT NULL, \
generation INTEGER NOT NULL CHECK(generation>=0), digest TEXT NOT NULL) STRICT";
const LOG: &str = "CREATE TABLE observations(\
seq INTEGER PRIMARY KEY CHECK(seq>0), op_key TEXT NOT NULL UNIQUE, receipt TEXT NOT NULL) STRICT";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotEntry {
    pub key: String,
    pub receipt: String,
}

impl SnapshotEntry {
    fn from_row(row: Vec<Value>, expected_seq: i64) -> Result<Self> {
        // SQLite text was copied before stepping the statement. Consume those
        // owned strings while checking the exact shape of each observation.
        let Ok([Int(seq), Text(key), Text(receipt)]) = <[Value; 3]>::try_from(row) else {
            return Err(Error::Corrupt);
        };
        let entry = Self { key, receipt };
        if seq != expected_seq || !entry.valid() {
            return Err(Error::Corrupt);
        }
        Ok(entry)
    }

    fn valid(&self) -> bool {
        !self.key.trim().is_empty()
            && self.key.len() <= 128
            && !self.key.chars().any(char::is_control)
            && !self.receipt.is_empty()
            && self.receipt.len() <= 128 * 1024
            && !self.receipt.chars().any(char::is_control)
    }
}

/// The two IDs must be retained together. Never look up a slot by timestamp.
#[derive(Debug, Clone)]
pub struct SnapshotLog {
    id: String,
    shelf: String,
    format: Format,
}

/// The scheduling API cannot open a stand-alone snapshot slot or vice versa.
#[derive(Debug, Clone)]
pub struct ScheduleLog(SnapshotLog);

impl ScheduleLog {
    pub fn create(shelf: &Store) -> Result<Self> {
        SnapshotLog::create_format(shelf, SCHEDULE).map(Self)
    }

    pub fn open(shelf: &Store, id: &str) -> Result<Self> {
        Self::open_checked(shelf, id, |_| Ok(()))
    }

    /// Validate application semantics on the verified rows while the schedule
    /// slot lock and read-only transaction are still held. No rows are cached.
    pub fn open_checked<E: From<Error>>(
        shelf: &Store,
        id: &str,
        validate: impl FnOnce(&[SnapshotEntry]) -> std::result::Result<(), E>,
    ) -> std::result::Result<Self, E> {
        SnapshotLog::open_format(shelf, id, SCHEDULE, validate).map(Self)
    }

    pub fn id(&self) -> &str {
        self.0.id()
    }

    pub fn read(&self) -> Result<Vec<SnapshotEntry>> {
        self.0.read()
    }

    pub fn dispatch<T, E: From<Error>>(
        &self,
        decide: impl FnOnce(&[SnapshotEntry]) -> std::result::Result<(T, Option<SnapshotEntry>), E>,
    ) -> std::result::Result<T, E> {
        self.0.observe(decide)
    }
}

impl SnapshotLog {
    pub fn id(&self) -> &str {
        &self.id
    }

    fn digest(&self, rows: &[SnapshotEntry]) -> String {
        // Keep the v1 tuple and exact JSON encoding. Avoid materializing a
        // second, escaped copy of the entire log in memory for every check.
        let mut writer = BufWriter::with_capacity(8192, Sha256::new());
        serde_json::to_writer(&mut writer, &(self.format.tag, &self.id, &self.shelf, rows))
            .expect("plain snapshot fields serialize");
        let hash = writer
            .into_inner()
            .expect("in-memory hash accepts all bytes");
        format!("{:x}", hash.finalize())
    }

    /// Allocate a fresh lab slot. Do not modify the shelf or infer ownership.
    pub fn create(shelf: &Store) -> Result<Self> {
        Self::create_format(shelf, SNAPSHOTS)
    }

    fn create_format(shelf: &Store, format: Format) -> Result<Self> {
        shelf.read()?;
        let slot = Slot::fresh(false)?;
        let log = Self {
            id: slot.id.clone(),
            shelf: shelf.id().into(),
            format,
        };
        Connection::open(&slot.file, true)?.transaction(true, |db| {
            db.exec(&format!("PRAGMA application_id={}", format.app_id), &[])?;
            db.exec(&format!("PRAGMA user_version={}", format.schema), &[])?;
            db.exec(HEAD, &[])?;
            db.exec(LOG, &[])?;
            db.exec(
                "INSERT INTO head VALUES(1,?,?,0,?)",
                &[
                    Text(log.id.clone()),
                    Text(log.shelf.clone()),
                    Text(log.digest(&[])),
                ],
            )
        })?;
        let _file = slot.pin(false)?;
        let db = Connection::open(&slot.file, false)?;
        if !db.transaction(false, |db| log.load(db))?.is_empty() {
            return Err(Error::Corrupt);
        }
        slot.seal()?;
        Ok(log)
    }

    pub fn open(shelf: &Store, id: &str) -> Result<Self> {
        Self::open_format(shelf, id, SNAPSHOTS, |_| Ok(()))
    }

    fn open_format<E: From<Error>>(
        shelf: &Store,
        id: &str,
        format: Format,
        validate: impl FnOnce(&[SnapshotEntry]) -> std::result::Result<(), E>,
    ) -> std::result::Result<Self, E> {
        shelf.read()?;
        let log = Self {
            id: id.into(),
            shelf: shelf.id().into(),
            format,
        };
        access(&log.id, false, false, |_, db| {
            let rows = log.load(db)?;
            Ok(validate(&rows))
        })??;
        Ok(log)
    }

    fn load(&self, db: &Connection) -> Result<Vec<SnapshotEntry>> {
        #[cfg(test)]
        schedule_tests::LOADS.set(schedule_tests::LOADS.get() + 1);
        if db.scalar("PRAGMA application_id")? != Int(self.format.app_id) {
            return Err(Error::Foreign);
        }
        if let Int(v) = db.scalar("PRAGMA user_version")? {
            if v != self.format.schema {
                return Err(Error::Version(v));
            }
        } else {
            return Err(Error::Schema);
        }
        if db.rows(
            "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name",
            &[],
        )? != [vec![Text(HEAD.into())], vec![Text(LOG.into())]]
        {
            return Err(Error::Schema);
        }
        if db.scalar("PRAGMA integrity_check")? != Text("ok".into()) {
            return Err(Error::Corrupt);
        }
        let head = db.rows(
            "SELECT singleton,slot,shelf,generation,digest FROM head",
            &[],
        )?;
        let [row] = head.as_slice() else {
            return Err(Error::Corrupt);
        };
        let [Int(1), Text(slot), Text(shelf), Int(count), Text(digest)] = row.as_slice() else {
            return Err(Error::Corrupt);
        };
        if slot != &self.id || shelf != &self.shelf {
            return Err(Error::Foreign);
        }
        let mut entries = Vec::new();
        for row in db.rows(
            "SELECT seq,op_key,receipt FROM observations ORDER BY seq",
            &[],
        )? {
            entries.push(SnapshotEntry::from_row(row, entries.len() as i64 + 1)?);
        }
        if *count != entries.len() as i64 || *digest != self.digest(&entries) {
            return Err(Error::Corrupt);
        }
        Ok(entries)
    }

    pub fn read(&self) -> Result<Vec<SnapshotEntry>> {
        access(&self.id, false, false, |_, db| self.load(db))
    }

    /// Decide under the same exclusive slot lock and SQLite transaction used
    /// for the append. The callback must only consult the in-process fakes.
    /// Replays return no new entry and failures cannot advance the head.
    pub fn observe<T, E: From<Error>>(
        &self,
        decide: impl FnOnce(&[SnapshotEntry]) -> std::result::Result<(T, Option<SnapshotEntry>), E>,
    ) -> std::result::Result<T, E> {
        access(&self.id, false, true, |_, db| {
            let mut rows = self.load(db)?;
            let (answer, entry) = match decide(&rows) {
                Ok(value) => value,
                Err(error) => return Ok(Err(error)),
            };
            if let Some(entry) = entry {
                self.append(db, &mut rows, entry)?;
            }
            Ok(Ok(answer))
        })?
    }

    fn append(
        &self,
        db: &Connection,
        rows: &mut Vec<SnapshotEntry>,
        entry: SnapshotEntry,
    ) -> Result<()> {
        if !entry.valid() {
            return Err(Error::InvalidInput);
        }
        if rows.iter().any(|row| row.key == entry.key) {
            return Err(Error::KeyReused);
        }
        let seq = rows.len() as i64 + 1;
        db.exec(
            "INSERT INTO observations VALUES(?,?,?)",
            &[
                Int(seq),
                Text(entry.key.clone()),
                Text(entry.receipt.clone()),
            ],
        )?;
        rows.push(entry);
        db.exec(
            "UPDATE head SET generation=?,digest=? WHERE singleton=1 AND generation=?",
            &[Int(seq), Text(self.digest(rows)), Int(seq - 1)],
        )?;
        if self.load(db)? != *rows {
            return Err(Error::Corrupt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod schedule_tests;
#[cfg(test)]
mod tests;
