//! One invocation per process. Only synthetic replies and lab IDs are accepted.
#![forbid(unsafe_code)]
use anime_application::{
    AppError, FailureKind, FakeServices, ObserveOutcome, PersistentApplication, ServiceKind,
    ServiceKind::*, ServiceReply, TrustedSnapshot,
};
use anime_storage::{Episode, SNAPSHOT_SCHEMA, Store};
use serde_json::{Value, json};

type Result<T> = std::result::Result<T, AppError>;

fn applied(outcome: ObserveOutcome) -> Result<TrustedSnapshot> {
    match outcome {
        ObserveOutcome::Applied(s) => Ok(s),
        _ => Err(AppError::InvalidRequest),
    }
}

fn seed() -> Result<Value> {
    let store = Store::create()?;
    store.record(
        "shelf",
        0,
        &Episode {
            show_id: "north".into(),
            season: 1,
            number: 1,
            stable_key: "synthetic|云间 [01].mkv".into(),
            revision: Some(2),
        },
    )?;
    let shelf = store.id().to_owned();
    let before = store.read()?.digest();
    let mut app = PersistentApplication::create(store, FakeServices::synthetic())?;
    for kind in ServiceKind::ALL {
        applied(app.observe(kind.name(), kind, 0)?)?;
    }
    app.fake_services_mut()
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    applied(app.observe("rss-empty", Rss, 1)?)?;
    Ok(
        json!({"shelf":shelf,"log":app.log_id(),"schema":SNAPSHOT_SCHEMA,
        "before":before,"after":app.shelf()?.digest(),"snapshots":app.snapshots()?}),
    )
}

fn reads(app: &mut PersistentApplication) -> u32 {
    ServiceKind::ALL
        .iter()
        .map(|&k| app.fake_services_mut().read_count(k))
        .sum()
}

fn inspect(mut app: PersistentApplication) -> Result<Value> {
    let restored = app.snapshots()?;
    let mut replayed = Vec::new();
    for (key, kind, version) in [("rss", Rss, 0), ("rss-empty", Rss, 1)] {
        let ObserveOutcome::Replayed(original) = app.observe(key, kind, version)? else {
            return Err(AppError::InvalidRequest);
        };
        replayed.push(original);
    }
    let changed = app.observe("rss", Rss, 1) == Err(AppError::KeyReused);
    let switched = app.observe("rss", Bangumi, 0) == Err(AppError::KeyReused);
    let stale = app.observe("stale", Rss, 1) == Err(AppError::StaleVersion);
    let retry_reads = reads(&mut app);
    app.fake_services_mut().set(
        Bangumi,
        ServiceReply::failure(Bangumi.synthetic_identity(), FailureKind::Timeout),
    );
    let timeout = app.observe("timeout", Bangumi, 1) == Err(AppError::Timeout);
    app.fake_services_mut().set(
        Qbittorrent,
        ServiceReply::denied(Qbittorrent.synthetic_identity(), 2, "{}"),
    );
    let denied = app.observe("denied", Qbittorrent, 1) == Err(AppError::PermissionDenied);
    app.fake_services_mut()
        .set(Jellyfin, ServiceReply::empty(Rss.synthetic_identity(), 2));
    let identity = app.observe("wrong", Jellyfin, 1) == Err(AppError::IdentityMismatch);
    Ok(
        json!({"restored":restored,"replayed":replayed,"retryReads":retry_reads,
        "changed":changed,"switched":switched,"stale":stale,"timeout":timeout,
        "denied":denied,"identity":identity,"totalReads":reads(&mut app),
        "after":app.snapshots()?,"shelf":app.shelf()?.digest()}),
    )
}

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut result = match args.as_slice() {
        [mode] if mode == "seed" => seed()?,
        [mode, shelf, log] if mode == "inspect" || mode == "advance" => {
            let mut app =
                PersistentApplication::open(Store::open(shelf)?, FakeServices::synthetic(), log)?;
            if mode == "inspect" {
                inspect(app)?
            } else {
                app.fake_services_mut().set(
                    Rss,
                    ServiceReply::current(Rss.synthetic_identity(), 3, r#"{"items":["S01E02"]}"#),
                );
                let current = applied(app.observe("rss-next", Rss, 2)?)?;
                json!({"current":current,"reads":reads(&mut app)})
            }
        }
        _ => return Err(AppError::InvalidRequest),
    };
    result["pid"] = std::process::id().into();
    Ok(result)
}

fn main() -> Result<()> {
    println!("{}", run()?);
    Ok(())
}
