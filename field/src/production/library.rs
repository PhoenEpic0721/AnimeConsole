//! Reconstruct current ownership from the database before consulting a remote service.
use super::store::Row;
use super::*;
use crate::nfo::FileIdentity;
use anime_domain as domain;

pub(super) const MAX_SHOWS: u32 = 2_000;
const PAGE_SIZE: u32 = 512;

#[derive(Debug, Clone)]
pub(super) struct Series {
    pub id: String,
    pub folder: String,
    pub romaji: String,
    pub season: u32,
    pub subject: u32,
    pub enabled: bool,
    pub hidden: bool,
    pub spec: Json,
    pub offset: i32,
    pub start: u32,
    pub group: String,
    pub archived: bool,
    pub note: String,
    pub episodes: BTreeMap<u32, Placement>,
    pub aliases: Vec<String>,
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Placement {
    pub number: u32,
    pub source: String,
    pub target: PathBuf,
    pub identity: FileIdentity,
    pub local: bool,
    pub torrent: String,
    pub relative: String,
    pub indexed: bool,
    pub pending: bool,
    pub hidden: bool,
    pub revision: i64,
    pub managed: String,
    pub version: u32,
    pub created: String,
    pub updated: String,
    pub individual: bool,
}
pub(super) fn key(fid: &FileIdentity) -> String {
    format!("{:08X}:{:x}", fid.volume, fid.index)
}
pub(super) fn size_id(id: &str, size: i64) -> R<FileIdentity> {
    let (vol, idx) = id.split_once(':').ok_or(Fault("identity"))?;
    let identity = FileIdentity {
        volume: u32::from_str_radix(vol, 16).map_err(|_| Fault("identity"))?,
        index: u64::from_str_radix(idx, 16).map_err(|_| Fault("identity"))?,
        bytes: size as u64,
    };
    require(
        key(&identity) == id && identity.volume > 0 && identity.index > 0 && size > 0,
        "identity",
    )?;
    Ok(identity)
}
pub(super) fn path_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}
pub(super) fn component_path(s: &str) -> R<PathBuf> {
    require(s.len() <= 4096 && s.split('/').all(normal), "relative")?;
    Ok(s.split('/').collect())
}
pub(super) fn checked_file(path: &Path, identity: FileIdentity, strict: bool) -> R<File> {
    let f = ntfs::open(path, false, if strict { 1 } else { 3 })?;
    require(ntfs::info(&f)?.0 == identity, "identity_changed")?;
    Ok(f)
}
impl Series {
    fn from_row(row: &Row) -> R<Self> {
        Ok(Self {
            id: row.string(0)?,
            folder: row.string(1)?,
            romaji: row.string(2)?,
            season: row.u(3)?,
            subject: row.u(4)?,
            enabled: row.flag(5)?,
            offset: row.n(6)?.try_into().map_err(|_| Fault("range"))?,
            start: row.u(7)?,
            group: row.string(8)?,
            archived: row.s(9)? == "archived",
            spec: row.json(10)?,
            note: row.string(11)?,
            revision: row.n(12)?,
            hidden: row.flag(13)?,
            episodes: BTreeMap::new(),
            aliases: Vec::new(),
        })
    }

    pub fn context(&self) -> domain::Context {
        domain::Context {
            season: Some(self.season),
            episode_offset: self.offset,
            cumulative_start: (self.start > 0).then_some(self.start),
            romaji_title: if self.romaji.is_empty() {
                self.folder.clone()
            } else {
                self.romaji.clone()
            },
            ..Default::default()
        }
    }
    pub fn intent(&self) -> R<domain::Intent> {
        let mut spec = self.spec.clone();
        spec.as_object_mut()
            .ok_or(Fault("spec"))?
            .retain(|_, v| !v.is_null() && v != "");
        serde_json::from_value(spec).map_err(|_| Fault("spec"))
    }
    pub fn dir(&self, c: &Config) -> PathBuf {
        c.library_root.join(&self.folder)
    }
    pub fn source_dir(&self, c: &Config) -> PathBuf {
        c.downloads_root.join(&self.folder)
    }
    pub fn check_series(&self, c: &Config) -> R<File> {
        let p = self.dir(c).join("tvshow.nfo");
        let f = ntfs::open(&p, false, 3)?;
        require(
            crate::series_nfo::matches(&ntfs::read(&f)?, u64::from(self.subject)),
            "series_owner",
        )?;
        Ok(f)
    }
}
impl Placement {
    fn from_row(row: &Row, show: &Series, cfg: &Config) -> R<Self> {
        require(row.u(2)? == show.season, "catalog_incomplete")?;
        require(row.flag(13)?, "ownership")?;
        let target = PathBuf::from(row.s(5)?);
        require(
            crate::nfo_write::valid_path(&target)
                && target.parent() == Some(show.dir(cfg).as_path()),
            "target_scope",
        )?;
        let parsed = row.json(16)?;
        let version = parsed["version"]
            .as_u64()
            .or_else(|| parsed["parsedVersion"].as_u64())
            .unwrap_or(0)
            .try_into()
            .map_err(|_| Fault("range"))?;
        let individual = row.flag(15)?;
        Ok(Self {
            number: row.u(3)?,
            source: row.string(4)?,
            target,
            identity: size_id(row.s(6)?, row.n(7)?)?,
            local: row.s(8)? == "local_archive",
            torrent: row.string(9)?,
            relative: row.string(10)?,
            indexed: row.flag(11)?,
            pending: row.flag(12)?,
            revision: row.n(14)?,
            hidden: individual || show.hidden,
            individual,
            version,
            managed: row.string(17)?,
            created: row.string(18)?,
            updated: row.string(19)?,
        })
    }

    pub fn current(&self, show: &Series) -> R<domain::Current> {
        let name = self.relative.rsplit('/').next().ok_or(Fault("relative"))?;
        let parsed = domain::parse(name).ok();
        let version = if self.version > 0 {
            Some(self.version)
        } else {
            parsed.as_ref().map(|p| p.version)
        };
        let mut item: domain::Current = serde_json::from_value(
            json!({"season":show.season,"number":self.number,"stableKey":format!("{}|{}",if self.local{&self.source}else{&self.torrent},self.relative),"name":name,"fileId":key(&self.identity),"metadataKnown":!self.local,"repack":parsed.as_ref().is_some_and(|p|p.repack)}),
        )?;
        item.version = version;
        Ok(item)
    }
}
/// Page within one read transaction. Both statements seek on the first column
/// (rowid), so the materialized WinSQLite rows are bounded even for long shows.
fn pages(db: &Db, query: &str, mut visit: impl FnMut(&Row) -> R<()>) -> R<()> {
    let mut start = i64::MIN;
    loop {
        let rows = db.rows(query, sql![start, PAGE_SIZE])?;
        for row in &rows {
            visit(row)?;
        }
        if rows.len() < PAGE_SIZE as usize {
            return Ok(());
        }
        let last = rows.last().ok_or(Fault("catalog_incomplete"))?.n(0)?;
        let Some(next) = last.checked_add(1) else {
            return Ok(());
        };
        start = next;
    }
}

impl Session {
    pub fn library(&self) -> R<Vec<Series>> {
        self.db.transaction(false, || self.library_snapshot())
    }

    /// The caller holds a read transaction so all tables describe one revision.
    pub(super) fn library_snapshot(&self) -> R<Vec<Series>> {
        let rows = self.db.rows(SHOWS, sql![MAX_SHOWS + 1])?;
        require(rows.len() <= MAX_SHOWS as usize, "too_many")?;
        let mut shows = Vec::with_capacity(rows.len());
        let mut by_id = BTreeMap::new();
        let mut folders = BTreeSet::new();
        for row in rows {
            let show = Series::from_row(&row)?;
            require(
                normal(&show.folder)
                    && folders.insert(show.folder.to_lowercase())
                    && (!show.archived || !show.enabled)
                    && by_id.insert(show.id.clone(), shows.len()).is_none(),
                "folder_conflict",
            )?;
            shows.push(show);
        }
        let index = |row: &Row| {
            by_id
                .get(row.s(1)?)
                .copied()
                .ok_or(Fault("catalog_incomplete"))
        };
        pages(&self.db, ALIASES, |row| {
            shows[index(row)?].aliases.push(row.string(2)?);
            Ok(())
        })?;
        for show in &mut shows {
            show.aliases.sort_unstable();
        }
        let mut targets = BTreeSet::new();
        pages(&self.db, PLACEMENTS, |row| {
            let show = &mut shows[index(row)?];
            let p = Placement::from_row(row, show, &self.cfg)?;
            require(targets.insert(path_key(&p.target)), "target_scope")?;
            require(
                p.number > 0 && show.episodes.insert(p.number, p).is_none(),
                "duplicate_episode",
            )
        })?;
        require(
            self.db.count("SELECT count(*) FROM placements", &[])? == targets.len() as i64,
            "catalog_incomplete",
        )?;
        Ok(shows)
    }
}

const SHOWS: &str = "SELECT show_id,folder,romaji_title,season,coalesce(bangumi_id,0),enabled,
 episode_offset,cumulative_start,coalesce(group_name,''),lifecycle,spec_json,note,revision,
 coalesce((SELECT hidden FROM visibility_intents v WHERE scope='show' AND v.show_id=s.show_id),0)
 FROM shows s ORDER BY source_order,show_id LIMIT ?1";
const ALIASES: &str = "SELECT rowid,show_id,alias FROM show_aliases
 WHERE rowid>=?1 ORDER BY rowid LIMIT ?2";
const PLACEMENTS: &str = "SELECT p.rowid,p.show_id,p.season,
 p.number,p.current_source_id,p.target_path,p.file_id,r.size_bytes,r.source_kind,coalesce(r.torrent_hash,''),r.relative_path,p.index_state='indexed',
 p.nfo_state='pending' AND coalesce(m.state,'')<>'clean',
 r.show_id=p.show_id AND r.season=p.season AND r.number=p.number AND r.kind=p.kind AND r.file_id=p.file_id AND r.volume_serial=p.volume_serial AND substr(p.file_id,1,8)=p.volume_serial AND p.conflict=0 AND r.source_kind IN ('qb','local_archive') AND p.link_state IN ('linked','unlinked') AND
 (SELECT count(*) FROM episode_sources w WHERE (w.show_id,w.season,w.number,w.kind)=(p.show_id,p.season,p.number,p.kind) AND w.relation='winner')=1 AND EXISTS(SELECT 1 FROM episode_sources w WHERE (w.show_id,w.season,w.number,w.kind)=(p.show_id,p.season,p.number,p.kind) AND w.relation='winner' AND w.source_id=p.current_source_id),
 p.revision,coalesce(v.hidden,0),r.parse_json,coalesce(m.managed_hash,p.nfo_managed_hash,''),p.created_at,p.updated_at
 FROM placements p JOIN releases r ON r.source_id=p.current_source_id JOIN episodes e ON (e.show_id,e.season,e.number,e.kind)=(p.show_id,p.season,p.number,p.kind)
 LEFT JOIN metadata m ON (m.show_id,m.season,m.number,m.kind)=(p.show_id,p.season,p.number,p.kind) AND m.target_type='episode'
 LEFT JOIN visibility_intents v ON v.scope='episode' AND (v.show_id,v.season,v.number,v.kind)=(p.show_id,p.season,p.number,p.kind)
 WHERE p.rowid>=?1 AND p.kind='main' ORDER BY p.rowid LIMIT ?2";
