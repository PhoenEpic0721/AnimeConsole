//! Missing-only metadata. The original service projection is journalled privately;
//! a human title or non-matching premiere time is never proposed for replacement.
use super::*;
use super::{
    library::{Placement, Series},
    scan::Change,
    services::Item,
};
use crate::{
    metadata::{Episode, Title},
    nfo::{self, Decision, Facts, Sidecar},
};
const FIELDS: [&str; 11] = [
    "Id",
    "Type",
    "Path",
    "ParentIndexNumber",
    "IndexNumber",
    "IndexNumberEnd",
    "ProviderIds",
    "Name",
    "PremiereDate",
    "Overview",
    "LockData",
];
pub(super) fn fields(item: &Json) -> R<Json> {
    require(
        item["Type"] == "Episode" && item["LockData"] == false && item["LockedFields"] == json!([]),
        "locked",
    )?;
    let mut values = json!({});
    for k in FIELDS {
        if let Some(v) = item.get(k) {
            values[k] = v.clone();
        }
    }
    let ids = values["ProviderIds"]
        .as_object()
        .ok_or(Fault("providers"))?;
    require(
        ids.len() <= 64
            && ids
                .values()
                .all(|v| v.as_str().is_some_and(|s| !s.is_empty()))
            && ids
                .keys()
                .map(|s| s.to_ascii_lowercase())
                .collect::<BTreeSet<_>>()
                .len()
                == ids.len(),
        "providers",
    )?;
    Ok(values)
}
fn select(old: &Json, stem: &str, info: &Title) -> R<(Title, bool)> {
    let mut title = Title {
        id: info.id,
        title: info.title.clone(),
        description: info.description.clone(),
        airdate: info.airdate.clone(),
    };
    if old.is_null() {
        return Ok((title, false));
    }
    require(
        old["ProviderIds"]["Bangumi"].as_str() == Some(info.id.to_string().as_str()),
        "provider_mismatch",
    )?;
    let current = old["Name"].as_str().ok_or(Fault("title"))?;
    if !current.trim().is_empty() && current != stem {
        title.title = current.to_owned();
    }
    if let Some(v) = old.get("Overview") {
        title.description = v.as_str().ok_or(Fault("overview"))?.to_owned();
    }
    let mut preserve = false;
    if let Some(d) = old.get("PremiereDate") {
        let actual = DateTime::parse_from_rfc3339(d.as_str().ok_or(Fault("date"))?)
            .map_err(|_| Fault("date"))?;
        let expected = DateTime::parse_from_rfc3339(&format!("{}T00:00:00Z", info.airdate));
        if !expected.is_ok_and(|v| v == actual) {
            preserve = true;
            title.airdate.clear();
        }
    }
    Ok((title, preserve))
}
pub(super) fn prepare(
    c: &Config,
    s: &Series,
    p: &Placement,
    source: PathBuf,
    item: Option<&Item>,
    info: &Title,
) -> R<(Change, Json)> {
    let old = match item {
        Some(it) => fields(&c.detail(it)?)?,
        None => Json::Null,
    };
    let stem = p
        .target
        .file_stem()
        .and_then(|x| x.to_str())
        .ok_or(Fault("target"))?;
    let (title, preserve_date) = select(&old, stem, info)?;
    let target = ntfs::open(&p.target, false, 3)?;
    let from = ntfs::open(&source, false, 3)?;
    let (identity, links) = ntfs::info(&target)?;
    let facts = Facts {
        season: s.season,
        episode: p.number,
        recorded: p.identity,
        target: identity,
        source: ntfs::info(&from)?.0,
        target_links: links,
        sidecar: if ntfs::absent(&p.target.with_extension("nfo"))? {
            Sidecar::Absent
        } else {
            Sidecar::Present
        },
    };
    let observation = json!({"showId":s.id,"number":p.number,"preserveDate":preserve_date,"filenameTitle":old["Name"]==stem,"preserveName":old["Name"]==title.title,"fillOverview":old.get("Overview").is_none() && !title.description.is_empty(),"sources":old["ProviderIds"].as_object().map(|m|m.len()),"proposedTitle":title.title,"proposedDate":title.airdate,"currentDate":old["PremiereDate"],"airdate":info.airdate});
    let mut expected = if old.is_null() {
        json!({"Name":title.title,"Overview":title.description,"ProviderIds":{"Bangumi":title.id.to_string()}})
    } else {
        old.clone()
    };
    if !old.is_null() {
        expected["Name"] = json!(title.title);
        if !title.description.is_empty() {
            expected["Overview"] = json!(title.description);
        }
        if !title.airdate.is_empty() && expected.get("PremiereDate").is_none() {
            expected["PremiereDate"] = json!(format!("{}T00:00:00Z", title.airdate));
        }
    }
    let Decision::Prepare { content, .. } = nfo::decide(&facts, Some(&Episode::Available(title)))
    else {
        return Err(Fault("metadata_unverified"));
    };
    Ok((
        Change::Fill {
            number: p.number,
            source,
            media: p.identity,
            content,
            old,
            expected,
            item: item.cloned().map(Box::new),
            preserve_date,
        },
        observation,
    ))
}

#[derive(PartialEq, Eq, Debug)]
pub(super) enum Comparison {
    Original,
    Expected,
    Partial,
    Unexpected,
}
fn same(k: &str, a: Option<&Json>, b: Option<&Json>) -> bool {
    if a == b {
        return true;
    }
    if k == "PremiereDate" {
        let date = |j: Option<&Json>| {
            j.and_then(Json::as_str)
                .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
        };
        return date(a).is_some() && date(a) == date(b);
    }
    false
}
/// Jellyfin's NFO XML reader normalizes CRLF to LF. Only a newly supplied
/// overview may use that equivalence. Existing text and all other fields
/// retain their existing comparison rules.
pub(super) fn overview_matches(old: &Json, expected: &Json, actual: &Json) -> bool {
    let a = expected.get("Overview");
    let b = actual.get("Overview");
    a == b
        || (old.get("Overview").is_none()
            && a.and_then(Json::as_str)
                .zip(b.and_then(Json::as_str))
                .is_some_and(|(left, right)| left.replace("\r\n", "\n") == right))
}
pub(super) fn compare(old: &Json, expected: &Json, actual: &Json) -> Comparison {
    let mut before = true;
    let mut after = true;
    for k in FIELDS {
        let original = same(k, old.get(k), actual.get(k));
        let goal = if k == "Overview" {
            overview_matches(old, expected, actual)
        } else {
            same(k, expected.get(k), actual.get(k))
        };
        if !original && !goal {
            return Comparison::Unexpected;
        }
        before &= original;
        after &= goal;
    }
    if after {
        Comparison::Expected
    } else if before {
        Comparison::Original
    } else {
        Comparison::Partial
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newly_filled_overview_allows_only_xml_line_endings() {
        let old = json!({"Name":"placeholder","ProviderIds":{"Bangumi":"1","Danmu":"2"}});
        let mut expected = old.clone();
        expected["Name"] = json!("Title");
        expected["Overview"] = json!("One\r\n\r\nTwo");
        let mut actual = expected.clone();
        actual["Overview"] = json!("One\n\nTwo");
        assert_eq!(compare(&old, &expected, &actual), Comparison::Expected);
        assert_eq!(
            compare(&expected, &expected, &actual),
            Comparison::Unexpected
        );
        let mut changed_provider = actual.clone();
        changed_provider["ProviderIds"]["Danmu"] = json!("3");
        assert_eq!(
            compare(&old, &expected, &changed_provider),
            Comparison::Unexpected
        );
        for mismatch in ["One\nTwo", "One\n\nTwo ", "One\r\rTwo", "One\n\nChanged"] {
            actual["Overview"] = json!(mismatch);
            assert_eq!(compare(&old, &expected, &actual), Comparison::Unexpected);
        }
    }
}
