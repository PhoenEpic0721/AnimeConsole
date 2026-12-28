#![forbid(unsafe_code)]
use anime_application::{
    FailureKind, FakeServices, PersistentApplication,
    ServiceKind::{self, Rss},
    ServiceReply,
    host::{HostRunner, TrayIntent},
    recovery::{checkpoint, restore},
    runtime::{Runtime, Signal, demo_task},
    scheduler::{Scheduler, SyntheticClock, Trigger},
};
use anime_storage::{Archive, Episode, Group, Store};
use serde_json::{Value, json};
use std::io::Read;
fn run() -> Result<Value, Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd] if cmd == "runtime" => {
            let store = Store::create()?;
            let sched = Scheduler::create(store.clone(), FakeServices::advancing_demo())?;
            let id = sched.schedule_id().to_owned();
            let host = HostRunner::recover(sched, Rss, &demo_task()).map_err(|_| "host")?;
            let runtime = Runtime::start(host)?;
            let mut views = Vec::new();
            for s in [
                Signal::Inspect,
                Signal::Intent(TrayIntent::OpenPreview),
                Signal::CloseWindow,
                Signal::Resume,
                Signal::Intent(TrayIntent::Exit),
            ] {
                views.push(runtime.request(s).map_err(|_| "request")?);
            }
            let closed = runtime.request(Signal::Inspect).is_err();
            drop(runtime);
            let state = Scheduler::open(store.clone(), FakeServices::synthetic(), &id)?.state()?;
            Ok(
                json!({"views":views,"closed":closed,"shelf":store.id(),"schedule":id,"state":state}),
            )
        }
        [cmd] if cmd == "seed" => {
            let store = Store::create()?;
            let mut e = Episode {
                show_id: "synthetic".into(),
                season: 1,
                number: 1,
                stable_key: "demo|01".into(),
                revision: Some(1),
            };
            store.record("one", 0, &e)?;
            let mut snapshots =
                PersistentApplication::create(store.clone(), FakeServices::synthetic())?;
            for k in ServiceKind::ALL {
                snapshots.observe(k.name(), k, 0)?;
            }
            let mut sched = Scheduler::create(store.clone(), FakeServices::synthetic())?;
            sched.dispatch(Rss, SyntheticClock(60), Trigger::Periodic)?;
            sched.fake_services_mut().set(
                Rss,
                ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
            );
            sched.dispatch(Rss, SyntheticClock(120), Trigger::Periodic)?;
            let group = Group {
                shelf: store.id().into(),
                snapshots: snapshots.log_id().into(),
                schedule: sched.schedule_id().into(),
            };
            let archive = checkpoint(&group)?;
            e.number = 2;
            e.stable_key = "demo|02".into();
            store.record("two", 1, &e)?;
            Ok(
                json!({"archive":archive,"digest":archive.digest(),"state":sched.state()?,"snapshots":snapshots.snapshots()?}),
            )
        }
        [cmd, digest] if cmd == "restore" => {
            let mut bytes = Vec::new();
            std::io::stdin().take(4097).read_to_end(&mut bytes)?;
            if bytes.len() > 4096 {
                return Err("size".into());
            }
            let pack: Archive = serde_json::from_slice(&bytes)?;
            let group = restore(&pack, digest)?;
            let store = Store::open(&group.shelf)?;
            let mut snapshots = PersistentApplication::open(
                store.clone(),
                FakeServices::synthetic(),
                &group.snapshots,
            )?;
            for k in ServiceKind::ALL {
                snapshots.observe(k.name(), k, 0)?;
            }
            let sched = Scheduler::open(store.clone(), FakeServices::synthetic(), &group.schedule)?;
            let mut host = HostRunner::recover(sched, Rss, &demo_task()).map_err(|_| "host")?;
            let reads = ServiceKind::ALL.map(|k| {
                host.fake_services_mut().read_count(k) + snapshots.fake_services_mut().read_count(k)
            });
            Ok(
                json!({"group":group,"shelf":store.read()?,"state":host.state()?,"tray":host.tray(),"reads":reads,"snapshots":snapshots.snapshots()?}),
            )
        }
        _ => Err("unknown".into()),
    }
}
fn main() {
    match run() {
        Ok(data) => println!(
            "{}",
            json!({"version":env!("CARGO_PKG_VERSION"),"pid":std::process::id(),"result":data})
        ),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    }
}
