use super::*;
use crate::{FailureKind, ServiceKind::Rss, ServiceReply};
use anime_storage::Store;

fn task() -> DryRunTask {
    DryRunTask {
        status: TaskStatus::Active,
        plan: TaskPlan {
            application_version: env!("CARGO_PKG_VERSION").to_owned(),
            task_id: "fake".into(),
            version: 1,
            command_id: "run-check".into(),
            period_seconds: PERIOD,
            mode: TaskMode::Periodic,
            single_instance: true,
            failure_policy: FailurePolicy::KeepEnabled,
        },
    }
}

fn start(t: &DryRunTask) -> Result<HostRunner, HostError> {
    let scheduler = Scheduler::create(Store::create().unwrap(), FakeServices::synthetic()).unwrap();
    HostRunner::new(scheduler, Rss, t)
}

fn at(wall_seconds: u64, monotonic_millis: u64) -> ClockSample {
    ClockSample {
        wall_seconds,
        monotonic_millis,
    }
}

#[test]
fn timer_and_click_share_one_window_even_with_a_closed_window() {
    let mut h = start(&task()).unwrap();
    h.intent(TrayIntent::OpenPreview, None).unwrap();
    assert!(h.window_open());
    let event = h
        .intent(TrayIntent::RunNow, Some(at(12, 10)))
        .unwrap()
        .unwrap();
    assert!(matches!(event.decision, Dispatch::Ran(_)));
    h.close_window().unwrap();
    let before = h.state().unwrap();
    assert!(!h.window_open() && !h.exited());
    let duplicate = h
        .intent(TrayIntent::RunNow, Some(at(13, 20)))
        .unwrap()
        .unwrap();
    assert!(matches!(duplicate.decision, Dispatch::Finished(_)));
    assert!(matches!(
        h.timer(at(60, 21)).unwrap().decision,
        Dispatch::Finished(_)
    ));
    assert_eq!(h.tray().last_run_wall_seconds, Some(12));
    assert_eq!(h.tray().next_wake_wall_seconds, Some(120));
    h.intent(TrayIntent::OpenPreview, None).unwrap();
    assert!(h.window_open());
    h.intent(TrayIntent::Exit, None).unwrap();
    assert!(h.exited() && !h.window_open());
    assert_eq!(h.wake(), None);
    assert_eq!(h.timer(at(120, 30)), Err(HostError::Exited));
    for intent in [
        TrayIntent::RunNow,
        TrayIntent::OpenPreview,
        TrayIntent::Exit,
    ] {
        assert_eq!(h.intent(intent, None), Err(HostError::Exited));
    }
    assert_eq!(h.state().unwrap(), before);
    assert_eq!(h.fake_services_mut().read_count(Rss), 1);
}

#[test]
fn clock_rejection_keeps_evidence_and_large_jump_coalesces() {
    let mut h = start(&task()).unwrap();
    h.timer(at(60, 500)).unwrap();
    h.timer(at(75, 510)).unwrap(); // A skipped trigger advances only the host boundary.
    let before = h.state().unwrap();
    let wake = h.wake();
    assert_eq!(
        h.timer(at(74, 520)),
        Err(HostError::Clock(ClockError::WallClockReversed))
    );
    assert_eq!(
        h.timer(at(90, 499)),
        Err(HostError::Clock(ClockError::MonotonicReversed))
    );
    assert_eq!(h.timer(at(u64::MAX, 700)), Err(HostError::InvalidInput));
    assert_eq!(h.last_sample(), Some(at(75, 510)));
    assert_eq!(h.state().unwrap(), before);
    assert_eq!(h.wake(), wake);
    assert_eq!(h.tray().error, Some(TrayErrorClass::Clock));
    assert_eq!(h.fake_services_mut().read_count(Rss), 1);
    h.fake_services_mut()
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    let jump = h.timer(at(601, 610)).unwrap();
    assert_eq!(jump.wake_deviation_ms, Some(-44900));
    assert_eq!(jump.clock.wall_delta, 526);
    assert_eq!(h.tray().error, None);
    assert_eq!(h.tray().next_wake_wall_seconds, Some(660));
    assert_eq!(h.state().unwrap().history.len(), 2);
    assert_eq!(h.fake_services_mut().read_count(Rss), 2);
}

#[test]
fn backoff_blocks_early_click_and_recovery_preserves_schedule() {
    let mut h = start(&task()).unwrap();
    h.fake_services_mut().set(
        Rss,
        ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
    );
    h.timer(at(60, 0)).unwrap();
    assert_eq!(
        h.wake(),
        Some(WakeRequest {
            wall_seconds: 62,
            reason: WakeReason::Retry
        })
    );
    let blocked = h
        .intent(TrayIntent::RunNow, Some(at(61, 1000)))
        .unwrap()
        .unwrap();
    assert!(matches!(
        blocked.decision,
        Dispatch::Waiting { retry_at: 62, .. }
    ));
    assert_eq!(h.fake_services_mut().read_count(Rss), 1);
    assert_eq!(h.timer(at(62, 2008)).unwrap().wake_deviation_ms, Some(8));
    assert_eq!(h.tray().status, RunnerStatus::Retrying);
    assert_eq!(h.tray().next_wake_wall_seconds, Some(66));
    h.fake_services_mut()
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 1));
    h.timer(at(181, 6008)).unwrap(); // finish retry first, then suggest a single immediate poll
    assert_eq!(h.tray().status, RunnerStatus::Waiting);
    assert_eq!(h.tray().next_wake_wall_seconds, Some(181));
    assert_eq!(h.state().unwrap().history.len(), 3);
    assert_eq!(h.fake_services_mut().read_count(Rss), 3);
}

#[test]
fn terminal_failure_has_an_explicit_local_policy() {
    for disable in [false, true] {
        let mut t = task();
        if disable {
            t.plan.failure_policy = FailurePolicy::DisableAfterFailure;
        }
        let mut h = start(&t).unwrap();
        h.fake_services_mut()
            .set(Rss, ServiceReply::denied(Rss.synthetic_identity(), 1, "{}"));
        h.timer(at(60, 0)).unwrap();
        assert_eq!(h.tray().error, Some(TrayErrorClass::Permission));
        if disable {
            assert_eq!(h.tray().status, RunnerStatus::Disabled);
            assert_eq!(h.wake(), None);
            assert_eq!(
                h.timer(at(120, 10)),
                Err(HostError::Tray(TrayError::Disabled))
            );
            assert_eq!(
                h.intent(TrayIntent::RunNow, Some(at(121, 11))),
                Err(HostError::Tray(TrayError::Disabled))
            );
        } else {
            assert_eq!(h.tray().status, RunnerStatus::Stopped);
            assert_eq!(h.tray().next_wake_wall_seconds, Some(120));
        }
        assert_eq!(h.fake_services_mut().read_count(Rss), 1);
        assert!(!h.state().unwrap().snapshots.contains_key(&Rss));
    }
}

#[test]
fn unsupported_plans_and_malformed_actions_fail_closed() {
    for i in 0..5 {
        let mut t = task();
        match i {
            0 => t.status = TaskStatus::Paused,
            1 => t.plan.period_seconds = 30,
            2 => t.plan.single_instance = false,
            3 => t.plan.mode = TaskMode::ManualOnly,
            _ => t.plan.command_id = "different".into(),
        }
        assert!(matches!(
            start(&t),
            Err(HostError::Task(TaskError::UnsupportedScope))
        ));
    }
    let mut h = start(&task()).unwrap();
    assert_eq!(
        h.intent(TrayIntent::RunNow, None),
        Err(HostError::InvalidInput)
    );
    assert_eq!(
        h.intent(TrayIntent::Exit, Some(at(1, 0))),
        Err(HostError::InvalidInput)
    );
    assert!(!h.exited());
    assert_eq!(h.fake_services_mut().read_count(Rss), 0);
    assert_eq!(h.last_sample(), None);
    assert!(h.state().unwrap().history.is_empty());
}

#[test]
fn invalid_rss_after_jump_stops_and_keeps_the_trusted_snapshot() {
    let mut h = start(&task()).unwrap();
    h.timer(at(60, 0)).unwrap();
    let trusted = h.state().unwrap().snapshots;
    h.fake_services_mut().set(
        Rss,
        ServiceReply::current(Rss.synthetic_identity(), 2, "{}"),
    );
    h.timer(at(601, 50)).unwrap();
    let state = h.state().unwrap();
    assert_eq!(state.snapshots, trusted);
    assert_eq!(state.history.len(), 2);
    assert_eq!(
        state.history[1].status,
        Status::Stopped {
            reason: Failure::InvalidResponse
        }
    );
    assert_eq!(h.tray().status, RunnerStatus::Stopped);
    assert_eq!(h.tray().error, Some(TrayErrorClass::Service));
    assert_eq!(h.tray().next_wake_wall_seconds, Some(660));
}

#[test]
fn corrupt_schedule_stops_before_any_fake_read_or_action() {
    let mut h = start(&task()).unwrap();
    let bad = anime_storage::SnapshotEntry {
        key: "bad".into(),
        receipt: "{}".into(),
    };
    h.scheduler
        .history
        .dispatch(|_| Ok::<_, anime_storage::Error>(((), Some(bad))))
        .unwrap();
    assert!(matches!(
        h.timer(at(60, 10)),
        Err(HostError::Application(_))
    ));
    assert_eq!(h.tray().status, RunnerStatus::Corrupt);
    assert_eq!(h.tray().error, Some(TrayErrorClass::Corrupt));
    assert_eq!(h.last_sample(), None);
    assert_eq!(h.wake(), None);
    assert_eq!(
        h.intent(TrayIntent::RunNow, Some(at(61, 11))),
        Err(HostError::Tray(TrayError::Corrupt))
    );
    assert_eq!(h.fake_services_mut().read_count(Rss), 0);
    h.intent(TrayIntent::ShowDiagnostics, None).unwrap();
    h.intent(TrayIntent::Exit, None).unwrap();
}
