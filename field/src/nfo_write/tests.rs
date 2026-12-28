use super::*;
use crate::metadata::Title;
use std::{
    io::{BufRead, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SERIES: &[u8] = br#"<tvshow><uniqueid type="Bangumi">123</uniqueid></tvshow>"#;
const VIDEO: &[u8] = b"isolated video fixture";
const WORKER: &str = "nfo_write::tests::writer_worker";

fn temp_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local")
}

fn paths(root: &Path) -> Scope {
    Scope {
        data: root.join("data"),
        library: root.join("library"),
        downloads: root.join("downloads"),
        journal: root.join("data").join("handoff"),
    }
}

fn witness(scope: &Scope) -> Witness {
    let target = scope.library.join("Clouds").join("Clouds S01E09.mkv");
    let series = scope.library.join("Clouds").join("tvshow.nfo");
    Witness {
        operation: hash(b"fixture operation"),
        subject: 123,
        season: 1,
        episode: 9,
        source: scope.downloads.join("Clouds").join("Clouds [09].mkv"),
        video: info(&open(&target, false, 1).unwrap()).unwrap().0,
        series_identity: info(&open(&series, false, 1).unwrap()).unwrap().0,
        series_sha256: hash(SERIES),
        target,
        series,
    }
}

pub(crate) fn fixture() -> (PathBuf, Scope, Witness) {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = temp_root().join(format!(
        "nfo-writer-{}-{}-{tick}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&root).unwrap();
    let scope = paths(&root);
    for p in [
        &scope.data,
        &scope.library,
        &scope.downloads,
        &scope.journal,
    ] {
        fs::create_dir(p).unwrap();
    }
    fs::create_dir(scope.library.join("Clouds")).unwrap();
    fs::create_dir(scope.downloads.join("Clouds")).unwrap();
    create(&scope.library.join("Clouds").join("tvshow.nfo"), SERIES).unwrap();
    let source = scope.downloads.join("Clouds").join("Clouds [09].mkv");
    create(&source, VIDEO).unwrap();
    fs::hard_link(
        &source,
        scope.library.join("Clouds").join("Clouds S01E09.mkv"),
    )
    .unwrap();
    let w = witness(&scope);
    (root, scope, w)
}

pub(crate) fn episode() -> Episode {
    Episode::Available(Title {
        id: 456,
        title: "Clouds & Sea".into(),
        airdate: "2026-12-26".into(),
        description: String::new(),
    })
}

#[test]
fn fill_and_undo_keep_both_media_aliases() {
    let (_, scope, w) = fixture();
    let a = Writer::acquire(scope.clone(), w.clone()).unwrap();
    assert!(a.prepare(&Episode::MissingTitle).is_err());
    assert!(absent(&a.operation).unwrap());
    a.prepare(&episode()).unwrap();
    assert!(a.prepare(&episode()).is_err());
    assert_eq!(a.publish().unwrap(), Outcome::Created);
    assert_eq!(a.publish().unwrap(), Outcome::Replayed);
    drop(a);
    let a = Writer::acquire(scope, w.clone()).unwrap();
    assert_eq!(a.rollback().unwrap(), Outcome::RolledBack);
    assert_eq!(a.rollback().unwrap(), Outcome::AlreadyRolledBack);
    assert!(a.publish().is_err());
    assert!(absent(&w.target.with_extension("nfo")).unwrap());
    for file in [&w.source, &w.target] {
        assert_eq!(info(&open(file, false, 1).unwrap()).unwrap(), (w.video, 2));
        assert_eq!(fs::read(file).unwrap(), VIDEO);
    }
}

#[test]
fn rejects_wrong_scope_recovery_binding_and_reparse_directories() {
    let (root, scope, w) = fixture();
    for target in [
        w.target.with_extension("txt"),
        scope.data.join("Clouds S01E09.mkv"),
        w.target.with_file_name("CON .mkv:stream"),
    ] {
        assert!(
            Writer::acquire(
                scope.clone(),
                Witness {
                    target,
                    ..w.clone()
                }
            )
            .is_err()
        );
    }
    let a = Writer::acquire(scope.clone(), w.clone()).unwrap();
    a.prepare(&episode()).unwrap();
    drop(a);
    let wrong = Writer::acquire(
        scope.clone(),
        Witness {
            subject: 999,
            ..w.clone()
        },
    )
    .unwrap();
    assert!(wrong.publish().is_err());
    assert!(absent(&wrong.live).unwrap());
    drop(wrong);
    let alias = root.join("library-alias");
    let junction = Command::new("cmd.exe")
        .current_dir(&root)
        .args(["/d", "/c", "mklink", "/J", "library-alias", "library"])
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    let aliased_target = alias.join(w.target.strip_prefix(&scope.library).unwrap());
    let aliased_series = alias.join(w.series.strip_prefix(&scope.library).unwrap());
    assert!(
        Writer::acquire(
            Scope {
                library: alias,
                ..scope
            },
            Witness {
                target: aliased_target,
                series: aliased_series,
                ..w
            }
        )
        .is_err()
    );
}

#[test]
fn collision_and_changed_sidecar_or_video_are_preserved() {
    let (_, scope, w) = fixture();
    let a = Writer::acquire(scope, w.clone()).unwrap();
    a.prepare(&episode()).unwrap();
    create(&a.live, b"manual").unwrap();
    assert!(a.publish().is_err());
    assert!(a.rollback().is_err());
    assert_eq!(fs::read(&a.live).unwrap(), b"manual");
    assert!(absent(&a.operation.join("rollback")).unwrap());
    fs::remove_file(&a.live).unwrap();
    let backup = w.target.with_extension("saved");
    fs::rename(&w.target, &backup).unwrap();
    create(&w.target, VIDEO).unwrap();
    assert!(a.publish().is_err());
    fs::remove_file(&w.target).unwrap();
    fs::rename(&backup, &w.target).unwrap();
    a.publish().unwrap();
    fs::write(&a.live, b"manual edit").unwrap();
    assert!(a.rollback().is_err());
    assert_eq!(fs::read(&a.live).unwrap(), b"manual edit");
}

#[test]
fn cancellation_survives_reopen_and_unjournaled_files_are_never_published() {
    let (_, scope, w) = fixture();
    let a = Writer::acquire(scope.clone(), w.clone()).unwrap();
    fs::create_dir(&a.operation).unwrap();
    create(&a.operation.join("staged.nfo"), b"orphan").unwrap();
    assert!(a.publish().is_err());
    assert!(a.prepare(&episode()).is_err());
    drop(a);
    let w = Witness {
        operation: hash(b"second operation"),
        ..w
    };
    let a = Writer::acquire(scope.clone(), w.clone()).unwrap();
    a.prepare(&episode()).unwrap();
    assert_eq!(a.rollback().unwrap(), Outcome::CancelledBeforePublication);
    drop(a);
    let a = Writer::acquire(scope, w).unwrap();
    assert_eq!(a.rollback().unwrap(), Outcome::CancelledBeforePublication);
    assert!(a.publish().is_err());
    assert!(absent(&a.live).unwrap());
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn writer_worker() {
    let Some(root) = std::env::var_os("AC02_TEST_WRITER_ROOT").map(PathBuf::from) else {
        return;
    };
    assert_eq!(root.parent(), Some(temp_root().as_path()));
    assert!(
        root.file_name()
            .and_then(|v| v.to_str())
            .and_then(|s| s.strip_prefix("nfo-writer-"))
            .is_some_and(|s| {
                s.split('-').count() == 3
                    && s.split('-')
                        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            })
    );
    let scope = paths(&root);
    let _pins = root
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|dir| pin_dir(dir).unwrap())
        .collect::<Vec<_>>();
    let w = witness(&scope);
    let a = Writer::acquire(scope, w).unwrap();
    match std::env::var("AC02_TEST_WRITER_ACTION").unwrap().as_str() {
        m @ ("publish" | "rollback") => {
            a.change(m == "rollback", || {
                println!("AC02_MOVED");
                io::stdout().flush()?;
                io::stdin().read_line(&mut String::new())?;
                Err(io::Error::other("fixture was not terminated"))
            })
            .unwrap();
        }
        "verify-publish" => assert_eq!(a.publish().unwrap(), Outcome::Replayed),
        "verify-rollback" => assert_eq!(a.rollback().unwrap(), Outcome::AlreadyRolledBack),
        _ => panic!("unknown test action"),
    }
}

#[test]
fn reopens_after_terminated_writer_and_recovers_both_moves() {
    let (root, scope, w) = fixture();
    Writer::acquire(scope.clone(), w.clone())
        .unwrap()
        .prepare(&episode())
        .unwrap();
    let run = |action: &str| {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", WORKER, "--nocapture"])
            .env("AC02_TEST_WRITER_ROOT", &root)
            .env("AC02_TEST_WRITER_ACTION", action);
        c
    };
    for (action, verify) in [
        ("publish", "verify-publish"),
        ("rollback", "verify-rollback"),
    ] {
        let mut child = KillOnDrop(
            run(action)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let output = child.0.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let seen = io::BufReader::new(output)
                .lines()
                .map_while(Result::ok)
                .any(|s| s == "AC02_MOVED");
            let _ = tx.send(seen);
        });
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        let failure = match Writer::acquire(scope.clone(), w.clone()) {
            Err(e) => e,
            Ok(_) => panic!("active writer did not exclude a second writer"),
        };
        assert_eq!(failure.kind(), io::ErrorKind::WouldBlock);
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        reader.join().unwrap();
        let mut child = KillOnDrop(
            run(verify)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    assert!(absent(&w.target.with_extension("nfo")).unwrap());
    assert_eq!(
        info(&open(&w.target, false, 1).unwrap()).unwrap(),
        (w.video, 2)
    );
}
