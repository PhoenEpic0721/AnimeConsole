//! Only an exact, unlocked Episode may be refreshed. No library-wide fallback.
use crate::{metadata::Episode, nfo_write::Witness, ntfs::require, site_read::valid_id};
use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

/// The transport is selected by the application. No URL, headers or target path
/// are accepted from the command line. A 204 only acknowledges queueing.
pub(super) trait Http {
    fn get(&self, path: &str) -> io::Result<Vec<u8>>;
    fn post_once(&self, path: &str) -> io::Result<()>;
}

#[derive(Serialize)]
pub(super) struct Target {
    pub user: String,
    pub library: String,
    pub item: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Page {
    items: Vec<Item>,
    start_index: usize,
    total_record_count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Item {
    id: String,
    #[serde(rename = "Type")]
    kind: String,
    path: String,
    parent_index_number: u32,
    index_number: u32,
    index_number_end: Option<u32>,
    lock_data: bool,
    locked_fields: Vec<String>,
    #[serde(flatten)]
    fields: Fields,
}

/// An omitted key, explicit null and an empty string carry different evidence
/// when verifying restoration. Round-trip the original representation.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum OptionalText {
    #[default]
    #[serde(skip)]
    Absent,
    Null,
    Value(String),
}

impl OptionalText {
    fn absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

/// Keep exactly the metadata that the episode NFO can change. Preserve other
/// provider IDs so an unrelated change cannot be mistaken for our own effect.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Fields {
    name: String,
    #[serde(default, skip_serializing_if = "OptionalText::absent")]
    overview: OptionalText,
    #[serde(default, skip_serializing_if = "OptionalText::absent")]
    premiere_date: OptionalText,
    #[serde(deserialize_with = "providers")]
    provider_ids: BTreeMap<String, String>,
}

/// Only field names are suitable for the command receipt. Unchanged fields are
/// omitted unless the server returned an unexpected third value for one of them.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
enum Field {
    Name,
    Overview,
    PremiereDate,
    #[serde(rename = "ProviderIds.Bangumi")]
    Bangumi,
    #[serde(rename = "ProviderIds.Other")]
    OtherProviders,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Difference {
    at_baseline: Vec<Field>,
    at_expected: Vec<Field>,
    unexpected: Vec<Field>,
}

impl Difference {
    fn compare<T: Eq>(&mut self, field: Field, before: T, expected: T, current: T) {
        if before == current {
            if expected != before {
                self.at_baseline.push(field);
            }
        } else if expected == current {
            self.at_expected.push(field);
        } else {
            self.unexpected.push(field);
        }
    }

    pub fn drifted(&self) -> bool {
        !self.unexpected.is_empty()
    }

    pub fn partial(&self) -> bool {
        !self.drifted() && !self.at_baseline.is_empty() && !self.at_expected.is_empty()
    }
}

fn providers<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("distinct provider IDs")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut result = BTreeMap::new();
            while let Some((name, id)) = map.next_entry::<String, String>()? {
                if name.is_empty()
                    || id.is_empty()
                    || result.len() >= 64
                    || result.insert(name.to_ascii_lowercase(), id).is_some()
                {
                    return Err(serde::de::Error::custom("invalid provider IDs"));
                }
            }
            Ok(result)
        }
    }
    d.deserialize_map(Unique)
}

impl Fields {
    pub fn difference(&self, before: &Self, expected: &Self) -> Difference {
        let mut d = Difference::default();
        d.compare(Field::Name, &before.name, &expected.name, &self.name);
        d.compare(
            Field::Overview,
            &before.overview,
            &expected.overview,
            &self.overview,
        );
        d.compare(
            Field::PremiereDate,
            &before.premiere_date,
            &expected.premiere_date,
            &self.premiere_date,
        );
        d.compare(
            Field::Bangumi,
            before.provider_ids.get("bangumi"),
            expected.provider_ids.get("bangumi"),
            self.provider_ids.get("bangumi"),
        );
        // All other providers must be preserved as a set, including their values.
        let others = |(key, _): &(&String, &String)| key.as_str() != "bangumi";
        if !before
            .provider_ids
            .iter()
            .filter(others)
            .eq(self.provider_ids.iter().filter(others))
        {
            d.unexpected.push(Field::OtherProviders);
        }
        d
    }

    pub fn expected(&self, episode: &Episode) -> io::Result<Self> {
        let Episode::Available(title) = episode else {
            return Err(io::Error::other("episode metadata unavailable"));
        };
        let mut result = self.clone();
        let id = title.id.to_string();
        require(
            self.provider_ids.get("bangumi").is_none_or(|s| s == &id),
            "conflicting episode provider ID",
        )?;
        result.provider_ids.insert("bangumi".into(), id);
        require(
            result.provider_ids.len() <= 64,
            "too many expected provider IDs",
        )?;
        result.name = title.title.trim().into();
        if !title.description.is_empty() {
            result.overview = OptionalText::Value(title.description.clone());
        }
        if let Ok(date) = NaiveDate::parse_from_str(&title.airdate, "%Y-%m-%d")
            && date.to_string() == title.airdate
        {
            result.premiere_date = OptionalText::Value(format!("{date}T00:00:00Z"));
        }
        Ok(result)
    }
}

impl Target {
    fn validate(&self) -> io::Result<()> {
        require(
            [&self.user, &self.library, &self.item]
                .into_iter()
                .all(|s| valid_id(s) && s.bytes().any(|c| c != b'0' && c != b'-')),
            "invalid Jellyfin identity",
        )
    }

    pub fn read(&self, http: &impl Http, w: &Witness) -> io::Result<Fields> {
        self.validate()?;
        let body = http.get(&format!("/Items?UserId={}&ParentId={}&Ids={}&Recursive=true&IncludeItemTypes=Episode&Fields=Path,ProviderIds,Overview,Settings&StartIndex=0&Limit=2&EnableTotalRecordCount=true", self.user, self.library, self.item))?;
        require(body.len() <= 256 * 1024, "episode response too large")?;
        let page: Page = serde_json::from_slice(&body)
            .map_err(|_| io::Error::other("invalid Jellyfin response"))?;
        let [item] = page.items.as_slice() else {
            return Err(io::Error::other("missing or ambiguous Jellyfin episode"));
        };
        require(
            page.start_index == 0
                && page.total_record_count == 1
                && item.id == self.item
                && item.kind == "Episode"
                && item.parent_index_number == w.season
                && item.index_number == w.episode
                && item.index_number_end.is_none_or(|n| n == w.episode)
                && w.target
                    .to_str()
                    .is_some_and(|p| p.eq_ignore_ascii_case(&item.path.replace('/', r"\")))
                && !item.lock_data
                && item.locked_fields.is_empty(),
            "Jellyfin item changed or locked",
        )?;
        let mut fields = item.fields.clone();
        require(
            !fields.name.trim().is_empty()
                && fields.name.len() <= 4096
                && !matches!(&fields.overview, OptionalText::Value(s) if s.len() > 65_536),
            "invalid episode metadata",
        )?;
        if let OptionalText::Value(value) = &mut fields.premiere_date {
            let date = DateTime::parse_from_rfc3339(value)
                .map_err(|_| io::Error::other("invalid episode date"))?;
            *value = date
                .to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
        }
        Ok(fields)
    }

    pub fn refresh(&self, http: &impl Http) -> io::Result<()> {
        self.validate()?;
        http.post_once(&format!("/Items/{}/Refresh?metadataRefreshMode=Default&imageRefreshMode=None&replaceAllMetadata=false&replaceAllImages=false&regenerateTrickplay=false", self.item))
    }
}
