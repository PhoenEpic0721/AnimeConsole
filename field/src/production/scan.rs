//! Rebuild service and NTFS evidence on every pass. The UI only sees summary data.
use super::*;
use super::{
    inspect::{rule_match, verify_link},
    library::*,
    services::*,
};
use crate::{metadata::Episode, nfo::FileIdentity};
use anime_domain::{self as domain, Action};
#[derive(Debug, Serialize, Deserialize, Clone)]
pub(super) struct Source {
    pub torrent: Torrent,
    pub file: Piece,
    pub identity: FileIdentity,
    pub id: String,
    pub version: u32,
    pub repack: bool,
}
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum Change {
    Link {
        number: u32,
        target: PathBuf,
        source: Box<Source>,
        previous: Option<Box<Placement>>,
    },
    Fill {
        number: u32,
        source: PathBuf,
        media: FileIdentity,
        content: String,
        old: Json,
        expected: Json,
        item: Option<Box<Item>>,
        preserve_date: bool,
    },
    Index {
        number: u32,
        source: String,
        item_id: String,
    },
    Refresh {
        number: u32,
        series_id: Option<String>,
    },
}
impl Change {
    pub fn number(&self) -> u32 {
        match self {
            Self::Link { number, .. }
            | Self::Fill { number, .. }
            | Self::Index { number, .. }
            | Self::Refresh { number, .. } => *number,
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::Link { previous: None, .. } => "link",
            Self::Link { .. } => "upgrade",
            Self::Fill { .. } => "fill",
            Self::Index { .. } => "index",
            Self::Refresh { .. } => "refresh",
        }
    }
}
#[derive(Default)]
pub(super) struct Batch {
    pub shows: Vec<Series>,
    pub actions: Vec<(usize, Change)>,
    pub tally: BTreeMap<String, usize>,
    pub issues: Vec<Json>,
    pub observations: Vec<Json>,
}
impl Batch {
    pub fn count(&mut self, code: &str) {
        *self.tally.entry(code.to_owned()).or_default() += 1;
    }
    pub fn issue(&mut self, s: &Series, n: u32, code: &str) {
        self.issues
            .push(json!({"showId":s.id,"number":n,"code":code}));
    }
    fn add(&mut self, idx: usize, change: Change) {
        self.actions.push((idx, change));
    }
    pub fn summary(&self, detail: bool) -> Json {
        let mut result = json!({
            "ok": self.issues.is_empty(), "readOnly": true, "shows": self.shows.len(),
            "counts": self.tally, "actions": self.actions.len(), "issues": self.issues,
            "observed": self.observations.len(),
        });
        if detail {
            result["changes"] = self
                .actions
                .iter()
                .map(|(i, a)| {
                    json!({
                        "showId": self.shows[*i].id, "number": a.number(), "kind": a.name(),
                        "digest": hash(serde_json::to_vec(a).unwrap_or_default()),
                    })
                })
                .collect();
            result["observations"] = json!(self.observations);
        }
        result
    }
}
struct Online {
    torrents: Vec<Torrent>,
    index: Index,
    rules: Rules,
    feeds: Json,
}
pub(super) fn scan(ctx: &Session, scope: Option<&str>) -> R<Batch> {
    let shows = ctx.library()?;
    if let Some(id) = scope {
        require(
            shows
                .iter()
                .any(|s| s.id == id && s.enabled && !s.archived && !s.hidden),
            "inactive",
        )?;
    }
    let cfg = &ctx.cfg;
    let online = Online {
        torrents: cfg.torrents()?,
        index: cfg.index()?,
        rules: cfg.rules()?,
        feeds: cfg.feeds()?,
    };
    let mut batch = Batch::default();
    for (i, s) in shows.iter().enumerate() {
        if scope.is_some_and(|id| id != s.id) {
            continue;
        }
        if s.archived || s.hidden || !s.enabled {
            batch.count("inactive");
            continue;
        }
        let mark = batch.actions.len();
        if let Err(e) = inspect_show(ctx, &online, i, s, &mut batch) {
            batch.actions.truncate(mark);
            batch.issue(s, 0, e.0);
        }
    }
    // A late ownership or index failure invalidates every proposed action for
    // that show. Only count the actions retained in the preview.
    for (_, change) in &batch.actions {
        *batch.tally.entry(change.name().into()).or_default() += 1;
    }
    batch.shows = shows;
    Ok(batch)
}
fn inspect_show(ctx: &Session, live: &Online, i: usize, s: &Series, b: &mut Batch) -> R<()> {
    let cfg = &ctx.cfg;
    let dir = s.dir(cfg);
    let exists = !ntfs::absent(&dir)?;
    let _pins = if exists { pins(&dir)? } else { vec![] };
    let series_exists = exists && !ntfs::absent(&dir.join("tvshow.nfo"))?;
    if series_exists {
        s.check_series(cfg)?;
    } else {
        require(s.episodes.is_empty(), "series_owner")?;
    }
    require(s.subject > 0 && s.season > 0, "metadata_unbound")?;
    for row in ctx.db.rows("SELECT rule_name,feed_ref,enabled,extra_json FROM subscriptions WHERE show_id=? AND status IN ('enabled','disabled','paused')",sql![&s.id])?{
  let r=live.rules.get(row.s(0)?).ok_or(Fault("rule_missing"))?;
  rule_match(cfg,s,r,row.s(1)?,&row.json(3)?,row.flag(2)?)?;
  require(feed_present(&live.feeds,row.s(1)?),"feed_missing")?;b.count("rules");
 }
    let mut candidates = vec![];
    let mut sources = BTreeMap::new();
    for t in live.torrents.iter().filter(|t| t.belongs(s, cfg)) {
        require(crate::nfo_write::valid_path(&t.save_path), "source_path")?;
        if !t.ready() {
            if matches!(t.state.as_str(), "missingFiles" | "error" | "unknown") {
                b.issue(s, 0, "invalid_download");
            } else {
                b.count("downloading");
            }
            continue;
        }
        let title = domain::parse(&t.name).map_err(|_| Fault("parse"))?;
        for f in cfg.pieces(t)? {
            if f.priority == 0 || f.size == 0 || f.progress != 1. {
                b.count("unselected");
                continue;
            }
            let name = f.name.rsplit('/').next().ok_or(Fault("relative"))?;
            let release = domain::parse(name).map_err(|_| Fault("parse"))?;
            if !release.is_video || release.is_sidecar {
                b.count("sidecar_preserved");
                continue;
            }
            let single = title.ok && title.episode.is_some() && !title.is_batch && !title.is_range;
            require(
                !single
                    || (title.episode == release.episode
                        && title.season.is_none_or(|n| n == s.season)
                        && (title.version == 0
                            || release.version == 0
                            || title.version == release.version)),
                "title_file_mismatch",
            )?;
            let path = t.file(&f)?;
            let _parents = pins(path.parent().ok_or(Fault("path"))?)?;
            let file = ntfs::open(&path, false, 3)?;
            let identity = ntfs::info(&file)?.0;
            require(identity.bytes == f.size as u64, "source_size")?;
            let stable = format!("{}|{}", t.hash, f.name);
            let existing=ctx.db.rows("SELECT source_id,coalesce(show_id,''),coalesce(file_id,''),coalesce(size_bytes,0) FROM releases WHERE source_kind='qb' AND torrent_hash=? AND relative_path=?",sql![&t.hash,&f.name])?;
            let id = match existing.as_slice() {
                [] => format!("src_{}", &hash(&stable)[..32]),
                [row] => {
                    require(
                        (row.s(1)?.is_empty() || row.s(1)? == s.id)
                            && (row.s(2)?.is_empty()
                                || (row.s(2)? == key(&identity) && row.n(3)? == f.size)),
                        "source_identity",
                    )?;
                    row.string(0)?
                }
                _ => return Err(Fault("source_duplicate")),
            };
            let mut cand = domain::Candidate::sample(id.clone(), name.into());
            cand.relative_path = Some(f.name.clone());
            cand.torrent_hash = Some(t.hash.clone());
            cand.file_id = Some(key(&identity));
            cand.progress = Some(f.progress);
            cand.version_override = (single && title.version > 0).then_some(title.version);
            let version = cand.version_override.unwrap_or(release.version);
            sources.insert(
                stable,
                Source {
                    torrent: t.clone(),
                    file: f,
                    identity,
                    id,
                    version,
                    repack: release.repack,
                },
            );
            candidates.push(cand);
            b.count("candidates");
        }
    }
    let request = domain::PlanRequest {
        show_id: s.id.clone(),
        context: s.context(),
        candidates,
        current: s
            .episodes
            .values()
            .map(|p| p.current(s))
            .collect::<R<_>>()?,
        prefs: Default::default(),
        spec: s.intent()?,
        nfo_observations: None,
    };
    let preview = domain::plan(&request).map_err(|_| Fault("plan"))?;
    for u in preview.unassigned {
        b.count(u.reason_code);
        if u.action == Action::Pending {
            b.issue(s, 0, u.reason_code);
        }
    }
    let mut changing = BTreeSet::new();
    for ep in preview.episodes {
        let n = u32::try_from(ep.number).map_err(|_| Fault("episode"))?;
        let previous = s.episodes.get(&n);
        if previous.is_some_and(|p| p.hidden) {
            continue;
        }
        b.count(ep.reason_code);
        if ep.action == Action::Pending {
            b.issue(s, n, ep.reason_code);
            continue;
        }
        if !matches!(ep.action, Action::Create | Action::Replace) {
            continue;
        }
        let source = sources
            .get(ep.candidate_key.as_deref().ok_or(Fault("winner"))?)
            .ok_or(Fault("winner"))?;
        let computed = ep.target_name.ok_or(Fault("target"))?;
        let parsed = domain::parse(
            source
                .file
                .name
                .rsplit('/')
                .next()
                .ok_or(Fault("relative"))?,
        )
        .map_err(|_| Fault("parse"))?;
        let resolved = domain::resolve(&parsed, &s.context(), None, None);
        require(
            n > 0
                && ep.season == s.season
                && resolved.ok
                && resolved.number == Some(i64::from(n))
                && resolved.season == s.season
                && !ep.extension_assumed
                && normal(&computed)
                && (ep.action == Action::Replace) == previous.is_some(),
            "unsafe_plan",
        )?;
        let target = if let Some(p) = previous {
            require(
                !p.local
                    && p.identity != source.identity
                    && p.target.extension() == Path::new(&computed).extension(),
                "upgrade_review",
            )?;
            p.target.clone()
        } else {
            let t = dir.join(computed);
            require(
                ntfs::absent(&t)? && ntfs::absent(&t.with_extension("nfo"))?,
                "target_exists",
            )?;
            t
        };
        changing.insert(n);
        b.add(
            i,
            Change::Link {
                number: n,
                target,
                source: Box::new(source.clone()),
                previous: previous.cloned().map(Box::new),
            },
        );
    }
    let mut missing = Vec::new();
    let mut discoveries = Vec::new();
    // The Jellyfin snapshot is immutable within this pass. Resolve sibling
    // SeriesIds at most once per show, and only if an episode needs discovery.
    let mut series_ids = None;
    for p in s.episodes.values() {
        if p.hidden {
            b.count("hidden");
            continue;
        }
        let _f = checked_file(&p.target, p.identity, false)?;
        let src = if p.local {
            b.count("archive_preserved");
            None
        } else {
            let Some(candidate) = sources.get(&format!("{}|{}", p.torrent, p.relative)) else {
                b.issue(s, p.number, "source_missing");
                continue;
            };
            let path = verify_link(cfg, s, p, &candidate.torrent, &candidate.file)?;
            b.count("linked");
            Some(path)
        };
        let item = live.index.lookup(&p.target, s.season, p.number)?;
        if changing.contains(&p.number) {
            continue;
        }
        if let Some(x) = item {
            b.count("indexed");
            if !p.indexed || ctx.db.uncertain(&format!("index/{}/{}", s.id, p.number))? {
                b.add(
                    i,
                    Change::Index {
                        number: p.number,
                        source: p.source.clone(),
                        item_id: x.id.clone(),
                    },
                );
            }
        }
        let side = p.target.with_extension("nfo");
        if !ntfs::absent(&side)? {
            if !p.managed.is_empty() && !file_hash(&side).is_ok_and(|v| v == p.managed) {
                b.count("manual_nfo_preserved");
            } else {
                b.count("nfo_preserved");
            }
        } else if let Some(source) = src {
            if !p.managed.is_empty() {
                b.issue(s, p.number, "managed_missing");
                continue;
            }
            missing.push((p, source, item));
        }
        if item.is_none() {
            let ids = series_ids.get_or_insert_with(|| live.index.series_ids(s));
            if ids.len() > 1 {
                b.issue(s, p.number, "series_ambiguous");
            } else if ctx.db.uncertain(&format!("index/{}/{}", s.id, p.number))? {
                b.issue(s, p.number, "index_pending");
            } else {
                discoveries.push(Change::Refresh {
                    number: p.number,
                    series_id: ids.first().cloned(),
                });
            }
        }
    }
    if !missing.is_empty() {
        let mut catalog = Catalog::default();
        for (p, src, item) in missing {
            let episode = match catalog.resolve(s.subject, p.number, item) {
                Ok(ep) => ep,
                Err(e) => {
                    b.issue(s, p.number, e.0);
                    continue;
                }
            };
            let Episode::Available(info) = episode else {
                b.issue(s, p.number, "episode_title_pending");
                continue;
            };
            match super::sidecar::prepare(cfg, s, p, src, item, info) {
                Ok((change, observation)) => {
                    b.add(i, change);
                    b.observations.push(observation);
                }
                Err(e) => b.issue(s, p.number, e.0),
            }
        }
    }
    for change in discoveries {
        b.add(i, change);
    }
    Ok(())
}

/// Only reuse a successful lookup within one pass. Rebuilding the confirmation
/// must observe fresh service evidence instead of trusting the UI's preview.
#[derive(Default)]
pub(super) struct Catalog {
    season: Option<Result<BTreeMap<u32, Episode>, &'static str>>,
    detail: BTreeMap<(u32, u32), Episode>,
    aggregate: Option<R<Json>>,
}
pub(super) fn from_aggregate(data: &Json, subject: u32, n: u32, id: u64) -> R<Episode> {
    require(
        data["type"] == 2 && data["id"] == subject,
        "subject_mismatch",
    )?;
    let list = data["eps"]
        .as_array()
        .filter(|v| v.len() <= 5000)
        .ok_or(Fault("episodes_incomplete"))?;
    let mut matches = list
        .iter()
        .filter(|e| e["id"] == id || (e["type"] == 0 && e["sort"].as_f64() == Some(f64::from(n))));
    let mut row = matches
        .next()
        .ok_or(Fault("episode_title_pending"))?
        .clone();
    require(
        matches.next().is_none()
            && row["id"] == id
            && row["type"] == 0
            && row["sort"].as_f64() == Some(f64::from(n))
            && row.get("subject_id").is_none_or(|v| *v == subject),
        "provider_mismatch",
    )?;
    row["subject_id"] = json!(subject);
    crate::metadata::bound_episode(&serde_json::to_vec(&row)?, subject.into(), n, id)
        .map_err(|_| Fault("provider_mismatch"))
}
impl Catalog {
    pub(super) fn resolve(&mut self, subject: u32, n: u32, item: Option<&Item>) -> R<&Episode> {
        if let Some(raw) = item
            .and_then(|i| i.provider_ids.as_ref())
            .and_then(|ids| ids.get("Bangumi"))
        {
            let id = raw
                .parse::<u64>()
                .ok()
                .filter(|v| *v > 0 && v.to_string() == *raw)
                .ok_or(Fault("provider_mismatch"))?;
            let aggregate = self
                .aggregate
                .get_or_insert_with(|| load_aggregate(subject));
            if let Ok(doc) = aggregate {
                match from_aggregate(doc, subject, n, id) {
                    Ok(ep) => return Ok(self.detail.entry((subject, n)).or_insert(ep)),
                    Err(Fault("episodes_incomplete" | "episode_title_pending")) => (),
                    Err(e) => return Err(e),
                }
            }
            #[cfg(not(test))]
            let body = crate::winhttp::get(
                "api.bgm.tv",
                443,
                true,
                &format!("/v0/episodes/{id}"),
                None,
                512 * 1024,
            );
            #[cfg(test)]
            let body = Err::<Vec<u8>, _>("fixture");
            if let Ok(data) = body {
                let ep = crate::metadata::bound_episode(&data, subject.into(), n, id)
                    .map_err(|_| Fault("provider_mismatch"))?;
                return Ok(self.detail.entry((subject, n)).or_insert(ep));
            }
        }
        let season = self.season.get_or_insert_with(|| {
            #[cfg(not(test))]
            {
                crate::metadata::read_bangumi(subject.into())
            }
            #[cfg(test)]
            {
                super::tests::episodes()
            }
        });
        let map = season.as_ref().map_err(|_| Fault("bangumi_failed"))?;
        map.get(&n).ok_or(Fault("episode_title_pending"))
    }
}
#[cfg(not(test))]
fn load_aggregate(subject: u32) -> R<Json> {
    let bytes = crate::winhttp::get(
        "api.bgm.tv",
        443,
        true,
        &format!("/subject/{subject}?responseGroup=large"),
        None,
        4 * 1024 * 1024,
    )
    .map_err(|_| Fault("bangumi_failed"))?;
    Ok(serde_json::from_slice(&bytes)?)
}
#[cfg(test)]
fn load_aggregate(_: u32) -> R<Json> {
    Err(Fault("fixture"))
}
