//! Deterministic, caller-driven scheduling for the four synthetic services.
//! The v1 policy is part of the log format. No wall clock, threads, or OS tasks.
use super::*;
use crate::persistent::{corrupt, valid_payload};
use anime_storage::{ScheduleLog, SnapshotEntry};

pub type Scheduler = Application<ScheduleLog>;
pub const PERIOD: u64 = 60;
const BACKOFF: [u64; 2] = [2, 4];

/// Elapsed synthetic seconds since the start of this lab run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyntheticClock(pub u64);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Trigger {
    Periodic,
    /// The original occurrence time stays fixed across delayed deliveries.
    Event {
        at: u64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Failure {
    Timeout,
    Unavailable,
    PermissionDenied,
    IdentityMismatch,
    StaleVersion,
    InvalidResponse,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Status {
    Succeeded { version: u64 },
    Backoff { reason: Failure, retry_at: u64 },
    Stopped { reason: Failure },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub service: ServiceKind,
    pub due: u64,
    pub number: u8,
    pub now: u64,
    pub trigger: Trigger,
    pub status: Status,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub enum Dispatch {
    NotDue { next_due: u64 },
    Waiting { due: u64, retry_at: u64 },
    Finished(Attempt),
    Superseded { due: u64 },
    Ran(Attempt),
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct ScheduleState {
    pub history: Vec<Attempt>,
    pub snapshots: BTreeMap<ServiceKind, TrustedSnapshot>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    attempt: Attempt,
    receipt: Option<RequestReceipt>,
}

#[derive(Default)]
pub(super) struct StateLog {
    history: Vec<Attempt>,
    trusted: MemoryHistory,
}

enum Decision {
    Run { due: u64, number: u8 },
    Skip(Dispatch),
}

fn operation(service: ServiceKind, due: u64, number: u8) -> String {
    format!("schedule-v1/{}/{due}/{number}", service.name())
}

fn failed(now: u64, number: u8, reason: Failure) -> Result<Status, AppError> {
    if matches!(reason, Failure::Timeout | Failure::Unavailable) {
        if let Some(delay) = BACKOFF.get(usize::from(number) - 1) {
            return Ok(Status::Backoff {
                reason,
                retry_at: now.checked_add(*delay).ok_or(AppError::InvalidRequest)?,
            });
        }
    }
    Ok(Status::Stopped { reason })
}

impl StateLog {
    fn decide(
        &self,
        service: ServiceKind,
        now: u64,
        trigger: Trigger,
    ) -> Result<Decision, AppError> {
        if self.history.last().is_some_and(|last| last.now > now) {
            return Err(AppError::ClockReversed);
        }
        // Reserve room for the window end and both possible delays.
        if now > u64::MAX - PERIOD {
            return Err(AppError::InvalidRequest);
        }
        let current = now / PERIOD * PERIOD;
        let due = match trigger {
            // Coalesce missed intervals. An event can run the same window early.
            Trigger::Periodic => current,
            Trigger::Event { at } if at <= now => at.max(1).div_ceil(PERIOD) * PERIOD,
            Trigger::Event { .. } => return Err(AppError::InvalidRequest),
        };
        let last = self.history.iter().rev().find(|row| row.service == service);
        // A delayed event must not resurrect a missed window. A pending retry
        // for exactly that window can still be resumed after its deadline.
        if due < current && !last.is_some_and(|a| a.due == due) {
            return Ok(Decision::Skip(Dispatch::Superseded { due }));
        }
        if let Some(last) = last {
            // An old event must never wake an unrelated pending retry.
            if due < last.due && matches!(trigger, Trigger::Event { .. }) {
                return Ok(Decision::Skip(Dispatch::Superseded { due }));
            }
            // At most one action per poll. Complete any pending retry before
            // admitting a newer window, even if the timer crossed a boundary.
            if let Status::Backoff { retry_at, .. } = last.status {
                return Ok(if now < retry_at {
                    Decision::Skip(Dispatch::Waiting {
                        due: last.due,
                        retry_at,
                    })
                } else {
                    Decision::Run {
                        due: last.due,
                        number: last.number + 1,
                    }
                });
            }
            if last.due == due {
                return Ok(Decision::Skip(Dispatch::Finished(*last)));
            }
            if due < last.due && due != 0 {
                return Ok(Decision::Skip(Dispatch::Superseded { due }));
            }
        }
        if due == 0 {
            return Ok(Decision::Skip(Dispatch::NotDue { next_due: PERIOD }));
        }
        Ok(Decision::Run { due, number: 1 })
    }

    // Reject inconsistent histories even when SQLite and the byte digests are valid.
    pub(super) fn restore(rows: &[SnapshotEntry]) -> Result<Self, AppError> {
        let mut state = Self::default();
        for row in rows {
            let record: Record = serde_json::from_str(&row.receipt).map_err(|_| corrupt())?;
            if serde_json::to_string(&record).map_err(|_| corrupt())? != row.receipt {
                return Err(corrupt());
            }
            let a = record.attempt;
            let Decision::Run { due, number } = state
                .decide(a.service, a.now, a.trigger)
                .map_err(|_| corrupt())?
            else {
                return Err(corrupt());
            };
            if (a.due, a.number) != (due, number) || row.key != operation(a.service, due, number) {
                return Err(corrupt());
            }
            match (a.status, record.receipt) {
                (Status::Succeeded { version }, Some(receipt))
                    if receipt.snapshot.service == a.service
                        && receipt.snapshot.version == version =>
                {
                    state.trusted.restore_receipt(&row.key, receipt)?;
                }
                (Status::Backoff { reason, .. } | Status::Stopped { reason }, None) => {
                    if failed(a.now, number, reason).map_err(|_| corrupt())? != a.status {
                        return Err(corrupt());
                    }
                }
                _ => return Err(corrupt()),
            }
            state.history.push(a);
        }
        Ok(state)
    }

    fn run(
        &mut self,
        services: &mut FakeServices,
        service: ServiceKind,
        now: u64,
        trigger: Trigger,
    ) -> Result<(Dispatch, Option<SnapshotEntry>), AppError> {
        let (due, number) = match self.decide(service, now, trigger)? {
            Decision::Skip(outcome) => return Ok((outcome, None)),
            Decision::Run { due, number } => (due, number),
        };
        let key = operation(service, due, number);
        let expected = self
            .trusted
            .snapshots
            .get(&service)
            .map_or(0, |s| s.version);
        let (status, receipt) = match self.trusted.observe(services, &key, service, expected) {
            Ok(ObserveOutcome::Applied(s)) if valid_payload(&s) => {
                let receipt = self.trusted.receipts.remove(&key).ok_or_else(corrupt)?;
                (Status::Succeeded { version: s.version }, Some(receipt))
            }
            // The temporary history is discarded. Never persist malformed data.
            Ok(ObserveOutcome::Applied(_)) | Err(AppError::InvalidRequest) => {
                (failed(now, number, Failure::InvalidResponse)?, None)
            }
            Ok(ObserveOutcome::Replayed(_)) => return Err(corrupt()),
            Err(error) => {
                let reason = match error {
                    AppError::Timeout => Failure::Timeout,
                    AppError::Unavailable => Failure::Unavailable,
                    AppError::PermissionDenied => Failure::PermissionDenied,
                    AppError::IdentityMismatch => Failure::IdentityMismatch,
                    AppError::StaleVersion => Failure::StaleVersion,
                    other => return Err(other),
                };
                (failed(now, number, reason)?, None)
            }
        };
        let attempt = Attempt {
            service,
            due,
            number,
            now,
            trigger,
            status,
        };
        let receipt = serde_json::to_string(&Record { attempt, receipt }).map_err(|_| corrupt())?;
        Ok((Dispatch::Ran(attempt), Some(SnapshotEntry { key, receipt })))
    }
}

impl Scheduler {
    /// Create a new isolated schedule. Retain the shelf and schedule IDs together.
    pub fn create(store: Store, services: FakeServices) -> Result<Self, AppError> {
        let history = ScheduleLog::create(&store)?;
        Ok(Self {
            store,
            services,
            history,
        })
    }

    pub fn open(store: Store, services: FakeServices, id: &str) -> Result<Self, AppError> {
        let history =
            ScheduleLog::open_checked(&store, id, |rows| StateLog::restore(rows).map(drop))?;
        Ok(Self {
            store,
            services,
            history,
        })
    }

    pub fn schedule_id(&self) -> &str {
        self.history.id()
    }

    pub fn state(&self) -> Result<ScheduleState, AppError> {
        let state = StateLog::restore(&self.history.read()?)?;
        Ok(ScheduleState {
            history: state.history,
            snapshots: state.trusted.snapshots,
        })
    }

    /// One synthetic read at most. Both trigger paths decide under the same
    /// cross-process slot lock and transaction. No callback can perform live work.
    pub fn dispatch(
        &mut self,
        service: ServiceKind,
        clock: SyntheticClock,
        trigger: Trigger,
    ) -> Result<Dispatch, AppError> {
        self.history.dispatch(|rows| {
            StateLog::restore(rows)?.run(&mut self.services, service, clock.0, trigger)
        })
    }
}

#[cfg(test)]
mod tests;
