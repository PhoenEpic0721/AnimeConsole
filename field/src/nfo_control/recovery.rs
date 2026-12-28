//! Lab readback policy. Each command makes a single check after a sealed
//! attempt. Incomplete observations survive a restart. No retry timer or
//! metadata update endpoint is involved.
use super::{Action, Source, jellyfin::Difference, single};
use crate::ntfs::{absent, create, require};
use serde::{Deserialize, Serialize};
use std::io;

const CHECK_LIMIT: u8 = 3;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Direction {
    Fill,
    Restore,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    Incomplete,
    ReadbackLimit,
    UnexpectedValue,
    UnattributedChange,
    ChangedAfterConfirmation,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Evidence {
    operation: String,
    direction: Direction,
    reason: Reason,
    check: u8,
    difference: Option<Difference>,
}

pub(super) enum Observation {
    Complete,
    Unchanged,
    Partial,
    Unknown,
    Review,
}

impl<S: Source> Action<'_, S> {
    /// A stop is sticky, even when the service later happens to look correct.
    /// Leave the original grant, baseline, attempts and file evidence intact.
    pub(super) fn stopped(&mut self, command: &str) -> io::Result<bool> {
        self.evidence = None;
        let path = self.record("review.json");
        if absent(&path)? {
            return Ok(false);
        }
        let note: Evidence = serde_json::from_slice(&single(&path)?)?;
        require(
            note.operation == self.id()
                && note.reason != Reason::Incomplete
                && matches!(
                    (note.direction, command),
                    (Direction::Fill, "apply") | (Direction::Restore, "withdraw")
                ),
            "operation requires manual review",
        )?;
        self.evidence = Some(note);
        Ok(true)
    }

    pub(super) fn observe(&mut self, direction: Direction) -> io::Result<Observation> {
        let (prefix, attempt, done, goal) = match direction {
            Direction::Fill => ("fill", "refresh-attempt", "confirmed", &self.expected),
            Direction::Restore => ("restore", "withdrawal-attempt", "restored", &self.before),
        };
        let attempted = !absent(&self.record(attempt))?;
        let mut check = 1;
        for n in 1..CHECK_LIMIT {
            let path = self.record(&format!("{prefix}-read-{n}.json"));
            if !absent(&path)? {
                let note: Evidence = serde_json::from_slice(&single(&path)?)?;
                require(
                    attempted
                        && check == n
                        && note.operation == self.id()
                        && note.direction == direction
                        && note.check == n
                        && note.reason == Reason::Incomplete,
                    "readback history changed",
                )?;
                check += 1;
            }
        }
        let current = self.current().ok();
        if current.as_ref() == Some(goal) {
            return Ok(Observation::Complete);
        }
        let difference = current.map(|fields| fields.difference(&self.before, &self.expected));
        let partial = difference.as_ref().is_some_and(Difference::partial);
        let reason = if difference.as_ref().is_some_and(Difference::drifted) {
            Reason::UnexpectedValue
        } else if difference.is_some() && !absent(&self.record(done))? {
            Reason::ChangedAfterConfirmation
        } else if partial && !attempted {
            Reason::UnattributedChange
        } else if attempted && check == CHECK_LIMIT {
            Reason::ReadbackLimit
        } else {
            Reason::Incomplete
        };
        let stop = reason != Reason::Incomplete;
        let result = if stop {
            Observation::Review
        } else if partial {
            Observation::Partial
        } else if difference.is_none() {
            Observation::Unknown
        } else {
            Observation::Unchanged
        };
        if attempted || stop {
            let note = Evidence {
                operation: self.id().into(),
                direction,
                reason,
                check: if attempted { check } else { 0 },
                difference,
            };
            let path = if stop {
                self.record("review.json")
            } else {
                self.record(&format!("{prefix}-read-{check}.json"))
            };
            create(&path, &serde_json::to_vec(&note)?)?;
            self.evidence = Some(note);
        }
        Ok(result)
    }
}
