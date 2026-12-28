use super::*;
use crate::{
    Candidate, Coverage, Kind, Parsed, PlanRequest, Preferences, parse, plan, resolve, summarize,
};
use chrono::{DateTime, SecondsFormat, Utc};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct RssItem {
    pub item_id: Option<String>,
    pub guid: Option<String>,
    pub source_id: Option<String>,
    pub feed_url: Option<String>,
    pub show_id: Option<String>,
    pub title: String,
    pub published_at: Option<String>,
    pub size_bytes: Option<u64>,
}

fn date(raw: &str) -> Option<String> {
    let t = DateTime::parse_from_rfc3339(raw)
        .or_else(|_| DateTime::parse_from_rfc2822(raw))
        .ok()?
        .with_timezone(&Utc);
    let precision = if t.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    Some(t.to_rfc3339_opts(precision, true))
}

pub(super) struct Snapshot {
    pub items: Vec<(String, RssItem)>,
    pub known: bool,
    pub hash: String,
    pub missing_titles: usize,
    pub possibly_truncated: bool,
    pub samples_hash: Option<String>,
}

impl Snapshot {
    pub fn new(req: &SubscriptionRequest) -> Result<Self> {
        let i = &req.intent;
        let mut seen = BTreeMap::new();
        let mut guids = BTreeMap::new();
        let mut missing_titles = 0;
        let mut invalid_dates = BTreeSet::new();
        for raw in req.items.iter().flatten() {
            let mut item = raw.clone();
            if item.title.len() > MAX_NAME_BYTES {
                return Err(Error("name_too_long"));
            }
            item.title = item.title.trim().to_owned();
            if item.title.chars().any(char::is_control) {
                return Err(Error("invalid_title"));
            }
            for key in [&item.show_id, &item.item_id, &item.source_id, &item.guid]
                .into_iter()
                .flatten()
            {
                if !rule::valid_id(key) {
                    return Err(Error("invalid_item_identity"));
                }
            }
            let feed = item
                .feed_url
                .as_deref()
                .or(req.snapshot_feed_url.as_deref())
                .unwrap_or(&i.feed_url);
            if let Some(raw_date) = &item.published_at {
                if raw_date.len() > 128 {
                    return Err(Error("invalid_date_length"));
                }
                let normalized = date(raw_date);
                if normalized.is_none() {
                    invalid_dates.insert(digest(&json!(raw)));
                }
                item.published_at = normalized;
            }
            // P5 GUID keys are scoped to their feed. Never use input position for ties.
            let id = if let Some(key) = &item.item_id {
                key.clone()
            } else if let Some(guid) = &item.guid {
                digest_bytes(format!("{feed}|{guid}|{}", item.title).as_bytes())[..20].to_owned()
            } else {
                digest(&json!([
                    feed,
                    item.title,
                    item.published_at,
                    item.size_bytes
                ]))
            };
            if let Some(guid) = &item.guid {
                if guids
                    .insert((feed.to_owned(), guid.clone()), id.clone())
                    .is_some_and(|prev| prev != id)
                {
                    return Err(Error("conflicting_source_identity"));
                }
            }
            let key = (feed.to_owned(), id);
            if let Some(prev) = seen.get(&key) {
                if prev != &item {
                    return Err(Error("conflicting_source_identity"));
                }
                continue;
            }
            missing_titles += usize::from(item.title.is_empty());
            seen.insert(key, item);
        }
        let mut items: Vec<_> = seen.into_iter().map(|((_, id), item)| (id, item)).collect();
        items.sort_by(|(ka, a), (kb, b)| {
            (&b.published_at, &b.title)
                .cmp(&(&a.published_at, &a.title))
                .then_with(|| (&a.feed_url, ka).cmp(&(&b.feed_url, kb)))
        });
        let valid_status = match req.snapshot_status.as_deref() {
            Some("current") => !items.is_empty(),
            Some("empty") => items.is_empty(),
            _ => false,
        };
        let bound = req.snapshot_feed_url.as_ref() == Some(&i.feed_url)
            && items.iter().all(|(_, v)| v.feed_url.is_none());
        // Age is supplied by the offline fixture. A missing age is not evidence of freshness.
        // A feed with only untitled entries cannot establish an empty window either.
        let known = valid_status
            && bound
            && (items.is_empty() || missing_titles < items.len())
            && req.items.is_some()
            && req.snapshot_complete == Some(true)
            && req.snapshot_fresh == Some(true)
            && req.snapshot_age_seconds.is_some_and(|age| age <= 600);
        // The server window can fill before duplicates or foreign shows are removed.
        let window = req.snapshot_window_limit.unwrap_or(100);
        let possibly_truncated = req
            .items
            .as_ref()
            .is_some_and(|items| items.len() >= window);
        let hash = digest(
            &json!({"feedUrl":i.feed_url,"snapshotFeedUrl":req.snapshot_feed_url,"status":req.snapshot_status,
            "complete":req.snapshot_complete,"fresh":req.snapshot_fresh,"known":known,"hasData":req.items.is_some(),
            "windowLimit":window,"possiblyTruncated":possibly_truncated,"items":items,"invalidDates":invalid_dates}),
        );
        let samples_hash = known.then(|| {
            let samples = items.iter().filter(|(_, v)| !v.title.is_empty()).map(|(_, v)| {
                json!({"title":v.title,"guid":v.guid,"publishedAt":v.published_at,"sizeBytes":v.size_bytes})
            }).collect::<Vec<_>>();
            digest(&json!({"feedUrl":i.feed_url,"items":samples}))
        });
        Ok(Self {
            items,
            known,
            hash,
            missing_titles,
            possibly_truncated,
            samples_hash,
        })
    }
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Matched,
    Excluded,
    Unrecognized,
}
use Decision::*;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleRow {
    pub item_id: String,
    pub source_id: Option<String>,
    pub show_id: Option<String>,
    pub title: String,
    pub published_at: Option<String>,
    pub published_at_known: bool,
    pub size_bytes: Option<u64>,
    pub decision: Decision,
    pub reason_code: &'static str,
    pub qb_filter_pass: bool,
    pub qb_reasons: Vec<String>,
    pub unknown_fields: Vec<&'static str>,
    pub constraint_failures: Vec<&'static str>,
    pub parsed: Parsed,
    pub raw_episode: Option<u32>,
    pub resolved_season: Option<u32>,
    pub resolved_episode: Option<i64>,
    pub basis: Option<&'static str>,
}
fn constraints(p: &Parsed, i: &SubscriptionIntent) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut unknown = vec![];
    let mut failures = vec![];
    if i.strict_subtitle == Some(true) && i.subtitle_pref.is_some() {
        if !p.subtitle.recognized {
            unknown.push("subtitle_unrecognized");
        } else if p.subtitle.key != i.subtitle_pref {
            failures.push("subtitle_pref_mismatch");
        }
    }
    let (want, got) = (&i.spec, &p.spec);
    for (code, a, b) in [
        ("resolution_unknown", &want.resolution, &got.resolution),
        ("source_unknown", &want.source, &got.source),
        ("codec_unknown", &want.codec, &got.codec),
        ("bitdepth_unknown", &want.bitdepth, &got.bitdepth),
        ("container_unknown", &want.container, &got.container),
    ] {
        if a.is_some() && b.is_none() {
            unknown.push(code);
        }
    }
    if !want.accepts(got) {
        failures.push("spec_mismatch");
    }
    (unknown, failures)
}

fn classify(
    id: &str,
    item: &RssItem,
    i: &SubscriptionIntent,
    rule: &Rule,
    shared: bool,
) -> Result<SampleRow> {
    let p = parse(&item.title)?;
    let r = resolve(&p, &i.context, i.season, None);
    let foreign_show = item.show_id.as_ref().is_some_and(|sid| sid != &i.show_id);
    let qb_reasons = rule.estimate(&item.title, p.episode);
    let qb_filter_pass = qb_reasons.is_empty();
    let (mut unknown_fields, constraint_failures) = constraints(&p, i);
    // Same-feed items rejected by identity are still visible to the qB text filter.
    let (decision, reason_code) = if foreign_show {
        (Excluded, "show_id_mismatch")
    } else if i.source_id.is_some() && item.source_id != i.source_id {
        (Unrecognized, "source_id_unverified")
    } else if shared && item.show_id.is_none() {
        (Unrecognized, "shared_feed_show_unknown")
    } else if i.season.is_none() {
        (Unrecognized, "season_unspecified")
    } else if p.is_sidecar {
        (Excluded, "sidecar_excluded")
    } else if p.fractional.is_some() {
        (Unrecognized, "fractional_episode_unrecognized")
    } else if p.is_batch || p.is_range {
        (Excluded, "batch_or_range")
    } else if p.kind != Kind::Episode {
        (Excluded, "non_episodic_kind")
    } else if r.season_mismatch {
        (Excluded, "season_mismatch")
    } else if !p.is_video || !r.ok || p.episode == Some(0) {
        unknown_fields.push("episode");
        (Unrecognized, "episode_unrecognized")
    } else if !unknown_fields.is_empty() {
        (Unrecognized, "constraint_field_unrecognized")
    } else if !constraint_failures.is_empty() || !qb_filter_pass {
        (Excluded, "explicit_filter_excluded")
    } else {
        (Matched, "matched_explicit_intent")
    };
    let matched = decision == Matched;
    Ok(SampleRow {
        item_id: id.into(),
        source_id: item.source_id.clone(),
        show_id: item.show_id.clone(),
        title: item.title.clone(),
        published_at: item.published_at.clone(),
        published_at_known: item.published_at.is_some(),
        size_bytes: item.size_bytes,
        decision,
        reason_code,
        qb_filter_pass,
        qb_reasons,
        unknown_fields,
        constraint_failures,
        raw_episode: p.episode,
        parsed: p,
        resolved_season: matched.then_some(r.season),
        resolved_episode: r.number.filter(|_| matched),
        basis: matched.then_some(r.basis),
    })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeHit {
    pub season: u32,
    pub episode: i64,
    pub candidate_count: usize,
    pub winner_item_id: Option<String>,
    pub winner_item_title: Option<String>,
    pub ranked_item_ids: Vec<String>,
}

// Delegate ranking and naming guards to the same planner used by the CLI.
fn winners(i: &SubscriptionIntent, matched: &[&SampleRow]) -> Result<Vec<EpisodeHit>> {
    let mut candidates = Vec::new();
    let mut lookup = BTreeMap::new();
    for row in matched {
        let mut c = Candidate::sample(row.item_id.clone(), row.title.clone());
        c.group = i.group.clone();
        c.relative_path = Some("rss".into());
        lookup.insert(format!("{}|rss", row.item_id), *row);
        candidates.push(c);
    }
    let result = plan(&PlanRequest {
        show_id: i.show_id.clone(),
        context: i.context.clone(),
        candidates,
        current: vec![],
        nfo_observations: None,
        prefs: Preferences {
            subtitle_pref: i.subtitle_pref,
            strict_subtitle: i.strict_subtitle == Some(true),
            ..Default::default()
        },
        spec: i.spec.clone(),
    })?;
    if !result.unassigned.is_empty() {
        return Err(Error("inconsistent_subscription_plan"));
    }
    let mut hits = vec![];
    for ep in result.episodes {
        let w = ep.candidate_key.as_ref().and_then(|k| lookup.get(k));
        let ranked_item_ids = ep
            .ranked_eligible_keys
            .iter()
            .map(|k| lookup[k].item_id.clone())
            .collect::<Vec<_>>();
        hits.push(EpisodeHit {
            season: ep.season,
            episode: ep.number,
            candidate_count: ranked_item_ids.len(),
            winner_item_id: w.map(|v| v.item_id.clone()),
            winner_item_title: w.map(|v| v.title.clone()),
            ranked_item_ids,
        });
    }
    Ok(hits)
}

// Unknown measurements serialize to null, including lists a UI might count.
#[derive(Default, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Measurements {
    pub coverage: Option<Coverage>,
    pub season_episodes: Option<BTreeSet<i64>>,
    pub total_samples: Option<usize>,
    pub matched_count: Option<usize>,
    pub matched_unique_episode_count: Option<usize>,
    pub excluded_count: Option<usize>,
    pub unrecognized_count: Option<usize>,
    pub foreign_source_count: Option<usize>,
    pub missing_title_count: Option<usize>,
    pub qb_filter_passed_count: Option<usize>,
    pub qb_vs_intent_gap_count: Option<usize>,
    pub qb_vs_intent_gaps: Option<Vec<String>>,
    pub qb_vs_intent_gaps_truncated: Option<bool>,
    pub qb_may_download_unrecognized: Option<Vec<String>>,
    pub duplicate_variant_count: Option<usize>,
    pub new_episode_count: Option<usize>,
    pub already_owned_episode_count: Option<usize>,
    pub episode_winners: Option<Vec<EpisodeHit>>,
    pub rows: Option<Vec<SampleRow>>,
}

pub(super) fn measure(
    req: &SubscriptionRequest,
    snap: &Snapshot,
    rule: &Rule,
    shared: bool,
) -> Result<Measurements> {
    if !snap.known {
        return Ok(Measurements::default());
    }
    let mut rows = vec![];
    for (id, item) in &snap.items {
        if !item.title.is_empty() {
            rows.push(classify(id, item, &req.intent, rule, shared)?);
        }
    }
    // Publication coverage counts raw release numbers, before intent filtering.
    // Unknown ownership cannot establish even an empty per-show window.
    let (coverage, season_episodes) = if req.intent.season.is_none()
        || snap.missing_titles != 0
        || rows.iter().any(|row| {
            matches!(
                row.reason_code,
                "shared_feed_show_unknown" | "source_id_unverified"
            )
        }) {
        (None, None)
    } else {
        let scoped = rows
            .iter()
            .filter(|row| row.reason_code != "show_id_mismatch");
        let raw = summarize(
            scoped.clone().map(|row| (&row.title, &row.parsed)),
            req.intent.season,
            snap.possibly_truncated,
            None,
        );
        // Report observed season-local numbers separately. Never expand gaps
        // across cumulative numbering, offsets or arbitrary user mappings.
        let local = scoped
            .filter_map(|row| {
                let p = &row.parsed;
                if !p.ok || p.kind != Kind::Episode || p.is_batch || p.episode == Some(0) {
                    return None;
                }
                let resolved = resolve(p, &req.intent.context, req.intent.season, None);
                resolved.number.filter(|_| resolved.ok)
            })
            .collect();
        (Some(raw), Some(local))
    };
    let matched: Vec<_> = rows.iter().filter(|r| r.decision == Matched).collect();
    let hits = winners(&req.intent, &matched)?;
    let owned = req.owned_episodes.as_ref().map(|eps| {
        hits.iter()
            .filter(|hit| u32::try_from(hit.episode).is_ok_and(|n| eps.contains(&n)))
            .count()
    });
    let gaps: Vec<_> = rows
        .iter()
        .filter(|r| r.qb_filter_pass && r.decision != Matched)
        .collect();
    Ok(Measurements {
        coverage,
        season_episodes,
        total_samples: Some(rows.len()),
        matched_count: Some(matched.len()),
        matched_unique_episode_count: Some(hits.len()),
        excluded_count: Some(rows.iter().filter(|r| r.decision == Excluded).count()),
        unrecognized_count: Some(rows.iter().filter(|r| r.decision == Unrecognized).count()),
        foreign_source_count: Some(
            rows.iter()
                .filter(|r| matches!(r.reason_code, "show_id_mismatch" | "source_id_unverified"))
                .count(),
        ),
        missing_title_count: Some(snap.missing_titles),
        qb_filter_passed_count: Some(rows.iter().filter(|r| r.qb_filter_pass).count()),
        qb_vs_intent_gap_count: Some(gaps.len()),
        qb_vs_intent_gaps_truncated: Some(gaps.len() > 50),
        qb_vs_intent_gaps: Some(gaps.iter().take(50).map(|r| r.title.clone()).collect()),
        qb_may_download_unrecognized: Some(
            gaps.iter()
                .filter(|r| r.decision == Unrecognized)
                .map(|r| r.title.clone())
                .collect(),
        ),
        duplicate_variant_count: Some(
            hits.iter()
                .filter(|ep| ep.winner_item_id.is_some())
                .map(|ep| ep.candidate_count.saturating_sub(1))
                .sum(),
        ),
        new_episode_count: owned.map(|n| hits.len() - n),
        already_owned_episode_count: owned,
        episode_winners: Some(hits),
        rows: Some(rows),
    })
}
