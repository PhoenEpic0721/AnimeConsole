//! Validate a complete Bangumi episode snapshot before selecting per-episode metadata.
//! This module is read-only. Its results do not authorize any file operation.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_EPISODES: usize = 5_000;

#[derive(Debug, Deserialize)]
pub struct Page {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub data: Vec<Row>,
}

#[derive(Debug, Deserialize)]
pub struct Row {
    id: u64,
    subject_id: u64,
    #[serde(rename = "type")]
    kind: u8,
    ep: Option<f64>,
    sort: Option<f64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    name_cn: String,
    #[serde(default)]
    airdate: String,
    #[serde(default)]
    desc: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotError {
    Incomplete,
    InvalidEpisodeIdentity,
    WrongSubject,
    WrongType,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Title {
    pub id: u64,
    pub title: String,
    pub airdate: String,
    pub description: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Episode {
    Available(Title),
    MissingTitle,
    DuplicateNumber,
}

/// Resolve an already-indexed episode by the exact public provider ID. This
/// response is evidence for one item only. It cannot establish a complete
/// season, authorize linking, or select a winner among ambiguous filenames.
#[cfg(feature = "production")]
pub(super) fn bound_episode(
    body: &[u8],
    subject: u64,
    number: u32,
    provider: u64,
) -> Result<Episode, &'static str> {
    let row: Row = serde_json::from_slice(body).map_err(|_| "invalid episode")?;
    if provider == 0
        || number == 0
        || subject == 0
        || row.id != provider
        || row.subject_id != subject
        || row.kind != 0
        || row.ep.or(row.sort) != Some(f64::from(number))
    {
        return Err("episode identity mismatch");
    }
    Ok(episode_value(row))
}

fn episode_value(row: Row) -> Episode {
    let title = [row.name_cn.trim(), row.name.trim()]
        .into_iter()
        .find(|t| !t.is_empty());
    title.map_or(Episode::MissingTitle, |title| {
        Episode::Available(Title {
            id: row.id,
            title: title.into(),
            airdate: row.airdate.trim().into(),
            description: row.desc.trim().into(),
        })
    })
}

/// Explicit opt-in to a live, public Bangumi request. No credentials or proxy settings.
pub fn read_bangumi(subject: u64) -> Result<BTreeMap<u32, Episode>, &'static str> {
    if subject == 0 {
        return Err("invalid Bangumi subject");
    }
    let mut pages = Vec::new();
    let mut offset = 0;
    loop {
        let body = crate::winhttp::bangumi_episodes(subject, offset)?;
        let page: Page = serde_json::from_slice(&body).map_err(|_| "invalid Bangumi page")?;
        let count = page.data.len();
        if page.total > MAX_EPISODES || page.offset != offset || page.limit != 100 || count > 100 {
            return Err("invalid Bangumi pagination");
        }
        let total = page.total;
        pages.push(page);
        offset += count;
        if offset == total {
            break;
        }
        if count == 0 || offset > total || pages.len() >= MAX_EPISODES.div_ceil(100) {
            return Err("incomplete Bangumi pagination");
        }
    }
    episodes(subject, pages).map_err(|error| match error {
        SnapshotError::Incomplete => "incomplete Bangumi pagination",
        SnapshotError::InvalidEpisodeIdentity => "invalid Bangumi episode identity",
        SnapshotError::WrongSubject => "unexpected Bangumi episode subject",
        SnapshotError::WrongType => "unexpected Bangumi episode type",
    })
}

pub fn episodes(subject: u64, pages: Vec<Page>) -> Result<BTreeMap<u32, Episode>, SnapshotError> {
    use SnapshotError::{Incomplete, InvalidEpisodeIdentity, WrongSubject, WrongType};
    let total = pages.first().ok_or(Incomplete)?.total;
    if total > MAX_EPISODES || subject == 0 {
        return Err(Incomplete);
    }
    let mut ids = BTreeSet::new();
    let mut found = BTreeMap::new();
    let mut seen = 0;
    for (i, page) in pages.into_iter().enumerate() {
        let count = page.data.len();
        if page.total != total
            || page.offset != seen
            || page.limit == 0
            || page.limit > 100
            || count != page.limit.min(total - seen)
            || (i > 0 && seen == total)
        {
            return Err(Incomplete);
        }
        seen += count;
        for row in page.data {
            if row.subject_id != subject {
                return Err(WrongSubject);
            }
            if row.kind != 0 {
                return Err(WrongType);
            }
            if row.id == 0 || !ids.insert(row.id) {
                return Err(InvalidEpisodeIdentity);
            }
            let Some(number) = row.ep.or(row.sort).filter(|n| {
                n.is_finite() && *n >= 1.0 && *n <= f64::from(u32::MAX) && n.fract() == 0.0
            }) else {
                continue;
            };
            found
                .entry(number as u32)
                .and_modify(|previous| *previous = Episode::DuplicateNumber)
                .or_insert_with(|| episode_value(row));
        }
    }
    if seen != total {
        return Err(Incomplete);
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u64, ep: f64, title: &str) -> Row {
        Row {
            id,
            subject_id: 7,
            kind: 0,
            ep: Some(ep),
            sort: Some(301.0),
            name: title.into(),
            name_cn: " ".into(),
            airdate: String::new(),
            desc: String::new(),
        }
    }

    #[test]
    fn future_blank_titles_do_not_block_episode_nine() {
        let data = (1..=24)
            .map(|n| row(n, n as f64, if n < 11 { "  合成标题 " } else { "" }))
            .collect();
        let found = episodes(
            7,
            vec![Page {
                total: 24,
                limit: 50,
                offset: 0,
                data,
            }],
        )
        .unwrap();
        assert_eq!(
            found[&9],
            Episode::Available(Title {
                id: 9,
                title: "合成标题".into(),
                airdate: String::new(),
                description: String::new(),
            })
        );
        assert_eq!(found[&11], Episode::MissingTitle);
        assert_eq!(found[&24], Episode::MissingTitle);
    }

    #[test]
    fn duplicate_number_blocks_only_its_episode_and_fractional_is_skipped() {
        let found = episodes(
            7,
            vec![Page {
                total: 4,
                limit: 50,
                offset: 0,
                data: vec![
                    row(1, 9.0, "title"),
                    row(2, 10.0, "a"),
                    row(3, 10.0, "b"),
                    row(4, 9.5, "special"),
                ],
            }],
        )
        .unwrap();
        assert_eq!(found.len(), 2);
        assert!(matches!(found[&9], Episode::Available(_)));
        assert_eq!(found[&10], Episode::DuplicateNumber);
    }

    #[test]
    fn complete_pages_required_and_valid_empty_snapshot_supported() {
        let page = |offset, n| Page {
            total: 2,
            limit: 1,
            offset,
            data: vec![row(n, n as f64, "title")],
        };
        assert_eq!(episodes(7, vec![]), Err(SnapshotError::Incomplete));
        assert_eq!(
            episodes(7, vec![page(0, 1)]),
            Err(SnapshotError::Incomplete)
        );
        assert_eq!(
            episodes(7, vec![page(0, 1), page(0, 2)]),
            Err(SnapshotError::Incomplete)
        );
        assert_eq!(episodes(7, vec![page(0, 1), page(1, 2)]).unwrap().len(), 2);
        let empty = Page {
            total: 0,
            offset: 0,
            limit: 50,
            data: vec![],
        };
        assert!(episodes(7, vec![empty]).unwrap().is_empty());
    }

    #[test]
    fn invalid_identity_or_scope_invalidates_whole_snapshot() {
        let page = |other| {
            vec![Page {
                total: 2,
                limit: 50,
                offset: 0,
                data: vec![row(1, 1.0, "title"), other],
            }]
        };
        let other = || row(2, 2.0, "title");
        assert_eq!(
            episodes(7, page(Row { id: 1, ..other() })),
            Err(SnapshotError::InvalidEpisodeIdentity)
        );
        assert_eq!(
            episodes(7, page(Row { id: 0, ..other() })),
            Err(SnapshotError::InvalidEpisodeIdentity)
        );
        assert_eq!(
            episodes(
                7,
                page(Row {
                    subject_id: 6,
                    ..other()
                })
            ),
            Err(SnapshotError::WrongSubject)
        );
        assert_eq!(
            episodes(7, page(Row { kind: 1, ..other() })),
            Err(SnapshotError::WrongType)
        );
    }
}
