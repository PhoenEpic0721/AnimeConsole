//! Separate invocations share only two lab IDs. The script controls the clock.
#![forbid(unsafe_code)]
use anime_application::{
    AppError, FailureKind, FakeServices,
    ServiceKind::{self, *},
    ServiceReply,
    scheduler::{
        Scheduler, SyntheticClock,
        Trigger::{self, *},
    },
};
use anime_storage::{Episode, SCHEDULE_SCHEMA, Store};
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, AppError>;

fn run() -> Result<Value> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (mode, store, mut app) = match args.as_slice() {
        [mode] if mode == "seed" => {
            let store = Store::create()?;
            store.record(
                "initial",
                0,
                &Episode {
                    show_id: "north".into(),
                    season: 1,
                    number: 1,
                    stable_key: "synthetic|星港 [01].mkv".into(),
                    revision: Some(2),
                },
            )?;
            let app = Scheduler::create(store.clone(), FakeServices::synthetic())?;
            (mode, store, app)
        }
        [mode, shelf, log] if mode != "seed" => {
            let store = Store::open(shelf)?;
            let app = Scheduler::open(store.clone(), FakeServices::synthetic(), log)?;
            (mode, store, app)
        }
        _ => return Err(AppError::InvalidRequest),
    };
    let prior = app.state()?;
    let before = store.read()?.digest();
    let mut decisions = vec![];
    let mut clock_reversed = false;
    let mut tick =
        |app: &mut Scheduler, kind: ServiceKind, now: u64, trigger: Trigger| -> Result<()> {
            decisions.push(app.dispatch(kind, SyntheticClock(now), trigger)?);
            Ok(())
        };
    match mode.as_str() {
        "seed" => {
            tick(&mut app, Rss, 10, Periodic)?;
            tick(&mut app, Rss, 12, Event { at: 12 })?;
            tick(&mut app, Rss, 60, Periodic)?;
            tick(&mut app, Qbittorrent, 60, Periodic)?;
            app.fake_services_mut().set(
                Rss,
                ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
            );
            tick(&mut app, Rss, 120, Periodic)?;
        }
        "wait" => {
            clock_reversed =
                app.dispatch(Rss, SyntheticClock(119), Periodic) == Err(AppError::ClockReversed);
            tick(&mut app, Rss, 121, Periodic)?;
            tick(&mut app, Rss, 121, Event { at: 120 })?;
        }
        "retry" => {
            app.fake_services_mut().set(
                Rss,
                ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Unavailable),
            );
            tick(&mut app, Rss, 122, Event { at: 120 })?;
        }
        "recover" => {
            app.fake_services_mut()
                .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
            tick(&mut app, Rss, 125, Periodic)?;
            tick(&mut app, Rss, 126, Periodic)?;
            tick(&mut app, Rss, 126, Event { at: 112 })?;
            app.fake_services_mut().set(
                Qbittorrent,
                ServiceReply::denied(Qbittorrent.synthetic_identity(), 2, "{}"),
            );
            tick(&mut app, Qbittorrent, 126, Periodic)?;
        }
        "completed" => {
            tick(&mut app, Rss, 127, Periodic)?;
            tick(&mut app, Qbittorrent, 127, Periodic)?;
            tick(&mut app, Rss, 127, Event { at: 12 })?;
        }
        "exhaust" => {
            app.fake_services_mut().set(
                Bangumi,
                ServiceReply::failure(Bangumi.synthetic_identity(), FailureKind::Timeout),
            );
            for t in [180, 182, 186] {
                tick(&mut app, Bangumi, t, Periodic)?;
            }
        }
        "catch-up" => {
            tick(&mut app, Bangumi, 187, Periodic)?;
            tick(&mut app, Jellyfin, 601, Periodic)?;
            tick(&mut app, Jellyfin, 601, Event { at: 599 })?;
        }
        "final" => {
            tick(&mut app, Jellyfin, 602, Periodic)?;
            tick(&mut app, Rss, 602, Event { at: 60 })?;
        }
        _ => return Err(AppError::InvalidRequest),
    }
    let reads = ServiceKind::ALL.map(|k| app.fake_services_mut().read_count(k));
    Ok(
        json!({"pid":std::process::id(),"schema":SCHEDULE_SCHEMA,"period":anime_application::scheduler::PERIOD,
        "shelf":store.id(),"schedule":app.schedule_id(),"shelfBefore":before,"shelfAfter":app.shelf()?.digest(),
        "prior":prior,"state":app.state()?,"decisions":decisions,"reads":reads,
        "clockReversedRejected":clock_reversed}),
    )
}

fn main() -> Result<()> {
    println!("{}", run()?);
    Ok(())
}
