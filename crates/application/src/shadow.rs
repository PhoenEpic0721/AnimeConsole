//! A pure differential ledger for anonymized observation windows. It has no I/O,
//! service handles, wall-clock access or authority to grant a cutover.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const WEEK: u64 = 7 * 24 * 60 * 60;
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub enum Proposal {
    Keep,
    Create,
    Replace,
    Pending,
    Skip,
    Unknown,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    /// Opaque locally assigned aliases, never addresses, filenames or credentials.
    pub episode: u64,
    pub source: u64,
    pub proposal: Proposal,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub start: u64,
    pub end: u64,
    pub complete: bool,
    pub original_only_writer: bool,
    pub reference: Vec<Observation>,
    pub candidate: Vec<Observation>,
}
#[derive(Debug, Eq, PartialEq, Serialize)]
pub enum Difference {
    MissingReference,
    MissingCandidate,
    Unknown,
    Identity,
    Action,
    ReferenceChanged,
    CandidateChanged,
}
#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Finding {
    pub start: u64,
    pub episode: u64,
    pub cause: Difference,
    pub reference: Option<Observation>,
    pub candidate: Option<Observation>,
}
#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct Report {
    pub seconds: u64,
    pub covers_week: bool,
    pub windows: usize,
    pub compared: usize,
    pub findings: Vec<Finding>,
}
#[derive(Debug, Eq, PartialEq)]
pub enum Problem {
    NoEvidence,
    UnconfirmedWriter,
    Incomplete,
    Discontinuous,
    Ambiguous,
}
fn index(rows: &[Observation]) -> Result<BTreeMap<u64, Observation>, Problem> {
    let mut map = BTreeMap::new();
    for r in rows {
        if r.episode == 0 || map.insert(r.episode, *r).is_some() {
            return Err(Problem::Ambiguous);
        }
    }
    Ok(map)
}
pub fn compare(windows: &[Window]) -> Result<Report, Problem> {
    let start = windows.first().ok_or(Problem::NoEvidence)?.start;
    let mut cursor = start;
    let mut findings = vec![];
    let mut compared = 0;
    let mut previous = [BTreeMap::new(), BTreeMap::new()];
    for w in windows {
        if !w.original_only_writer {
            return Err(Problem::UnconfirmedWriter);
        }
        if !w.complete {
            return Err(Problem::Incomplete);
        }
        if w.start != cursor || w.end <= cursor {
            return Err(Problem::Discontinuous);
        }
        let a = index(&w.reference)?;
        let b = index(&w.candidate)?;
        let keys = a
            .keys()
            .chain(b.keys())
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        for episode in keys {
            let reference = a.get(&episode).copied();
            let candidate = b.get(&episode).copied();
            let mut push = |cause| {
                findings.push(Finding {
                    start: cursor,
                    episode,
                    cause,
                    reference,
                    candidate,
                })
            };
            match (reference, candidate) {
                (None, _) => push(Difference::MissingReference),
                (_, None) => push(Difference::MissingCandidate),
                (Some(x), Some(y)) => {
                    compared += 1;
                    if x.source != y.source {
                        push(Difference::Identity);
                    }
                    if x.proposal != y.proposal {
                        push(Difference::Action);
                    }
                }
            }
            for (idx, row) in [reference, candidate].into_iter().enumerate() {
                if let Some(r) = row {
                    if r.source == 0 || r.proposal == Proposal::Unknown {
                        push(Difference::Unknown);
                    }
                    if r.source != 0
                        && previous[idx]
                            .insert(episode, r.source)
                            .is_some_and(|old| old != r.source)
                    {
                        push(if idx == 0 {
                            Difference::ReferenceChanged
                        } else {
                            Difference::CandidateChanged
                        });
                    }
                }
            }
        }
        cursor = w.end;
    }
    if compared == 0 && findings.is_empty() {
        return Err(Problem::NoEvidence);
    }
    Ok(Report {
        seconds: cursor - start,
        covers_week: cursor - start >= WEEK,
        windows: windows.len(),
        compared,
        findings,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Window {
        let row = Observation {
            episode: 1,
            source: 8,
            proposal: Proposal::Keep,
        };
        Window {
            start: 0,
            end: WEEK - 1,
            complete: true,
            original_only_writer: true,
            reference: vec![row],
            candidate: vec![row],
        }
    }
    #[test]
    fn short_or_discontinuous_data_does_not_count_as_a_week() {
        let w = sample();
        assert!(!compare(std::slice::from_ref(&w)).unwrap().covers_week);
        let mut v = w.clone();
        v.start = WEEK;
        v.end = WEEK + 1;
        assert_eq!(
            compare(&[w.clone(), v.clone()]),
            Err(Problem::Discontinuous)
        );
        v.start = WEEK - 1;
        v.end = WEEK;
        let report = compare(&[w, v]).unwrap();
        assert!(report.covers_week && report.findings.is_empty());
    }
    #[test]
    fn explain_identity_and_action_changes_separately() {
        let w = sample();
        let mut v = w.clone();
        v.start = v.end;
        v.end += 2;
        v.candidate[0].source = 12;
        v.candidate[0].proposal = Proposal::Replace;
        let r = compare(&[w, v]).unwrap();
        assert_eq!(
            r.findings.into_iter().map(|f| f.cause).collect::<Vec<_>>(),
            [
                Difference::Identity,
                Difference::Action,
                Difference::CandidateChanged
            ]
        );
    }
    #[test]
    fn unknown_missing_or_ambiguous_is_never_a_clean_match() {
        let mut w = sample();
        w.candidate.clear();
        assert_eq!(
            compare(&[w.clone()]).unwrap().findings[0].cause,
            Difference::MissingCandidate
        );
        w.reference.clear();
        assert_eq!(compare(&[w]), Err(Problem::NoEvidence));
        let mut w = sample();
        w.candidate[0].proposal = Proposal::Unknown;
        assert!(
            compare(&[w.clone()])
                .unwrap()
                .findings
                .iter()
                .any(|f| f.cause == Difference::Unknown)
        );
        w.reference.push(w.reference[0]);
        assert_eq!(compare(&[w]), Err(Problem::Ambiguous));
        let mut w = sample();
        w.original_only_writer = false;
        assert_eq!(compare(&[w]), Err(Problem::UnconfirmedWriter));
        let mut w = sample();
        w.complete = false;
        assert_eq!(compare(&[w]), Err(Problem::Incomplete));
    }
}
