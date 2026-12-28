use crate::{Error, Kind, MAX_BATCH, Parsed, Result, Track, parse};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

fn yes() -> bool {
    true
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CoverageRequest {
    pub titles: Vec<String>,
    pub season: Option<u32>,
    #[serde(default = "yes")]
    pub possibly_truncated: bool,
    pub expected_episodes: Option<u32>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageGroup {
    pub subtitle_key: Option<Track>,
    pub subtitle_label: &'static str,
    pub recognized: bool,
    pub container: Option<String>,
    pub resolution: Option<String>,
    pub source: Option<String>,
    pub codec: Option<String>,
    pub bitdepth: Option<String>,
    pub ai_upscale: bool,
    pub episodes: Vec<u32>,
    pub count: usize,
    pub versions: BTreeMap<u32, u32>,
    pub inner_gaps: Vec<u32>,
    pub missing_from_expected: Option<Vec<u32>>,
}
#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub season: Option<u32>,
    pub possibly_truncated: bool,
    pub boundary_note: &'static str,
    pub all_episodes: Vec<u32>,
    pub all_inner_gaps: Vec<u32>,
    pub groups: Vec<CoverageGroup>,
    pub sidecars: usize,
    pub specials: usize,
    pub batches: usize,
    pub unrecognized: usize,
    pub unrecognized_samples: Vec<String>,
}
fn gaps(eps: &[u32]) -> Vec<u32> {
    eps.windows(2).flat_map(|p| p[0] + 1..p[1]).collect()
}

pub fn coverage(req: &CoverageRequest) -> Result<Coverage> {
    if req.titles.len() > MAX_BATCH || req.expected_episodes.is_some_and(|n| n > 9999) {
        return Err(Error("coverage_limit"));
    }
    let parsed = req
        .titles
        .iter()
        .map(|s| parse(s))
        .collect::<Result<Vec<_>>>()?;
    Ok(summarize(
        req.titles.iter().zip(&parsed),
        req.season,
        req.possibly_truncated,
        req.expected_episodes,
    ))
}

pub(crate) fn summarize<'a>(
    items: impl Iterator<Item = (&'a String, &'a Parsed)>,
    season: Option<u32>,
    possibly_truncated: bool,
    expected_episodes: Option<u32>,
) -> Coverage {
    let mut report = Coverage {
        season,
        possibly_truncated,
        boundary_note: if possibly_truncated {
            "窗口可能截断，首末集之外不代表未发布"
        } else {
            "窗口完整（由调用方声明）"
        },
        ..Default::default()
    };
    let mut all = BTreeSet::new();
    let mut buckets = BTreeMap::new();
    for (name, p) in items {
        if p.is_sidecar {
            report.sidecars += 1;
            continue;
        }
        if !matches!(p.kind, Kind::Episode | Kind::Other) {
            report.specials += 1;
            continue;
        }
        if p.is_batch {
            report.batches += 1;
            continue;
        }
        let Some(ep) = p
            .episode
            .filter(|&n| n > 0 && p.ok && p.fractional.is_none())
        else {
            report.unrecognized += 1;
            if report.unrecognized_samples.len() < 10 {
                report.unrecognized_samples.push(name.clone())
            }
            continue;
        };
        if season.is_some() && p.season.is_some() && p.season != season {
            continue;
        }
        all.insert(ep);
        let s = &p.spec;
        let key = (
            Reverse(p.subtitle.score),
            s.container.clone(),
            s.resolution.clone().unwrap_or_else(|| "9999".into()),
            s.source.clone(),
            s.codec.clone(),
            s.bitdepth.clone(),
            s.ai_upscale,
        );
        let group = buckets.entry(key).or_insert_with(|| CoverageGroup {
            subtitle_key: p.subtitle.key,
            subtitle_label: p.subtitle.label,
            recognized: p.subtitle.recognized,
            container: s.container.clone(),
            resolution: s.resolution.clone(),
            source: s.source.clone(),
            codec: s.codec.clone(),
            bitdepth: s.bitdepth.clone(),
            ai_upscale: s.ai_upscale,
            episodes: vec![],
            count: 0,
            versions: BTreeMap::new(),
            inner_gaps: vec![],
            missing_from_expected: None,
        });
        let version = group.versions.entry(ep).or_default();
        *version = (*version).max(p.version);
    }
    report.all_episodes = all.into_iter().collect();
    report.all_inner_gaps = gaps(&report.all_episodes);
    for mut g in buckets.into_values() {
        g.episodes = g.versions.keys().copied().collect();
        g.count = g.episodes.len();
        g.inner_gaps = gaps(&g.episodes);
        if !possibly_truncated {
            g.missing_from_expected = expected_episodes
                .map(|end| (1..=end).filter(|n| !g.versions.contains_key(n)).collect());
        }
        report.groups.push(g);
    }
    report
}
