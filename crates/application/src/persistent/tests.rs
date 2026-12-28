use super::*;
use ServiceKind::*;
use anime_storage::Episode;
use std::sync::{Arc, Barrier};

type TestResult = Result<(), AppError>;

fn fixture() -> Result<PersistentApplication, AppError> {
    PersistentApplication::create(Store::create()?, FakeServices::synthetic())
}

fn reopen(app: &PersistentApplication) -> Result<PersistentApplication, AppError> {
    PersistentApplication::open(
        Store::open(app.store.id())?,
        FakeServices::synthetic(),
        app.log_id(),
    )
}

#[test]
fn recovered_history_preserves_all_four_without_reading_services() -> TestResult {
    let mut app = fixture()?;
    assert_eq!(app.snapshot(Rss)?, None);
    for kind in ServiceKind::ALL {
        app.observe(kind.name(), kind, 0)?;
    }
    let recovered = reopen(&app)?;
    assert_eq!(app.snapshots()?, recovered.snapshots()?);
    for kind in ServiceKind::ALL {
        assert_eq!(recovered.services.read_count(kind), 0);
        assert_eq!(recovered.snapshot(kind)?.unwrap().version, 1);
    }
    Ok(())
}

#[test]
fn replay_preserves_long_escaped_payload_and_distinct_utf8_keys() -> TestResult {
    let mut app = fixture()?;
    let prefix = "番".repeat(42);
    let first = format!("{prefix}01");
    let second = format!("{prefix}02");
    assert_eq!((first.len(), second.len()), (MAX_KEY, MAX_KEY));
    let payload = serde_json::json!({"items": ["星港 \"预告\" \\ 完".repeat(512)]}).to_string();
    app.services.set(
        Rss,
        ServiceReply::current(Rss.synthetic_identity(), 1, &payload),
    );
    app.observe(&first, Rss, 0)?;
    let original = app.snapshot(Rss)?.unwrap();
    assert_eq!(original.payload, payload);
    app.services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    app.observe(&second, Rss, 1)?;
    let latest = app.snapshot(Rss)?.unwrap();
    let rows = app.history.read()?;
    let mut recovered = reopen(&app)?;
    for (key, version, expected) in [(&second, 1, latest.clone()), (&first, 0, original)] {
        assert_eq!(
            recovered.observe(key, Rss, version)?,
            ObserveOutcome::Replayed(expected)
        );
    }
    assert_eq!(recovered.snapshot(Rss)?, Some(latest));
    assert_eq!(recovered.services.read_count(Rss), 0);
    assert_eq!(recovered.history.read()?, rows);
    Ok(())
}

#[test]
fn old_receipt_replays_original_without_overwriting_empty_or_shelf() -> TestResult {
    let mut app = fixture()?;
    app.store.record(
        "first",
        0,
        &Episode {
            show_id: "north".into(),
            season: 1,
            number: 1,
            stable_key: "s|云间 [01].mkv".into(),
            revision: Some(2),
        },
    )?;
    let shelf = app.shelf()?;
    app.observe("first", Rss, 0)?;
    let original = app.snapshot(Rss)?.unwrap();
    app.services
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    app.observe("empty", Rss, 1)?;
    let mut other = reopen(&app)?;
    assert_eq!(
        other.observe("first", Rss, 0)?,
        ObserveOutcome::Replayed(original)
    );
    assert_eq!(other.observe("first", Rss, 1), Err(AppError::KeyReused));
    assert_eq!(other.observe("first", Bangumi, 0), Err(AppError::KeyReused));
    assert_eq!(other.services.read_count(Rss), 0);
    assert_eq!(other.services.read_count(Bangumi), 0);
    let latest = other.snapshot(Rss)?.unwrap();
    assert_eq!(
        (latest.version, latest.state),
        (2, SnapshotState::TrustedEmpty)
    );
    assert_eq!(other.shelf()?, shelf);
    assert_eq!(other.history.read()?.len(), 2);
    Ok(())
}

#[test]
fn failed_observations_leave_no_receipt_and_key_remains_usable() -> TestResult {
    let mut app = fixture()?;
    app.observe("initial", Bangumi, 0)?;
    let before = app.history.read()?;
    let id = Bangumi.synthetic_identity();
    for (reply, error) in [
        (
            ServiceReply::failure(id, FailureKind::Unavailable),
            AppError::Unavailable,
        ),
        (
            ServiceReply::failure(id, FailureKind::Timeout),
            AppError::Timeout,
        ),
        (
            ServiceReply::denied(id, 2, "{}"),
            AppError::PermissionDenied,
        ),
        (
            ServiceReply::empty(Rss.synthetic_identity(), 2),
            AppError::IdentityMismatch,
        ),
        (ServiceReply::empty(id, 1), AppError::StaleVersion),
        (
            ServiceReply::current(id, 2, "invalid"),
            AppError::InvalidRequest,
        ),
    ] {
        app.services.set(Bangumi, reply);
        assert_eq!(app.observe("retry", Bangumi, 1), Err(error));
        assert_eq!(reopen(&app)?.history.read()?, before);
    }
    app.services.set(Bangumi, ServiceReply::empty(id, 2));
    assert!(matches!(
        app.observe("retry", Bangumi, 1)?,
        ObserveOutcome::Applied(_)
    ));
    Ok(())
}

#[test]
fn malformed_synthetic_data_cannot_become_current_or_trusted_empty() -> TestResult {
    let mut app = fixture()?;
    for (kind, data) in [
        (Rss, r#"{"items":[]}"#),
        (Rss, r#"{"items":["\n"]}"#),
        (Rss, "[]"),
        (Rss, r#"[["positional"]]"#),
        (Jellyfin, "[1]"),
        (Rss, r#"{"episodes":2}"#),
        (Qbittorrent, r#"{"torrents":-1}"#),
        (Qbittorrent, r#"{"torrents":1,"torrents":2}"#),
        (Bangumi, r#"{"title":" ","season":1}"#),
        (Jellyfin, r#"{"episodes":1,"extra":0}"#),
    ] {
        app.services.set(
            kind,
            ServiceReply::current(kind.synthetic_identity(), 1, data),
        );
        assert_eq!(app.observe("bad", kind, 0), Err(AppError::InvalidRequest));
    }
    assert!(reopen(&app)?.snapshots()?.is_empty());
    Ok(())
}

#[test]
fn second_instance_rechecks_versions_and_observes_latest_commit() -> TestResult {
    let mut first = fixture()?;
    let mut second = reopen(&first)?;
    first.observe("new", Jellyfin, 0)?;
    assert_eq!(
        second.observe("other", Jellyfin, 0),
        Err(AppError::StaleVersion)
    );
    assert_eq!(second.services.read_count(Jellyfin), 0);
    second.services.set(
        Jellyfin,
        ServiceReply::empty(Jellyfin.synthetic_identity(), u64::MAX),
    );
    second.observe("other", Jellyfin, 1)?;
    assert_eq!(first.snapshot(Jellyfin)?.unwrap().version, u64::MAX);
    assert_eq!(reopen(&first)?.snapshots()?, second.snapshots()?);
    Ok(())
}

#[test]
fn concurrent_retries_make_exactly_one_observation() -> TestResult {
    let app = fixture()?;
    let gate = Arc::new(Barrier::new(8));
    let mut workers = vec![];
    for _ in 0..8 {
        let mut other = app.clone();
        let gate = gate.clone();
        workers.push(std::thread::spawn(move || {
            gate.wait();
            let result = other.observe("same", Rss, 0);
            (result, other.services.read_count(Rss))
        }));
    }
    let (mut applied, mut reads) = (0, 0);
    for worker in workers {
        let (result, count) = worker.join().unwrap();
        reads += count;
        match result {
            Ok(ObserveOutcome::Applied(_)) => applied += 1,
            Ok(ObserveOutcome::Replayed(_)) | Err(AppError::Storage(StorageError::Busy)) => (),
            other => panic!("unexpected concurrent result {other:?}"),
        }
    }
    assert_eq!((applied, reads), (1, 1));
    assert_eq!(app.history.read()?.len(), 1);
    assert!(matches!(
        reopen(&app)?.observe("same", Rss, 0)?,
        ObserveOutcome::Replayed(_)
    ));
    Ok(())
}

#[test]
fn even_a_consistent_log_checksum_cannot_certify_invalid_receipts() -> TestResult {
    let mut source = fixture()?;
    source.observe("first", Rss, 0)?;
    let encoded = &source.history.read()?[0].receipt;
    for field in [
        "identity",
        "digest",
        "payload",
        "request_hash",
        "expected_version",
        "extra",
    ] {
        let mut record: RequestReceipt = serde_json::from_str(encoded).unwrap();
        match field {
            "expected_version" => record.expected_version = 1,
            "request_hash" => record.request_hash = "changed".into(),
            "identity" => record.snapshot.identity = Bangumi.synthetic_identity().into(),
            "digest" => record.snapshot.digest = "changed".into(),
            "payload" => {
                let s = &mut record.snapshot;
                s.payload = "[1]".into();
                s.digest = digest(&(s.service, s.version, &s.state, &s.payload));
            }
            "extra" => (),
            _ => unreachable!(),
        }
        let mut receipt = serde_json::to_string(&record).unwrap();
        if field == "extra" {
            receipt.insert_str(1, r#""extra":true,"#);
        }
        let mut target = fixture()?;
        let row = SnapshotEntry {
            key: "first".into(),
            receipt,
        };
        target
            .history
            .observe(|_| Ok::<_, StorageError>(((), Some(row))))?;
        assert_eq!(reopen(&target).unwrap_err(), corrupt());
        assert_eq!(target.snapshots(), Err(corrupt()));
        assert_eq!(target.observe("first", Rss, 0), Err(corrupt()));
        assert_eq!(target.services.read_count(Rss), 0);
    }
    Ok(())
}
