//! Compare independently planned, recorded eligible sources against the last
//! completed scheduler attempt. A reference decision never supplies a candidate.
use super::*;
use anime_domain::{Action, Candidate, PlanRequest, plan};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;
#[derive(Debug, Serialize, Default)]
pub struct Comparison {
    pub matched: usize,
    pub different: usize,
    pub unknown: usize,
    pub candidates: usize,
    pub local_preserved: usize,
    pub untested: usize,
    pub nonempty_actions: bool,
    pub differences: Vec<(String, u32)>,
}
pub(super) struct Inputs {
    raw: String,
    rows: Vec<Vec<Value>>,
}
pub(super) fn inputs(d: &Connection) -> Result<Inputs> {
    let Text(raw)=d.scalar("SELECT p.impact_json FROM plans p JOIN operations o ON o.plan_id=p.plan_id WHERE p.plan_kind='sync' AND o.operation_id=(SELECT json_extract(counts_json,'$.operationId') FROM runs WHERE is_dry_run=0 AND trigger_kind='scheduled' AND ended_at IS NOT NULL ORDER BY rowid DESC LIMIT 1) AND length(p.impact_json)<=8000000")?else{return Err(Error::Schema)};
    let rows=d.rows("SELECT e.show_id,e.number,e.source_id,r.relative_path,r.file_id,r.availability,p.current_source_id,s.spec_json FROM episode_sources e JOIN releases r ON r.source_id=e.source_id AND r.show_id=e.show_id AND r.season=e.season AND r.number=e.number AND r.kind=e.kind JOIN shows s ON s.show_id=e.show_id AND s.season=e.season JOIN placements p ON p.show_id=e.show_id AND p.number=e.number AND p.kind=e.kind AND p.season=e.season WHERE r.source_kind='qb' AND e.relation IN ('winner','candidate') AND e.kind='main' ORDER BY e.show_id,e.number,e.source_id LIMIT 50001",&[])?;
    if rows.len() > 50000 {
        return Err(Error::Overflow);
    }
    Ok(Inputs { raw, rows })
}
#[derive(Default)]
struct Group {
    candidates: Vec<Candidate>,
    current: Option<serde_json::Value>,
    unsupported: bool,
}
impl Group {
    fn compare(self, show: &Show, n: u32, reference: &Json) -> Option<bool> {
        if self.unsupported || self.candidates.is_empty() {
            return None;
        }
        let candidates = reference.get("candidates")?.as_array()?;
        let ids: BTreeSet<_> = candidates
            .iter()
            .map(|c| c["sourceId"].as_str())
            .collect::<Option<_>>()?;
        if candidates.len() != ids.len()
            || ids
                != self
                    .candidates
                    .iter()
                    .map(|c| c.source_id.as_str())
                    .collect()
        {
            return Some(false);
        }
        let request = PlanRequest {
            show_id: show.id.clone(),
            context: show.context.clone(),
            candidates: self.candidates,
            current: vec![serde_json::from_value(self.current.clone()?).ok()?],
            prefs: Default::default(),
            spec: Default::default(),
            nfo_observations: None,
        };
        let r = plan(&request).ok()?;
        if r.episodes.len() != 1 || !r.unassigned.is_empty() {
            return None;
        }
        let e = &r.episodes[0];
        let source = reference["sourceId"].as_str()?;
        Some(
            e.action == Action::KeepCurrent
                && e.reason_code == "already_current"
                && e.number == i64::from(n)
                && e.season == show.season
                && reference["action"] == "keep_current"
                && reference["previousSourceId"] == source
                && e.candidate_key.as_ref()?.split_once('|')?.0 == source,
        )
    }
}
pub(super) fn evaluate(
    c: &Catalog,
    index: &BTreeMap<String, usize>,
    inputs: Inputs,
) -> Result<Comparison> {
    let mut groups = BTreeMap::<(usize, u32), Group>::new();
    let mut report = Comparison {
        candidates: inputs.rows.len(),
        ..Default::default()
    };
    for row in inputs.rows {
        let [
            Text(s),
            Int(n),
            Text(id),
            Text(path),
            file,
            Text(status),
            Text(current),
            Text(spec),
        ] = row.as_slice()
        else {
            return Err(Error::Schema);
        };
        let i = *index.get(s).ok_or(Error::Foreign)?;
        let n = positive(*n)?;
        let group = groups.entry((i, n)).or_default();
        let spec: Json = serde_json::from_str(spec).map_err(|_| Error::Corrupt)?;
        group.unsupported |= spec.as_object().is_none_or(|o| o.values().any(|v| v != ""))
            || !matches!(status.as_str(), "seeding" | "completed");
        let Text(file) = file else {
            group.unsupported = true;
            continue;
        };
        let name = path.rsplit(['/', '\\']).next().ok_or(Error::Corrupt)?;
        let mut candidate = Candidate::sample(id.clone(), name.into());
        candidate.relative_path = Some(path.clone());
        candidate.file_id = Some(file.clone());
        if id == current {
            group.current = Some(
                json!({"season":c.shows[i].season,"number":n,"stableKey":format!("{id}|{}",path.replace('\\',"/")),"fileId":file,"name":name,"repack":parse(name).is_ok_and(|p|p.repack)}),
            )
        }
        group.candidates.push(candidate);
    }
    let impact: Json = serde_json::from_str(&inputs.raw).map_err(|_| Error::Corrupt)?;
    report.nonempty_actions = !impact["actions"]
        .as_array()
        .ok_or(Error::Schema)?
        .is_empty();
    let mut reference = BTreeMap::new();
    for r in impact["decisions"].as_array().ok_or(Error::Schema)? {
        if r["kind"] != "main"
            || !matches!(
                r["action"].as_str(),
                Some("skip" | "keep_current" | "create" | "replace" | "pending")
            )
        {
            report.untested += 1;
            continue;
        }
        let Some(i) = r["showId"].as_str().and_then(|s| index.get(s)) else {
            report.unknown += 1;
            continue;
        };
        if r["season"] != c.shows[*i].season {
            report.unknown += 1;
            continue;
        }
        let Some(n) = r["number"].as_i64() else {
            report.unknown += 1;
            continue;
        };
        if reference.insert((*i, positive(n)?), r).is_some() {
            return Err(Error::Corrupt);
        }
    }
    for (i, show) in c.shows.iter().enumerate() {
        for e in &show.episodes {
            let key = (i, e.number);
            let r = reference.remove(&key);
            let outcome = if !e.identity || !e.matches {
                None
            } else if e.local {
                if r.is_some_and(|v| {
                    v["action"] == "skip"
                        && v["reasonCode"] == "source_missing"
                        && v["sourceId"].as_str().is_some_and(|id| {
                            format!("{:x}", Sha256::digest(id.as_bytes())) == e.origin_id
                        })
                }) {
                    report.local_preserved += 1;
                    continue;
                }
                Some(false)
            } else {
                groups
                    .remove(&key)
                    .and_then(|g| g.compare(show, e.number, r?))
            };
            match outcome {
                Some(true) => {
                    report.matched += 1;
                    continue;
                }
                Some(false) => report.different += 1,
                None => report.unknown += 1,
            }
            report.differences.push((show.id.clone(), e.number));
        }
    }
    report.unknown += reference.len();
    Ok(report)
}
