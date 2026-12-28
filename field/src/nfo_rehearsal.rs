//! Windows fixture for filling a missing episode NFO. No caller-supplied paths,
//! service bindings, production credentials or commands are available here.
use super::metadata::{Episode, Title};
use super::nfo::{Decision, Facts, FileIdentity, Sidecar, decide};
use super::ntfs::{absent, create, info, open, pin_dir, read, relocate, require};
use super::ownership::Lease;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const VIDEO: &str = "Clouds S01E09.mkv";
const NFO: &str = "Clouds S01E09.nfo";
const SERIES: &[u8] = b"<tvshow><uniqueid type=\"Bangumi\">123</uniqueid></tvshow>";
const MOVIE: &[u8] = b"synthetic video\n";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    volume: u32,
    video: u64,
    staging: u64,
    digest: String,
}

struct Fixture {
    root: PathBuf,
    _directories: Vec<File>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Created,
    Replayed,
    RolledBack,
    AlreadyRolledBack,
}

impl Fixture {
    fn reopen(root: PathBuf) -> io::Result<Self> {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let base = project.join(".local");
        require(
            root.parent() == Some(base.as_path())
                && root.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                    s.strip_prefix("nfo-rehearsal-").is_some_and(|v| {
                        v.split('-').count() == 3
                            && v.split('-')
                                .all(|c| !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()))
                    })
                }),
            "invalid isolated fixture",
        )?;
        let mut dirs = root.ancestors().collect::<Vec<_>>();
        dirs.reverse();
        let mut pins = dirs
            .into_iter()
            .map(pin_dir)
            .collect::<io::Result<Vec<_>>>()?;
        for dir in ["library", "staging", "vault"] {
            pins.push(pin_dir(&root.join(dir))?);
        }
        Ok(Self {
            root,
            _directories: pins,
        })
    }

    fn new() -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let project = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("field subdirectory");
        let mut dirs = project.ancestors().collect::<Vec<_>>();
        dirs.reverse();
        let mut pins = dirs
            .into_iter()
            .map(pin_dir)
            .collect::<io::Result<Vec<_>>>()?;
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let mut root = project.join(".local");
        pins.push(pin_dir(&root)?);
        root.push(format!(
            "nfo-rehearsal-{}-{}-{tick}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root)?;
        pins.push(pin_dir(&root)?);
        for dir in ["library", "staging", "vault"] {
            let p = root.join(dir);
            fs::create_dir(&p)?;
            pins.push(pin_dir(&p)?);
        }
        let f = Self {
            root,
            _directories: pins,
        };
        create(&f.root.join("writer.lock"), b"AC02 rehearsal")?;
        create(&f.root.join("seed.mkv"), MOVIE)?;
        fs::hard_link(f.root.join("seed.mkv"), f.library(VIDEO))?;
        create(&f.library("tvshow.nfo"), SERIES)?;
        Ok(f)
    }

    fn library(&self, name: &str) -> PathBuf {
        self.root.join("library").join(name)
    }
    fn stage(&self) -> PathBuf {
        self.root.join("staging").join(NFO)
    }
    fn vault(&self) -> PathBuf {
        self.root.join("vault").join(NFO)
    }
    fn lock(&self) -> io::Result<File> {
        open(&self.root.join("writer.lock"), false, 0)
    }

    fn media(&self) -> io::Result<(File, File, File, FileIdentity, u32)> {
        let series = open(&self.library("tvshow.nfo"), false, 1)?;
        require(
            info(&series)?.1 == 1 && read(&series)? == SERIES,
            "series fixture identity changed",
        )?;
        let video = open(&self.library(VIDEO), false, 1)?;
        let source = open(&self.root.join("seed.mkv"), false, 1)?;
        let (id, links) = info(&video)?;
        require(
            info(&source)? == (id, links) && links == 2 && read(&video)? == MOVIE,
            "video identity or content changed",
        )?;
        Ok((series, video, source, id, links))
    }

    fn prepare(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        let (_series, _video, _source, id, links) = self.media()?;
        let facts = Facts {
            season: 1,
            episode: 9,
            recorded: id,
            target: id,
            source: id,
            target_links: links,
            sidecar: if absent(&self.library(NFO))? {
                Sidecar::Absent
            } else {
                Sidecar::Present
            },
        };
        let episode = Episode::Available(Title {
            id: 456,
            title: "Clouds & Sea".into(),
            airdate: "2026-12-26".into(),
            description: String::new(),
        });
        let Decision::Prepare { content, sha256 } = decide(&facts, Some(&episode)) else {
            return Err(io::Error::other("sidecar is not fillable"));
        };
        create(&self.stage(), content.as_bytes())?;
        let (staging, n) = info(&open(&self.stage(), false, 1)?)?;
        require(n == 1 && staging.volume == id.volume, "staging identity")?;
        let intent = Intent {
            volume: id.volume,
            video: id.index,
            staging: staging.index,
            digest: sha256,
        };
        create(
            &self.root.join("intent.json"),
            &serde_json::to_vec(&intent)?,
        )
    }

    fn sidecar(path: &Path, intent: &Intent, moving: bool) -> io::Result<File> {
        use sha2::{Digest, Sha256};
        let f = open(path, moving, 1)?;
        let (id, n) = info(&f)?;
        require(
            n == 1
                && id.volume == intent.volume
                && id.index == intent.staging
                && format!("{:x}", Sha256::digest(read(&f)?)) == intent.digest,
            "unrecognized sidecar",
        )?;
        Ok(f)
    }

    fn apply(&self, rollback: bool, interrupt_after_move: bool) -> io::Result<Outcome> {
        self.apply_with_hook(rollback, || {
            if interrupt_after_move {
                Err(io::Error::other("injected interruption"))
            } else {
                Ok(())
            }
        })
    }

    fn apply_with_hook(
        &self,
        rollback: bool,
        after_move: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Outcome> {
        let _lease = Lease::try_take(
            &self.root,
            &[&self.root.join("library")],
            Some(&self.root),
            false,
        )?
        .ok_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "fixture ownership is busy"))?;
        let _lock = self.lock()?;
        let (_series, _video, _source, id, _) = self.media()?;
        let intent: Intent =
            serde_json::from_slice(&read(&open(&self.root.join("intent.json"), false, 1)?)?)?;
        require(
            (id.volume, id.index) == (intent.volume, intent.video),
            "recorded video identity changed",
        )?;
        let live = self.library(NFO);
        let stage = self.stage();
        let vault = self.vault();
        match (
            !absent(&stage)?,
            !absent(&live)?,
            !absent(&vault)?,
            rollback,
        ) {
            (false, true, false, false) => {
                Self::sidecar(&live, &intent, false)?;
                return Ok(Outcome::Replayed);
            }
            (false, false, true, true) => {
                Self::sidecar(&vault, &intent, false)?;
                return Ok(Outcome::AlreadyRolledBack);
            }
            (true, false, false, false) | (false, true, false, true) => (),
            _ => return Err(io::Error::other("unexpected sidecar layout")),
        }
        let (from, to) = if rollback {
            (live, vault)
        } else {
            (stage, live)
        };
        let moving = Self::sidecar(&from, &intent, true)?;
        relocate(&moving, &to)?;
        drop(moving);
        after_move()?;
        require(absent(&from)?, "source of move still exists")?;
        Self::sidecar(&to, &intent, false)?;
        Ok(if rollback {
            Outcome::RolledBack
        } else {
            Outcome::Created
        })
    }
}

const WORKER: &str = "nfo_rehearsal::nfo_fixture_worker";
const FIXTURE_ENV: &str = "AC02_NFO_CRASH_FIXTURE";
const MOVE_ENV: &str = "AC02_NFO_CRASH_ACTION";

#[test]
fn nfo_fixture_worker() {
    let Some(root) = std::env::var_os(FIXTURE_ENV) else {
        return;
    };
    let f = Fixture::reopen(root.into()).unwrap();
    let action = std::env::var(MOVE_ENV).unwrap();
    match action.as_str() {
        "move-in" | "move-out" => {
            f.apply_with_hook(action == "move-out", || {
                println!("AC02_MOVED");
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().read_line(&mut line)?;
                Err(io::Error::other("parent did not terminate fixture"))
            })
            .unwrap();
        }
        "verify-in" => assert_eq!(f.apply(false, false).unwrap(), Outcome::Replayed),
        "verify-out" => assert_eq!(f.apply(true, false).unwrap(), Outcome::AlreadyRolledBack),
        _ => panic!("unknown fixture action"),
    }
}

struct CrashChild(Child);
impl Drop for CrashChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn nfo_rehearsal_recovers_after_real_process_termination_in_both_directions() {
    let fixture = Fixture::new().unwrap();
    let before = fixture.media().unwrap().3;
    fixture.prepare().unwrap();
    let run = |action| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", WORKER, "--nocapture"])
            .env(FIXTURE_ENV, &fixture.root)
            .env(MOVE_ENV, action);
        cmd
    };
    for (action, verify) in [("move-in", "verify-in"), ("move-out", "verify-out")] {
        let mut child = CrashChild(
            run(action)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let stdout = child.0.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let moved = io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
                .any(|line| line == "AC02_MOVED");
            tx.send(moved).ok();
        });
        assert!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap());
        assert_eq!(
            fixture.apply(false, false).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        reader.join().unwrap();
        let mut replay = CrashChild(
            run(verify)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = std::time::Instant::now();
        loop {
            if let Some(status) = replay.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    assert!(absent(&fixture.library(NFO)).unwrap());
    assert_eq!(fixture.media().unwrap().3, before);
}

#[test]
fn nfo_rehearsal_fill_replay_and_rollback_preserve_video() {
    let f = Fixture::new().unwrap();
    let (_, _, _, before, _) = f.media().unwrap();
    f.prepare().unwrap();
    assert_eq!(f.apply(false, false).unwrap(), Outcome::Created);
    assert_eq!(f.apply(false, false).unwrap(), Outcome::Replayed);
    assert_eq!(f.apply(true, false).unwrap(), Outcome::RolledBack);
    assert_eq!(f.apply(true, false).unwrap(), Outcome::AlreadyRolledBack);
    assert!(f.apply(false, false).is_err());
    assert!(absent(&f.library(NFO)).unwrap());
    assert_eq!(f.media().unwrap().3, before);
}

#[test]
fn nfo_rehearsal_reopens_intent_after_either_move_interrupts() {
    let f = Fixture::new().unwrap();
    f.prepare().unwrap();
    assert_eq!(
        f.apply(false, true).unwrap_err().to_string(),
        "injected interruption"
    );
    assert_eq!(f.apply(false, false).unwrap(), Outcome::Replayed);
    assert_eq!(
        f.apply(true, true).unwrap_err().to_string(),
        "injected interruption"
    );
    assert_eq!(f.apply(true, false).unwrap(), Outcome::AlreadyRolledBack);
}

#[test]
fn nfo_rehearsal_refuses_occupied_path_manual_edit_and_second_writer() {
    let f = Fixture::new().unwrap();
    f.prepare().unwrap();
    let lock = f.lock().unwrap();
    assert_eq!(f.apply(false, false).unwrap_err().raw_os_error(), Some(32));
    drop(lock);
    let side = f.library(NFO);
    create(&side, b"manual before publication").unwrap();
    assert!(f.apply(false, false).is_err());
    assert_eq!(fs::read(&side).unwrap(), b"manual before publication");
    fs::remove_file(&side).unwrap();
    f.apply(false, false).unwrap();
    fs::write(&side, b"manual after publication").unwrap();
    assert!(f.apply(true, false).is_err());
    assert_eq!(fs::read(side).unwrap(), b"manual after publication");
}

#[test]
fn nfo_rehearsal_rechecks_target_series_and_atomic_no_clobber() {
    let f = Fixture::new().unwrap();
    f.prepare().unwrap();
    let video = f.library(VIDEO);
    let saved = f.library("saved.mkv");
    fs::rename(&video, &saved).unwrap();
    create(&video, MOVIE).unwrap();
    assert!(f.apply(false, false).is_err());
    assert!(absent(&f.library(NFO)).unwrap());
    fs::remove_file(&video).unwrap();
    fs::rename(saved, video).unwrap();
    let stage = open(&f.stage(), true, 1).unwrap();
    let side = f.library(NFO);
    assert!(absent(&side).unwrap());
    create(&side, b"occupied at commit").unwrap();
    assert!(relocate(&stage, &side).is_err());
    drop(stage);
    assert_eq!(fs::read(&side).unwrap(), b"occupied at commit");
    fs::remove_file(&side).unwrap();
    fs::write(f.library("tvshow.nfo"), b"another show").unwrap();
    assert!(f.apply(false, false).is_err());
    assert!(absent(&side).unwrap());
}
