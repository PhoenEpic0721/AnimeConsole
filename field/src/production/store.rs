//! Typed positional access to WinSQLite. SQL identifiers never come from IPC.
use super::*;
use Cell::{Int, Null, Text};
impl From<&str> for Cell {
    fn from(s: &str) -> Self {
        Text(s.to_owned())
    }
}
impl From<&String> for Cell {
    fn from(s: &String) -> Self {
        Text(s.clone())
    }
}
impl From<String> for Cell {
    fn from(s: String) -> Self {
        Text(s)
    }
}
impl From<i64> for Cell {
    fn from(i: i64) -> Self {
        Int(i)
    }
}
impl From<u32> for Cell {
    fn from(i: u32) -> Self {
        Int(i.into())
    }
}
impl From<i32> for Cell {
    fn from(i: i32) -> Self {
        Int(i.into())
    }
}
impl From<bool> for Cell {
    fn from(v: bool) -> Self {
        Int(i64::from(v))
    }
}
impl<T: Into<Cell>> From<Option<T>> for Cell {
    fn from(t: Option<T>) -> Self {
        t.map_or(Null, Into::into)
    }
}
macro_rules! sql { ($($v:expr),* $(,)?)=>{ &[$(Cell::from($v)),*] } }
pub(super) use sql;
#[derive(Debug)]
pub(super) struct Row(Vec<Cell>);
impl Row {
    pub fn s(&self, i: usize) -> R<&str> {
        match self.0.get(i) {
            Some(Text(v)) => Ok(v),
            _ => Err(Fault("schema")),
        }
    }
    pub fn string(&self, i: usize) -> R<String> {
        Ok(self.s(i)?.to_string())
    }
    pub fn n(&self, i: usize) -> R<i64> {
        match self.0.get(i) {
            Some(Int(v)) => Ok(*v),
            _ => Err(Fault("schema")),
        }
    }
    pub fn u(&self, i: usize) -> R<u32> {
        u32::try_from(self.n(i)?).map_err(|_| Fault("range"))
    }
    pub fn flag(&self, i: usize) -> R<bool> {
        match self.n(i)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Fault("schema")),
        }
    }
    pub fn json(&self, i: usize) -> R<Json> {
        Ok(serde_json::from_str(self.s(i)?)?)
    }
}
pub(super) struct Db {
    pub conn: Connection,
    _pin: File,
}
impl Db {
    pub fn open(path: &Path, write: bool) -> R<Self> {
        let pin = ntfs::open(path, false, 3)?;
        require(ntfs::info(&pin)?.1 == 1, "link")?;
        for ext in ["db-wal", "db-shm", "db-journal"] {
            let aux = path.with_extension(ext);
            if !ntfs::absent(&aux)? {
                require(ntfs::info(&ntfs::open(&aux, false, 3)?)?.1 == 1, "link")?;
            }
        }
        let conn = Connection::open(path, write)?;
        conn.exec("PRAGMA foreign_keys=ON", &[])?;
        if !write {
            conn.exec("PRAGMA query_only=ON", &[])?;
        }
        conn.rows("PRAGMA busy_timeout=2500", &[])?;
        require(
            conn.scalar("PRAGMA application_id")? == Int(0x41434f31)
                && conn.scalar("PRAGMA user_version")? == Int(2)
                && conn.scalar("PRAGMA trusted_schema")? == Int(0)
                && conn.scalar("PRAGMA query_only")? == Int(i64::from(!write))
                && conn.scalar("PRAGMA foreign_keys")? == Int(1)
                && conn.scalar("SELECT count(*) FROM sqlite_schema WHERE type='trigger'")?
                    == Int(0),
            "schema",
        )?;
        Ok(Self { conn, _pin: pin })
    }
    pub fn rows(&self, q: &str, p: &[Cell]) -> R<Vec<Row>> {
        Ok(self.conn.rows(q, p)?.into_iter().map(Row).collect())
    }
    pub fn one(&self, q: &str, p: &[Cell]) -> R<Row> {
        let mut rows = self.rows(q, p)?;
        require(rows.len() == 1, "missing_or_duplicate")?;
        Ok(rows.remove(0))
    }
    pub fn count(&self, q: &str, p: &[Cell]) -> R<i64> {
        self.one(q, p)?.n(0)
    }
    pub fn exec(&self, q: &str, p: &[Cell]) -> R<()> {
        Ok(self.conn.exec(q, p)?)
    }
    pub fn change(&self, q: &str, p: &[Cell]) -> R<()> {
        self.exec(q, p)?;
        require(self.conn.scalar("SELECT changes()")? == Int(1), "changed")
    }
    pub fn id(&self) -> R<String> {
        self.one("SELECT lower(hex(randomblob(16)))", &[])?
            .string(0)
    }
    pub fn transaction<T>(&self, write: bool, f: impl FnOnce() -> R<T>) -> R<T> {
        self.exec(if write { "BEGIN IMMEDIATE" } else { "BEGIN" }, &[])?;
        let result = f().and_then(|v| {
            self.exec("COMMIT", &[])?;
            Ok(v)
        });
        if result.is_err() {
            let _ = self.exec("ROLLBACK", &[]);
        }
        result
    }
    pub fn revision(&self) -> R<i64> {
        self.count("SELECT revision FROM ac02_profile WHERE id=1", &[])
    }
    pub fn bump(&self) -> R<()> {
        self.change(
            "UPDATE ac02_profile SET revision=revision+1 WHERE id=1",
            &[],
        )
    }
    pub fn paused(&self) -> R<bool> {
        self.one("SELECT paused FROM ac02_profile WHERE id=1", &[])?
            .flag(0)
    }
}
