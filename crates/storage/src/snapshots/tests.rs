use super::*;
use std::fs;

fn entry(key: &str) -> SnapshotEntry {
    SnapshotEntry {
        key: key.into(),
        receipt: r#"{"test":"合成"}"#.into(),
    }
}

fn insert(log: &SnapshotLog, key: &str) -> Result<()> {
    log.observe(|_| Ok(((), Some(entry(key)))))
}

fn fixture() -> Result<(Store, SnapshotLog, Slot)> {
    let shelf = Store::create()?;
    let log = SnapshotLog::create(&shelf)?;
    let slot = Slot::existing(log.id(), false)?;
    insert(&log, "first")?;
    Ok((shelf, log, slot))
}

#[test]
fn observation_row_reuses_both_sqlite_text_buffers_at_byte_limits() -> Result<()> {
    let (shelf, log, slot) = fixture()?;
    let large = SnapshotEntry {
        key: "云a".repeat(32),
        receipt: "星b".repeat(32 * 1024),
    };
    assert_eq!((large.key.len(), large.receipt.len()), (128, 128 * 1024));
    log.observe(|_| Ok::<_, Error>(((), Some(large.clone()))))?;
    let row = Connection::open(&slot.file, false)?
        .rows(
            "SELECT seq,op_key,receipt FROM observations WHERE seq=2",
            &[],
        )?
        .pop()
        .unwrap();
    let [Int(2), Text(key), Text(receipt)] = row.as_slice() else {
        panic!("expected the second observation");
    };
    let buffers = (key.as_ptr(), receipt.as_ptr());
    let decoded = SnapshotEntry::from_row(row, 2)?;
    assert_eq!((decoded.key.as_ptr(), decoded.receipt.as_ptr()), buffers);
    assert_eq!(decoded, large);
    assert_eq!(
        SnapshotLog::open(&shelf, log.id())?.read()?,
        [entry("first"), large]
    );
    Ok(())
}

#[test]
fn buffered_digest_matches_v1_for_empty_and_multi_buffer_logs() -> Result<()> {
    let shelf = Store::create()?;
    for format in [SNAPSHOTS, SCHEDULE] {
        let log = SnapshotLog::create_format(&shelf, format)?;
        let rows = [
            entry("first"),
            SnapshotEntry {
                key: "星港/第二季".into(),
                receipt: r#"{"标题":"星港 \"预告\" \\ 01"}"#.repeat(2048),
            },
            entry("last"),
        ];
        for (len, row) in rows.iter().enumerate() {
            log.observe(|prior| {
                assert_eq!(prior, &rows[..len]);
                Ok::<_, Error>(((), Some(row.clone())))
            })?;
        }
        for n in 0..=rows.len() {
            // The v1 implementation encoded the full tuple before hashing.
            let bytes =
                serde_json::to_vec(&(format.tag, log.id(), shelf.id(), &rows[..n])).unwrap();
            assert_eq!(
                log.digest(&rows[..n]),
                format!("{:x}", Sha256::digest(bytes))
            );
        }
        assert_eq!(log.read()?, rows);
    }
    Ok(())
}

#[test]
fn observation_row_rejects_bad_shape_sequence_and_text() {
    let key = || Text("key".into());
    let receipt = || Text("{}".into());
    for row in [
        vec![],
        vec![Int(1), key()],
        vec![Int(1), key(), receipt(), Null],
        vec![Text("1".into()), key(), receipt()],
        vec![Int(1), Null, receipt()],
        vec![Int(1), key(), Int(1)],
        vec![Int(2), key(), receipt()],
        vec![Int(1), Text("  ".into()), receipt()],
        vec![Int(1), Text("云".repeat(43)), receipt()],
        vec![Int(1), Text("a\0b".into()), receipt()],
        vec![Int(1), key(), Text(String::new())],
        vec![Int(1), key(), Text("星".repeat(43_691))],
        vec![Int(1), key(), Text("{}\n".into())],
    ] {
        assert_eq!(SnapshotEntry::from_row(row, 1), Err(Error::Corrupt));
    }
}

#[test]
fn matching_digest_cannot_hide_invalid_middle_text_in_either_log() -> Result<()> {
    let shelf = Store::create()?;
    for format in [SNAPSHOTS, SCHEDULE] {
        let log = SnapshotLog::create_format(&shelf, format)?;
        for key in ["first", "middle", "last"] {
            insert(&log, key)?;
        }
        let mut rows = log.read()?;
        rows[1].receipt.push('\n');
        let slot = Slot::existing(log.id(), false)?;
        Connection::open(&slot.file, true)?.transaction(true, |db| {
            db.exec(
                "UPDATE observations SET receipt=? WHERE seq=2",
                &[Text(rows[1].receipt.clone())],
            )?;
            db.exec("UPDATE head SET digest=?", &[Text(log.digest(&rows))])
        })?;
        let before = slot.hash()?;
        assert_eq!(log.read(), Err(Error::Corrupt));
        let blocked: Result<()> = log.observe(|_| panic!("invalid rows reached observation"));
        assert_eq!(blocked, Err(Error::Corrupt));
        let reopened = SnapshotLog::open_format(&shelf, log.id(), format, |_| -> Result<()> {
            panic!("invalid rows reached validation")
        });
        assert_eq!(reopened.unwrap_err(), Error::Corrupt);
        assert_eq!(slot.hash()?, before);
    }
    Ok(())
}

#[test]
fn log_and_shelf_slots_cannot_be_substituted() -> Result<()> {
    let (shelf, log, slot) = fixture()?;
    let other = Store::create()?;
    let before = slot.hash()?;
    assert_ne!(shelf.id(), log.id());
    assert_eq!(Store::open(log.id()).unwrap_err(), Error::Foreign);
    assert_eq!(
        SnapshotLog::open(&other, log.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        SnapshotLog::open(&shelf, other.id()).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(
        SnapshotLog::open(&shelf, "../").unwrap_err(),
        Error::InvalidPath
    );
    let copy = Slot::fresh(false)?;
    fs::copy(&slot.file, &copy.file)?;
    copy.seal()?;
    assert_eq!(
        SnapshotLog::open(&shelf, &copy.id).unwrap_err(),
        Error::Foreign
    );
    assert_eq!(slot.hash()?, before);
    Ok(())
}

#[test]
fn missing_or_unsealed_log_never_becomes_empty() -> Result<()> {
    let (shelf, log, slot) = fixture()?;
    let unsealed = Slot::fresh(false)?;
    assert_eq!(
        SnapshotLog::open(&shelf, &unsealed.id).unwrap_err(),
        Error::Missing
    );
    let held = slot.file.with_extension("held");
    fs::rename(&slot.file, &held)?;
    assert_eq!(
        SnapshotLog::open(&shelf, log.id()).unwrap_err(),
        Error::Missing
    );
    assert_eq!(insert(&log, "blocked"), Err(Error::Missing));
    assert!(!slot.file.try_exists()?);
    fs::rename(held, &slot.file)?;
    assert_eq!(log.read()?, vec![entry("first")]);
    Ok(())
}

#[test]
fn changed_rows_schema_and_version_prevent_reads_and_writes() -> Result<()> {
    for (sql, error) in [
        ("PRAGMA application_id=1234", Error::Foreign),
        ("PRAGMA user_version=2", Error::Version(2)),
        ("CREATE TABLE unexpected(value TEXT)", Error::Schema),
        ("UPDATE observations SET receipt='{}'", Error::Corrupt),
        ("UPDATE observations SET op_key='changed'", Error::Corrupt),
        ("UPDATE observations SET seq=2", Error::Corrupt),
        ("UPDATE head SET generation=0", Error::Corrupt),
        ("UPDATE head SET digest='wrong'", Error::Corrupt),
    ] {
        let (shelf, log, slot) = fixture()?;
        Connection::open(&slot.file, true)?.exec(sql, &[])?;
        let bytes = slot.hash()?;
        assert_eq!(SnapshotLog::open(&shelf, log.id()).unwrap_err(), error);
        assert_eq!(insert(&log, "blocked").unwrap_err(), error);
        assert_eq!(slot.hash()?, bytes);
    }
    Ok(())
}

#[test]
fn abort_after_receipt_and_head_rolls_back_both() -> Result<()> {
    let (shelf, log, slot) = fixture()?;
    let before = slot.hash()?;
    let result: Result<()> = access(log.id(), false, true, |_, db| {
        let mut rows = log.load(db)?;
        log.append(db, &mut rows, entry("second"))?;
        assert_eq!(log.load(db)?.len(), 2);
        Err(Error::Access)
    });
    assert_eq!(result, Err(Error::Access));
    assert_eq!(slot.hash()?, before);
    let reopened = SnapshotLog::open(&shelf, log.id())?;
    assert_eq!(reopened.read()?, vec![entry("first")]);
    insert(&reopened, "second")?;
    assert_eq!(log.read()?.len(), 2);
    Ok(())
}

#[test]
fn second_process_cannot_open_an_occupied_snapshot_log() -> Result<()> {
    const CHILD: &str = "AC02_SNAPSHOT_BUSY_CHILD";
    if let Ok(pair) = std::env::var(CHILD) {
        let (owner, id) = pair.split_once('/').unwrap();
        let shelf = Store::open(owner)?;
        assert_eq!(SnapshotLog::open(&shelf, id).unwrap_err(), Error::Busy);
        println!("snapshot log busy in child");
        return Ok(());
    }
    let (shelf, log, slot) = fixture()?;
    let before = slot.hash()?;
    let guard = slot.lock()?;
    let result = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "snapshots::tests::second_process_cannot_open_an_occupied_snapshot_log",
            "--nocapture",
        ])
        .env(CHILD, format!("{}/{}", shelf.id(), log.id()))
        .output()?;
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("snapshot log busy in child"));
    drop(guard);
    assert_eq!(slot.hash()?, before);
    assert_eq!(
        SnapshotLog::open(&shelf, log.id())?.read()?,
        vec![entry("first")]
    );
    Ok(())
}

#[test]
fn occupied_log_and_sidecars_do_not_reach_observation() -> Result<()> {
    let (_, log, slot) = fixture()?;
    let before = slot.hash()?;
    let guard = slot.lock()?;
    let result: Result<()> = log.observe(|_| panic!("must not call service"));
    assert_eq!(result, Err(Error::Busy));
    assert_eq!(log.read(), Err(Error::Busy));
    drop(guard);
    assert_eq!(slot.hash()?, before);
    let sidecar = slot.file.with_extension("sqlite3-journal");
    fs::write(&sidecar, b"pending")?;
    assert_eq!(log.read(), Err(Error::Sidecar));
    assert_eq!(insert(&log, "blocked"), Err(Error::Sidecar));
    assert_eq!(fs::read(&sidecar)?, b"pending");
    Ok(())
}

#[test]
fn duplicate_or_invalid_entry_cannot_advance_sequence() -> Result<()> {
    let (_, log, slot) = fixture()?;
    let before = slot.hash()?;
    assert_eq!(insert(&log, "first"), Err(Error::KeyReused));
    assert_eq!(insert(&log, ""), Err(Error::InvalidInput));
    assert_eq!(insert(&log, &"x".repeat(129)), Err(Error::InvalidInput));
    assert_eq!(slot.hash()?, before);
    Ok(())
}
