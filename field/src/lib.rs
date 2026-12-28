//! P5 catalog projection and isolated field operation components.
#![deny(unsafe_code)]
pub mod ledger;
pub mod metadata;
pub mod nfo;
pub mod nfo_action;
pub mod nfo_catalog;
#[cfg(feature = "nfo-lab")]
mod nfo_control;
#[cfg(feature = "nfo-lab")]
pub use nfo_control::run_lab;
mod nfo_probe;
#[cfg(test)]
mod nfo_rehearsal;
pub mod nfo_write;
mod ntfs;
pub mod ownership;
mod parity;
#[cfg(feature = "production")]
pub mod production;
mod series_nfo;
mod site_read;
#[cfg(test)]
mod tests;
mod winhttp;
use anime_storage::{Error, Result};
pub use nfo_probe::probe_pending_nfo;
#[allow(dead_code)]
#[path = "../../crates/storage/src/sqlite.rs"]
mod sqlite;
use anime_domain::{Context, parse, resolve};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlite::{
    Connection,
    Value::{self, Int, Text},
};
use std::{
    collections::BTreeMap,
    fs,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
const BUILD: &str = "0.1.0+p0222e03f4aa6b55";
#[derive(Serialize, Debug)]
pub struct Catalog {
    pub comparison: parity::Comparison,
    pub shows: Vec<Show>,
    pub runs: Vec<Run>,
    pub last_success: Option<i64>,
    pub failures: u64,
    pub placements: usize,
    pub subscriptions: usize,
    pub pending: usize,
    pub unresolved: usize,
    pub conflicts: usize,
    pub recent_partial: u64,
}
#[derive(Serialize, Debug)]
pub struct Run {
    pub at: i64,
    pub ok: bool,
    pub reason: String,
}
#[derive(Serialize, Debug)]
pub struct Show {
    pub id: String,
    pub title: String,
    pub season: u32,
    pub active: bool,
    pub subscriptions: Vec<Rule>,
    pub episodes: Vec<Episode>,
    #[serde(skip)]
    context: Context,
}
#[derive(Serialize, Debug)]
pub struct Rule {
    pub enabled: bool,
    pub team: String,
}
#[derive(Serialize, Debug)]
pub struct Episode {
    #[serde(skip)]
    origin_id: String,
    pub number: u32,
    pub local: bool,
    pub identity: bool,
    pub indexed: bool,
    pub pending: bool,
    pub inferred: Option<i64>,
    pub matches: bool,
    #[serde(skip)]
    pub source: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    schema: u32,
    catalog: PathBuf,
}
pub fn home() -> Result<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::InvalidPath)?);
    let path = base.join("AnimeConsole-AC02");
    check_path(&path, true)?;
    Ok(path)
}
fn check_path(p: &Path, dir: bool) -> Result<()> {
    use std::path::Component::*;
    if !p.is_absolute()
        || !matches!(p.components().next(),Some(Prefix(x)) if matches!(x.kind(),std::path::Prefix::Disk(_)))
        || p.components().any(|c| matches!(c, ParentDir | CurDir))
    {
        return Err(Error::InvalidPath);
    }
    for a in p.ancestors() {
        let m = fs::symlink_metadata(a)?;
        if m.file_attributes() & 0x400 != 0
            || if a == p && !dir {
                !m.is_file()
            } else {
                !m.is_dir()
            }
        {
            return Err(Error::InvalidPath);
        }
    }
    Ok(())
}
pub fn read() -> Result<Catalog> {
    project(&catalog_path()?)
}

fn catalog_path() -> Result<PathBuf> {
    let binding = home()?.join("binding.json");
    check_path(&binding, false)?;
    if fs::metadata(&binding)?.len() > 2048 {
        return Err(Error::InvalidInput);
    }
    let b: Binding = serde_json::from_slice(&fs::read(binding)?).map_err(|_| Error::Schema)?;
    let path = b.catalog;
    if b.schema != 1
        || path.file_name() != Some("state.db".as_ref())
        || path.parent().and_then(Path::file_name) != Some("data".as_ref())
    {
        return Err(Error::InvalidPath);
    }
    check_path(&path, false)?;
    Ok(path.components().collect())
}

fn project(path: &Path) -> Result<Catalog> {
    let (_pin, conn) = open_catalog(path)?;
    project_open(&conn)
}

fn open_catalog(path: &Path) -> Result<(fs::File, Connection)> {
    check_path(path, false)?;
    for ext in ["db-wal", "db-shm", "db-journal"] {
        let f = path.with_extension(ext);
        if f.try_exists()? {
            check_path(&f, false)?;
        }
    }
    let pin = fs::File::options()
        .read(true)
        .share_mode(3)
        .custom_flags(0x0020_0000)
        .open(path)?;
    if pin.metadata()?.file_attributes() & 0x400 != 0 {
        return Err(Error::InvalidPath);
    }
    let conn = Connection::open(path, false)?;
    conn.exec("PRAGMA query_only=ON", &[])?;
    Ok((pin, conn))
}

fn project_open(conn: &Connection) -> Result<Catalog> {
    let raw=conn.transaction(false, |db|{
 if db.scalar("PRAGMA user_version")?!=Int(2) || db.scalar("PRAGMA query_only")?!=Int(1){return Err(Error::Schema)}
 if db.scalar("SELECT count(*) FROM sqlite_schema WHERE type='table' AND name IN ('shows','subscriptions','placements','releases','episodes','episode_sources','metadata','runs','operations')")?!=Int(9){return Err(Error::Schema)}
 let runs=db.rows("SELECT build_id,status,ended_at,error_category FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND ended_at IS NOT NULL ORDER BY rowid DESC LIMIT 32",&[])?;
 let success=db.scalar("SELECT max(ended_at) FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND status='succeeded'")?;
 let failures=db.scalar("SELECT count(*) FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND status='failed' AND ended_at>coalesce((SELECT max(ended_at) FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND status='succeeded'),'')")?;
 let partial=db.scalar("SELECT count(*) FROM operations WHERE status='partial' AND created_at>coalesce((SELECT max(ended_at) FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND status='succeeded'),'')")?;
 let inputs=parity::inputs(db)?;
 let shows=db.rows("SELECT show_id,folder,season,episode_offset,cumulative_start,enabled,lifecycle,romaji_title FROM shows ORDER BY source_order,show_id LIMIT 2001",&[])?;
 let subs=db.rows("SELECT show_id,enabled,coalesce(subgroup,''),status FROM subscriptions ORDER BY subscription_id LIMIT 10001",&[])?;
 let placements=db.rows(EPISODES,&[])?;
 let count=db.scalar("SELECT count(*) FROM placements")?;
 Ok((runs,success,failures,partial,shows,subs,placements,count,inputs))})?;
    let (runs, success, failures, partial, shows, subs, placements, count, inputs) = raw;
    if runs.is_empty()
        || shows.is_empty()
        || shows.len() > 2000
        || subs.len() > 10000
        || placements.len() > 50000
        || count != Int(placements.len() as i64)
    {
        return Err(Error::InvalidInput);
    }
    if !matches!(runs[0].first(),Some(Text(id)) if id==BUILD) {
        return Err(Error::Foreign);
    }
    let mut catalog = Catalog {
        comparison: Default::default(),
        shows: vec![],
        runs: vec![],
        last_success: match success {
            Text(t) => Some(stamp(&t)?),
            Value::Null => None,
            _ => return Err(Error::Schema),
        },
        failures: number(failures)?,
        recent_partial: number(partial)?,
        placements: placements.len(),
        subscriptions: subs.len(),
        pending: 0,
        unresolved: 0,
        conflicts: 0,
    };
    for row in runs {
        let [Text(_), Text(status), Text(t), Text(error)] = row.as_slice() else {
            return Err(Error::Schema);
        };
        let ok = match status.as_str() {
            "succeeded" if error == "none" => true,
            "failed" | "partial" => false,
            _ => return Err(Error::Corrupt),
        };
        let reason = match error.as_str() {
            "none"
            | "metadata_ambiguous"
            | "bangumi_failed"
            | "nfo_unverified"
            | "refresh_unverified"
            | "bangumi_incomplete"
            | "episode_title_missing" => error.as_str(),
            _ => "other",
        };
        catalog.runs.push(Run {
            at: stamp(t)?,
            ok,
            reason: reason.to_owned(),
        });
    }
    let mut index = BTreeMap::new();
    for row in shows {
        let [
            Text(id),
            Text(title),
            Int(season),
            Int(offset),
            Int(start),
            Int(enabled),
            Text(state),
            Text(romaji),
        ] = row.as_slice()
        else {
            return Err(Error::Schema);
        };
        if id.is_empty()
            || index.insert(id.clone(), catalog.shows.len()).is_some()
            || !matches!(enabled, 0 | 1)
            || !matches!(state.as_str(), "active" | "archived" | "hidden")
            || *enabled == 1 && state != "active"
            || *start < 0
        {
            return Err(Error::Corrupt);
        }
        let season = positive(*season)?;
        let context = Context {
            season: Some(season),
            episode_offset: (*offset).try_into().map_err(|_| Error::Overflow)?,
            cumulative_start: if *start == 0 {
                None
            } else {
                Some(positive(*start)?)
            },
            romaji_title: romaji.clone(),
            ..Default::default()
        };
        catalog.shows.push(Show {
            id: format!("{:x}", Sha256::digest(id.as_bytes()))[..24].to_owned(),
            title: display(title)?,
            season,
            active: *enabled == 1,
            subscriptions: vec![],
            episodes: vec![],
            context,
        });
    }
    for row in subs {
        let [Text(id), Int(enabled), Text(team), Text(status)] = row.as_slice() else {
            return Err(Error::Schema);
        };
        if !matches!(enabled, 0 | 1) || (*enabled == 1) != (status == "enabled") {
            return Err(Error::Corrupt);
        }
        catalog.shows[*index.get(id).ok_or(Error::Foreign)?]
            .subscriptions
            .push(Rule {
                enabled: *enabled == 1,
                team: if team.trim().is_empty() {
                    "未指定".to_owned()
                } else {
                    display(team)?
                },
            });
    }
    for row in placements {
        let [
            Text(id),
            Int(season),
            Int(n),
            Text(kind),
            Text(source),
            Text(name),
            Text(origin),
            Int(identity),
            Int(indexed),
            Int(pending),
            Text(file_id),
        ] = row.as_slice()
        else {
            return Err(Error::Schema);
        };
        let show = &mut catalog.shows[*index.get(id).ok_or(Error::Foreign)?];
        let n = positive(*n)?;
        if show.season != positive(*season)?
            || kind != "main"
            || show.episodes.last().is_some_and(|e| e.number >= n)
            || source.is_empty()
            || name.len() > 4096
        {
            return Err(Error::Corrupt);
        }
        let local = origin == "local_archive";
        let parsed = parse(name.rsplit(['/', '\\']).next().ok_or(Error::InvalidInput)?).ok();
        let inferred = parsed
            .map(|p| resolve(&p, &show.context, None, None))
            .filter(|r| r.ok && r.season == show.season)
            .and_then(|r| r.number);
        let matches = inferred == Some(i64::from(n));
        let identity = *identity == 1 && !file_id.is_empty();
        catalog.pending += usize::from(*pending == 1);
        catalog.unresolved += usize::from(!matches);
        catalog.conflicts += usize::from(!identity);
        show.episodes.push(Episode {
            origin_id: format!("{:x}", Sha256::digest(source.as_bytes())),
            number: n,
            local,
            identity,
            indexed: *indexed == 1,
            pending: *pending == 1,
            inferred,
            matches,
            source: format!(
                "{:x}",
                Sha256::digest(format!("{source}\0{file_id}").as_bytes())
            ),
        });
    }
    catalog.comparison = parity::evaluate(&catalog, &index, inputs)?;
    Ok(catalog)
}
fn number(v: Value) -> Result<u64> {
    match v {
        Int(n) if n >= 0 => Ok(n as u64),
        _ => Err(Error::Schema),
    }
}
fn positive(v: i64) -> Result<u32> {
    u32::try_from(v)
        .ok()
        .filter(|x| *x > 0 && *x <= 1_000_000)
        .ok_or(Error::Corrupt)
}
fn display(s: &str) -> Result<String> {
    if s.trim().is_empty()
        || s.len() > 512
        || s.contains(['/', '\\', ':'])
        || s.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput);
    }
    Ok(s.to_owned())
}
fn stamp(t: &str) -> Result<i64> {
    DateTime::parse_from_rfc3339(t)
        .map(|d| d.timestamp())
        .map_err(|_| Error::Corrupt)
}
const EPISODES:&str="SELECT p.show_id,p.season,p.number,p.kind,p.current_source_id,coalesce(r.relative_path,''),coalesce(r.source_kind,''),
 CASE WHEN r.show_id=p.show_id AND r.season=p.season AND r.number=p.number AND r.kind=p.kind
 AND r.file_id=p.file_id AND r.volume_serial=p.volume_serial AND length(p.volume_serial)>0 AND p.link_state='linked' AND p.conflict=0
 AND ((r.source_kind='qb' AND r.availability IN ('completed','seeding')) OR (r.source_kind='local_archive' AND r.availability='archived'))
 AND EXISTS(SELECT 1 FROM episodes e WHERE e.show_id=p.show_id AND e.number=p.number AND e.season=p.season AND e.kind=p.kind)
 AND (SELECT count(*) FROM episode_sources w WHERE w.show_id=p.show_id AND w.season=p.season AND w.number=p.number AND w.kind=p.kind AND w.relation='winner')=1
 AND EXISTS(SELECT 1 FROM episode_sources w WHERE w.show_id=p.show_id AND w.season=p.season AND w.number=p.number AND w.kind=p.kind AND w.source_id=p.current_source_id AND w.relation='winner')
 THEN 1 ELSE 0 END, CASE WHEN p.index_state='indexed' THEN 1 ELSE 0 END,
 CASE WHEN p.nfo_state='pending' AND NOT EXISTS(SELECT 1 FROM metadata m WHERE m.show_id=p.show_id AND m.season=p.season AND m.number=p.number AND m.kind=p.kind AND m.target_type='episode' AND m.state='clean') THEN 1 ELSE 0 END,coalesce(p.file_id,'')
 FROM placements p LEFT JOIN releases r ON r.source_id=p.current_source_id ORDER BY p.show_id,p.season,p.number LIMIT 50001";
