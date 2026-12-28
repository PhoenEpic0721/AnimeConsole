use super::*;
use crate::{
    FailureKind, FakeServices,
    ServiceKind::Rss,
    ServiceReply,
    host::FailurePolicy,
    scheduler::{Scheduler, SyntheticClock, Trigger},
};
use anime_storage::Store;
fn host() -> HostRunner {
    HostRunner::recover(
        Scheduler::create(Store::create().unwrap(), FakeServices::advancing_demo()).unwrap(),
        Rss,
        &demo_task(),
    )
    .unwrap()
}
fn at(t: u64) -> ClockSample {
    ClockSample {
        wall_seconds: t,
        monotonic_millis: t * 10,
    }
}
#[test]
fn utc_discards_subseconds_and_rejects_negative_or_overflow() {
    assert_eq!(
        convert(
            UNIX_EPOCH + Duration::from_millis(60999),
            Duration::from_micros(1999)
        )
        .unwrap(),
        ClockSample {
            wall_seconds: 60,
            monotonic_millis: 1
        }
    );
    assert_eq!(
        convert(UNIX_EPOCH - Duration::from_secs(1), Duration::ZERO),
        Err(RuntimeError::Clock)
    );
    assert_eq!(convert(UNIX_EPOCH, Duration::MAX), Err(RuntimeError::Clock));
    let clock = SystemClock::default();
    let t = SystemTime::now();
    let s = clock.sample().unwrap();
    assert!(
        (t.duration_since(UNIX_EPOCH).unwrap().as_secs()
            ..=SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs())
            .contains(&s.wall_seconds)
    );
}
#[test]
fn resume_and_click_coalesce_while_closed_then_exit_joins() {
    let mut times = [59, 600, 600, 599, 660].into_iter();
    let worker = Runtime::spawn(host(), move || Ok(at(times.next().unwrap()))).unwrap();
    assert!(
        worker
            .request(Signal::Intent(TrayIntent::OpenPreview))
            .unwrap()
            .visible
    );
    assert!(!worker.request(Signal::CloseWindow).unwrap().visible);
    let s = worker.request(Signal::Resume).unwrap();
    assert!(!s.visible);
    assert_eq!(s.reads, [0, 1, 0, 0]);
    assert_eq!(s.tray.next_wake_wall_seconds, Some(660));
    assert_eq!(
        worker
            .request(Signal::Intent(TrayIntent::RunNow))
            .unwrap()
            .reads,
        s.reads
    );
    let bad = worker.request(Signal::Resume).unwrap();
    assert_eq!(bad.error, Some(RuntimeError::Clock));
    assert_eq!(bad.reads, s.reads);
    assert_eq!(bad.last_sample, s.last_sample);
    let recovered = worker.request(Signal::Resume).unwrap();
    assert_eq!(recovered.reads, [0, 2, 0, 0]);
    assert_eq!(recovered.error, None);
    let end = worker.request(Signal::Intent(TrayIntent::Exit)).unwrap();
    assert!(end.exited);
    assert_eq!(end.tray.next_wake_wall_seconds, None);
    assert_eq!(worker.request(Signal::Inspect), Err(RuntimeError::Closed));
}
#[test]
fn timer_progresses_without_ui_or_manual_wakeup() {
    let mut t = 59;
    let worker = Runtime::spawn(host(), move || {
        let sample = at(t);
        t = 60;
        Ok(sample)
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let view = worker.request(Signal::Inspect).unwrap();
        if view.reads[1] == 1 {
            assert!(!view.visible);
            assert_eq!(view.timer_dispatches, 2);
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(30));
    }
}
#[test]
fn restart_reconstructs_retry_and_disabled_status_without_service_io() {
    for timeout in [true, false] {
        let shelf = Store::create().unwrap();
        let mut sched = Scheduler::create(shelf.clone(), FakeServices::synthetic()).unwrap();
        let r = if timeout {
            ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout)
        } else {
            ServiceReply::denied(Rss.synthetic_identity(), 1, "{}")
        };
        sched.fake_services_mut().set(Rss, r);
        sched
            .dispatch(Rss, SyntheticClock(60), Trigger::Periodic)
            .unwrap();
        let id = sched.schedule_id().to_owned();
        drop(sched);
        let mut task = demo_task();
        task.plan.failure_policy = FailurePolicy::DisableAfterFailure;
        let mut h = HostRunner::recover(
            Scheduler::open(shelf, FakeServices::synthetic(), &id).unwrap(),
            Rss,
            &task,
        )
        .unwrap();
        assert_eq!(h.tray().last_run_wall_seconds, Some(60));
        assert_eq!(h.last_sample(), None);
        if timeout {
            assert_eq!(h.tray().next_wake_wall_seconds, Some(62));
            assert_eq!(h.tray().status, RunnerStatus::Retrying);
            h.timer(at(61)).unwrap();
        } else {
            assert_eq!(h.tray().status, RunnerStatus::Disabled);
            assert!(h.timer(at(180)).is_err());
            assert_eq!(h.wake(), None);
        }
        assert_eq!(h.fake_services_mut().read_count(Rss), 0);
    }
}
#[test]
fn failed_clock_sample_cannot_use_a_stale_value() {
    let mut samples = [Ok(at(60)), Err(RuntimeError::Clock), Ok(at(120))].into_iter();
    let mut worker = Worker {
        samples: Default::default(),
        host: host(),
        clock: move || samples.next().unwrap(),
        timer_dispatches: 0,
        error: None,
    };
    worker.poll(false, false);
    assert_eq!(worker.poll(false, false), WATCHDOG);
    assert_eq!(worker.view().last_sample, Some(at(60)));
    assert_eq!(worker.view().error, Some(RuntimeError::Clock));
    assert_eq!(worker.view().reads[1], 1);
    worker.poll(false, false);
    assert_eq!(worker.view().reads[1], 2);
    assert!(worker.view().error.is_none());
}
