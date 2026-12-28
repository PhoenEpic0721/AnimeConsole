//! Windows candidate. The only external inputs are UTC, process-local elapsed time
//! and bounded UI intents. The worker owns its offline host, independent of windows.
use crate::host::{ClockSample, HostError, HostRunner, RunnerStatus, TrayIntent, TrayState};
use crate::{AppError, ServiceKind, scheduler::PERIOD};
use serde::Serialize;
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const WATCHDOG: Duration = Duration::from_secs(5);

pub fn demo_task() -> crate::host::DryRunTask {
    use crate::host::*;
    DryRunTask {
        status: TaskStatus::Active,
        plan: TaskPlan {
            task_id: "ac02-offline".into(),
            application_version: env!("CARGO_PKG_VERSION").into(),
            version: 1,
            command_id: "run-check".into(),
            period_seconds: PERIOD,
            mode: TaskMode::Periodic,
            single_instance: true,
            failure_policy: FailurePolicy::KeepEnabled,
        },
    }
}

#[derive(Debug, Clone, Copy, Serialize, Eq, PartialEq)]
pub enum RuntimeError {
    Clock,
    Busy,
    Disabled,
    Corrupt,
    Closed,
    Invalid,
}

fn convert(wall: SystemTime, elapsed: Duration) -> Result<ClockSample, RuntimeError> {
    let wall_seconds = wall
        .duration_since(UNIX_EPOCH)
        .map_err(|_| RuntimeError::Clock)?
        .as_secs();
    if wall_seconds > u64::MAX - 2 * PERIOD {
        return Err(RuntimeError::Clock);
    }
    Ok(ClockSample {
        wall_seconds,
        monotonic_millis: elapsed
            .as_millis()
            .try_into()
            .map_err(|_| RuntimeError::Clock)?,
    })
}

pub struct SystemClock(Instant);
impl Default for SystemClock {
    fn default() -> Self {
        Self(Instant::now())
    }
}
impl SystemClock {
    pub fn sample(&self) -> Result<ClockSample, RuntimeError> {
        let wall = SystemTime::now();
        let elapsed = Instant::now()
            .checked_duration_since(self.0)
            .ok_or(RuntimeError::Clock)?;
        convert(wall, elapsed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Signal {
    Intent(TrayIntent),
    CloseWindow,
    Resume,
    Inspect,
}
#[derive(Clone, Copy, Debug, Serialize, Eq, PartialEq)]
pub struct View {
    pub tray: TrayState,
    pub visible: bool,
    pub exited: bool,
    pub last_sample: Option<ClockSample>,
    pub error: Option<RuntimeError>,
    pub timer_dispatches: u64,
    pub reads: [u32; 4],
}

struct Worker<C> {
    host: HostRunner,
    clock: C,
    samples: crate::host::ClockBoundary,
    timer_dispatches: u64,
    error: Option<RuntimeError>,
}

fn classify(e: HostError) -> RuntimeError {
    match e {
        HostError::Clock(_) | HostError::Application(AppError::ClockReversed) => {
            RuntimeError::Clock
        }
        HostError::Application(AppError::Storage(anime_storage::Error::Busy)) => RuntimeError::Busy,
        HostError::Tray(crate::host::TrayError::Disabled) => RuntimeError::Disabled,
        HostError::Exited => RuntimeError::Closed,
        HostError::InvalidInput | HostError::Task(_) => RuntimeError::Invalid,
        _ => RuntimeError::Corrupt,
    }
}

impl<C: FnMut() -> Result<ClockSample, RuntimeError>> Worker<C> {
    fn view(&mut self) -> View {
        View {
            tray: self.host.tray(),
            visible: self.host.window_open(),
            exited: self.host.exited(),
            last_sample: self.host.last_sample(),
            error: self.error,
            timer_dispatches: self.timer_dispatches,
            reads: ServiceKind::ALL.map(|s| self.host.fake_services_mut().read_count(s)),
        }
    }
    fn poll(&mut self, force: bool, manual: bool) -> Duration {
        if self.host.exited()
            || matches!(
                self.host.tray().status,
                RunnerStatus::Corrupt | RunnerStatus::Disabled
            )
        {
            if manual {
                self.error = Some(match self.host.tray().status {
                    RunnerStatus::Disabled => RuntimeError::Disabled,
                    RunnerStatus::Corrupt => RuntimeError::Corrupt,
                    _ => RuntimeError::Closed,
                });
            }
            return WATCHDOG;
        }
        let sample = match (self.clock)() {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                return WATCHDOG;
            }
        };
        if self.samples.observe(sample).is_err() {
            self.error = Some(RuntimeError::Clock);
            return WATCHDOG;
        }
        if manual
            || force
            || self.error.is_some()
            || self
                .host
                .wake()
                .is_none_or(|w| w.wall_seconds <= sample.wall_seconds)
        {
            let result = if manual {
                self.host.intent(TrayIntent::RunNow, Some(sample)).map(drop)
            } else {
                self.timer_dispatches += 1;
                self.host.timer(sample).map(drop)
            };
            self.error = result.err().map(classify);
        }
        if self.error.is_some() {
            return WATCHDOG;
        }
        // Re-check UTC after a bounded wait, including across suspend. Never spin on an overdue retry.
        self.host
            .wake()
            .map(|w| {
                Duration::from_secs(w.wall_seconds.saturating_sub(sample.wall_seconds))
                    .clamp(Duration::from_millis(50), WATCHDOG)
            })
            .unwrap_or(WATCHDOG)
    }
    fn run(mut self, rx: Receiver<(Signal, SyncSender<View>)>) {
        let mut deadline = Instant::now();
        loop {
            // A continuous stream of UI requests must not starve the next timer.
            if Instant::now() >= deadline {
                let wait = self.poll(false, false);
                deadline = Instant::now() + wait;
            }
            let (signal, reply) =
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(msg) => msg,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
            let result = match signal {
                Signal::Intent(TrayIntent::RunNow) | Signal::Resume => {
                    let wait = self.poll(true, signal != Signal::Resume);
                    deadline = Instant::now() + wait;
                    Ok(())
                }
                Signal::Intent(intent) => self.host.intent(intent, None).map(drop),
                Signal::CloseWindow => self.host.close_window(),
                Signal::Inspect => Ok(()),
            };
            if let Err(e) = result {
                self.error = Some(classify(e));
            }
            let _ = reply.send(self.view());
            if self.host.exited() {
                break;
            }
        }
    }
}

pub struct Runtime {
    tx: Option<SyncSender<(Signal, SyncSender<View>)>>,
    thread: Option<JoinHandle<()>>,
}
impl Runtime {
    pub fn start(host: HostRunner) -> std::io::Result<Self> {
        let clock = SystemClock::default();
        Self::spawn(host, move || clock.sample())
    }
    fn spawn(
        host: HostRunner,
        clock: impl FnMut() -> Result<ClockSample, RuntimeError> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(8);
        let worker = Worker {
            host,
            clock,
            samples: Default::default(),
            error: None,
            timer_dispatches: 0,
        };
        let thread = thread::Builder::new()
            .name("ac02-offline".into())
            .spawn(move || worker.run(rx))?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
        })
    }
    pub fn request(&self, signal: Signal) -> Result<View, RuntimeError> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .ok_or(RuntimeError::Closed)?
            .try_send((signal, tx))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => RuntimeError::Busy,
                mpsc::TrySendError::Disconnected(_) => RuntimeError::Closed,
            })?;
        rx.recv_timeout(Duration::from_secs(10)).map_err(|e| {
            if e == RecvTimeoutError::Timeout {
                RuntimeError::Busy
            } else {
                RuntimeError::Closed
            }
        })
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests;
