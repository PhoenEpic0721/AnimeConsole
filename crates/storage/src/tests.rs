use super::*;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::{Arc, Barrier};

#[test]
fn wal_header_is_refused_even_without_existing_sidecars() -> Result<()> {
    let (store, slot) = filled()?;
    let mut data = std::fs::read(&slot.file)?;
    data[18..20].copy_from_slice(&[2, 2]);
    std::fs::write(&slot.file, &data)?;
    assert_eq!(store.read(), Err(Error::UnsupportedJournal));
    assert_eq!(
        store.record("blocked", 1, &episode("other", None)),
        Err(Error::UnsupportedJournal)
    );
    assert_eq!(std::fs::read(&slot.file)?, data);
    assert!(!slot.file.with_extension("sqlite3-wal").try_exists()?);
    assert!(!slot.file.with_extension("sqlite3-shm").try_exists()?);
    Ok(())
}

#[test]
fn invalid_legacy_rows_cannot_be_migrated_as_empty() -> Result<()> {
    let slot = legacy_fixture()?;
    Connection::open(&slot.file, true)?
        .exec("UPDATE episodes SET stable_key='missing source'", &[])?;
    let before = slot.hash()?;
    assert_eq!(Store::migrate_copy(&slot.id).unwrap_err(), Error::Corrupt);
    assert_eq!(slot.hash()?, before);
    Ok(())
}

#[test]
fn reentrant_access_is_rejected_in_process_and_across_processes() -> Result<()> {
    const CHILD: &str = "AC02_STORAGE_BUSY_CHILD_ID";
    if let Ok(id) = std::env::var(CHILD) {
        assert_eq!(Store::open(&id).unwrap_err(), Error::Busy);
        println!("child observed Busy");
        return Ok(());
    }
    let (store, slot) = filled()?;
    let old = slot.hash()?;
    access(store.id(), false, true, |_, _| {
        assert_eq!(store.read(), Err(Error::Busy));
        assert_eq!(store.backup().unwrap_err(), Error::Busy);
        assert_eq!(
            store.record("dup", 1, &episode("n", None)),
            Err(Error::Busy)
        );
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "tests::reentrant_access_is_rejected_in_process_and_across_processes",
                "--nocapture",
            ])
            .env(CHILD, store.id())
            .output()?;
        assert!(child.status.success(), "{child:?}");
        assert!(String::from_utf8_lossy(&child.stdout).contains("child observed Busy"));
        Ok(())
    })?;
    assert_eq!(slot.hash()?, old);
    assert_eq!(
        store.record("dup", 1, &episode("n", None))?,
        Outcome::Applied(2)
    );
    Ok(())
}

#[test]
fn sqlite_lock_alone_prevents_a_second_writer() -> Result<()> {
    let (store, slot) = filled()?;
    let bytes = slot.hash()?;
    // Bypass the application lock with an independent SQLite connection.
    Connection::open(&slot.file, true)?.transaction(true, |_| {
        assert_eq!(
            store.record("blocked", 1, &episode("other", None)),
            Err(Error::Busy)
        );
        Ok(())
    })?;
    assert_eq!(slot.hash()?, bytes);
    assert_eq!(
        store.record("blocked", 1, &episode("other", None))?,
        Outcome::Applied(2)
    );
    Ok(())
}

#[test]
fn simultaneous_retries_commit_exactly_once() -> Result<()> {
    let store = Store::create()?;
    let gate = Arc::new(Barrier::new(8));
    let mut joins = vec![];
    for _ in 0..8 {
        let other = store.clone();
        let start = Arc::clone(&gate);
        joins.push(std::thread::spawn(move || {
            start.wait();
            other.record("same", 0, &episode("west", None))
        }));
    }
    let mut commits = 0;
    for worker in joins {
        match worker.join().unwrap() {
            Ok(Outcome::Applied(1)) => commits += 1,
            Ok(Outcome::Replayed(1)) | Err(Error::Busy) => {}
            result => panic!("unexpected write result {result:?}"),
        }
    }
    assert_eq!(commits, 1);
    assert_eq!(
        store.record("same", 0, &episode("west", None))?,
        Outcome::Replayed(1)
    );
    assert_eq!(store.read()?.operations.len(), 1);
    assert_eq!(store.read()?.episodes.len(), 1);
    Ok(())
}

#[test]
fn unreadable_database_keeps_the_last_committed_state() -> Result<()> {
    let (store, slot) = filled()?;
    let bytes = slot.hash()?;
    let before = store.read()?;
    let guard = std::fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&slot.file)?;
    assert_eq!(store.read(), Err(Error::Busy));
    assert_eq!(
        store.record("blocked", 1, &episode("other", None)),
        Err(Error::Busy)
    );
    assert_eq!(store.backup().unwrap_err(), Error::Busy);
    drop(guard);
    assert_eq!(store.read()?, before);
    assert_eq!(slot.hash()?, bytes);
    Ok(())
}

#[test]
fn unresolved_sidecars_do_not_trigger_recovery_or_cleanup() -> Result<()> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let (store, slot) = filled()?;
        let db = std::fs::read(&slot.file)?;
        let mut path = slot.file.as_os_str().to_owned();
        path.push(suffix);
        std::fs::write(&path, b"pending")?;
        assert_eq!(store.read(), Err(Error::Sidecar));
        assert_eq!(
            store.record("blocked", 1, &episode("other", None)),
            Err(Error::Sidecar)
        );
        assert_eq!(store.backup().unwrap_err(), Error::Sidecar);
        assert_eq!(std::fs::read(&slot.file)?, db);
        assert_eq!(std::fs::read(&path)?, b"pending");
    }
    Ok(())
}

fn episode(show: &str, revision: Option<u32>) -> Episode {
    Episode {
        show_id: show.into(),
        season: 2,
        number: 6,
        stable_key: "sample|星港 [54] 'v2'.mkv".into(),
        revision,
    }
}

#[test]
fn committed_observation_survives_reopen() -> Result<()> {
    let store = Store::create()?;
    assert_eq!(store.read()?, State::default());
    let sample = episode("north", None);
    assert_eq!(store.record("first", 0, &sample)?, Outcome::Applied(1));
    let read = Store::open(store.id())?.read()?;
    assert_eq!(read.episodes, vec![sample]);
    assert_eq!(read.generation, 1);
    assert_eq!(read.operations[0].key, "first");
    Ok(())
}

fn legacy_fixture() -> Result<Slot> {
    let slot = Slot::fresh(false)?;
    Connection::open(&slot.file, true)?.transaction(true, |db| {
        state::create_v1(db)?;
        db.exec("INSERT INTO episodes VALUES('north',2,6,'g|星港.mkv',NULL),('south',2,6,'g|星港.mkv',3)", &[])
    })?;
    slot.seal()?;
    Ok(slot)
}

fn filled() -> Result<(Store, Slot)> {
    let store = Store::create()?;
    store.record("first", 0, &episode("north", Some(2)))?;
    let slot = Slot::existing(store.id(), false)?;
    Ok((store, slot))
}

#[test]
fn v1_migration_is_explicit_and_preserves_both_shows_and_unknown_revision() -> Result<()> {
    let source = legacy_fixture()?;
    let old_hash = source.hash()?;
    assert_eq!(Store::open(&source.id).unwrap_err(), Error::Version(1));
    let migrated = Store::migrate_copy(&source.id)?;
    assert_ne!(migrated.id(), source.id);
    let read = migrated.read()?;
    assert_eq!(read.generation, 0);
    assert!(read.operations.is_empty());
    assert_eq!(read.episodes.len(), 2);
    assert_eq!(read.episodes[0].show_id, "north");
    assert_eq!(read.episodes[0].revision, None);
    assert_eq!(read.episodes[1].show_id, "south");
    assert_eq!(read.episodes[1].revision, Some(3));
    assert_eq!(read.episodes[0].stable_key, "g|星港.mkv");
    assert_eq!(
        Store::migrate_copy(migrated.id()).unwrap_err(),
        Error::Version(2)
    );
    assert_eq!(source.hash()?, old_hash);
    Ok(())
}

#[test]
fn migration_error_rolls_back_ddl_and_version_together() -> Result<()> {
    let fixture = legacy_fixture()?;
    let before = fixture.hash()?;
    let db = Connection::open(&fixture.file, true)?;
    let err = db.transaction(true, |db| {
        state::upgrade(db)?;
        db.exec("INSERT INTO head VALUES(1,0,'duplicate')", &[])
    });
    assert!(matches!(err, Err(Error::Sqlite(19))));
    assert_eq!(state::legacy(&db)?.episodes.len(), 2);
    drop(db);
    assert_eq!(before, fixture.hash()?);
    Ok(())
}

#[test]
fn repeat_returns_original_receipt_without_undoing_later_changes() -> Result<()> {
    let (store, slot) = filled()?;
    let newer = episode("north", Some(3));
    assert_eq!(store.record("next", 1, &newer)?, Outcome::Applied(2));
    let bytes = slot.hash()?;
    let other = Store::open(store.id())?;
    assert_eq!(
        other.record("first", 0, &episode("north", Some(2)))?,
        Outcome::Replayed(1)
    );
    assert_eq!(other.record("first", 0, &newer), Err(Error::KeyReused));
    assert_eq!(
        other.record("first", 1, &episode("north", Some(2))),
        Err(Error::KeyReused)
    );
    assert_eq!(other.record("stale", 1, &newer), Err(Error::Stale));
    assert_eq!(other.read()?.episodes, vec![newer]);
    assert_eq!(other.read()?.operations.len(), 2);
    assert_eq!(slot.hash()?, bytes);
    Ok(())
}

#[test]
fn snapshot_restore_has_its_own_slot_and_complete_receipts() -> Result<()> {
    let (store, slot) = filled()?;
    let expected = store.read()?;
    let backup = store.backup()?;
    assert_eq!(Store::open(&backup.id).unwrap_err(), Error::Missing);
    store.record("second", 1, &episode("south", Some(3)))?;
    let latest = slot.hash()?;
    let restored = Store::restore(&backup)?;
    assert_ne!(restored.id(), store.id());
    assert_ne!(restored.id(), backup.id);
    assert_eq!(restored.read()?, expected);
    assert_eq!(
        restored.record("first", 0, &episode("north", Some(2)))?,
        Outcome::Replayed(1)
    );
    restored.record("fork", 1, &episode("north", Some(4)))?;
    assert_eq!(Store::restore(&backup)?.read()?, expected);
    assert_eq!(store.read()?.episodes.len(), 2);
    assert_eq!(slot.hash()?, latest);
    assert_eq!(Slot::existing(&backup.id, true)?.hash()?, backup.sha256);
    Ok(())
}

#[test]
fn wrong_digest_and_modified_backup_never_replace_source() -> Result<()> {
    let (store, slot) = filled()?;
    let before = slot.hash()?;
    let mut backup = store.backup()?;
    let valid = backup.sha256.clone();
    backup.sha256 = "0".repeat(64);
    assert_eq!(Store::restore(&backup).unwrap_err(), Error::DigestMismatch);
    backup.sha256 = valid;
    let copy = Slot::existing(&backup.id, true)?;
    Connection::open(&copy.file, true)?.exec("UPDATE episodes SET revision=99", &[])?;
    assert_eq!(Store::restore(&backup).unwrap_err(), Error::DigestMismatch);
    // An updated file hash alone cannot turn damaged state into a good backup.
    backup.sha256 = copy.hash()?;
    assert_eq!(Store::restore(&backup).unwrap_err(), Error::Corrupt);
    assert_eq!(slot.hash()?, before);
    Ok(())
}

#[test]
fn interruption_between_write_and_commit_leaves_no_receipt_or_episode() -> Result<()> {
    let (store, slot) = filled()?;
    let before = store.read()?;
    let hash = slot.hash()?;
    let result: Result<()> = access(store.id(), false, true, |_, db| {
        assert_eq!(
            state::record(db, "next", 1, &episode("other", None))?,
            Outcome::Applied(2)
        );
        Err(Error::Access)
    });
    assert_eq!(result, Err(Error::Access));
    assert_eq!(store.read()?, before);
    assert_eq!(slot.hash()?, hash);
    assert_eq!(
        store.record("next", 1, &episode("other", None))?,
        Outcome::Applied(2)
    );
    Ok(())
}

#[test]
fn invalid_input_is_rejected_and_bound_text_roundtrips_verbatim() -> Result<()> {
    let store = Store::create()?;
    let text = episode("星港'); DROP TABLE episodes; --", None);
    store.record("op ' 1", 0, &text)?;
    for bad in [
        episode(" ", None),
        episode("n\0x", None),
        episode("n", Some(0)),
        Episode {
            number: 0,
            ..text.clone()
        },
        Episode {
            stable_key: "a|b|c".into(),
            ..text.clone()
        },
    ] {
        assert_eq!(store.record("bad", 1, &bad), Err(Error::InvalidInput));
    }
    assert_eq!(store.record("", 1, &text), Err(Error::InvalidInput));
    assert_eq!(store.read()?.episodes, vec![text]);
    assert_eq!(store.read()?.generation, 1);
    Ok(())
}

#[test]
fn path_input_and_unsealed_slots_are_never_opened() -> Result<()> {
    let slot = Slot::fresh(false)?;
    for id in [
        "",
        "../",
        "file::memory:",
        "C:\\",
        &"A".repeat(48),
        &format!("{}.", slot.id),
    ] {
        assert_eq!(Store::open(id).unwrap_err(), Error::InvalidPath);
        assert_eq!(Store::migrate_copy(id).unwrap_err(), Error::InvalidPath);
    }
    assert_eq!(Store::open(&slot.id).unwrap_err(), Error::Missing);
    Ok(())
}

#[test]
fn missing_database_is_not_silently_created() -> Result<()> {
    let (store, slot) = filled()?;
    let before = slot.hash()?;
    let saved = slot.file.with_extension("held");
    std::fs::rename(&slot.file, &saved)?;
    assert_eq!(store.read(), Err(Error::Missing));
    assert_eq!(
        store.record("next", 1, &episode("north", None)),
        Err(Error::Missing)
    );
    assert_eq!(store.backup().unwrap_err(), Error::Missing);
    assert!(!slot.file.try_exists()?);
    std::fs::rename(saved, &slot.file)?;
    assert_eq!(slot.hash()?, before);
    Ok(())
}

#[test]
fn empty_and_non_sqlite_files_never_become_empty_state() -> Result<()> {
    for data in [b"".as_slice(), b"synthetic invalid header"] {
        let slot = Slot::fresh(false)?;
        std::fs::write(&slot.file, data)?;
        slot.seal()?;
        assert_eq!(Store::open(&slot.id).unwrap_err(), Error::Corrupt);
        assert_eq!(Store::migrate_copy(&slot.id).unwrap_err(), Error::Corrupt);
        assert_eq!(std::fs::read(&slot.file)?, data);
    }
    Ok(())
}

#[test]
fn foreign_and_unknown_versions_are_left_untouched() -> Result<()> {
    for (sql, reason) in [
        ("PRAGMA application_id=1234", Error::Foreign),
        ("PRAGMA user_version=0", Error::Version(0)),
        ("PRAGMA user_version=999", Error::Version(999)),
    ] {
        let (store, slot) = filled()?;
        Connection::open(&slot.file, true)?.exec(sql, &[])?;
        let hash = slot.hash()?;
        assert_eq!(store.read().unwrap_err(), reason);
        assert_eq!(
            store.record("try", 1, &episode("n", None)).unwrap_err(),
            reason
        );
        assert_eq!(Store::migrate_copy(store.id()).unwrap_err(), reason);
        assert_eq!(store.backup().unwrap_err(), reason);
        assert_eq!(slot.hash()?, hash);
    }
    Ok(())
}

#[test]
fn schema_damage_and_logical_corruption_do_not_return_partial_rows() -> Result<()> {
    for (sql, reason) in [
        ("CREATE TABLE extra(n INTEGER)", Error::Schema),
        ("ALTER TABLE head RENAME TO other_head", Error::Schema),
        ("UPDATE episodes SET revision=7", Error::Corrupt),
        ("UPDATE operations SET generation=3", Error::Corrupt),
        ("UPDATE head SET generation=0", Error::Corrupt),
        ("UPDATE head SET digest='unknown'", Error::Corrupt),
    ] {
        let (store, slot) = filled()?;
        Connection::open(&slot.file, true)?.exec(sql, &[])?;
        let hash = slot.hash()?;
        assert_eq!(store.read().unwrap_err(), reason);
        assert_eq!(
            store.record("try", 1, &episode("n", None)).unwrap_err(),
            reason
        );
        assert_eq!(store.backup().unwrap_err(), reason);
        assert_eq!(slot.hash()?, hash);
    }
    Ok(())
}
