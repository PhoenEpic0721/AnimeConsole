//! Collect independent read-only evidence for a single pending episode.
use crate::{
    catalog_path,
    metadata::{self, Episode},
    nfo_action::Plan,
    nfo_catalog::{self, Claim, Key},
    nfo_write::{self, Scope, Witness},
    ntfs::{self, require},
    site_read::{self, Config},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::File,
    io,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
pub(super) struct Torrent {
    hash: String,
    save_path: PathBuf,
    progress: f64,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Download {
    name: String,
    index: u64,
    size: u64,
    priority: u32,
    progress: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    items: Vec<Item>,
    total_record_count: usize,
    start_index: usize,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    id: String,
    path: PathBuf,
    #[serde(rename = "Type")]
    kind: String,
    parent_index_number: Option<u32>,
    index_number: Option<u32>,
    index_number_end: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub key: Key,
    pub read_only: bool,
    pub catalog_stable: bool,
    pub qb_selected_and_complete: bool,
    pub jellyfin_path_and_episode_match: bool,
    pub source_and_target_identity_match: bool,
    pub series_nfo_subject_matches: bool,
    pub episode_sidecar_absent: bool,
    pub bangumi_episode_metadata_available: bool,
    pub rendered_nfo_sha256: String,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn ordinary(p: &Path) -> bool {
    nfo_write::valid_path(p) && p.to_str().is_some()
}

pub(super) fn download(
    claim: &Claim,
    downloads_root: &Path,
    torrents: Vec<Torrent>,
    files: Vec<Download>,
) -> io::Result<(Torrent, Download, PathBuf)> {
    let [torrent]: [Torrent; 1] = torrents
        .try_into()
        .map_err(|_| io::Error::other("expected one current qB torrent"))?;
    require(
        torrent.hash == claim.torrent_hash && torrent.progress == 1.0,
        "qB torrent identity or completion mismatch",
    )?;
    let save: PathBuf = torrent.save_path.components().collect();
    let raw = torrent
        .save_path
        .to_str()
        .ok_or_else(|| io::Error::other("invalid qB save path"))?;
    require(
        ordinary(&save)
            && (Some(raw) == save.to_str() || Some(raw.trim_end_matches('\\')) == save.to_str()),
        "invalid qB save path",
    )?;
    let show_dir = downloads_root.join(&claim.folder);
    require(
        save.starts_with(&show_dir),
        "qB save path outside show directory",
    )?;
    let mut names = BTreeSet::new();
    let mut indices = BTreeSet::new();
    let mut selected = None;
    for file in files {
        require(
            names.insert(file.name.replace('\\', "/")) && indices.insert(file.index),
            "ambiguous qB file list",
        )?;
        if file.name.replace('\\', "/") == claim.relative {
            require(
                file.priority > 0 && file.progress == 1.0 && file.size == claim.media.bytes,
                "qB file is not selected, complete and the recorded size",
            )?;
            selected = Some(file);
        }
    }
    let file = selected.ok_or_else(|| io::Error::other("qB file not found"))?;
    let source = claim.relative.split('/').fold(save, |p, name| p.join(name));
    require(
        ordinary(&source) && source.starts_with(&show_dir),
        "invalid qB file path",
    )?;
    Ok((torrent, file, source))
}

fn jellyfin(claim: &Claim, config: &Config) -> io::Result<Item> {
    let mut selected = None;
    let mut ids = BTreeSet::new();
    for lib in &config.jellyfin_library_ids {
        let mut next = 0;
        let mut previous_total = None;
        loop {
            let page: Page = config.jellyfin_episodes(lib, next)?;
            let total = page.total_record_count;
            let n = page.items.len();
            require(
                page.start_index == next
                    && total <= 5_000
                    && n <= 100
                    && next + n <= total
                    && previous_total.is_none_or(|v| v == total),
                "unstable or incomplete Jellyfin page",
            )?;
            for item in page.items {
                require(
                    site_read::valid_id(&item.id)
                        && ids.insert(item.id.clone())
                        && item.kind == "Episode",
                    "unexpected Jellyfin item identity",
                )?;
                let string = item
                    .path
                    .to_str()
                    .ok_or_else(|| io::Error::other("invalid Jellyfin path"))?;
                let normalized = string.replace('/', "\\");
                if normalized.eq_ignore_ascii_case(claim.target.to_str().unwrap_or_default()) {
                    require(
                        selected.is_none()
                            && item.parent_index_number == Some(claim.key.season)
                            && item.index_number == Some(claim.key.episode)
                            && item.index_number_end.is_none_or(|n| n == claim.key.episode),
                        "ambiguous or conflicting Jellyfin episode",
                    )?;
                    selected = Some(item);
                }
            }
            next += n;
            if next == total {
                break;
            }
            require(n > 0, "Jellyfin pagination stopped early")?;
            previous_total = Some(total);
        }
    }
    selected.ok_or_else(|| io::Error::other("episode not found in configured Jellyfin libraries"))
}

pub(super) fn pin(paths: &[&Path]) -> io::Result<Vec<File>> {
    let mut dirs = BTreeSet::new();
    for path in paths {
        dirs.extend(path.ancestors());
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|p| p.components().count());
    dirs.into_iter()
        .map(|p| {
            let handle = ntfs::pin_dir(p)?;
            require(
                std::fs::canonicalize(p)?
                    .to_str()
                    .and_then(|s| s.strip_prefix(r"\\?\"))
                    == p.to_str(),
                "noncanonical media directory",
            )?;
            Ok(handle)
        })
        .collect()
}

/// Opt-in field diagnostic. Reads configured service APIs and metadata only.
/// Neither a plan nor an authorization token is exported.
pub fn probe_pending_nfo(key: Key) -> io::Result<Report> {
    let catalog_err = |_| io::Error::other("could not read bound P5 catalog");
    let catalog = catalog_path().map_err(catalog_err)?;
    let data = catalog
        .parent()
        .ok_or_else(|| io::Error::other("missing P5 catalog directory"))?;
    let config = site_read::read_config(data)?;
    let claim = nfo_catalog::read_at(&catalog, key)
        .map_err(catalog_err)?
        .ok_or_else(|| io::Error::other("no eligible pending episode in P5 catalog"))?;
    let folder = config.library_root.join(&claim.folder);
    require(
        ordinary(&config.library_root)
            && ordinary(&config.downloads_root)
            && claim.target.parent() == Some(&folder),
        "target differs from configured media scope",
    )?;
    let torrents = config.qb_torrents(&claim.torrent_hash)?;
    let files = config.qb_files(&claim.torrent_hash)?;
    let (torrent, item, source) = download(&claim, &config.downloads_root, torrents, files)?;
    let jellyfin = jellyfin(&claim, &config)?;
    let bgm = metadata::read_bangumi(key.subject).map_err(io::Error::other)?;
    let episode = bgm
        .get(&key.episode)
        .filter(|e| matches!(e, Episode::Available(_)))
        .ok_or_else(|| io::Error::other("Bangumi title unavailable for selected episode"))?;
    let _dirs = pin(&[
        &folder,
        source
            .parent()
            .ok_or_else(|| io::Error::other("missing source directory"))?,
    ])?;
    let source_file = ntfs::open(&source, false, 3)?;
    let target_file = ntfs::open(&claim.target, false, 3)?;
    let source_info = ntfs::info(&source_file)?;
    let target_info = ntfs::info(&target_file)?;
    require(
        source_info == target_info && target_info.0 == claim.media && target_info.1 >= 2,
        "current NTFS source and target do not match recorded identity",
    )?;
    let series = folder.join("tvshow.nfo");
    let series_handle = ntfs::open(&series, false, 1)?;
    let (series_identity, links) = ntfs::info(&series_handle)?;
    let series_bytes = ntfs::read(&series_handle)?;
    require(
        links == 1 && crate::series_nfo::matches(&series_bytes, key.subject),
        "series NFO does not identify expected subject",
    )?;
    require(
        ntfs::absent(&claim.target.with_extension("nfo"))?,
        "episode sidecar already exists",
    )?;
    require(
        nfo_catalog::read_at(&catalog, key)
            .map_err(catalog_err)?
            .as_ref()
            == Some(&claim)
            && site_read::read_config(data)? == config
            && catalog_path().map_err(catalog_err)? == catalog,
        "P5 binding, configuration or catalog changed during probe",
    )?;
    let binding = digest(&serde_json::to_vec(&(
        "ac02-field-read-v1",
        &claim,
        &torrent,
        &item,
        &jellyfin,
    ))?);
    // This is an in-memory rendering check. It never acquires a writer or creates a journal.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs();
    let plan = Plan::prepare(
        Scope {
            data: data.to_owned(),
            library: config.library_root,
            downloads: config.downloads_root,
            journal: data.join("ac02-nfo-journal"),
        },
        Witness {
            operation: String::new(),
            subject: key.subject,
            season: key.season,
            episode: key.episode,
            target: claim.target,
            source,
            series,
            video: claim.media,
            series_identity,
            series_sha256: digest(&series_bytes),
        },
        binding,
        episode,
        now,
        now + 60,
    )?;
    Ok(Report {
        key,
        read_only: true,
        catalog_stable: true,
        qb_selected_and_complete: true,
        jellyfin_path_and_episode_match: true,
        source_and_target_identity_match: true,
        series_nfo_subject_matches: true,
        episode_sidecar_absent: true,
        bangumi_episode_metadata_available: true,
        rendered_nfo_sha256: plan.nfo_sha256,
    })
}
