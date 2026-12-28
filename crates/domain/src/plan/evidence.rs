//! In-memory evidence only. A file ID is an opaque, caller-scoped identity.
use super::{BTreeMap, Deserialize, Episode, Error, MAX_NAME_BYTES, Result, Serialize};

pub(super) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.trim() == s
        && !s.contains('|')
        && !s.chars().any(char::is_control)
}

#[derive(Debug, PartialEq, Eq, Clone)]
struct Slot {
    show: String,
    episode: Option<(u32, i64)>,
}

#[derive(Default)]
pub(super) struct Identities {
    by_key: BTreeMap<String, (Slot, Option<String>)>,
    by_file: BTreeMap<String, Slot>,
}

impl Identities {
    pub(super) fn bind(
        &mut self,
        show: &str,
        declared: Option<&str>,
        key: &str,
        file: Option<&str>,
        episode: Option<(u32, i64)>,
    ) -> Result<()> {
        if declared.is_some_and(|id| id != show) {
            return Err(Error("plan_show_mismatch"));
        }
        if key.len() > 256 + 1 + MAX_NAME_BYTES
            || key.chars().any(char::is_control)
            || file.is_some_and(|id| !valid_id(id))
        {
            return Err(Error("invalid_plan_identity"));
        }
        let slot = Slot {
            show: show.to_owned(),
            episode,
        };
        if let Some((previous, known_file)) = self.by_key.get(key) {
            if *previous != slot {
                return Err(Error("conflicting_source_owner"));
            }
            if known_file.as_deref().zip(file).is_some_and(|(a, b)| a != b) {
                return Err(Error("changed_source_file"));
            }
        } else {
            self.by_key
                .insert(key.to_owned(), (slot.clone(), file.map(str::to_owned)));
        }
        if let Some(id) = file {
            if self
                .by_file
                .insert(id.to_owned(), slot.clone())
                .is_some_and(|previous| previous != slot)
            {
                return Err(Error("conflicting_file_owner"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NfoObservation {
    pub show_id: String,
    pub season: u32,
    pub number: u32,
    pub stable_key: String,
    pub series_nfo_exists: Option<bool>,
    pub series_nfo_conflict: Option<bool>,
    pub episode_nfo_exists: Option<bool>,
    pub episode_nfo_conflict: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NfoReport {
    pub unbound_count: usize,
    pub episodes: Vec<NfoStatus>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NfoStatus {
    pub season: u32,
    pub number: i64,
    pub state: &'static str,
    observation: Option<NfoObservation>,
    warnings: Vec<&'static str>,
}

// Attach only after ranking. Missing observations, explicitly absent NFO and
// contradictory observations are three different states. Never infer a video.
pub(super) fn report(show: &str, rows: &[NfoObservation], episodes: &[Episode]) -> NfoReport {
    let mut unbound_count = rows.len();
    let mut by_episode = BTreeMap::<_, Vec<_>>::new();
    for row in rows.iter().filter(|r| r.show_id == show) {
        by_episode
            .entry((row.season, i64::from(row.number), row.stable_key.as_str()))
            .or_default()
            .push(row);
    }
    let episodes = episodes
        .iter()
        .map(|ep| {
            let mut status = NfoStatus {
                season: ep.season,
                number: ep.number,
                state: "unknown",
                observation: None,
                warnings: vec![],
            };
            let Some(matches) = ep
                .candidate_key
                .as_deref()
                .and_then(|key| by_episode.get(&(ep.season, ep.number, key)))
            else {
                return status;
            };
            unbound_count -= matches.len();
            let first = matches[0];
            if matches.iter().any(|&row| row != first) {
                status.state = "conflict";
                status.warnings.push("contradictory_observations");
                return status;
            }
            status.observation = Some(first.clone());
            if first.series_nfo_conflict == Some(true) {
                status.warnings.push("series_nfo_conflict");
            }
            if first.episode_nfo_conflict == Some(true) {
                status.warnings.push("episode_nfo_conflict");
            }
            status.state = if !status.warnings.is_empty() {
                "conflict"
            } else if first.series_nfo_exists == Some(false)
                || first.episode_nfo_exists == Some(false)
            {
                "missing"
            } else if first.series_nfo_exists == Some(true)
                && first.episode_nfo_exists == Some(true)
                && first.series_nfo_conflict == Some(false)
                && first.episode_nfo_conflict == Some(false)
            {
                "present"
            } else {
                "unknown"
            };
            status
        })
        .collect();
    NfoReport {
        unbound_count,
        episodes,
    }
}
