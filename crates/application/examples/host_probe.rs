//! Offline evidence only. Inputs are typed synthetic descriptions, never commands.
#![forbid(unsafe_code)]
use anime_application::{
    AppError, FailureKind, FakeServices,
    ServiceKind::{self, Rss},
    ServiceReply,
    host::*,
    scheduler::Scheduler,
};
use anime_storage::{Episode, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: u32,
    plan: TaskPlan,
    intent: TrayIntent,
}

fn tick(wall_seconds: u64, monotonic_millis: u64) -> ClockSample {
    ClockSample {
        wall_seconds,
        monotonic_millis,
    }
}

fn invalid() -> AppError {
    AppError::InvalidRequest
}

fn sample(
    host: &mut HostRunner,
    action: &str,
    result: Result<Option<HostTick>, HostError>,
) -> Result<Value, AppError> {
    let outcome = match result {
        Ok(tick) => json!({"ok": tick}),
        Err(HostError::Clock(error)) => json!({"error": error}),
        Err(HostError::Exited) => json!({"error": "Exited"}),
        Err(_) => return Err(invalid()),
    };
    let state = host.state()?;
    let reads = ServiceKind::ALL.map(|kind| host.fake_services_mut().read_count(kind));
    Ok(
        json!({"action":action, "outcome":outcome, "reads": reads, "state":state,
        "clock":host.last_sample(), "wake":host.wake(), "tray":host.tray(),
        "summary":host.tray().summary(), "open":host.window_open(), "exited":host.exited()}),
    )
}

fn simulate(req: Request) -> Result<Value, AppError> {
    let mut registry = DryRunTaskRegistry::default();
    let mut plan = req.plan;
    let id = plan.task_id.clone();
    let registered = registry.register(plan.clone());
    let repeated = registry.register(plan.clone());
    let mut conflict = plan.clone();
    conflict.version = 2;
    let rejected = registry.register(conflict);
    plan.version = 3;
    let updated = registry.update(plan.clone(), 1);
    let replay = registry.update(plan.clone(), 1);
    let stale = registry.update(plan, 2);
    let pause = registry.pause(&id, 3);
    let resume = registry.resume(&id, 3);
    let active = registry.get(&id).ok_or_else(invalid)?.clone();
    let store = Store::create()?;
    store.record(
        "seed",
        0,
        &Episode {
            show_id: "host".into(),
            season: 1,
            number: 1,
            stable_key: "synthetic|H01".into(),
            revision: None,
        },
    )?;
    let before = store.read()?.digest();
    let scheduler = Scheduler::create(store.clone(), FakeServices::synthetic())?;
    let schedule = scheduler.schedule_id().to_owned();
    let mut host = HostRunner::new(scheduler, Rss, &active).map_err(|_| invalid())?;
    let mut steps = Vec::new();
    macro_rules! step {
        ($label:literal, $result:expr) => {{
            let result = $result;
            steps.push(sample(&mut host, $label, result)?);
        }};
    }
    step!("open", host.intent(TrayIntent::OpenPreview, None));
    step!("early", host.timer(tick(59, 100)).map(Some));
    step!("click", host.intent(req.intent, Some(tick(60, 1100))));
    step!("again", host.intent(req.intent, Some(tick(60, 1105))));
    step!("close", host.close_window().map(|_| None));
    step!("duplicate", host.timer(tick(60, 1110)).map(Some));
    step!("wallBack", host.timer(tick(59, 1120)).map(Some));
    step!("monoBack", host.timer(tick(120, 1100)).map(Some));
    host.fake_services_mut().set(
        Rss,
        ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
    );
    step!("timeout", host.timer(tick(120, 61112)).map(Some));
    step!("wait", host.intent(req.intent, Some(tick(121, 62112))));
    step!("retry", host.timer(tick(122, 63113)).map(Some));
    host.fake_services_mut()
        .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), 2));
    step!("recover", host.timer(tick(126, 67113)).map(Some));
    host.fake_services_mut().set(
        Rss,
        ServiceReply::current(Rss.synthetic_identity(), 3, r#"{"items":["S01E02"]}"#),
    );
    step!("jump", host.timer(tick(601, 67163)).map(Some));
    step!("reopenWindow", host.intent(TrayIntent::OpenPreview, None));
    step!(
        "diagnostics",
        host.intent(TrayIntent::ShowDiagnostics, None)
    );
    step!("exit", host.intent(TrayIntent::Exit, None));
    step!("afterExit", host.timer(tick(660, 126163)).map(Some));
    step!(
        "afterExitClick",
        host.intent(req.intent, Some(tick(660, 126163)))
    );
    let deleted = registry.delete(&id, 3);
    Ok(
        json!({"steps":steps,"shelf":store.id(),"before":before,"after":store.read()?.digest(),
        "schedule":schedule,"task":active,"operations":registry.operations(),
        "results":[registered,repeated,rejected,updated,replay,stale,pause,resume,deleted],
        "removed":registry.get(&id).is_none()}),
    )
}

fn run() -> Result<Value, AppError> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode, shelf, log] if mode == "reopen" => {
            let mut scheduler =
                Scheduler::open(Store::open(shelf)?, FakeServices::synthetic(), log)?;
            let state = scheduler.state()?;
            let reads = ServiceKind::ALL.map(|k| scheduler.fake_services_mut().read_count(k));
            Ok(json!({"state":state,"reads":reads,"shelf":shelf,"schedule":log}))
        }
        [] => {
            let mut buf = Vec::new();
            io::stdin()
                .take(4097)
                .read_to_end(&mut buf)
                .map_err(|_| invalid())?;
            if buf.len() > 4096 {
                return Ok(json!({"rejected":"Size"}));
            }
            // A positional sequence is not a named host request or plan.
            let named = serde_json::from_slice::<Value>(&buf)
                .is_ok_and(|v| v.is_object() && v["plan"].is_object());
            if !named {
                return Ok(json!({"rejected":"Shape"}));
            }
            let Ok(req) = serde_json::from_slice::<Request>(&buf) else {
                return Ok(json!({"rejected":"Shape"}));
            };
            if req.schema != HOST_CONTRACT_SCHEMA {
                return Ok(json!({"rejected":"Schema"}));
            }
            if let Err(error) = HostRunner::validate_plan(&req.plan) {
                return Ok(json!({"rejected":error}));
            }
            if req.intent != TrayIntent::RunNow
                || req.plan.task_id != "ac02-check"
                || req.plan.version != 1
                || req.plan.failure_policy != FailurePolicy::KeepEnabled
            {
                return Ok(json!({"rejected":"Fixture"}));
            }
            simulate(req)
        }
        _ => Err(invalid()),
    }
}

fn main() -> Result<(), AppError> {
    let result = run()?;
    println!(
        "{}",
        json!({"pid":std::process::id(),"version":env!("CARGO_PKG_VERSION"),
        "schema":HOST_CONTRACT_SCHEMA,"result":result})
    );
    Ok(())
}
