//! Isolated SQLite stores for AC02's synthetic shelf and service snapshots.
//! Only generated IDs under .local/storage-lab are accepted.
#![deny(unsafe_code)]

mod lab;
mod snapshots;
mod sqlite;
mod state;
#[cfg(test)]
mod tests;

use lab::Slot;
pub use snapshots::recovery::{Archive, Group};
pub use snapshots::{SCHEDULE_SCHEMA, SNAPSHOT_SCHEMA, ScheduleLog, SnapshotEntry, SnapshotLog};
use sqlite::Connection;
pub use sqlite::engine_version;
pub use state::{Episode, Operation, Outcome, SCHEMA_VERSION, State};
use std::io;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    Busy,
    Access,
    Corrupt,
    Sidecar,
    UnsupportedJournal,
    InvalidPath,
    InvalidInput,
    Foreign,
    Schema,
    Version(i64),
    EngineUnavailable,
    EngineTooOld,
    DigestMismatch,
    Stale,
    KeyReused,
    Overflow,
    Sqlite(i32),
    Io(io::ErrorKind),
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        match err.raw_os_error() {
            Some(32 | 33) => Self::Busy,
            _ => match err.kind() {
                io::ErrorKind::NotFound => Self::Missing,
                io::ErrorKind::PermissionDenied => Self::Access,
                kind => Self::Io(kind),
            },
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AC02 storage: {self:?}")
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct Store {
    id: String,
}

#[derive(Debug, Clone)]
pub struct Backup {
    pub id: String,
    pub sha256: String,
}

fn access<T>(
    id: &str,
    backup: bool,
    writable: bool,
    f: impl FnOnce(&Slot, &Connection) -> Result<T>,
) -> Result<T> {
    let slot = Slot::existing(id, backup)?;
    let _lock = slot.lock()?;
    let _file = slot.pin(writable)?;
    let db = Connection::open(&slot.file, writable)?;
    db.transaction(writable, |db| f(&slot, db))
}

fn verify_copy(target: &Slot, expected: &State) -> Result<()> {
    let _file = target.pin(false)?;
    let db = Connection::open(&target.file, false)?;
    if db.transaction(false, state::load)? != *expected {
        return Err(Error::DigestMismatch);
    }
    Ok(())
}

fn copy(source: &Connection, expected: &State, backup: bool, upgrade: bool) -> Result<Slot> {
    let target = Slot::fresh(backup)?;
    {
        let mut dest = Connection::open(&target.file, true)?;
        source.copy_to(&mut dest)?;
        if upgrade {
            dest.transaction(true, state::upgrade)?;
        }
    }
    verify_copy(&target, expected)?;
    Ok(target)
}

impl Store {
    /// The only public way to initialize a blank store. Always allocates a new slot.
    pub fn create() -> Result<Self> {
        let slot = Slot::fresh(false)?;
        Connection::open(&slot.file, true)?.transaction(true, |db| {
            state::create_v1(db)?;
            state::upgrade(db)
        })?;
        verify_copy(&slot, &State::default())?;
        slot.seal()?;
        Ok(Self { id: slot.id })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Opening never initializes, repairs, migrates, or returns an empty fallback.
    pub fn open(id: &str) -> Result<Self> {
        let store = Self { id: id.into() };
        store.read()?;
        Ok(store)
    }

    pub fn read(&self) -> Result<State> {
        access(&self.id, false, false, |_, db| state::load(db))
    }

    /// Commit one observation and its local idempotency receipt in one transaction.
    /// Replays return the original generation, even if a later write has won.
    pub fn record(
        &self,
        key: &str,
        expected_generation: u32,
        episode: &Episode,
    ) -> Result<Outcome> {
        access(&self.id, false, true, |_, db| {
            state::record(db, key, expected_generation, episode)
        })
    }

    /// Only the synthetic v1 contract is supported. Retain the original verbatim.
    pub fn migrate_copy(id: &str) -> Result<Self> {
        let slot = access(id, false, false, |_, db| {
            copy(db, &state::legacy(db)?, false, true)
        })?;
        slot.seal()?;
        Ok(Self { id: slot.id })
    }

    pub fn backup(&self) -> Result<Backup> {
        let slot = access(&self.id, false, false, |_, db| {
            copy(db, &state::load(db)?, true, false)
        })?;
        let sha256 = slot.hash()?;
        slot.seal()?;
        Ok(Backup {
            id: slot.id,
            sha256,
        })
    }

    /// A backup ID and an independently retained byte digest are both required.
    /// Restoring always creates a new store and never selects it automatically.
    pub fn restore(backup: &Backup) -> Result<Self> {
        let slot = access(&backup.id, true, false, |src, db| {
            if src.hash()? != backup.sha256 {
                return Err(Error::DigestMismatch);
            }
            copy(db, &state::load(db)?, false, false)
        })?;
        slot.seal()?;
        Ok(Self { id: slot.id })
    }
}
