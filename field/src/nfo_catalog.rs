//! Read-only selection of a single P5 episode eligible for fill-only NFO work.
//! Historical plans and observation snapshots are deliberately excluded.
use crate::{
    BUILD,
    nfo::FileIdentity,
    nfo_write::valid_path,
    open_catalog,
    sqlite::Value::{Int, Text},
};
use anime_storage::{Error, Result};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Key {
    pub subject: u64,
    pub season: u32,
    pub episode: u32,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Claim {
    pub key: Key,
    pub show_id: String,
    pub source_id: String,
    pub folder: PathBuf,
    pub target: PathBuf,
    pub torrent_hash: String,
    pub relative: String,
    pub media: FileIdentity,
    pub revisions: [i64; 3],
}

const SELECT: &str = "SELECT s.show_id,s.folder,p.current_source_id,p.target_path,
    r.torrent_hash,r.relative_path,p.volume_serial,p.file_id,r.size_bytes,
    s.revision,p.revision,r.revision
    FROM shows s JOIN placements p USING(show_id,season)
    JOIN episodes e USING(show_id,season,number,kind)
    JOIN releases r ON r.source_id=p.current_source_id
    WHERE s.bangumi_id=?1 AND s.season=?2 AND p.number=?3 AND p.kind='main'
    AND s.enabled=1 AND s.lifecycle='active' AND e.status='known'
    AND p.link_state='linked' AND p.index_state='indexed' AND p.nfo_state='pending'
    AND p.conflict=0 AND coalesce(p.nfo_managed_hash,'')=''
    AND r.show_id=p.show_id AND r.season=p.season AND r.number=p.number AND r.kind=p.kind
    AND r.source_kind='qb' AND r.parse_status='parsed' AND r.availability IN ('completed','seeding')
    AND r.file_id=p.file_id AND r.volume_serial=p.volume_serial
    AND (SELECT count(*) FROM episode_sources w
         WHERE (w.show_id,w.season,w.number,w.kind)=(p.show_id,p.season,p.number,p.kind)
         AND w.relation='winner')=1
    AND EXISTS(SELECT 1 FROM episode_sources w
         WHERE (w.show_id,w.season,w.number,w.kind)=(p.show_id,p.season,p.number,p.kind)
         AND w.relation='winner' AND w.source_id=r.source_id)
    AND NOT EXISTS(SELECT 1 FROM metadata m WHERE m.target_type='episode'
         AND (m.show_id,m.season,m.number,m.kind)=(p.show_id,p.season,p.number,p.kind))
    LIMIT 2";

pub(super) fn read_at(path: &Path, key: Key) -> Result<Option<Claim>> {
    let subject = i64::try_from(key.subject).map_err(|_| Error::InvalidInput)?;
    if subject == 0 || key.season == 0 || key.episode == 0 {
        return Err(Error::InvalidInput);
    }
    let (_pin, db) = open_catalog(path)?;
    db.transaction(false, |db| {
        if db.scalar("PRAGMA application_id")? != Int(0x4143_4f31)
            || db.scalar("PRAGMA user_version")? != Int(2)
            || db.scalar("PRAGMA query_only")? != Int(1)
        {
            return Err(Error::Schema);
        }
        if db.scalar("SELECT build_id FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled'
                      AND ended_at IS NOT NULL ORDER BY rowid DESC LIMIT 1")? != Text(BUILD.into()) {
            return Err(Error::Foreign);
        }
        if db.rows(
            "SELECT show_id FROM shows WHERE bangumi_id=?1 AND season=?2 LIMIT 2",
            &[Int(subject), Int(i64::from(key.season))],
        )?.len() != 1 {
            return Ok(None);
        }
        let rows = db.rows(SELECT, &[Int(subject), Int(i64::from(key.season)), Int(i64::from(key.episode))])?;
        let row = match rows.as_slice() {
            [] => return Ok(None),
            [row] => row,
            _ => return Err(Error::Corrupt),
        };
        let [Text(show_id), Text(folder), Text(source_id), Text(target), Text(hash), Text(relative),
             Text(serial), Text(id), Int(size), Int(sr), Int(pr), Int(rr)] = row.as_slice() else {
            return Err(Error::Corrupt);
        };
        let revisions = [*sr, *pr, *rr];
        let folder = PathBuf::from(folder);
        let target = PathBuf::from(target);
        if show_id.is_empty() || show_id.len() > 256 || source_id.is_empty() || source_id.len() > 256
            || folder.components().count() != 1
            || !folder.components().all(|c| matches!(c, Component::Normal(n) if n.to_str().is_some_and(crate::nfo_write::normal_name)))
            || !valid_path(&target) || !relative_name(relative)
            || !matches!(hash.len(), 40 | 64) || !lower_hex(hash)
            || revisions.iter().any(|&v| v < 0)
        {
            return Err(Error::Corrupt);
        }
        Ok(Some(Claim {
            key, show_id: show_id.clone(), source_id: source_id.clone(), folder, target,
            torrent_hash: hash.clone(), relative: relative.clone(),
            media: file_identity(serial, id, *size)?, revisions,
        }))
    })
}

fn lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn relative_name(name: &str) -> bool {
    name.len() <= 4096
        && !name.contains('\\')
        && name
            .split('/')
            .all(|part| !matches!(part, "." | "..") && crate::nfo_write::normal_name(part))
}

fn file_identity(serial: &str, id: &str, size: i64) -> Result<FileIdentity> {
    let (volume, index) = id.split_once(':').ok_or(Error::Corrupt)?;
    if volume != serial
        || serial.len() != 8
        || index.is_empty()
        || index.len() > 16
        || !serial
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
        || !lower_hex(index)
        || index.starts_with('0')
        || size <= 0
    {
        return Err(Error::Corrupt);
    }
    let volume = u32::from_str_radix(volume, 16).map_err(|_| Error::Corrupt)?;
    let index = u64::from_str_radix(index, 16).map_err(|_| Error::Corrupt)?;
    if volume == 0 || index == 0 {
        return Err(Error::Corrupt);
    }
    Ok(FileIdentity {
        volume,
        index,
        bytes: size as u64,
    })
}

#[cfg(test)]
mod tests;
