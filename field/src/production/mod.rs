//! Shared use cases for the desktop and Windows task. No UI-selected paths,
//! raw SQL or command lines cross the application boundary.
mod actions;
mod discovery;
mod inspect;
mod journal;
mod library;
mod maintenance;
mod manage;
mod profile;
mod publish;
mod review;
mod rules;
mod runner;
mod scan;
mod services;
mod sidecar;
mod store;
#[cfg(test)]
pub(crate) mod tests;
mod views;
use crate::{
    ntfs,
    site_read::Config,
    sqlite::{Connection, Value as Cell},
};
use chrono::{DateTime, SecondsFormat, Utc};
use profile::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    time::SystemTime,
};
use store::{Db, sql};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
fn positive(value: &Json) -> R<u32> {
    value
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .filter(|n| *n > 0)
        .ok_or(Fault("number"))
}
/// Only these three intents acquire the shared writer. The caller never selects
/// a data root or sends POST bodies directly to a remote service.
pub fn request(method: &str, input: &Json, read_only: bool) -> R<Json> {
    require(
        input.is_object() && input.to_string().len() <= 128 * 1024,
        "payload",
    )?;
    // Catalog thumbnails use only keys already issued by a bound read in this
    // process. Avoid reopening the production profile and SQLite for every tile.
    if method == "cover" {
        return discovery::cover(input);
    }
    let write = matches!(method, "plan" | "confirm" | "cancel");
    require(!write || !read_only, "read_only")?;
    let ctx = Session::open(write)?;
    if !write {
        return views::read(&ctx, method, input);
    }
    ctx.db.interrupt()?;
    actions::request(&ctx, method, input)
}
pub const BUILD_ID: &str = concat!("AC02/", env!("CARGO_PKG_VERSION"));
pub fn command(action: &str) -> R<Json> {
    match action {
        "--audit" => inspect::audit(&Session::open(false)?),
        "--feeds" => maintenance::feeds(&Session::open(false)?),
        "--scheduled" => runner::scheduled(&Session::open(true)?),
        "--watchdog" | "--status" => runner::health(&Session::open(false)?),
        "--dry-run" => Ok(scan::scan(&Session::open(false)?, None)?.summary(false)),
        "--check-discovery" => discovery::exercise(&Session::open(false)?),
        "--check-desktop" => views::exercise(&Session::open(false)?),
        "--evidence" => maintenance::evidence(&Session::open(false)?),
        "--writer-check" => maintenance::check_writer(&Session::open(true)?),
        "--plan-sync" => request("plan", &json!({"type":"sync","input":{}}), false),
        "--plan-backup" => request("plan", &json!({"type":"backup","input":{}}), false),
        "--plan-pause" => request("plan", &json!({"type":"pause","input":{}}), false),
        "--plan-resume" => request("plan", &json!({"type":"resume","input":{}}), false),
        "--version" => Ok(json!({"build":BUILD_ID,"version":VERSION})),
        _ => Err(Fault("unknown_command")),
    }
}
/// Maintenance commands can only address a durable, unexpired ticket.
/// The UI and the local installer use the same proposal/claim path.
pub fn maintenance(args: &[String]) -> R<Json> {
    match args {
        [method] => command(method),
        [flag, id, digest] if flag == "--confirm" && valid_hex(id, 32) && valid_hex(digest, 64) => {
            request(
                "confirm",
                &json!({"id":id,"digest":digest,"confirm":true}),
                false,
            )
        }
        [flag, step] if flag == "--plan-review-accept" && valid_hex(step, 32) => request(
            "plan",
            &json!({"type":"reviewAccept","input":{"step":step}}),
            false,
        ),
        [flag, id] if valid_hex(id, 32) => {
            let method = match flag.as_str() {
                "--verify-backup" => "backupCheck",
                "--operation" => "status",
                "--review" => "review",
                "--cancel" => "cancel",
                _ => return Err(Fault("usage")),
            };
            request(method, &json!({"id":id}), false)
        }
        _ => Err(Fault("usage")),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault(pub &'static str);
type R<T> = Result<T, Fault>;
impl From<anime_storage::Error> for Fault {
    fn from(e: anime_storage::Error) -> Self {
        use anime_storage::Error as E;
        Self(match e {
            E::Busy => "busy",
            E::Schema | E::Foreign => "schema",
            E::Corrupt => "corrupt",
            E::Sqlite(_) => "sqlite",
            _ => "database",
        })
    }
}
impl From<std::io::Error> for Fault {
    fn from(e: std::io::Error) -> Self {
        Self(match e.raw_os_error() {
            Some(32 | 33) => "busy",
            Some(112) => "disk_full",
            Some(5) => "denied",
            Some(2 | 3) => "file_missing",
            _ => "filesystem",
        })
    }
}
impl From<serde_json::Error> for Fault {
    fn from(_: serde_json::Error) -> Self {
        Self("format")
    }
}
fn require(ok: bool, code: &'static str) -> R<()> {
    if ok { Ok(()) } else { Err(Fault(code)) }
}
fn time() -> DateTime<Utc> {
    SystemTime::now().into()
}
fn now() -> String {
    time().to_rfc3339_opts(SecondsFormat::Micros, false)
}
fn hash(b: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(b.as_ref()))
}
fn hash_json(v: &Json) -> String {
    let mut canonical = v.clone();
    canonical.sort_all_objects();
    hash(canonical.to_string())
}
fn valid_hex(v: &str, n: usize) -> bool {
    v.len() == n && v.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}
fn file_hash(path: &Path) -> R<String> {
    let f = ntfs::open(path, false, 1)?;
    require(ntfs::info(&f)?.1 == 1, "link")?;
    let mut h = Sha256::new();
    std::io::copy(&mut &f, &mut h)?;
    Ok(format!("{:x}", h.finalize()))
}
fn private_bytes(path: &Path) -> R<(File, Vec<u8>)> {
    let f = ntfs::open(path, false, 1)?;
    require(ntfs::info(&f)?.1 == 1, "link")?;
    let data = ntfs::read(&f)?;
    Ok((f, data))
}
fn normal(s: &str) -> bool {
    !s.contains(['/', '\\'])
        && s.encode_utf16().count() <= 240
        && !matches!(s, "." | "..")
        && crate::nfo_write::normal_name(s)
}
fn pins(path: &Path) -> R<Vec<File>> {
    require(crate::nfo_write::valid_path(path), "path")?;
    path.ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|p| ntfs::pin_dir(p).map_err(Into::into))
        .collect()
}
