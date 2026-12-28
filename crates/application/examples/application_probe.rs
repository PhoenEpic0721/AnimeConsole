//! Offline evidence probe for the constrained application API.
#![forbid(unsafe_code)]

use anime_application::{
    AppError, Application, FailureKind, FakeServices, ObserveOutcome, Permission, Reply,
    ServiceKind, ServiceReply, SnapshotState,
};
use anime_storage::Store;
use serde_json::json;

fn run() -> Result<serde_json::Value, AppError> {
    let mut app = Application::new(Store::create()?, FakeServices::synthetic());
    let mut applied = 0;
    for kind in ServiceKind::ALL {
        if matches!(
            app.observe(&format!("probe-{}", kind.name()), kind, 0)?,
            ObserveOutcome::Applied(_)
        ) {
            applied += 1;
        }
    }
    let shelf_before = app.shelf()?.digest();
    app.fake_services_mut().set(
        ServiceKind::Rss,
        ServiceReply::empty(ServiceKind::Rss.synthetic_identity(), 2),
    );
    let empty = app.observe("probe-empty", ServiceKind::Rss, 1)?;
    let shelf_after_empty = app.shelf()?.digest();
    app.fake_services_mut().set(
        ServiceKind::Bangumi,
        ServiceReply::failure(
            ServiceKind::Bangumi.synthetic_identity(),
            FailureKind::Timeout,
        ),
    );
    let timeout = app.observe("probe-timeout", ServiceKind::Bangumi, 1);
    app.fake_services_mut().set(
        ServiceKind::Qbittorrent,
        ServiceReply {
            identity: ServiceKind::Qbittorrent.synthetic_identity().into(),
            permission: Permission::Denied,
            reply: Reply::Current {
                version: 2,
                payload: "{}".into(),
            },
        },
    );
    let denied = app.observe("probe-denied", ServiceKind::Qbittorrent, 1);
    let replay = app.observe("probe-rss", ServiceKind::Rss, 0)?;
    Ok(json!({
        "passed": applied == 4
            && matches!(empty, ObserveOutcome::Applied(snapshot) if snapshot.state == SnapshotState::TrustedEmpty)
            && shelf_before == shelf_after_empty
            && timeout == Err(AppError::Timeout)
            && denied == Err(AppError::PermissionDenied)
            && matches!(replay, ObserveOutcome::Replayed(_)),
        "checks": {
            "fourServicesApplied": applied == 4,
            "trustedEmpty": matches!(app.snapshot(ServiceKind::Rss), Some(snapshot) if snapshot.state == SnapshotState::TrustedEmpty),
            "shelfPreserved": shelf_before == shelf_after_empty,
            "timeoutPreserved": timeout == Err(AppError::Timeout),
            "permissionRejected": denied == Err(AppError::PermissionDenied),
            "retryReplayed": matches!(replay, ObserveOutcome::Replayed(_)),
            "noSecondReadOnRetry": app.fake_services_mut().read_count(ServiceKind::Rss) == 2,
        },
        "snapshots": ServiceKind::ALL.into_iter().filter_map(|kind| app.snapshot(kind).map(|s| json!({
            "service": kind.name(), "version": s.version, "state": s.state, "digest": s.digest
        }))).collect::<Vec<_>>(),
    }))
}

fn main() -> Result<(), AppError> {
    let output = run()?;
    if output["passed"] != true {
        return Err(AppError::InvalidRequest);
    }
    println!("{output}");
    Ok(())
}
