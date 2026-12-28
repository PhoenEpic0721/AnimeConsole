//! Minimal private WinSQLite adapter. No public SQL or caller-selected paths.
//! Statements are prepared once and finalized before their bound buffers expire.
#![allow(unsafe_code)]
use crate::{Error, Result};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::{self, NonNull};

type Handle = *mut c_void;
const OK: c_int = 0;
const ROW: c_int = 100;
const DONE: c_int = 101;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryExW(name: *const u16, file: Handle, flags: u32) -> Handle;
    fn GetProcAddress(module: Handle, symbol: *const c_char) -> *const ();
}

// Limit the search to System32. Keep the one loader reference for the
// process lifetime so the typed pointers also remain valid during Drop.
macro_rules! bindings {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $out:ty;)*) => {
        struct Api {
            $($name: unsafe extern "C" fn($($ty),*) -> $out,)*
        }
        fn api() -> Option<&'static Api> {
            static API: std::sync::OnceLock<Option<Api>> = std::sync::OnceLock::new();
            API.get_or_init(|| {
                let name: Vec<_> = "winsqlite3.dll\0".encode_utf16().collect();
                // SAFETY: terminated UTF-16 name, no file handle, SYSTEM32 only.
                let dll = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), 0x800) };
                if dll.is_null() { return None; }
                Some(Api {
                    $($name: {
                        // SAFETY: the signature below is the SQLite C ABI for
                        // this exact symbol. Do not use a partially bound API.
                        let symbol = concat!(stringify!($name), "\0");
                        let func = unsafe { GetProcAddress(dll, symbol.as_ptr().cast()) };
                        if func.is_null() { return None; }
                        unsafe { std::mem::transmute::<*const (), unsafe extern "C" fn($($ty),*) -> $out>(func) }
                    },)*
                })
            }).as_ref()
        }
        $(unsafe fn $name($($arg:$ty),*) -> $out {
            // SAFETY: called only after engine_version established the API.
            unsafe { (api().expect("WinSQLite initialized").$name)($($arg),*) }
        })*
    };
}

bindings! {
    fn sqlite3_libversion_number() -> c_int;
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut Handle,
        flags: c_int,
        vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close(db: Handle) -> c_int;
    fn sqlite3_db_readonly(db: Handle, schema: *const c_char) -> c_int;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        len: c_int,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_bind_parameter_count(stmt: Handle) -> c_int;
    fn sqlite3_bind_text(
        stmt: Handle,
        n: c_int,
        data: *const c_char,
        bytes: c_int,
        drop: Option<unsafe extern "C" fn(Handle)>,
    ) -> c_int;
    fn sqlite3_bind_int64(stmt: Handle, n: c_int, value: i64) -> c_int;
    fn sqlite3_bind_null(stmt: Handle, n: c_int) -> c_int;
    fn sqlite3_step(stmt: Handle) -> c_int;
    fn sqlite3_column_count(stmt: Handle) -> c_int;
    fn sqlite3_column_type(stmt: Handle, index: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: Handle, index: c_int) -> i64;
    fn sqlite3_column_text(stmt: Handle, index: c_int) -> *const u8;
    fn sqlite3_column_bytes(stmt: Handle, index: c_int) -> c_int;
    fn sqlite3_finalize(stmt: Handle) -> c_int;
    fn sqlite3_backup_init(
        dest: Handle,
        name: *const c_char,
        src: Handle,
        from: *const c_char,
    ) -> Handle;
    fn sqlite3_backup_step(backup: Handle, pages: c_int) -> c_int;
    fn sqlite3_backup_finish(backup: Handle) -> c_int;
    fn sqlite3_errcode(db: Handle) -> c_int;
}

pub fn engine_version() -> i32 {
    if api().is_none() {
        return 0;
    }
    // SAFETY: no arguments, returns the linked library's integer version.
    unsafe { sqlite3_libversion_number() }
}

fn error(code: c_int) -> Error {
    match code & 255 {
        5 | 6 => Error::Busy, // SQLITE_BUSY or SQLITE_LOCKED
        11 | 26 => Error::Corrupt,
        _ => Error::Sqlite(code),
    }
}

fn check(code: c_int) -> Result<()> {
    if code == OK { Ok(()) } else { Err(error(code)) }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Value {
    Null,
    Int(i64),
    Text(String),
}
use Value::*;

pub(super) struct Connection(NonNull<c_void>);
struct Statement(NonNull<c_void>);

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: owned handle, no statement or backup can outlive a method.
        unsafe { sqlite3_close(self.0.as_ptr()) };
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        // SAFETY: one finalize for each prepared statement, before connection drop.
        unsafe { sqlite3_finalize(self.0.as_ptr()) };
    }
}

impl Connection {
    pub fn open(path: &Path, writable: bool) -> Result<Self> {
        match engine_version() {
            0 => return Err(Error::EngineUnavailable),
            ..3_037_000 => return Err(Error::EngineTooOld),
            _ => {}
        }
        let path = CString::new(path.to_str().ok_or(Error::InvalidPath)?)
            .map_err(|_| Error::InvalidPath)?;
        let mut raw = ptr::null_mut();
        // READWRITE or READONLY. Never pass CREATE, URI or automatic fallback.
        let flags = if writable { 2 } else { 1 };
        // SAFETY: valid null-terminated filename, writable out-pointer, default VFS.
        let code = unsafe { sqlite3_open_v2(path.as_ptr(), &mut raw, flags, ptr::null()) };
        let db = Self(NonNull::new(raw).ok_or_else(|| error(code))?);
        check(code)?;
        // SAFETY: live connection, static database name.
        if unsafe { sqlite3_db_readonly(raw, c"main".as_ptr()) } != i32::from(!writable) {
            return Err(Error::Access);
        }
        db.exec("PRAGMA trusted_schema=OFF", &[])?;
        db.exec("PRAGMA temp_store=MEMORY", &[])?;
        if writable {
            db.exec("PRAGMA synchronous=FULL", &[])?;
        }
        Ok(db)
    }

    pub fn rows(&self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>> {
        let sql = CString::new(sql).map_err(|_| Error::Schema)?;
        let mut raw = ptr::null_mut();
        // SAFETY: SQL and output pointers are valid. Input SQL is private and
        // single-statement. All user data is bound separately.
        check(unsafe {
            sqlite3_prepare_v2(self.0.as_ptr(), sql.as_ptr(), -1, &mut raw, ptr::null_mut())
        })?;
        let _statement = Statement(NonNull::new(raw).ok_or(Error::Schema)?);
        // SAFETY: raw lives until _statement is dropped, before params leave
        // scope. SQLITE_STATIC (None) points only to borrowed immutable bytes.
        unsafe {
            if sqlite3_bind_parameter_count(raw) as usize != params.len() {
                return Err(Error::Schema);
            }
            for (i, value) in params.iter().enumerate() {
                let n = (i + 1) as i32;
                check(match value {
                    Null => sqlite3_bind_null(raw, n),
                    Int(v) => sqlite3_bind_int64(raw, n, *v),
                    Text(s) => sqlite3_bind_text(
                        raw,
                        n,
                        s.as_ptr().cast(),
                        s.len().try_into().map_err(|_| Error::InvalidInput)?,
                        None,
                    ),
                })?;
            }
            let mut out = Vec::new();
            loop {
                match sqlite3_step(raw) {
                    DONE => return Ok(out),
                    ROW => {}
                    code => return Err(error(code)),
                }
                let mut row = Vec::new();
                for i in 0..sqlite3_column_count(raw) {
                    row.push(match sqlite3_column_type(raw, i) {
                        1 => Int(sqlite3_column_int64(raw, i)),
                        3 => {
                            let data = sqlite3_column_text(raw, i);
                            if data.is_null() {
                                return Err(Error::Corrupt);
                            }
                            let len = sqlite3_column_bytes(raw, i) as usize;
                            // SQLite owns this UTF-8 view until the next step.
                            let bytes = std::slice::from_raw_parts(data, len);
                            Text(
                                std::str::from_utf8(bytes)
                                    .map_err(|_| Error::Corrupt)?
                                    .to_owned(),
                            )
                        }
                        5 => Null,
                        _ => return Err(Error::Corrupt),
                    });
                }
                out.push(row);
            }
        }
    }

    pub fn exec(&self, sql: &str, params: &[Value]) -> Result<()> {
        if !self.rows(sql, params)?.is_empty() {
            return Err(Error::Schema);
        }
        Ok(())
    }

    pub fn scalar(&self, sql: &str) -> Result<Value> {
        let mut rows = self.rows(sql, &[])?;
        if rows.len() != 1 || rows[0].len() != 1 {
            return Err(Error::Schema);
        }
        Ok(rows.remove(0).remove(0))
    }

    pub fn transaction<T>(&self, write: bool, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        self.exec(if write { "BEGIN IMMEDIATE" } else { "BEGIN" }, &[])?;
        let result = f(self).and_then(|value| {
            self.exec("COMMIT", &[])?;
            Ok(value)
        });
        if result.is_err() {
            let _ = self.exec("ROLLBACK", &[]);
        }
        result
    }

    pub fn copy_to(&self, target: &mut Self) -> Result<()> {
        let dest = target.0.as_ptr();
        // SAFETY: two distinct live connections, neither is used concurrently.
        // Every successful init is paired with finish, including on step errors.
        unsafe {
            let name = c"main".as_ptr();
            let backup = sqlite3_backup_init(dest, name, self.0.as_ptr(), name);
            if backup.is_null() {
                return Err(error(sqlite3_errcode(dest)));
            }
            let step = sqlite3_backup_step(backup, -1);
            let finish = sqlite3_backup_finish(backup);
            if step != DONE {
                return Err(error(step));
            }
            check(finish)
        }
    }
}
