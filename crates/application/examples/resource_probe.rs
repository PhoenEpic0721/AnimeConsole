//! Measure the existing public scheduler on synthetic lab IDs only.
//! The Python harness prepares fixtures and checks database contents between processes.
#![deny(unsafe_code)]
use anime_application::{
    AppError, FailureKind, FakeServices,
    ServiceKind::{self, *},
    ServiceReply,
    scheduler::{PERIOD, Scheduler, SyntheticClock, Trigger, Trigger::Periodic},
};
use anime_storage::{Episode, Store};
use serde::Serialize;
use serde_json::{Value, json};
use std::{io, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LAST: u64 = 9999;
const DUE: u64 = (LAST + 1) * PERIOD;

#[derive(Serialize)]
struct Memory {
    private_bytes: usize,
    process_peak_commit_bytes: usize,
}

// Keep Windows counters local to this measurement executable. No external PID or handle.
#[allow(unsafe_code)]
fn memory() -> io::Result<Memory> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }
    let cb = size_of::<ProcessMemoryCountersEx>() as u32;
    let mut counters = ProcessMemoryCountersEx {
        cb,
        ..Default::default()
    };
    // SAFETY: own process pseudo-handle and a live, correctly sized Win32 output buffer.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Memory {
        private_bytes: counters.private_usage,
        process_peak_commit_bytes: counters.peak_pagefile_usage,
    })
}

fn reads(app: &mut Scheduler) -> [u32; 4] {
    ServiceKind::ALL.map(|kind| app.fake_services_mut().read_count(kind))
}

fn seed() -> Result<Value> {
    let shelf = Store::create()?;
    shelf.record(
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
    let mut app = Scheduler::create(shelf.clone(), FakeServices::synthetic())?;
    for (service, payload) in [
        (Qbittorrent, r#"{"torrents":1}"#),
        (Rss, r#"{"items":["S01E01"]}"#),
        (Bangumi, r#"{"title":"合成番剧","season":1}"#),
        (Jellyfin, r#"{"episodes":1}"#),
    ] {
        app.fake_services_mut().set(
            service,
            ServiceReply::current(service.synthetic_identity(), LAST, payload),
        );
        app.dispatch(service, SyntheticClock(LAST * PERIOD), Periodic)?;
    }
    Ok(
        json!({"shelf":shelf.id(),"schedule":app.schedule_id(),"shelfDigest":shelf.read()?.digest(),
              "state":app.state()?,"reads":reads(&mut app)}),
    )
}

// Store::open, fake construction, counters, output serialization and verification are untimed.
fn measure(store: Store, log: &str, commit: bool) -> Result<Value> {
    let mut services = FakeServices::synthetic();
    services.set(
        Rss,
        ServiceReply::current(
            Rss.synthetic_identity(),
            LAST + 1,
            r#"{"items":["S01E02"]}"#,
        ),
    );
    let (clock, trigger) = if commit {
        (SyntheticClock(DUE), Periodic)
    } else {
        (
            SyntheticClock(DUE - PERIOD + 1),
            Trigger::Event { at: DUE - PERIOD },
        )
    };
    let baseline = memory()?;
    let start = Instant::now();
    let mut app = Scheduler::open(store, services, log)?;
    let open_ns = start.elapsed().as_nanos();
    let opened = memory()?;
    let open_reads = reads(&mut app);
    let start = Instant::now();
    let decision = app.dispatch(Rss, clock, trigger)?;
    let dispatch_ns = start.elapsed().as_nanos();
    let dispatched = memory()?;
    let dispatch_reads = reads(&mut app);
    let state = app.state()?;
    Ok(
        json!({"openNs":open_ns,"dispatchNs":dispatch_ns,"baseline":baseline,"opened":opened,
              "dispatched":dispatched,"openReads":open_reads,"reads":dispatch_reads,"decision":decision,
              "count":state.history.len(),"snapshots":state.snapshots,"afterCheckReads":reads(&mut app)}),
    )
}

// Separate, untimed fault controls include a process exit during a pending retry.
fn control(store: Store, log: &str, recover: bool) -> Result<Value> {
    let mut app = Scheduler::open(store, FakeServices::synthetic(), log)?;
    let before = app.state()?;
    let now = DUE + PERIOD;
    let decisions = if recover {
        app.fake_services_mut()
            .set(Rss, ServiceReply::empty(Rss.synthetic_identity(), LAST + 2));
        [
            app.dispatch(Qbittorrent, SyntheticClock(now + 1), Periodic)?,
            app.dispatch(Rss, SyntheticClock(now + 1), Periodic)?,
            app.dispatch(Rss, SyntheticClock(now + 2), Periodic)?,
            app.dispatch(Rss, SyntheticClock(now + 2), Trigger::Event { at: now })?,
        ]
    } else {
        app.fake_services_mut().set(
            Qbittorrent,
            ServiceReply::denied(Qbittorrent.synthetic_identity(), LAST + 1, "{}"),
        );
        app.fake_services_mut().set(
            Rss,
            ServiceReply::failure(Rss.synthetic_identity(), FailureKind::Timeout),
        );
        [
            app.dispatch(Rss, SyntheticClock(DUE), Periodic)?,
            app.dispatch(Qbittorrent, SyntheticClock(now), Periodic)?,
            app.dispatch(Rss, SyntheticClock(now), Periodic)?,
            app.dispatch(Rss, SyntheticClock(now), Trigger::Event { at: now })?,
        ]
    };
    let after = app.state()?;
    Ok(
        json!({"priorCount":before.history.len(),"prior":before.snapshots,"decisions":decisions,
              "reads":reads(&mut app),"count":after.history.len(),"snapshots":after.snapshots}),
    )
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mut result = match args.as_slice() {
        [mode] if mode == "seed" => seed()?,
        [mode, shelf, log] => match mode.as_str() {
            "read" | "commit" => measure(Store::open(shelf)?, log, mode == "commit")?,
            "fail" | "recover" => control(Store::open(shelf)?, log, mode == "recover")?,
            _ => return Err(AppError::InvalidRequest.into()),
        },
        _ => return Err(AppError::InvalidRequest.into()),
    };
    result["pid"] = json!(std::process::id());
    result["mode"] = json!(args[0]);
    result["version"] = json!(env!("CARGO_PKG_VERSION"));
    result["debugAssertions"] = json!(cfg!(debug_assertions));
    println!("{result}");
    Ok(())
}
