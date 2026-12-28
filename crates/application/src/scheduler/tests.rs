use super::*;
use ServiceKind::*;
use Trigger::*;
use std::sync::{Arc, Barrier};

type Test = Result<(), AppError>;
fn fixture() -> Result<Scheduler, AppError> {
    Scheduler::create(Store::create()?, FakeServices::synthetic())
}
fn reopen(app: &Scheduler) -> Result<Scheduler, AppError> {
    Scheduler::open(
        Store::open(app.store.id())?,
        FakeServices::synthetic(),
        app.schedule_id(),
    )
}
fn ran(outcome: Dispatch) -> Attempt {
    let Dispatch::Ran(attempt) = outcome else {
        panic!("expected a run: {outcome:?}")
    };
    attempt
}
fn timeout(app: &mut Scheduler) {
    app.services.set(
        Rss,
        ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
    );
}

#[test]
fn event_and_timer_share_boundary_in_both_orders() -> Test {
    for (first, second) in [(Event { at: 60 }, Periodic), (Periodic, Event { at: 60 })] {
        let mut app = fixture()?;
        assert_eq!(
            app.dispatch(Rss, SyntheticClock(59), Periodic)?,
            Dispatch::NotDue { next_due: 60 }
        );
        let one = ran(app.dispatch(Rss, SyntheticClock(60), first)?);
        assert_eq!(one.status, Status::Succeeded { version: 1 });
        assert_eq!(
            app.dispatch(Rss, SyntheticClock(60), second)?,
            Dispatch::Finished(one)
        );
        assert_eq!(app.services.read_count(Rss), 1);
        assert_eq!(app.state()?.history, vec![one]);
    }
    Ok(())
}

#[test]
fn early_event_survives_restart_and_old_delivery_cannot_overwrite_newer_state() -> Test {
    let mut app = fixture()?;
    let early = ran(app.dispatch(Rss, SyntheticClock(15), Event { at: 0 })?);
    assert_eq!(early.due, 60);
    let mut next = reopen(&app)?;
    assert_eq!(
        next.dispatch(Rss, SyntheticClock(60), Periodic)?,
        Dispatch::Finished(early)
    );
    assert_eq!(next.services.read_count(Rss), 0);
    next.services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    let newer = ran(next.dispatch(Rss, SyntheticClock(61), Event { at: 61 })?);
    assert_eq!(newer.due, 120);
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(120), Periodic)?,
        Dispatch::Finished(newer)
    );
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(130), Event { at: 15 })?,
        Dispatch::Superseded { due: 60 }
    );
    assert_eq!(
        app.state()?.snapshots[&Rss].state,
        SnapshotState::TrustedEmpty
    );
    assert_eq!(next.services.read_count(Rss), 1);
    Ok(())
}

#[test]
fn delayed_event_cannot_resurrect_a_missed_unobserved_window() -> Test {
    let mut app = fixture()?;
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(601), Event { at: 59 })?,
        Dispatch::Superseded { due: 60 }
    );
    assert_eq!(app.services.read_count(Rss), 0);
    assert!(app.state()?.history.is_empty());
    assert_eq!(
        ran(app.dispatch(Rss, SyntheticClock(601), Periodic)?).due,
        600
    );
    Ok(())
}

#[test]
fn missed_intervals_coalesce_and_services_are_independent() -> Test {
    let mut app = fixture()?;
    for service in ServiceKind::ALL {
        let once = ran(app.dispatch(service, SyntheticClock(601), Periodic)?);
        assert_eq!((once.due, once.number), (600, 1));
        assert_eq!(
            app.dispatch(service, SyntheticClock(602), Periodic)?,
            Dispatch::Finished(once)
        );
        assert_eq!(app.services.read_count(service), 1);
    }
    let state = reopen(&app)?.state()?;
    assert_eq!((state.history.len(), state.snapshots.len()), (4, 4));
    Ok(())
}

#[test]
fn retry_waits_across_restarts_and_recovers_at_deadline() -> Test {
    let mut initial = fixture()?;
    timeout(&mut initial);
    let first = ran(initial.dispatch(Rss, SyntheticClock(30), Event { at: 30 })?);
    assert_eq!(
        first.status,
        Status::Backoff {
            reason: Failure::Timeout,
            retry_at: 32
        }
    );
    let mut next = reopen(&initial)?;
    assert_eq!(
        next.dispatch(Rss, SyntheticClock(31), Periodic)?,
        Dispatch::Waiting {
            due: 60,
            retry_at: 32
        }
    );
    assert_eq!(next.services.read_count(Rss), 0);
    let retry = ran(next.dispatch(Rss, SyntheticClock(32), Periodic)?);
    assert_eq!(
        (retry.number, retry.due, retry.status),
        (2, 60, Status::Succeeded { version: 1 })
    );
    assert_eq!(
        initial.dispatch(Rss, SyntheticClock(60), Periodic)?,
        Dispatch::Finished(retry)
    );
    assert_eq!(reopen(&next)?.state()?.history, vec![first, retry]);
    Ok(())
}

#[test]
fn repeated_transient_failure_has_a_finite_retry_budget() -> Test {
    let mut app = fixture()?;
    timeout(&mut app);
    let first = ran(app.dispatch(Rss, SyntheticClock(60), Periodic)?);
    assert_eq!(
        first.status,
        Status::Backoff {
            reason: Failure::Timeout,
            retry_at: 62
        }
    );
    app.services.set(
        Rss,
        ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Unavailable),
    );
    let second = ran(app.dispatch(Rss, SyntheticClock(62), Event { at: 60 })?);
    assert_eq!(
        second.status,
        Status::Backoff {
            reason: Failure::Unavailable,
            retry_at: 66
        }
    );
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(65), Periodic)?,
        Dispatch::Waiting {
            due: 60,
            retry_at: 66
        }
    );
    let third = ran(app.dispatch(Rss, SyntheticClock(66), Periodic)?);
    assert_eq!(
        (third.number, third.status),
        (
            3,
            Status::Stopped {
                reason: Failure::Unavailable
            }
        )
    );
    assert_eq!(app.services.read_count(Rss), 3);
    let mut next = reopen(&app)?;
    assert_eq!(
        next.dispatch(Rss, SyntheticClock(119), Periodic)?,
        Dispatch::Finished(third)
    );
    assert_eq!(next.services.read_count(Rss), 0);
    assert!(next.state()?.snapshots.is_empty());
    assert_eq!(
        ran(next.dispatch(Rss, SyntheticClock(120), Periodic)?).number,
        1
    );
    Ok(())
}

#[test]
fn pending_attempt_takes_precedence_over_a_new_period_and_stale_events_do_not_wake_it() -> Test {
    let mut app = fixture()?;
    timeout(&mut app);
    ran(app.dispatch(Rss, SyntheticClock(179), Periodic)?);
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(180), Periodic)?,
        Dispatch::Waiting {
            due: 120,
            retry_at: 181
        }
    );
    assert_eq!(
        app.dispatch(Rss, SyntheticClock(181), Event { at: 60 })?,
        Dispatch::Superseded { due: 60 }
    );
    app.services = FakeServices::synthetic();
    let retry = ran(app.dispatch(Rss, SyntheticClock(181), Periodic)?);
    assert_eq!((retry.due, retry.number), (120, 2));
    assert_eq!(app.services.read_count(Rss), 1);
    app.services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    let current = ran(app.dispatch(Rss, SyntheticClock(181), Periodic)?);
    assert_eq!((current.due, current.number), (180, 1));
    assert_eq!(app.state()?.history.len(), 3);
    Ok(())
}

#[test]
fn nonretryable_failures_never_publish_a_snapshot_or_erase_previous_data() -> Test {
    let mut app = fixture()?;
    ran(app.dispatch(Rss, SyntheticClock(60), Periodic)?);
    let before = app.state()?.snapshots;
    let id = Rss.synthetic_identity();
    for (index, (reply, reason)) in [
        (ServiceReply::denied(id, 2, "{}"), Failure::PermissionDenied),
        (
            ServiceReply::empty(Bangumi.synthetic_identity(), 2),
            Failure::IdentityMismatch,
        ),
        (
            ServiceReply::current(id, 2, "[1]"),
            Failure::InvalidResponse,
        ),
        (ServiceReply::empty(id, 1), Failure::StaleVersion),
    ]
    .into_iter()
    .enumerate()
    {
        app.services.set(Rss, reply);
        let now = SyntheticClock(120 + index as u64 * PERIOD);
        let attempt = ran(app.dispatch(Rss, now, Periodic)?);
        assert_eq!(attempt.status, Status::Stopped { reason });
        assert_eq!(
            app.dispatch(Rss, now, Event { at: now.0 })?,
            Dispatch::Finished(attempt)
        );
        assert_eq!(reopen(&app)?.state()?.snapshots, before);
    }
    assert_eq!(app.services.read_count(Rss), 5);
    Ok(())
}

#[test]
fn clock_regression_future_event_and_overflow_reject_before_read() -> Test {
    let mut app = fixture()?;
    ran(app.dispatch(Rss, SyntheticClock(60), Periodic)?);
    let mut next = reopen(&app)?;
    assert_eq!(
        next.dispatch(Bangumi, SyntheticClock(59), Periodic),
        Err(AppError::ClockReversed)
    );
    assert_eq!(
        next.dispatch(Bangumi, SyntheticClock(60), Event { at: 61 }),
        Err(AppError::InvalidRequest)
    );
    assert_eq!(
        next.dispatch(Bangumi, SyntheticClock(u64::MAX), Periodic),
        Err(AppError::InvalidRequest)
    );
    assert_eq!(next.services.read_count(Bangumi), 0);
    assert_eq!(next.state()?.history.len(), 1);
    Ok(())
}

#[test]
fn competing_trigger_paths_read_and_commit_once() -> Test {
    let app = fixture()?;
    let start = Arc::new(Barrier::new(8));
    let mut workers = vec![];
    for i in 0..8 {
        let mut other = app.clone();
        let start = Arc::clone(&start);
        workers.push(std::thread::spawn(move || {
            let trigger = if i % 2 == 0 {
                Periodic
            } else {
                Event { at: 59 }
            };
            start.wait();
            let outcome = other.dispatch(Rss, SyntheticClock(60), trigger);
            (outcome, other.services.read_count(Rss))
        }));
    }
    let (mut runs, mut reads) = (0, 0);
    for worker in workers {
        let (outcome, count) = worker.join().unwrap();
        reads += count;
        match outcome {
            Ok(Dispatch::Ran(_)) => runs += 1,
            Ok(Dispatch::Finished(_)) | Err(AppError::Storage(StorageError::Busy)) => (),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!((runs, reads, app.state()?.history.len()), (1, 1, 1));
    Ok(())
}

#[test]
fn continuous_dispatch_preserves_each_snapshot_until_retry_succeeds() -> Test {
    let mut app = fixture()?;
    ran(app.dispatch(Rss, SyntheticClock(60), Periodic)?);
    ran(app.dispatch(Qbittorrent, SyntheticClock(60), Periodic)?);
    let initial = app.state()?.snapshots;
    for version in 2..=9 {
        let due = version * PERIOD;
        let event = Event { at: due };
        let before = app.state()?.snapshots;
        app.services.set(
            Qbittorrent,
            ServiceReply::denied(Qbittorrent.synthetic_identity(), version, "{}"),
        );
        let denied = ran(app.dispatch(Qbittorrent, SyntheticClock(due), Periodic)?);
        assert_eq!(
            denied.status,
            Status::Stopped {
                reason: Failure::PermissionDenied
            }
        );
        timeout(&mut app);
        ran(app.dispatch(Rss, SyntheticClock(due), Periodic)?);
        assert_eq!(app.state()?.snapshots, before);
        assert_eq!(
            app.dispatch(Rss, SyntheticClock(due + 1), Periodic)?,
            Dispatch::Waiting {
                due,
                retry_at: due + 2
            }
        );
        app.services.set(
            Rss,
            ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Unavailable),
        );
        ran(app.dispatch(Rss, SyntheticClock(due + 2), event)?);
        assert_eq!(
            app.dispatch(Rss, SyntheticClock(due + 5), event)?,
            Dispatch::Waiting {
                due,
                retry_at: due + 6
            }
        );
        assert_eq!(app.state()?.snapshots, before);
        let (reply, expected) = if version % 2 == 0 {
            (
                ServiceReply::empty(Rss.synthetic_identity(), version),
                SnapshotState::TrustedEmpty,
            )
        } else {
            (
                ServiceReply::current(Rss.synthetic_identity(), version, r#"{"items":["S01E02"]}"#),
                SnapshotState::Current,
            )
        };
        app.services.set(Rss, reply);
        let success = ran(app.dispatch(Rss, SyntheticClock(due + 6), Periodic)?);
        assert_eq!(success.number, 3);
        assert_eq!(
            app.dispatch(Rss, SyntheticClock(due + 6), event)?,
            Dispatch::Finished(success)
        );
        assert_eq!(
            app.dispatch(Qbittorrent, SyntheticClock(due + 6), Periodic)?,
            Dispatch::Finished(denied)
        );
        let current = app.state()?.snapshots;
        assert_eq!(current[&Qbittorrent], initial[&Qbittorrent]);
        assert_eq!(current[&Rss].version, version);
        assert_eq!(current[&Rss].state, expected);
    }
    assert_eq!(app.services.read_count(Rss), 25);
    assert_eq!(app.services.read_count(Qbittorrent), 9);
    assert_eq!(app.state()?.history.len(), 34);
    assert_eq!(reopen(&app)?.state()?, app.state()?);
    Ok(())
}

#[test]
fn alternating_replays_after_growth_leave_the_full_log_unchanged() -> Test {
    let mut app = fixture()?;
    for v in 1..=32 {
        app.services
            .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), v));
        ran(app.dispatch(Rss, SyntheticClock(v * PERIOD), Periodic)?);
    }
    let rows = app.history.read()?;
    let state = app.state()?;
    let last = *state.history.last().unwrap();
    for _ in 0..32 {
        for trigger in [Periodic, Event { at: last.due }] {
            assert_eq!(
                app.dispatch(Rss, SyntheticClock(last.due + 7), trigger)?,
                Dispatch::Finished(last)
            );
        }
    }
    assert_eq!(app.services.read_count(Rss), 32);
    assert_eq!(app.history.read()?, rows);
    assert_eq!(reopen(&app)?.state()?, state);
    Ok(())
}

#[test]
fn passive_sampling_and_fixed_replay_preserve_every_service_after_reopen() -> Test {
    let mut seed = fixture()?;
    for kind in ServiceKind::ALL {
        ran(seed.dispatch(kind, SyntheticClock(PERIOD), Periodic)?);
    }
    let original = seed.state()?;
    assert_eq!(original.snapshots.len(), 4);
    let rows = seed.history.read()?;
    for replay in [false, true] {
        let mut reader = reopen(&seed)?;
        for i in 0..128 {
            if replay {
                let last = original.history[(i / 2) % 4];
                let trigger = if i % 2 == 0 {
                    Periodic
                } else {
                    Event { at: PERIOD }
                };
                assert_eq!(
                    reader.dispatch(last.service, SyntheticClock(PERIOD + 7), trigger)?,
                    Dispatch::Finished(last)
                );
            }
            assert_eq!(
                ServiceKind::ALL.map(|kind| reader.fake_services_mut().read_count(kind)),
                [0; 4]
            );
        }
        assert_eq!(reader.history.read()?, rows);
        assert_eq!(reader.state()?, original);
        assert_eq!(reopen(&reader)?.state()?, original);
    }
    Ok(())
}

#[test]
fn long_replay_checks_early_receipts_even_when_latest_snapshot_is_valid() -> Test {
    // Build the prefix in memory so fixture creation doesn't benchmark repeated SQL appends.
    let mut history = StateLog::default();
    let mut services = FakeServices::synthetic();
    let mut rows = Vec::new();
    for version in 1..=4096 {
        services.set(Rss, ServiceReply::empty(Rss.synthetic_identity(), version));
        let (_, entry) = history.run(&mut services, Rss, version * PERIOD, Periodic)?;
        rows.push(entry.expect("each window must append one receipt"));
    }
    let restored = StateLog::restore(&rows)?;
    assert_eq!(restored.history.len(), 4096);
    assert_eq!(restored.trusted.snapshots[&Rss].version, 4096);
    let mut first: Record = serde_json::from_str(&rows[0].receipt).unwrap();
    first.receipt.as_mut().unwrap().expected_version = 1;
    rows[0].receipt = serde_json::to_string(&first).unwrap();
    assert!(matches!(StateLog::restore(&rows), Err(e) if e == corrupt()));
    Ok(())
}

#[test]
fn reopened_scheduler_observes_later_commits_without_rereading_services() -> Test {
    let mut writer = fixture()?;
    let first = ran(writer.dispatch(Rss, SyntheticClock(60), Periodic)?);
    let mut reader = reopen(&writer)?;
    writer
        .services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    let second = ran(writer.dispatch(Rss, SyntheticClock(120), Periodic)?);
    let state = reader.state()?;
    assert_eq!(state.history, [first, second]);
    assert_eq!(state.snapshots[&Rss].version, 2);
    writer
        .services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 3));
    let third = ran(writer.dispatch(Rss, SyntheticClock(180), Periodic)?);
    assert_eq!(
        reader.dispatch(Rss, SyntheticClock(181), Event { at: 180 })?,
        Dispatch::Finished(third)
    );
    assert_eq!(reader.services.read_count(Rss), 0);
    assert_eq!(reader.state()?, writer.state()?);
    Ok(())
}

#[test]
fn reopen_rejects_bad_first_receipt_with_valid_digest_and_later_success() -> Test {
    let mut source = fixture()?;
    ran(source.dispatch(Rss, SyntheticClock(60), Periodic)?);
    source
        .services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    ran(source.dispatch(Rss, SyntheticClock(120), Periodic)?);
    let mut rows = source.history.read()?;
    let mut first: Record = serde_json::from_str(&rows[0].receipt).unwrap();
    first.receipt.as_mut().unwrap().expected_version = 1;
    rows[0].receipt = serde_json::to_string(&first).unwrap();
    // Append through storage so the head, row order and digest are consistent.
    let mut target = fixture()?;
    for row in &rows {
        target
            .history
            .dispatch(|_| Ok::<_, StorageError>(((), Some(row.clone()))))?;
    }
    assert_eq!(target.history.read()?, rows);
    assert_eq!(reopen(&target).unwrap_err(), corrupt());
    assert_eq!(
        target.dispatch(Rss, SyntheticClock(180), Periodic),
        Err(corrupt())
    );
    assert_eq!(target.services.read_count(Rss), 0);
    assert_eq!(target.history.read()?, rows);
    Ok(())
}

#[test]
fn mismatched_middle_key_blocks_reopen_replay_and_new_dispatch() -> Test {
    let mut source = fixture()?;
    for service in [Rss, Bangumi, Jellyfin] {
        ran(source.dispatch(service, SyntheticClock(60), Periodic)?);
    }
    let mut rows = source.history.read()?;
    // Structurally valid text with a correct storage digest but the wrong service.
    rows[1].key = operation(Qbittorrent, 60, 1);
    let mut target = fixture()?;
    for row in &rows {
        target
            .history
            .dispatch(|_| Ok::<_, StorageError>(((), Some(row.clone()))))?;
    }
    assert_eq!(target.history.read()?, rows);
    assert_eq!(reopen(&target).unwrap_err(), corrupt());
    assert_eq!(target.state(), Err(corrupt()));
    for now in [60, 120] {
        assert_eq!(
            target.dispatch(Rss, SyntheticClock(now), Periodic),
            Err(corrupt())
        );
    }
    assert_eq!(target.services.read_count(Rss), 0);
    assert_eq!(target.history.read()?, rows);
    Ok(())
}

#[test]
fn inconsistent_recovery_record_is_rejected_before_any_retry() -> Test {
    let mut source = fixture()?;
    ran(source.dispatch(Rss, SyntheticClock(60), Periodic)?);
    let row = &source.history.read()?[0];
    for change in 0..6 {
        let mut target = fixture()?;
        let mut record: Record = serde_json::from_str(&row.receipt).unwrap();
        match change {
            0 => record.attempt.due = 120,
            1 => record.attempt.number = 2,
            2 => record.receipt = None,
            3 => record.receipt.as_mut().unwrap().snapshot.identity = "synthetic://other".into(),
            4 => record.attempt.status = Status::Succeeded { version: 2 },
            _ => {
                record.receipt = None;
                record.attempt.status = Status::Backoff {
                    reason: Failure::Timeout,
                    retry_at: 999,
                };
            }
        }
        let entry = SnapshotEntry {
            key: row.key.clone(),
            receipt: serde_json::to_string(&record).unwrap(),
        };
        target
            .history
            .dispatch(|_| Ok::<_, StorageError>(((), Some(entry))))?;
        assert_eq!(reopen(&target).unwrap_err(), corrupt());
        assert_eq!(
            target.dispatch(Rss, SyntheticClock(120), Periodic),
            Err(corrupt())
        );
        assert_eq!(target.services.read_count(Rss), 0);
    }
    Ok(())
}
