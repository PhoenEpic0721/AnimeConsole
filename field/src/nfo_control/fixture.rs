//! Synthetic SQLite, qB, Bangumi and NTFS evidence. All names are fixed under
//! the build workspace. The only user-supplied locator is an opaque lab ID.
use super::{Http, Selection, Source, Target, digest, loopback, single};
use crate::{
    BUILD, metadata,
    nfo_catalog::{self, Key},
    nfo_probe,
    nfo_write::{Scope, Witness},
    ntfs::{self, absent, create, require},
    sqlite::{
        Connection,
        Value::{Int, Text},
    },
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const KEY: Key = Key {
    subject: 123,
    season: 1,
    episode: 9,
};
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
pub(super) const ITEM: &str = "33333333333333333333333333333333";
const VIDEO: &[u8] = b"AC02 isolated media sample";
const SERIES: &[u8] = br#"<tvshow><uniqueid type="Bangumi">123</uniqueid></tvshow>"#;
const MODES: &[&str] = &[
    "normal",
    "queued",
    "lost",
    "interrupt",
    "matching",
    "site",
    "partial",
    "partial-interrupt",
    "fill-stuck",
    "restore-stuck",
    "restore-ignored",
    "provider-drift",
    "restore-drift",
    "restore-null",
    "restore-unreadable",
];

pub(super) struct Lab {
    pub id: String,
    pub root: PathBuf,
    pub mode: String,
    _pins: Vec<File>,
    _exclusive: File,
}

fn scope(root: &Path) -> Scope {
    Scope {
        data: root.join("data"),
        library: root.join("library"),
        downloads: root.join("downloads"),
        journal: root.join(r"data\journal"),
    }
}

fn base() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(r".local\nfo-lab")
}

fn seed(data: &Path, target: &Path) -> io::Result<()> {
    let (video, _) = ntfs::info(&ntfs::open(target, false, 1)?)?;
    let serial = format!("{:08X}", video.volume);
    let id = format!("{serial}:{:x}", video.index);
    let path = data.join("state.db");
    create(&path, &[])?;
    let db = Connection::open(&path, true).map_err(io::Error::other)?;
    let exec = |sql, args: &[_]| db.exec(sql, args).map_err(io::Error::other);
    exec("PRAGMA user_version=2", &[])?;
    exec("PRAGMA application_id=0x41434f31", &[])?;
    exec(
        "CREATE TABLE runs AS SELECT 'scheduled' trigger_kind,0 is_dry_run,'terminal' ended_at,?1 build_id",
        &[Text(BUILD.into())],
    )?;
    exec(
        "CREATE TABLE shows AS SELECT 'show' show_id,'Clouds' folder,123 bangumi_id,1 season,1 enabled,'active' lifecycle,2 revision",
        &[],
    )?;
    exec(
        "CREATE TABLE placements AS SELECT 'show' show_id,1 season,9 number,'main' kind,'src' current_source_id,?1 target_path,?2 volume_serial,?3 file_id,'linked' link_state,'indexed' index_state,'pending' nfo_state,0 conflict,CAST(NULL AS TEXT) nfo_managed_hash,3 revision",
        &[
            Text(target.to_str().unwrap().into()),
            Text(serial),
            Text(id),
        ],
    )?;
    exec(
        "CREATE TABLE episodes AS SELECT show_id,season,number,kind,'known' status FROM placements",
        &[],
    )?;
    exec(
        "CREATE TABLE releases AS SELECT show_id,season,number,kind,'src' source_id,?1 torrent_hash,'source.mkv' relative_path,volume_serial,file_id,?2 size_bytes,3 revision,'qb' source_kind,'parsed' parse_status,'completed' availability FROM placements",
        &[Text(HASH.into()), Int(video.bytes as i64)],
    )?;
    exec(
        "CREATE TABLE episode_sources AS SELECT show_id,season,number,kind,'src' source_id,'winner' relation FROM placements",
        &[],
    )?;
    exec(
        "CREATE TABLE metadata AS SELECT show_id,season,number,kind,'episode' target_type FROM placements WHERE 0",
        &[],
    )?;
    Ok(())
}

impl Lab {
    pub fn new(mode: &str) -> io::Result<Self> {
        require(MODES.contains(&mode), "unknown fixture mode")?;
        let base = base();
        let _parents = nfo_probe::pin(&[base.parent().unwrap()])?;
        if absent(&base)? {
            match fs::create_dir(&base) {
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                _ => (),
            }
        }
        let _base = ntfs::pin_dir(&base)?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let id = digest(&(
            stamp,
            std::process::id(),
            format!("{:?}", std::thread::current().id()),
        ))?[..24]
            .to_owned();
        let root = base.join(&id);
        fs::create_dir(&root)?;
        let scope = scope(&root);
        let mut dirs = vec![ntfs::pin_dir(&root)?];
        for d in [
            &scope.data,
            &scope.journal,
            &scope.library,
            &scope.downloads,
            &scope.library.join("Clouds"),
            &scope.downloads.join("Clouds"),
        ] {
            fs::create_dir(d)?;
            dirs.push(ntfs::pin_dir(d)?);
        }
        let source = scope.downloads.join(r"Clouds\source.mkv");
        let target = scope.library.join(r"Clouds\S01E09.mkv");
        create(&source, VIDEO)?;
        fs::hard_link(&source, &target)?;
        create(&scope.library.join(r"Clouds\tvshow.nfo"), SERIES)?;
        seed(&scope.data, &target)?;
        create(
            &root.join("qb.json"),
            &serde_json::to_vec(&json!([
                [{"hash": HASH, "save_path":scope.downloads.join("Clouds"), "progress":1.0}],
                [{"name":"source.mkv", "index":0, "priority":1, "progress":1.0, "size":VIDEO.len()}]
            ]))?,
        )?;
        create(
            &root.join("bangumi.json"),
            &serde_json::to_vec(&json!([
                {"total":2, "offset":0,"limit":100,"data":[
                    {"type":0,"id":456,"subject_id":123,"ep":9,"name_cn":"云与海 & 星光","desc":"第九话","airdate":"2026-12-26"},
                    {"type":0,"id":457,"subject_id":123,"ep":11,"name":""}]}
            ]))?,
        )?;
        create(&root.join("fixture.mode"), mode.as_bytes())?;
        create(&root.join("session.lock"), id.as_bytes())?;
        Self::open(&id)
    }

    pub fn open(id: &str) -> io::Result<Self> {
        require(
            id.len() == 24 && id.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')),
            "invalid lab session",
        )?;
        let root = base().join(id);
        let scope = scope(&root);
        let pins = nfo_probe::pin(&[
            &scope.journal,
            &scope.library.join("Clouds"),
            &scope.downloads.join("Clouds"),
        ])?;
        let exclusive = ntfs::open(&root.join("session.lock"), false, 0)?;
        require(
            ntfs::info(&exclusive)?.1 == 1 && ntfs::read(&exclusive)? == id.as_bytes(),
            "invalid session lock",
        )?;
        let mode =
            String::from_utf8(single(&root.join("fixture.mode"))?).map_err(io::Error::other)?;
        require(MODES.contains(&mode.as_str()), "invalid fixture mode")?;
        Ok(Self {
            id: id.into(),
            root,
            mode,
            _pins: pins,
            _exclusive: exclusive,
        })
    }

    pub fn video(&self) -> PathBuf {
        self.root.join(r"library\Clouds\S01E09.mkv")
    }

    pub fn site_shape(&self) -> bool {
        !matches!(
            self.mode.as_str(),
            "normal" | "queued" | "lost" | "interrupt" | "matching"
        )
    }
}

impl Source for Lab {
    fn select(&self) -> io::Result<Selection> {
        let scope = scope(&self.root);
        let db = scope.data.join("state.db");
        let db_pin = ntfs::open(&db, false, 3)?;
        require(ntfs::info(&db_pin)?.1 == 1, "unexpected catalog alias")?;
        for ext in ["db-wal", "db-shm", "db-journal"] {
            require(
                absent(&db.with_extension(ext))?,
                "unexpected SQLite companion",
            )?;
        }
        let claim = nfo_catalog::read_at(&db, KEY)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("no eligible catalog row"))?;
        require(
            claim.target.as_os_str() == self.video().as_os_str()
                && claim.folder == Path::new("Clouds"),
            "unexpected fixture target",
        )?;
        let (torrents, files) = serde_json::from_slice(&single(&self.root.join("qb.json"))?)?;
        let (torrent, download, source) =
            nfo_probe::download(&claim, &scope.downloads, torrents, files)?;
        require(
            source == scope.downloads.join(r"Clouds\source.mkv"),
            "unexpected fixture download",
        )?;
        let series = scope.library.join(r"Clouds\tvshow.nfo");
        let series_handle = ntfs::open(&series, false, 1)?;
        let (series_identity, links) = ntfs::info(&series_handle)?;
        let bytes = ntfs::read(&series_handle)?;
        require(
            links == 1 && bytes == SERIES && crate::series_nfo::matches(&bytes, KEY.subject),
            "series changed",
        )?;
        for file in [&claim.target, &source] {
            let f = ntfs::open(file, false, 1)?;
            require(
                ntfs::info(&f)? == (claim.media, 2) && ntfs::read(&f)? == VIDEO,
                "video changed",
            )?;
        }
        let pages = serde_json::from_slice(&single(&self.root.join("bangumi.json"))?)?;
        let episode = metadata::episodes(KEY.subject, pages)
            .map_err(|_| io::Error::other("invalid metadata"))?
            .remove(&KEY.episode)
            .ok_or_else(|| io::Error::other("missing episode"))?;
        let source_digest = digest(&(&claim, &torrent, &download, &self.mode))?;
        let witness = Witness {
            operation: String::new(),
            subject: KEY.subject,
            season: KEY.season,
            episode: KEY.episode,
            source,
            target: claim.target,
            video: claim.media,
            series,
            series_identity,
            series_sha256: format!("{:x}", Sha256::digest(bytes)),
        };
        let target = Target {
            user: "1".repeat(32),
            library: "2".repeat(32),
            item: ITEM.into(),
        };
        Ok(Selection {
            scope,
            witness,
            source_digest,
            episode,
            target,
        })
    }
}

impl Http for Lab {
    fn get(&self, path: &str) -> io::Result<Vec<u8>> {
        loopback::exchange(self, path, false)
    }
    fn post_once(&self, path: &str) -> io::Result<()> {
        loopback::exchange(self, path, true).map(drop)
    }
}
