//! Fixed lab cases only. A measured process keeps one scheduler for the entire series.
#![deny(unsafe_code)]
use anime_application::{
    AppError, FailureKind, FakeServices,
    ServiceKind::{self, Qbittorrent, Rss},
    ServiceReply,
    scheduler::{Dispatch, PERIOD, Scheduler, SyntheticClock, Trigger, Trigger::Periodic},
};
use anime_storage::{SCHEDULE_SCHEMA, Store};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    thread,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LAST: u64 = 9999;
const ACTIVE: usize = 256;
const CALLS: usize = ACTIVE * 2;
const LONG_STEPS: usize = 4096;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Memory {
    private_bytes: usize,
    peak_commit_bytes: usize,
}

// Keep the original four-size resource probe and its pinned source unchanged.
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
    // SAFETY: only this process, with a live output buffer of exactly cb bytes.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Memory {
        private_bytes: counters.private_usage,
        peak_commit_bytes: counters.peak_pagefile_usage,
    })
}

fn reads(app: &mut Scheduler) -> [u32; 4] {
    ServiceKind::ALL.map(|kind| app.fake_services_mut().read_count(kind))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    call: usize,
    service: ServiceKind,
    now: u64,
    trigger: Trigger,
    decision: Option<Dispatch>,
    reads: [u32; 4],
    dispatch_ns: Option<u128>,
    memory: Memory,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Checkpoint {
    target_ms: u64,
    elapsed_ns: u128,
    memory: Memory,
    reads: [u32; 4],
}

// The long arms read equal, fixed-size buffers over stdin before baseline.
// Replay starts with zeros. The control receives that replay's monotonic offsets.
fn cadence(control: bool) -> io::Result<Vec<u64>> {
    let mut input = io::stdin().lock();
    let mut times = Vec::with_capacity(LONG_STEPS);
    let mut previous = 0;
    for _ in 0..LONG_STEPS {
        let mut bytes = [0; 8];
        input.read_exact(&mut bytes)?;
        let ns = u64::from_le_bytes(bytes);
        if (control && (ns <= previous || ns > 420_000_000_000)) || (!control && ns != 0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        times.push(ns);
        previous = ns;
    }
    Ok(times)
}

fn wait_until(start: Instant, target: Duration) {
    while let Some(left) = target.checked_sub(start.elapsed()) {
        thread::sleep(left);
    }
}

// Fixed waits only in this example. No clock advancement or state query during idle.
fn idle(app: &mut Scheduler) -> io::Result<[Checkpoint; 3]> {
    let start = Instant::now();
    let mut measure = |target_ms| {
        wait_until(start, Duration::from_millis(target_ms));
        Ok::<_, io::Error>(Checkpoint {
            target_ms,
            elapsed_ns: start.elapsed().as_nanos(),
            memory: memory()?,
            reads: reads(app),
        })
    };
    Ok([measure(0)?, measure(1000)?, measure(5000)?])
}

fn step(mode: &str, i: usize) -> (ServiceKind, u64, Trigger, Option<ServiceReply>) {
    if i >= ACTIVE || mode == "fixed" {
        let windows = match mode {
            "grow" => ACTIVE,
            "recover" => ACTIVE / 8,
            _ => 0,
        };
        let due = (LAST + windows as u64) * PERIOD;
        let trigger = if i % 2 == 0 {
            Periodic
        } else {
            Trigger::Event { at: due }
        };
        return (Rss, due + 7, trigger, None);
    }
    let rss = Rss.synthetic_identity();
    let current = |v| ServiceReply::current(rss, v, r#"{"items":["S01E02"]}"#);
    if mode == "grow" {
        let version = LAST + i as u64 + 1;
        return (Rss, version * PERIOD, Periodic, Some(current(version)));
    }
    let version = LAST + (i / 8) as u64 + 1;
    let due = version * PERIOD;
    let event = Trigger::Event { at: due };
    match i % 8 {
        0 => (
            Qbittorrent,
            due,
            Periodic,
            Some(ServiceReply::denied(
                Qbittorrent.synthetic_identity(),
                version,
                "{}",
            )),
        ),
        1 => (
            Rss,
            due,
            Periodic,
            Some(ServiceReply::failure(rss, FailureKind::Timeout)),
        ),
        2 => (Rss, due + 1, Periodic, None),
        3 => (
            Rss,
            due + 2,
            event,
            Some(ServiceReply::failure(rss, FailureKind::Unavailable)),
        ),
        4 => (Rss, due + 5, event, None),
        5 => {
            let reply = if version % 2 == 0 {
                ServiceReply::empty(rss, version)
            } else {
                current(version)
            };
            (Rss, due + 6, Periodic, Some(reply))
        }
        6 => (Rss, due + 6, event, None),
        _ => (Qbittorrent, due + 6, Periodic, None),
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, shelf, log] = args.as_slice() else {
        return Err(AppError::InvalidRequest.into());
    };
    let count = match mode.as_str() {
        "fixed" | "grow" | "recover" => CALLS,
        "check" => 0,
        "long-replay" | "sample-only" => LONG_STEPS,
        _ => return Err(AppError::InvalidRequest.into()),
    };
    let long = matches!(mode.as_str(), "long-replay" | "sample-only");
    let workload = if long { "fixed" } else { mode.as_str() };
    let store = Store::open(shelf)?;
    let services = FakeServices::synthetic();
    // Reserve once. Sample contains no heap-backed values. Do not accumulate
    // JSON, payload strings or state snapshots during the measured loop.
    let mut samples = Vec::with_capacity(count);
    let mut times = if long {
        cadence(mode == "sample-only")?
    } else {
        Vec::new()
    };
    let baseline = memory()?;
    let mut app = Scheduler::open(store, services, log)?;
    let opened = memory()?;
    let open_reads = reads(&mut app);
    let loop_start = Instant::now();
    for i in 0..count {
        let (service, now, trigger, reply) = step(workload, i);
        if let Some(reply) = reply {
            app.fake_services_mut().set(service, reply);
        }
        // Keep the same sample layout and planned input in both long runs.
        // A control has neither a dispatch result nor a synthetic duration.
        let tick = times.get_mut(i);
        let (decision, dispatch_ns) = if mode == "sample-only" {
            let target = *tick.as_deref().ok_or(AppError::InvalidRequest)?;
            wait_until(loop_start, Duration::from_nanos(target));
            (None, None)
        } else {
            let start = Instant::now();
            let result = app.dispatch(service, SyntheticClock(now), trigger)?;
            (Some(result), Some(start.elapsed().as_nanos()))
        };
        if let Some(ns) = tick {
            *ns = loop_start.elapsed().as_nanos().try_into()?;
        }
        let memory = memory()?;
        samples.push(Sample {
            call: i + 1,
            service,
            now,
            trigger,
            decision,
            reads: reads(&mut app),
            dispatch_ns,
            memory,
        });
    }
    let loop_ns = loop_start.elapsed().as_nanos();
    let idle_points = if long { Some(idle(&mut app)?) } else { None };
    let state = app.state()?;
    let history = Sha256::digest(serde_json::to_vec(&state.history)?);
    let mut result: Value = json!({
        "version":env!("CARGO_PKG_VERSION"), "debugAssertions":cfg!(debug_assertions),
        "mode":mode, "pid":std::process::id(), "shelf":shelf, "schedule":app.schedule_id(),
        "schema":SCHEDULE_SCHEMA, "period":PERIOD, "shelfDigest":app.shelf()?.digest(),
        "baseline":baseline, "opened":opened, "openReads":open_reads, "samples":samples,
        "state":{"count":state.history.len(), "historySha256":format!("{history:x}"),
                 "snapshots":state.snapshots}, "afterCheckReads":reads(&mut app)
    });
    if let Some(points) = idle_points {
        result["observation"] = json!({
            "loopNs":loop_ns, "sampleBytes":size_of::<Sample>(),
            "capacity":samples.capacity(), "idle":points, "sampleElapsedNs":times,
        });
    }
    println!("{result}");
    Ok(())
}
