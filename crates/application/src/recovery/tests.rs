use super::*;
use crate::{
    FakeServices, ObserveOutcome, PersistentApplication,
    ServiceKind::Rss,
    scheduler::{Scheduler, SyntheticClock, Trigger},
};
use anime_storage::{Episode, SnapshotLog, Store};
fn prepare() -> (Group, Store) {
    let shelf = Store::create().unwrap();
    shelf
        .record(
            "demo",
            0,
            &Episode {
                show_id: "demo".into(),
                season: 1,
                number: 1,
                stable_key: "demo|01".into(),
                revision: Some(1),
            },
        )
        .unwrap();
    let mut snap = PersistentApplication::create(shelf.clone(), FakeServices::synthetic()).unwrap();
    snap.observe("demo", Rss, 0).unwrap();
    let mut sched = Scheduler::create(shelf.clone(), FakeServices::synthetic()).unwrap();
    sched
        .dispatch(Rss, SyntheticClock(60), Trigger::Periodic)
        .unwrap();
    (
        Group {
            shelf: shelf.id().into(),
            snapshots: snap.log_id().into(),
            schedule: sched.schedule_id().into(),
        },
        shelf,
    )
}
#[test]
fn restored_group_gets_new_ids_rebound_logs_and_replay() {
    let (group, shelf) = prepare();
    let initial = shelf.read().unwrap();
    let pack = checkpoint(&group).unwrap();
    shelf
        .record(
            "new",
            1,
            &Episode {
                show_id: "demo".into(),
                season: 1,
                number: 2,
                stable_key: "demo|02".into(),
                revision: None,
            },
        )
        .unwrap();
    let new = restore(&pack, &pack.digest()).unwrap();
    assert_ne!(new.shelf, group.shelf);
    assert_ne!(new.schedule, group.schedule);
    assert_ne!(new.snapshots, group.snapshots);
    let root = Store::open(&new.shelf).unwrap();
    assert_eq!(root.read().unwrap(), initial);
    assert_eq!(shelf.read().unwrap().generation, 2);
    assert!(SnapshotLog::open(&root, &group.snapshots).is_err());
    assert!(Scheduler::open(shelf, FakeServices::synthetic(), &new.schedule).is_err());
    let mut app =
        PersistentApplication::open(root.clone(), FakeServices::synthetic(), &new.snapshots)
            .unwrap();
    assert!(matches!(
        app.observe("demo", Rss, 0).unwrap(),
        ObserveOutcome::Replayed(_)
    ));
    assert_eq!(app.fake_services_mut().read_count(Rss), 0);
    let mut sched = Scheduler::open(root, FakeServices::synthetic(), &new.schedule).unwrap();
    sched
        .dispatch(Rss, SyntheticClock(60), Trigger::Periodic)
        .unwrap();
    assert_eq!(sched.fake_services_mut().read_count(Rss), 0);
}
#[test]
fn mixed_ids_wrong_digest_and_swapped_roles_are_rejected() {
    let (mut group, _) = prepare();
    let pack = checkpoint(&group).unwrap();
    assert_eq!(
        restore(&pack, "bad"),
        Err(AppError::Storage(Error::DigestMismatch))
    );
    let mut data = serde_json::to_value(&pack).unwrap();
    data["images"].as_array_mut().unwrap().swap(1, 2);
    let wrong: Archive = serde_json::from_value(data).unwrap();
    assert!(restore(&wrong, &wrong.digest()).is_err());
    group.schedule = prepare().0.schedule;
    assert_eq!(checkpoint(&group), Err(AppError::Storage(Error::Foreign)));
}
#[test]
fn valid_sqlite_digest_cannot_bless_invalid_receipt() {
    let (group, shelf) = prepare();
    let log = SnapshotLog::open(&shelf, &group.snapshots).unwrap();
    log.observe::<_, Error>(|_| {
        Ok((
            (),
            Some(SnapshotEntry {
                key: "bad".into(),
                receipt: "{}".into(),
            }),
        ))
    })
    .unwrap();
    assert_eq!(checkpoint(&group), Err(AppError::Storage(Error::Corrupt)));
    let malformed = group.checkpoint(|_, _| Ok(())).unwrap();
    assert_eq!(
        restore(&malformed, &malformed.digest()),
        Err(AppError::Storage(Error::Corrupt))
    );
}
#[test]
fn group_lock_conflict_does_not_publish_a_partial_snapshot() {
    let (group, shelf) = prepare();
    let log = SnapshotLog::open(&shelf, &group.snapshots).unwrap();
    log.observe::<_, Error>(|_| {
        assert_eq!(checkpoint(&group), Err(AppError::Storage(Error::Busy)));
        Ok(((), None))
    })
    .unwrap();
    assert!(checkpoint(&group).is_ok());
}
