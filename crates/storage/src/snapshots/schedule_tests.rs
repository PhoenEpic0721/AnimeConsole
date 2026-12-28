use super::*;

thread_local! {
    // Isolate counts from other Rust tests running in parallel.
    pub(super) static LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn run() -> SnapshotEntry {
    SnapshotEntry {
        key: "schedule-v1/rss/60/1".into(),
        receipt: r#"{"sample":"atomic"}"#.into(),
    }
}

#[test]
fn checked_reopen_loads_once_under_lock_and_append_still_reads_back() -> Result<()> {
    let shelf = Store::create()?;
    let log = ScheduleLog::create(&shelf)?;
    let slot = Slot::existing(log.id(), false)?;
    let first = run();
    let second = SnapshotEntry {
        key: "schedule-v1/rss/120/1".into(),
        ..run()
    };
    for entry in [&first, &second] {
        let before = LOADS.get();
        log.dispatch(|_| Ok::<_, Error>(((), Some(entry.clone()))))?;
        assert_eq!(LOADS.get() - before, 2, "load and transaction readback");
    }
    let expected = [first, second];
    let hash = slot.hash()?;
    let before = LOADS.get();
    let mut checked = false;
    let reopened = ScheduleLog::open_checked(&shelf, log.id(), |rows| -> Result<()> {
        assert_eq!(rows, expected);
        assert_eq!(log.read(), Err(Error::Busy));
        let blocked: Result<()> = log.dispatch(|_| panic!("must not dispatch during validation"));
        assert_eq!(blocked, Err(Error::Busy));
        checked = true;
        Ok(())
    })?;
    assert!(checked);
    assert_eq!(LOADS.get() - before, 1);
    assert_eq!(slot.hash()?, hash);
    assert_eq!(reopened.read()?, expected);
    Ok(())
}

#[test]
fn checked_reopen_rejects_invalid_storage_before_validation_and_releases_lock() -> Result<()> {
    let shelf = Store::create()?;
    let log = ScheduleLog::create(&shelf)?;
    let slot = Slot::existing(log.id(), false)?;
    let hash = slot.hash()?;
    let denied = ScheduleLog::open_checked(&shelf, log.id(), |rows| {
        assert!(rows.is_empty());
        Err(Error::InvalidInput)
    });
    assert_eq!(denied.unwrap_err(), Error::InvalidInput);
    assert_eq!(slot.hash()?, hash);
    assert!(log.read()?.is_empty());
    let never = |_: &[SnapshotEntry]| -> Result<()> { panic!("unverified rows exposed") };
    assert_eq!(
        ScheduleLog::open_checked(&Store::create()?, log.id(), never).unwrap_err(),
        Error::Foreign
    );
    Connection::open(&slot.file, true)?.exec("UPDATE head SET digest='bad'", &[])?;
    assert_eq!(
        ScheduleLog::open_checked(&shelf, log.id(), never).unwrap_err(),
        Error::Corrupt
    );
    assert_eq!(log.read(), Err(Error::Corrupt));
    Ok(())
}

#[test]
fn schedule_format_and_owner_are_required_on_reopen() -> Result<()> {
    let shelf = Store::create()?;
    let schedule = ScheduleLog::create(&shelf)?;
    let snapshots = SnapshotLog::create(&shelf)?;
    assert_eq!(
        SnapshotLog::open(&shelf, schedule.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        ScheduleLog::open(&shelf, snapshots.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        ScheduleLog::open(&Store::create()?, schedule.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        ScheduleLog::open(&shelf, shelf.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        ScheduleLog::open(&shelf, "../").unwrap_err(),
        Error::InvalidPath
    );
    assert!(schedule.read()?.is_empty());
    assert!(snapshots.read()?.is_empty());
    Ok(())
}

#[test]
fn aborted_schedule_transaction_keeps_both_history_and_head_unchanged() -> Result<()> {
    let shelf = Store::create()?;
    let log = ScheduleLog::create(&shelf)?;
    let slot = Slot::existing(log.id(), false)?;
    let before = slot.hash()?;
    let result: Result<()> = access(log.id(), false, true, |_, db| {
        let mut entries = log.0.load(db)?;
        log.0.append(db, &mut entries, run())?;
        assert_eq!(log.0.load(db)?, vec![run()]);
        Err(Error::Access)
    });
    assert_eq!(result, Err(Error::Access));
    assert_eq!(slot.hash()?, before);
    let reopened = ScheduleLog::open(&shelf, log.id())?;
    assert!(reopened.read()?.is_empty());
    reopened.dispatch(|_| Ok::<_, Error>(((), Some(run()))))?;
    assert_eq!(log.read()?, vec![run()]);
    Ok(())
}

#[test]
fn held_dispatch_rejects_reentry_and_a_second_process() -> Result<()> {
    const CHILD: &str = "AC02_SCHEDULE_LOCK_CHILD";
    if let Ok(pair) = std::env::var(CHILD) {
        let (owner, id) = pair.split_once('/').unwrap();
        let shelf = Store::open(owner)?;
        assert_eq!(ScheduleLog::open(&shelf, id).unwrap_err(), Error::Busy);
        println!("child observed schedule lock");
        return Ok(());
    }
    let shelf = Store::create()?;
    let log = ScheduleLog::create(&shelf)?;
    log.dispatch(|_| -> Result<_> {
        let inner: Result<()> = log.dispatch(|_| panic!("unexpected reentry"));
        assert_eq!(inner, Err(Error::Busy));
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "snapshots::schedule_tests::held_dispatch_rejects_reentry_and_a_second_process",
                "--nocapture",
            ])
            .env(CHILD, format!("{}/{}", shelf.id(), log.id()))
            .output()?;
        assert!(child.status.success(), "{child:?}");
        assert!(String::from_utf8_lossy(&child.stdout).contains("child observed schedule lock"));
        Ok(((), Some(run())))
    })?;
    assert_eq!(log.read()?, vec![run()]);
    Ok(())
}

#[test]
fn corrupt_unknown_or_missing_schedule_cannot_start_work() -> Result<()> {
    for (damage, error) in [
        ("UPDATE head SET digest='bad'", Error::Corrupt),
        ("PRAGMA user_version=99", Error::Version(99)),
        ("", Error::Missing),
    ] {
        let shelf = Store::create()?;
        let log = ScheduleLog::create(&shelf)?;
        let slot = Slot::existing(log.id(), false)?;
        if damage.is_empty() {
            std::fs::rename(&slot.file, slot.file.with_extension("held"))?;
        } else {
            Connection::open(&slot.file, true)?.exec(damage, &[])?;
        }
        let result: Result<()> = log.dispatch(|_| panic!("must not call service"));
        assert_eq!(result.unwrap_err(), error);
        assert_eq!(ScheduleLog::open(&shelf, log.id()).unwrap_err(), error);
        assert_eq!(slot.file.try_exists()?, !damage.is_empty());
    }
    Ok(())
}
