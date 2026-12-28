//! Each show has an explicit context. A batch also checks ownership across shows.
mod evidence;
use crate::{
    Context, Error, Intent, Kind, MAX_BATCH, MAX_NAME_BYTES, Parsed, Preferences, Result, Spec,
    Track, parse, parse_with_group, resolve, subtitle,
};
use evidence::Identities;
pub use evidence::{NfoObservation, NfoReport};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

fn yes() -> bool {
    true
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Candidate {
    pub show_id: Option<String>,
    pub source_id: String,
    pub name: String,
    pub relative_path: Option<String>,
    pub torrent_hash: Option<String>,
    pub file_id: Option<String>,
    pub group: Option<String>,
    pub season_hint: Option<u32>,
    pub season_episode_override: Option<i32>,
    pub version_override: Option<u32>,
    pub progress: Option<f64>,
    #[serde(default = "yes")]
    pub selected: bool,
    #[serde(default = "yes")]
    pub complete: bool,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub explicit_intent_rank: i32,
}
impl Candidate {
    pub fn sample(source_id: String, name: String) -> Self {
        Self {
            show_id: None,
            source_id,
            name,
            relative_path: None,
            torrent_hash: None,
            file_id: None,
            group: None,
            season_hint: None,
            season_episode_override: None,
            version_override: None,
            progress: None,
            selected: true,
            complete: true,
            priority: 0,
            explicit_intent_rank: 0,
        }
    }
    fn key(&self) -> Result<String> {
        let id = self
            .torrent_hash
            .as_ref()
            .map(|x| x.to_ascii_lowercase())
            .unwrap_or_else(|| self.source_id.clone());
        let rel = self
            .relative_path
            .as_deref()
            .unwrap_or(&self.name)
            .replace('\\', "/");
        if id.trim().is_empty()
            || id.contains('|')
            || id.len() > 256
            || self.source_id.trim().is_empty()
            || rel.contains('|')
            || rel.len() > MAX_NAME_BYTES
            || rel.trim().is_empty()
            || self.file_id.as_ref().is_some_and(|id| id.trim().is_empty())
            || self.progress.is_some_and(|p| !(0.0..=1.0).contains(&p))
        {
            return Err(Error("invalid_candidate"));
        }
        Ok(format!("{id}|{rel}"))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Current {
    pub show_id: Option<String>,
    pub season: u32,
    pub number: u32,
    pub stable_key: String,
    pub name: Option<String>,
    pub version: Option<u32>,
    pub target_name: Option<String>,
    pub file_id: Option<String>,
    pub subtitle_key: Option<Track>,
    #[serde(default)]
    pub spec: Spec,
    #[serde(default)]
    pub repack: bool,
    #[serde(default = "yes")]
    pub metadata_known: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanRequest {
    pub show_id: String,
    pub context: Context,
    pub candidates: Vec<Candidate>,
    #[serde(default)]
    pub current: Vec<Current>,
    pub nfo_observations: Option<Vec<NfoObservation>>,
    #[serde(default)]
    pub prefs: Preferences,
    #[serde(default)]
    pub spec: Intent,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Replace,
    KeepCurrent,
    Pending,
    Skip,
}
use Action::*;
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rejected {
    pub key: String,
    pub reason_code: &'static str,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    pub season: u32,
    pub number: i64,
    pub action: Action,
    pub reason_code: &'static str,
    pub candidate_key: Option<String>,
    pub target_name: Option<String>,
    pub ranked_eligible_keys: Vec<String>,
    pub excluded: Vec<Rejected>,
    pub previous_winners: Vec<String>,
    pub extension_assumed: bool,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unassigned {
    pub key: String,
    pub action: Action,
    pub reason_code: &'static str,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub show_id: String,
    pub episodes: Vec<Episode>,
    pub unassigned: Vec<Unassigned>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nfo: Option<NfoReport>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanBatchRequest {
    pub requests: Vec<PlanRequest>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanBatchPreview {
    pub results: Vec<Preview>,
    pub shared_target_names: Vec<String>,
    pub can_execute: bool,
}

#[derive(Ord, PartialOrd, Eq, PartialEq, Clone, Copy)]
struct Rank {
    intent: Reverse<i32>,
    priority: Reverse<i32>,
    version: Reverse<u32>,
    subtitle: Reverse<i32>,
    spec: [usize; 4],
}
struct Entry<'a> {
    key: String,
    source: &'a Candidate,
    p: Parsed,
    rank: Rank,
}
impl Entry<'_> {
    fn same(&self, cur: &Current) -> bool {
        self.key == cur.stable_key || (cur.file_id.is_some() && self.source.file_id == cur.file_id)
    }
    fn rejection(&self, req: &PlanRequest) -> Option<&'static str> {
        let c = self.source;
        let p = &self.p;
        let prefs = &req.prefs;
        if !c.selected {
            Some("not_selected_in_qb")
        } else if !c.complete || c.progress.is_some_and(|v| v < 1.0) {
            Some("incomplete_download")
        } else if !req.spec.accepts(&p.spec) {
            Some("spec_mismatch")
        } else if prefs.strict_subtitle
            && prefs.subtitle_pref.is_some()
            && prefs.subtitle_pref != p.subtitle.key
        {
            Some("subtitle_pref_excluded")
        } else if !prefs.containers.is_empty()
            && !prefs
                .containers
                .iter()
                .any(|c| Some(c) == p.spec.container.as_ref())
        {
            Some("container_excluded")
        } else {
            None
        }
    }
    fn target(&self, ctx: &Context, season: u32, number: i64) -> Option<String> {
        let title = ctx.romaji_title.trim();
        if title.is_empty() {
            return None;
        }
        let group = self
            .p
            .group
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|s| format!("[{s}] "))
            .unwrap_or_default();
        let ext = if self.p.extension.is_empty() {
            ".mkv"
        } else {
            &self.p.extension
        };
        let raw = format!("{group}{title} S{season:02}E{number:02}{ext}");
        Some(
            raw.replace(['<', '>', ':', '"', '/', '\\', '|', '?', '*'], "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        )
    }
}

fn outside_rank(current: &Current, prefs: &Preferences) -> Result<Option<Rank>> {
    let name = current.name.as_deref().unwrap_or_default();
    let parsed = parse(name)?;
    // Never infer a version from the shelf target. Missing version means preserve.
    let Some(version) = current
        .version
        .or_else(|| (parsed.version > 0).then_some(parsed.version))
    else {
        return Ok(None);
    };
    let spec = &current.spec;
    let spec = if spec.resolution.is_none() && spec.source.is_none() && spec.container.is_none() {
        &parsed.spec
    } else {
        spec
    };
    let track = current.subtitle_key.or_else(|| {
        if current.version.is_none() {
            parsed.subtitle.key
        } else {
            subtitle(name).key
        }
    });
    Ok(Some(Rank {
        intent: Reverse(0),
        priority: Reverse(0),
        version: Reverse(version),
        subtitle: Reverse(prefs.score(track)),
        spec: spec.rank(),
    }))
}

fn decide(
    req: &PlanRequest,
    season: u32,
    number: i64,
    entries: &[Entry<'_>],
    current: Option<&Current>,
) -> Result<Episode> {
    let mut eligible = Vec::new();
    let mut excluded = Vec::new();
    for e in entries {
        if let Some(reason_code) = e.rejection(req) {
            excluded.push(Rejected {
                key: e.key.clone(),
                reason_code,
            })
        } else {
            eligible.push(e)
        }
    }
    let matched = current.and_then(|cur| eligible.iter().copied().find(|e| e.same(cur)));
    eligible.sort_by_key(|e| (e.rank, !current.is_some_and(|c| e.same(c)), e.key.as_str()));
    let mut result = Episode {
        season,
        number,
        action: if current.is_some() { KeepCurrent } else { Skip },
        reason_code: if current.is_some() {
            "keep_current_no_eligible_candidate"
        } else {
            "no_eligible_candidate"
        },
        candidate_key: None,
        target_name: current.and_then(|c| c.target_name.clone()),
        ranked_eligible_keys: eligible.iter().map(|e| e.key.clone()).collect(),
        excluded,
        previous_winners: entries.iter().map(|e| e.key.clone()).collect(),
        extension_assumed: false,
    };
    // Different stable keys for one physical input are not independent versions.
    // Do not choose between their names or metadata by sorting them.
    let mut files = BTreeSet::new();
    if current.is_some_and(|cur| entries.iter().filter(|e| e.same(cur)).nth(1).is_some())
        || entries
            .iter()
            .filter_map(|e| e.source.file_id.as_deref())
            .any(|id| !files.insert(id))
    {
        result.action = Pending;
        result.reason_code = "ambiguous_file_aliases";
        result.ranked_eligible_keys.clear();
        result.target_name = None;
        return Ok(result);
    }
    let Some(&best) = eligible.first() else {
        return Ok(result);
    };
    result.extension_assumed = best.p.extension.is_empty();
    let target = best.target(&req.context, season, number);
    if target
        .as_ref()
        .is_none_or(|s| s.encode_utf16().count() > 255 || s.chars().any(char::is_control))
    {
        result.action = Pending;
        result.reason_code = "unsafe_target_name";
        result.target_name = target;
        result.previous_winners.retain(|k| k != &best.key);
        return Ok(result);
    }
    let mut winner = &best.key;
    result.target_name = target;
    if let Some(cur) = current {
        let (rank, repack, conflict) = if let Some(e) = matched {
            // An unmarked original is not evidence for v0. Preserve the shelf's
            // explicit version. Two different explicit revisions need review.
            let recorded = outside_rank(cur, &req.prefs)?;
            let mut rank = e.rank;
            let explicit = e.p.version > 0 || e.source.version_override.is_some();
            let conflict = recorded.is_some_and(|r| explicit && r.version != rank.version)
                || cur.repack != e.p.repack;
            if let Some(r) = recorded.filter(|_| !explicit) {
                rank.version = r.version;
            }
            (Some(rank), e.p.repack, conflict)
        } else {
            (outside_rank(cur, &req.prefs)?, cur.repack, false)
        };
        let (action, reason) = match rank {
            _ if best.same(cur) => (KeepCurrent, "already_current"),
            _ if !cur.metadata_known => (KeepCurrent, "keep_current_metadata_unknown"),
            _ if conflict => (KeepCurrent, "keep_current_metadata_conflict"),
            None => (KeepCurrent, "keep_current_metadata_unknown"),
            Some(r) if best.rank.version > r.version => {
                (KeepCurrent, "keep_current_higher_version")
            }
            Some(r) if best.rank.version == r.version && best.p.repack != repack => {
                (KeepCurrent, "keep_current_repack_tie")
            }
            Some(r) if best.rank >= r => (KeepCurrent, "keep_current_not_better"),
            Some(r) if best.rank.version < r.version => (Replace, "upgrade_revision"),
            Some(_) => (Replace, "upgrade_preference"),
        };
        result.action = action;
        result.reason_code = reason;
        if action == KeepCurrent {
            winner = matched
                .filter(|_| !conflict || best.same(cur))
                .map_or(&cur.stable_key, |e| &e.key);
            if cur.target_name.as_ref().is_some_and(|v| !v.is_empty()) {
                result.target_name = cur.target_name.clone()
            }
        }
    } else {
        result.action = Create;
        result.reason_code = "create_best";
    }
    result.candidate_key = Some(winner.clone());
    result.previous_winners.retain(|k| k != winner);
    Ok(result)
}

/// Exact duplicates collapse. Conflicting descriptions of one source invalidate
/// the batch instead of using scan order to break a tie.
pub fn plan(req: &PlanRequest) -> Result<Preview> {
    plan_in(req, &mut Identities::default())
}

fn plan_in(req: &PlanRequest, identities: &mut Identities) -> Result<Preview> {
    if !evidence::valid_id(&req.show_id)
        || req.candidates.len() > MAX_BATCH
        || req.current.len() > MAX_BATCH
        || req
            .nfo_observations
            .as_ref()
            .is_some_and(|v| v.len() > MAX_BATCH)
        || req.context.romaji_title.len() > MAX_NAME_BYTES
    {
        return Err(Error("invalid_batch"));
    }
    req.spec.validate()?;
    let order = &req.prefs.subtitle_order;
    if order
        .iter()
        .enumerate()
        .any(|(i, k)| order[..i].contains(k))
        || req
            .prefs
            .containers
            .iter()
            .any(|v| !crate::VIDEO.contains(&format!(".{v}").as_str()))
    {
        return Err(Error("invalid_preferences"));
    }
    let mut current = BTreeMap::new();
    for c in &req.current {
        if c.number == 0
            || c.stable_key.trim().is_empty()
            || c.file_id.as_ref().is_some_and(|s| s.trim().is_empty())
            || current.insert((c.season, i64::from(c.number)), c).is_some()
        {
            return Err(Error("invalid_current"));
        }
        identities.bind(
            &req.show_id,
            c.show_id.as_deref(),
            &c.stable_key,
            c.file_id.as_deref(),
            Some((c.season, i64::from(c.number))),
        )?;
    }
    let mut inputs = BTreeMap::new();
    for c in &req.candidates {
        if inputs.insert(c.key()?, c).is_some_and(|prev| prev != c) {
            return Err(Error("conflicting_source"));
        }
    }
    let mut groups: BTreeMap<_, Vec<Entry<'_>>> = BTreeMap::new();
    let mut unassigned = Vec::new();
    for (key, c) in inputs {
        let mut p = parse_with_group(&c.name, c.group.as_deref())?;
        if let Some(v) = c.version_override {
            p.version = v
        }
        let r = resolve(&p, &req.context, c.season_hint, c.season_episode_override);
        let reject = if p.is_sidecar {
            Some((Skip, "sidecar_rejected"))
        } else if !p.is_video {
            Some((Skip, "non_video_rejected"))
        } else if p.is_batch {
            Some((Pending, "batch_or_range"))
        } else if p.fractional.is_some() {
            Some((Pending, "fractional_episode"))
        } else if p.kind != Kind::Episode {
            Some((Skip, "non_episodic_kind"))
        } else if r.season_mismatch {
            Some((Pending, "season_mismatch"))
        } else if !r.ok || (p.episode == Some(0) && c.season_episode_override.is_none()) {
            Some((Pending, "ambiguous_episode"))
        } else {
            None
        };
        let slot = r.number.filter(|_| reject.is_none()).map(|n| (r.season, n));
        identities.bind(
            &req.show_id,
            c.show_id.as_deref(),
            &key,
            c.file_id.as_deref(),
            slot,
        )?;
        if let Some((action, reason_code)) = reject {
            unassigned.push(Unassigned {
                key,
                action,
                reason_code,
            });
            continue;
        }
        let rank = Rank {
            intent: Reverse(c.explicit_intent_rank),
            priority: Reverse(c.priority),
            version: Reverse(p.version),
            subtitle: Reverse(req.prefs.score(p.subtitle.key)),
            spec: p.spec.rank(),
        };
        let number = r.number.ok_or(Error("unresolved_number"))?;
        groups.entry((r.season, number)).or_default().push(Entry {
            key,
            source: c,
            p,
            rank,
        });
    }
    let mut episodes = Vec::with_capacity(groups.len());
    for ((season, n), entries) in groups {
        episodes.push(decide(
            req,
            season,
            n,
            &entries,
            current.get(&(season, n)).copied(),
        )?)
    }
    let nfo = req
        .nfo_observations
        .as_ref()
        .map(|rows| evidence::report(&req.show_id, rows, &episodes));
    Ok(Preview {
        show_id: req.show_id.clone(),
        episodes,
        unassigned,
        nfo,
    })
}

pub fn plan_batch(batch: &PlanBatchRequest) -> Result<PlanBatchPreview> {
    if batch.requests.is_empty() || batch.requests.len() > MAX_BATCH {
        return Err(Error("invalid_batch"));
    }
    let mut ordered = BTreeMap::new();
    let mut counts = [0; 3];
    for req in &batch.requests {
        counts[0] += req.candidates.len();
        counts[1] += req.current.len();
        counts[2] += req.nfo_observations.as_ref().map_or(0, Vec::len);
        if counts.iter().any(|&n| n > MAX_BATCH) {
            return Err(Error("invalid_batch"));
        }
        if ordered.insert(&req.show_id, req).is_some() {
            return Err(Error("duplicate_plan_show"));
        }
    }
    let mut identities = Identities::default();
    let mut results = Vec::with_capacity(ordered.len());
    let mut targets = BTreeSet::new();
    let mut shared = BTreeSet::new();
    for req in ordered.into_values() {
        let preview = plan_in(req, &mut identities)?;
        for name in preview
            .episodes
            .iter()
            .filter_map(|ep| ep.target_name.as_ref())
        {
            let key = name.to_lowercase();
            if !targets.insert(key.clone()) {
                shared.insert(key);
            }
        }
        results.push(preview);
    }
    Ok(PlanBatchPreview {
        results,
        shared_target_names: shared.into_iter().collect(),
        can_execute: false,
    })
}
