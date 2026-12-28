//! Host contracts and an explicitly driven, offline runner.
//!
//! This module does not read the system clock, register Windows tasks, or create
//! a tray icon. It validates the data that a future host adapter may provide.

mod runner;
pub use runner::{HostError, HostRunner, HostTick};

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// v2 binds the plan to an application build. Scheduler storage stays at v1.
pub const HOST_CONTRACT_SCHEMA: u32 = 2;
const MAX_TOKEN_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ClockSample {
    pub wall_seconds: u64,
    pub monotonic_millis: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ClockObservation {
    pub sample: ClockSample,
    pub wall_delta: u64,
    pub monotonic_delta: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum ClockError {
    WallClockReversed,
    MonotonicReversed,
}

#[derive(Clone, Debug, Default)]
pub struct ClockBoundary {
    last: Option<ClockSample>,
}

impl ClockBoundary {
    pub fn observe(&mut self, sample: ClockSample) -> Result<ClockObservation, ClockError> {
        let (wall_delta, monotonic_delta) = match self.last {
            None => (0, 0),
            Some(previous) => {
                if sample.wall_seconds < previous.wall_seconds {
                    return Err(ClockError::WallClockReversed);
                }
                if sample.monotonic_millis < previous.monotonic_millis {
                    return Err(ClockError::MonotonicReversed);
                }
                (
                    sample.wall_seconds - previous.wall_seconds,
                    sample.monotonic_millis - previous.monotonic_millis,
                )
            }
        };
        self.last = Some(sample);
        Ok(ClockObservation {
            sample,
            wall_delta,
            monotonic_delta,
        })
    }

    pub fn last(&self) -> Option<ClockSample> {
        self.last
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum WakeReason {
    Periodic,
    Retry,
    Manual,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WakeRequest {
    pub wall_seconds: u64,
    pub reason: WakeReason,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TaskMode {
    Periodic,
    ManualOnly,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum FailurePolicy {
    KeepEnabled,
    DisableAfterFailure,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskPlan {
    pub task_id: String,
    pub application_version: String,
    pub version: u64,
    pub command_id: String,
    pub period_seconds: u64,
    pub mode: TaskMode,
    pub single_instance: bool,
    pub failure_policy: FailurePolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum TaskError {
    InvalidTaskId,
    InvalidCommandId,
    WrongApplicationVersion,
    UnsupportedScope,
    ZeroVersion,
    ZeroPeriod,
    NotFound,
    VersionMismatch,
    Conflict,
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && value.len() <= MAX_TOKEN_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

impl TaskPlan {
    pub fn validate(&self) -> Result<(), TaskError> {
        if !valid_token(&self.task_id) {
            return Err(TaskError::InvalidTaskId);
        }
        if !valid_token(&self.command_id) {
            return Err(TaskError::InvalidCommandId);
        }
        if self.application_version != env!("CARGO_PKG_VERSION") {
            return Err(TaskError::WrongApplicationVersion);
        }
        if self.version == 0 {
            return Err(TaskError::ZeroVersion);
        }
        if self.period_seconds == 0 && self.mode == TaskMode::Periodic {
            return Err(TaskError::ZeroPeriod);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TaskStatus {
    Active,
    Paused,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DryRunTask {
    pub plan: TaskPlan,
    pub status: TaskStatus,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TaskOperation {
    Register,
    Update,
    Pause,
    Resume,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum TaskChange {
    Applied(TaskOperation),
    Unchanged,
}

#[derive(Clone, Debug)]
struct RegisteredTask {
    task: DryRunTask,
    // Only an applied update can be retried. Registration and deletion reset this.
    updated_from: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DryRunTaskRegistry {
    tasks: BTreeMap<String, RegisteredTask>,
    operations: Vec<TaskOperation>,
}

impl DryRunTaskRegistry {
    pub fn register(&mut self, plan: TaskPlan) -> Result<TaskChange, TaskError> {
        plan.validate()?;
        if let Some(existing) = self.tasks.get(&plan.task_id) {
            return if existing.task.plan == plan {
                Ok(TaskChange::Unchanged)
            } else {
                Err(TaskError::Conflict)
            };
        }
        let key = plan.task_id.clone();
        self.tasks.insert(
            key,
            RegisteredTask {
                task: DryRunTask {
                    plan,
                    status: TaskStatus::Active,
                },
                updated_from: None,
            },
        );
        self.operations.push(TaskOperation::Register);
        Ok(TaskChange::Applied(TaskOperation::Register))
    }

    pub fn update(
        &mut self,
        plan: TaskPlan,
        expected_version: u64,
    ) -> Result<TaskChange, TaskError> {
        plan.validate()?;
        let existing = self
            .tasks
            .get_mut(&plan.task_id)
            .ok_or(TaskError::NotFound)?;
        let current = &existing.task.plan;
        if existing.updated_from == Some(expected_version) && current == &plan {
            return Ok(TaskChange::Unchanged);
        }
        if current.version != expected_version || plan.version <= current.version {
            return Err(TaskError::VersionMismatch);
        }
        if (
            current.command_id.as_str(),
            current.mode,
            current.single_instance,
        ) != (plan.command_id.as_str(), plan.mode, plan.single_instance)
        {
            return Err(TaskError::UnsupportedScope);
        }
        existing.task.plan = plan;
        existing.updated_from = Some(expected_version);
        self.operations.push(TaskOperation::Update);
        Ok(TaskChange::Applied(TaskOperation::Update))
    }

    pub fn pause(&mut self, task_id: &str, expected_version: u64) -> Result<TaskChange, TaskError> {
        let task = &mut self.tasks.get_mut(task_id).ok_or(TaskError::NotFound)?.task;
        if task.plan.version != expected_version {
            return Err(TaskError::VersionMismatch);
        }
        if task.status == TaskStatus::Paused {
            return Ok(TaskChange::Unchanged);
        }
        task.status = TaskStatus::Paused;
        self.operations.push(TaskOperation::Pause);
        Ok(TaskChange::Applied(TaskOperation::Pause))
    }

    pub fn resume(
        &mut self,
        task_id: &str,
        expected_version: u64,
    ) -> Result<TaskChange, TaskError> {
        let task = &mut self.tasks.get_mut(task_id).ok_or(TaskError::NotFound)?.task;
        if task.plan.version != expected_version {
            return Err(TaskError::VersionMismatch);
        }
        if task.status == TaskStatus::Active {
            return Ok(TaskChange::Unchanged);
        }
        task.status = TaskStatus::Active;
        self.operations.push(TaskOperation::Resume);
        Ok(TaskChange::Applied(TaskOperation::Resume))
    }

    pub fn delete(
        &mut self,
        task_id: &str,
        expected_version: u64,
    ) -> Result<TaskChange, TaskError> {
        let version = self.get(task_id).ok_or(TaskError::NotFound)?.plan.version;
        if version != expected_version {
            return Err(TaskError::VersionMismatch);
        }
        self.tasks.remove(task_id);
        self.operations.push(TaskOperation::Delete);
        Ok(TaskChange::Applied(TaskOperation::Delete))
    }

    pub fn get(&self, task_id: &str) -> Option<&DryRunTask> {
        self.tasks.get(task_id).map(|entry| &entry.task)
    }

    pub fn operations(&self) -> &[TaskOperation] {
        &self.operations
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum RunnerStatus {
    Idle,
    Waiting,
    Running,
    Retrying,
    Stopped,
    Disabled,
    Corrupt,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TrayErrorClass {
    Clock,
    Service,
    Permission,
    Corrupt,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrayState {
    pub status: RunnerStatus,
    pub last_run_wall_seconds: Option<u64>,
    pub next_wake_wall_seconds: Option<u64>,
    pub error: Option<TrayErrorClass>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum TrayIntent {
    OpenPreview,
    RunNow,
    ShowDiagnostics,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrayCommand {
    OpenPreview,
    RequestRun,
    ShowDiagnostics,
    Exit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum TrayError {
    Disabled,
    Corrupt,
}

impl TrayState {
    pub fn summary(&self) -> String {
        let last = self
            .last_run_wall_seconds
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let next = self
            .next_wake_wall_seconds
            .map_or_else(|| "none".to_owned(), |value| value.to_string());
        let error = self
            .error
            .map_or_else(|| "none".to_owned(), |value| format!("{value:?}"));
        format!(
            "status={:?};last={last};next={next};error={error}",
            self.status
        )
    }

    pub fn route(&self, intent: TrayIntent) -> Result<TrayCommand, TrayError> {
        match (self.status, intent) {
            (RunnerStatus::Disabled, TrayIntent::RunNow) => Err(TrayError::Disabled),
            (RunnerStatus::Corrupt, TrayIntent::RunNow) => Err(TrayError::Corrupt),
            (_, TrayIntent::OpenPreview) => Ok(TrayCommand::OpenPreview),
            (_, TrayIntent::RunNow) => Ok(TrayCommand::RequestRun),
            (_, TrayIntent::ShowDiagnostics) => Ok(TrayCommand::ShowDiagnostics),
            (_, TrayIntent::Exit) => Ok(TrayCommand::Exit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(version: u64) -> TaskPlan {
        TaskPlan {
            task_id: "ac02-check".into(),
            application_version: env!("CARGO_PKG_VERSION").into(),
            version,
            command_id: "run-check".into(),
            period_seconds: 60,
            mode: TaskMode::Periodic,
            single_instance: true,
            failure_policy: FailurePolicy::KeepEnabled,
        }
    }

    #[test]
    fn clock_boundary_keeps_forward_deltas_and_rejects_reversal() {
        let mut boundary = ClockBoundary::default();
        assert_eq!(
            boundary.observe(ClockSample {
                wall_seconds: 60,
                monotonic_millis: 1_000,
            }),
            Ok(ClockObservation {
                sample: ClockSample {
                    wall_seconds: 60,
                    monotonic_millis: 1_000,
                },
                wall_delta: 0,
                monotonic_delta: 0,
            })
        );
        assert_eq!(
            boundary.observe(ClockSample {
                wall_seconds: 61,
                monotonic_millis: 1_250,
            }),
            Ok(ClockObservation {
                sample: ClockSample {
                    wall_seconds: 61,
                    monotonic_millis: 1_250,
                },
                wall_delta: 1,
                monotonic_delta: 250,
            })
        );
        assert_eq!(
            boundary.observe(ClockSample {
                wall_seconds: 60,
                monotonic_millis: 1_500,
            }),
            Err(ClockError::WallClockReversed)
        );
        assert_eq!(
            boundary.last(),
            Some(ClockSample {
                wall_seconds: 61,
                monotonic_millis: 1_250
            })
        );
    }

    #[test]
    fn clock_boundary_rejects_monotonic_reversal_without_mutating_last_sample() {
        let mut boundary = ClockBoundary::default();
        boundary
            .observe(ClockSample {
                wall_seconds: 60,
                monotonic_millis: 1_000,
            })
            .unwrap();
        assert_eq!(
            boundary.observe(ClockSample {
                wall_seconds: 61,
                monotonic_millis: 999,
            }),
            Err(ClockError::MonotonicReversed)
        );
        assert_eq!(boundary.last().unwrap().monotonic_millis, 1_000);
    }

    #[test]
    fn task_registry_is_idempotent_and_keeps_operations_local() {
        let mut registry = DryRunTaskRegistry::default();
        let first = plan(1);
        assert_eq!(
            registry.register(first.clone()),
            Ok(TaskChange::Applied(TaskOperation::Register))
        );
        assert_eq!(registry.register(first), Ok(TaskChange::Unchanged));
        assert_eq!(registry.operations(), &[TaskOperation::Register]);
        assert_eq!(
            registry.get("ac02-check").unwrap().status,
            TaskStatus::Active
        );
    }

    #[test]
    fn task_registry_requires_a_forward_version_for_updates() {
        let mut registry = DryRunTaskRegistry::default();
        registry.register(plan(1)).unwrap();
        assert_eq!(registry.update(plan(1), 1), Err(TaskError::VersionMismatch));
        assert_eq!(registry.update(plan(2), 2), Err(TaskError::VersionMismatch));
        let mut changed = plan(2);
        changed.failure_policy = FailurePolicy::DisableAfterFailure;
        assert_eq!(
            registry.update(changed, 1),
            Ok(TaskChange::Applied(TaskOperation::Update))
        );
        assert_eq!(registry.get("ac02-check").unwrap().plan.version, 2);
    }

    #[test]
    fn only_the_last_committed_update_can_be_retried_without_a_write() {
        let mut registry = DryRunTaskRegistry::default();
        registry.register(plan(1)).unwrap();
        assert_eq!(registry.update(plan(1), 0), Err(TaskError::VersionMismatch));
        registry.update(plan(3), 1).unwrap();
        registry.pause("ac02-check", 3).unwrap();
        assert_eq!(registry.update(plan(3), 1), Ok(TaskChange::Unchanged));
        assert_eq!(
            registry.get("ac02-check").unwrap().status,
            TaskStatus::Paused
        );
        let mut different = plan(3);
        different.failure_policy = FailurePolicy::DisableAfterFailure;
        assert_eq!(
            registry.update(different, 1),
            Err(TaskError::VersionMismatch)
        );
        assert_eq!(registry.update(plan(3), 2), Err(TaskError::VersionMismatch));
        assert_eq!(registry.operations().len(), 3);
        registry.update(plan(4), 3).unwrap();
        assert_eq!(registry.update(plan(3), 1), Err(TaskError::VersionMismatch));
        registry.delete("ac02-check", 4).unwrap();
        registry.register(plan(4)).unwrap();
        assert_eq!(registry.update(plan(4), 3), Err(TaskError::VersionMismatch));
    }

    #[test]
    fn wrong_build_scope_and_unknown_fields_cannot_mutate_a_task() {
        let mut registry = DryRunTaskRegistry::default();
        registry.register(plan(1)).unwrap();
        let mut changed = plan(2);
        changed.command_id = "other".into();
        assert_eq!(
            registry.update(changed, 1),
            Err(TaskError::UnsupportedScope)
        );
        let mut wrong = plan(2);
        wrong.application_version = "old".into();
        assert_eq!(
            registry.update(wrong, 1),
            Err(TaskError::WrongApplicationVersion)
        );
        for (key, value) in [("mode", "Unknown"), ("path", "forbidden")] {
            let mut json = serde_json::to_value(plan(2)).unwrap();
            json[key] = value.into();
            assert!(serde_json::from_value::<TaskPlan>(json).is_err());
        }
        assert!(serde_json::from_str::<TrayIntent>(r#""Unknown""#).is_err());
        assert_eq!(registry.get("ac02-check").unwrap().plan, plan(1));
        assert_eq!(registry.operations(), &[TaskOperation::Register]);
    }

    #[test]
    fn task_registry_rejects_paths_and_zero_periods_before_dry_run() {
        let mut registry = DryRunTaskRegistry::default();
        let mut path = plan(1);
        path.command_id = "C:\\ac02\\run.exe".into();
        assert_eq!(registry.register(path), Err(TaskError::InvalidCommandId));
        let mut zero = plan(1);
        zero.period_seconds = 0;
        assert_eq!(registry.register(zero), Err(TaskError::ZeroPeriod));
        assert!(registry.operations().is_empty());
    }

    #[test]
    fn task_registry_pause_resume_and_delete_use_expected_version() {
        let mut registry = DryRunTaskRegistry::default();
        registry.register(plan(1)).unwrap();
        assert_eq!(
            registry.pause("ac02-check", 9),
            Err(TaskError::VersionMismatch)
        );
        assert_eq!(
            registry.pause("ac02-check", 1),
            Ok(TaskChange::Applied(TaskOperation::Pause))
        );
        assert_eq!(
            registry.resume("ac02-check", 1),
            Ok(TaskChange::Applied(TaskOperation::Resume))
        );
        assert_eq!(
            registry.delete("ac02-check", 1),
            Ok(TaskChange::Applied(TaskOperation::Delete))
        );
        assert!(registry.get("ac02-check").is_none());
    }

    #[test]
    fn tray_summary_is_bounded_to_status_and_clock_fields() {
        let state = TrayState {
            status: RunnerStatus::Waiting,
            last_run_wall_seconds: Some(60),
            next_wake_wall_seconds: Some(120),
            error: Some(TrayErrorClass::Service),
        };
        assert_eq!(
            state.summary(),
            "status=Waiting;last=60;next=120;error=Service"
        );
        assert!(!state.summary().contains("synthetic://"));
        assert!(!state.summary().contains("\\"));
    }

    #[test]
    fn tray_rejects_run_requests_when_disabled_or_corrupt() {
        let disabled = TrayState {
            status: RunnerStatus::Disabled,
            last_run_wall_seconds: None,
            next_wake_wall_seconds: None,
            error: None,
        };
        assert_eq!(disabled.route(TrayIntent::RunNow), Err(TrayError::Disabled));
        assert_eq!(disabled.route(TrayIntent::Exit), Ok(TrayCommand::Exit));
        let corrupt = TrayState {
            status: RunnerStatus::Corrupt,
            ..disabled
        };
        assert_eq!(corrupt.route(TrayIntent::RunNow), Err(TrayError::Corrupt));
        assert_eq!(
            corrupt.route(TrayIntent::ShowDiagnostics),
            Ok(TrayCommand::ShowDiagnostics)
        );
    }
}
