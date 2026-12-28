//! One in-process fake host per synthetic service. No loop or wall-clock source.
use super::*;
use crate::{
    AppError, FakeServices, ServiceKind,
    scheduler::{
        Dispatch, Failure, PERIOD, ScheduleState, Scheduler, Status, SyntheticClock, Trigger,
    },
};

#[derive(Debug, Eq, PartialEq)]
pub enum HostError {
    Clock(ClockError),
    Task(TaskError),
    Tray(TrayError),
    Exited,
    InvalidInput,
    Application(AppError),
}

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct HostTick {
    pub clock: ClockObservation,
    // Lateness against the previous requested wait, never a scheduling input.
    pub wake_deviation_ms: Option<i128>,
    pub decision: Dispatch,
}

pub struct HostRunner {
    scheduler: Scheduler,
    service: ServiceKind,
    clock: ClockBoundary,
    task: TaskPlan,
    tray: TrayState,
    wake: Option<WakeRequest>,
    window_open: bool,
    exited: bool,
}

impl HostRunner {
    pub fn validate_plan(task: &TaskPlan) -> Result<(), TaskError> {
        task.validate()?;
        if task.command_id != "run-check"
            || !task.single_instance
            || task.mode != TaskMode::Periodic
            || task.period_seconds != PERIOD
        {
            return Err(TaskError::UnsupportedScope);
        }
        Ok(())
    }

    /// Bind an immutable, validated dry-run plan for this offline session only.
    pub fn new(
        scheduler: Scheduler,
        service: ServiceKind,
        registered: &DryRunTask,
    ) -> Result<Self, HostError> {
        let task = &registered.plan;
        Self::validate_plan(task).map_err(HostError::Task)?;
        if registered.status != TaskStatus::Active {
            return Err(HostError::Task(TaskError::UnsupportedScope));
        }
        Ok(Self {
            scheduler,
            service,
            task: task.clone(),
            clock: ClockBoundary::default(),
            wake: None,
            tray: TrayState {
                status: RunnerStatus::Idle,
                last_run_wall_seconds: None,
                next_wake_wall_seconds: None,
                error: None,
            },
            window_open: false,
            exited: false,
        })
    }

    pub fn tray(&self) -> TrayState {
        self.tray
    }

    /// Rebuild derived runtime state from the checked schedule without a service read.
    /// A new process starts hidden with a fresh monotonic epoch. The DB guards UTC order.
    pub fn recover(
        scheduler: Scheduler,
        service: ServiceKind,
        registered: &DryRunTask,
    ) -> Result<Self, HostError> {
        let mut host = Self::new(scheduler, service, registered)?;
        let state = host.state().map_err(HostError::Application)?;
        if let Some(last) = state.history.iter().rev().find(|a| a.service == service) {
            host.project(&Dispatch::Finished(*last), last.now);
            if host.wake.is_none() && host.tray.status != RunnerStatus::Disabled {
                return Err(HostError::InvalidInput);
            }
        }
        Ok(host)
    }
    pub fn wake(&self) -> Option<WakeRequest> {
        self.wake
    }
    pub fn window_open(&self) -> bool {
        self.window_open
    }
    pub fn exited(&self) -> bool {
        self.exited
    }
    pub fn last_sample(&self) -> Option<ClockSample> {
        self.clock.last()
    }
    pub fn state(&self) -> Result<ScheduleState, AppError> {
        self.scheduler.state()
    }
    pub fn fake_services_mut(&mut self) -> &mut FakeServices {
        self.scheduler.fake_services_mut()
    }

    fn ensure_active(&self) -> Result<(), HostError> {
        if self.exited {
            return Err(HostError::Exited);
        }
        Ok(())
    }

    pub fn close_window(&mut self) -> Result<(), HostError> {
        self.ensure_active()?;
        self.window_open = false;
        Ok(())
    }

    /// The UI can request work only through the same scheduler as timer wakes.
    pub fn intent(
        &mut self,
        intent: TrayIntent,
        sample: Option<ClockSample>,
    ) -> Result<Option<HostTick>, HostError> {
        self.ensure_active()?;
        let command = self.tray.route(intent).map_err(HostError::Tray)?;
        match (command, sample) {
            (TrayCommand::RequestRun, Some(now)) => return self.dispatch(now, true).map(Some),
            (TrayCommand::OpenPreview, None) => self.window_open = true,
            (TrayCommand::ShowDiagnostics, None) => (),
            (TrayCommand::Exit, None) => {
                self.exited = true;
                self.window_open = false;
                self.set_wake(None);
                self.tray.status = RunnerStatus::Stopped;
            }
            _ => return Err(HostError::InvalidInput),
        }
        Ok(None)
    }

    pub fn timer(&mut self, sample: ClockSample) -> Result<HostTick, HostError> {
        self.ensure_active()?;
        self.tray
            .route(TrayIntent::RunNow)
            .map_err(HostError::Tray)?;
        self.dispatch(sample, false)
    }

    fn set_wake(&mut self, wake: Option<WakeRequest>) {
        self.wake = wake;
        self.tray.next_wake_wall_seconds = wake.map(|w| w.wall_seconds);
    }

    fn dispatch(&mut self, sample: ClockSample, manual: bool) -> Result<HostTick, HostError> {
        let now = sample.wall_seconds;
        // Allow room for an early event's window and the next period before any read.
        if now > u64::MAX - 2 * PERIOD {
            return Err(HostError::InvalidInput);
        }
        let mut boundary = self.clock.clone();
        let clock = boundary.observe(sample).map_err(|error| {
            self.tray.error = Some(TrayErrorClass::Clock);
            HostError::Clock(error)
        })?;
        let wake_deviation_ms =
            self.wake
                .zip(self.clock.last())
                .filter(|_| !manual)
                .map(|(wake, last)| {
                    let wait = wake.wall_seconds.saturating_sub(last.wall_seconds);
                    i128::from(clock.monotonic_delta) - i128::from(wait) * 1000
                });
        let trigger = if manual {
            Trigger::Event { at: now }
        } else {
            Trigger::Periodic
        };
        let decision = self
            .scheduler
            .dispatch(self.service, SyntheticClock(now), trigger)
            .map_err(|error| {
                match error {
                    AppError::ClockReversed => self.tray.error = Some(TrayErrorClass::Clock),
                    AppError::Storage(anime_storage::Error::Busy) => {
                        self.tray.error = Some(TrayErrorClass::Service)
                    }
                    _ => {
                        self.tray.status = RunnerStatus::Corrupt;
                        self.tray.error = Some(TrayErrorClass::Corrupt);
                        self.set_wake(None);
                    }
                }
                HostError::Application(error)
            })?;
        self.clock = boundary;
        self.project(&decision, now);
        Ok(HostTick {
            clock,
            wake_deviation_ms,
            decision,
        })
    }

    fn project(&mut self, decision: &Dispatch, now: u64) {
        let periodic = |at| {
            Some(WakeRequest {
                wall_seconds: at,
                reason: WakeReason::Periodic,
            })
        };
        let retry = |at| {
            Some(WakeRequest {
                wall_seconds: at,
                reason: WakeReason::Retry,
            })
        };
        let wake = match *decision {
            Dispatch::Ran(a) | Dispatch::Finished(a) => {
                self.tray.last_run_wall_seconds = Some(a.now);
                let next = a
                    .due
                    .checked_add(PERIOD)
                    .and_then(|due| periodic(due.max(now)));
                match a.status {
                    Status::Succeeded { .. } => {
                        self.tray.status = RunnerStatus::Waiting;
                        self.tray.error = None;
                        next
                    }
                    Status::Backoff { retry_at, .. } => {
                        self.tray.status = RunnerStatus::Retrying;
                        self.tray.error = Some(TrayErrorClass::Service);
                        retry(retry_at)
                    }
                    Status::Stopped { reason } => {
                        self.tray.error = Some(match reason {
                            Failure::PermissionDenied => TrayErrorClass::Permission,
                            _ => TrayErrorClass::Service,
                        });
                        if self.task.failure_policy == FailurePolicy::DisableAfterFailure {
                            self.tray.status = RunnerStatus::Disabled;
                            None
                        } else {
                            self.tray.status = RunnerStatus::Stopped;
                            next
                        }
                    }
                }
            }
            Dispatch::Waiting { retry_at, .. } => {
                self.tray.status = RunnerStatus::Retrying;
                self.tray.error = Some(TrayErrorClass::Service);
                retry(retry_at)
            }
            Dispatch::NotDue { next_due } => {
                if self.wake.is_none() {
                    self.tray.status = RunnerStatus::Waiting;
                    self.tray.error = None;
                }
                self.wake.or_else(|| periodic(next_due))
            }
            Dispatch::Superseded { .. } => self
                .wake
                .or_else(|| periodic(now / PERIOD * PERIOD + PERIOD)),
        };
        self.set_wake(wake);
    }
}

#[cfg(test)]
mod tests;
