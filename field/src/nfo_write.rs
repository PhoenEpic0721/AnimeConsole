//! Fill-only NTFS transaction. The application must authorize the operation and
//! supply fresh catalog and service facts. Only the isolated lab calls it from a CLI.
use crate::{
    metadata::Episode,
    nfo::{Decision, Facts, FileIdentity, Sidecar, decide},
    ntfs::{absent, create, info, open, pin_dir, read, relocate, require},
    ownership::Lease,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf, Prefix},
};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub data: PathBuf,
    pub library: PathBuf,
    pub downloads: PathBuf,
    /// Existing private directory created for journals on the media volume.
    pub journal: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Witness {
    pub operation: String,
    pub subject: u64,
    pub season: u32,
    pub episode: u32,
    pub target: PathBuf,
    pub source: PathBuf,
    pub series: PathBuf,
    pub video: FileIdentity,
    /// Captured by handle while checking the series' Bangumi ID.
    pub series_identity: FileIdentity,
    pub series_sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Created,
    Replayed,
    RolledBack,
    AlreadyRolledBack,
    CancelledBeforePublication,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    version: u8,
    scope: Scope,
    witness: Witness,
    sidecar: FileIdentity,
    sha256: String,
}

pub struct Writer {
    witness: Witness,
    scope: Scope,
    operation: PathBuf,
    live: PathBuf,
    _lease: Lease,
    _directories: Vec<File>,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn normal_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_uppercase();
    !name.is_empty()
        && !name.ends_with([' ', '.'])
        && !name.contains(|c: char| {
            c.is_control() || matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|n| n.chars().count() == 1 && ("123456789¹²³".contains(n)))
        })
}

pub(super) fn valid_path(p: &Path) -> bool {
    let mut parts = p.components();
    matches!(parts.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
        && parts.next() == Some(Component::RootDir)
        && parts.all(|c| matches!(c, Component::Normal(n) if n.to_str().is_some_and(normal_name)))
        && p.as_os_str() == parts_path(p).as_os_str()
}

fn parts_path(p: &Path) -> PathBuf {
    p.components().collect()
}

fn canonical_directory(p: &Path) -> io::Result<PathBuf> {
    let normalized = fs::canonicalize(p)?;
    require(
        normalized.to_str().and_then(|s| s.strip_prefix(r"\\?\")) == p.to_str(),
        "directory must use its ordinary canonical spelling",
    )?;
    Ok(normalized)
}

impl Writer {
    /// Acquires both P5 scheduler mutexes, the resource mutexes and the shared
    /// first-byte file lock. The caller must still enforce exclusive task ownership.
    pub fn acquire(scope: Scope, witness: Witness) -> io::Result<Self> {
        require(
            hex(&witness.operation)
                && hex(&witness.series_sha256)
                && witness.subject > 0
                && witness.season > 0
                && witness.episode > 0,
            "invalid operation witness",
        )?;
        let roots = [&scope.data, &scope.library, &scope.downloads];
        let target_dir = witness
            .target
            .parent()
            .ok_or_else(|| io::Error::other("target has no parent"))?;
        let source_dir = witness
            .source
            .parent()
            .ok_or_else(|| io::Error::other("source has no parent"))?;
        let live = witness.target.with_extension("nfo");
        require(
            roots.iter().enumerate().all(|(i, p)| {
                roots
                    .iter()
                    .enumerate()
                    .all(|(j, q)| i == j || !p.starts_with(q))
            }) && scope.journal.starts_with(&scope.data)
                && scope.journal != scope.data
                && target_dir.starts_with(&scope.library)
                && target_dir != scope.library
                && source_dir.starts_with(&scope.downloads)
                && witness.series == target_dir.join("tvshow.nfo")
                && witness
                    .target
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| {
                        ["mkv", "mp4", "m4v", "avi", "webm", "ts"]
                            .iter()
                            .any(|x| ext.eq_ignore_ascii_case(x))
                    })
                && !live
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("tvshow.nfo")),
            "operation is outside the allowed roots",
        )?;
        for p in roots.into_iter().chain([
            &scope.journal,
            &witness.target,
            &witness.source,
            &witness.series,
        ]) {
            require(valid_path(p), "invalid path")?;
        }
        let mut paths = BTreeSet::new();
        for dir in [scope.data.as_path(), target_dir, source_dir, &scope.journal] {
            paths.extend(dir.ancestors());
        }
        let mut dirs: Vec<_> = paths.into_iter().collect();
        dirs.sort_by_key(|p| p.components().count());
        let mut pins = vec![];
        for dir in dirs {
            pins.push(pin_dir(dir)?);
            canonical_directory(dir)?;
        }
        let lease = Lease::try_take(
            &scope.data,
            &[&scope.library, &scope.downloads],
            Some(&scope.data),
            true,
        )?
        .ok_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "writer busy"))?;
        let operation = scope.journal.join(&witness.operation);
        Ok(Self {
            witness,
            scope,
            operation,
            live,
            _lease: lease,
            _directories: pins,
        })
    }

    fn media(&self) -> io::Result<([File; 3], u32)> {
        let series = open(&self.witness.series, false, 1)?;
        let target = open(&self.witness.target, false, 1)?;
        let source = open(&self.witness.source, false, 1)?;
        let (id, links) = info(&target)?;
        let series_content = read(&series)?;
        require(
            id == self.witness.video
                && info(&source)? == (id, links)
                && links >= 2
                && info(&series)? == (self.witness.series_identity, 1)
                && hash(&series_content) == self.witness.series_sha256
                && crate::series_nfo::matches(&series_content, self.witness.subject),
            "media or series identity changed",
        )?;
        Ok(([series, target, source], links))
    }

    pub fn prepare(&self, metadata: &Episode) -> io::Result<()> {
        let (_media, links) = self.media()?;
        require(absent(&self.live)?, "sidecar already present")?;
        let facts = Facts {
            season: self.witness.season,
            episode: self.witness.episode,
            recorded: self.witness.video,
            target: self.witness.video,
            source: self.witness.video,
            target_links: links,
            sidecar: Sidecar::Absent,
        };
        let Decision::Prepare { content, sha256 } = decide(&facts, Some(metadata)) else {
            return Err(io::Error::other("episode metadata does not allow filling"));
        };
        fs::create_dir(&self.operation)?;
        let _operation = pin_dir(&self.operation)?;
        let stage = self.operation.join("staged.nfo");
        create(&stage, content.as_bytes())?;
        let (id, links) = info(&open(&stage, false, 1)?)?;
        require(
            id.volume == self.witness.video.volume && links == 1,
            "invalid staging file",
        )?;
        let intent = Intent {
            version: 1,
            scope: self.scope.clone(),
            witness: self.witness.clone(),
            sidecar: id,
            sha256,
        };
        // A crash before this point leaves an orphan in the private directory.
        // Recovery cannot publish it and a second prepare cannot reuse the ID.
        create(
            &self.operation.join("intent.json"),
            &serde_json::to_vec(&intent)?,
        )
    }

    fn sidecar(path: &Path, intent: &Intent, moving: bool) -> io::Result<File> {
        let f = open(path, moving, 1)?;
        require(
            info(&f)? == (intent.sidecar, 1) && hash(&read(&f)?) == intent.sha256,
            "sidecar identity changed",
        )?;
        Ok(f)
    }

    pub fn publish(&self) -> io::Result<Outcome> {
        self.change(false, || Ok(()))
    }

    pub(super) fn publish_bound(&self, expected: &str, allow_move: bool) -> io::Result<Outcome> {
        self.change_inner(false, allow_move, Some(expected), || Ok(()))
    }

    pub(super) fn is_published(&self, expected: &str) -> io::Result<bool> {
        if !self.has_journal()? {
            return Ok(false);
        }
        match self.publish_bound(expected, false) {
            Ok(Outcome::Replayed) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(e),
            _ => Err(io::Error::other("unexpected verification outcome")),
        }
    }

    pub(super) fn pin_published(&self, expected: &str) -> io::Result<File> {
        let live = open(&self.live, false, 1)?;
        require(self.is_published(expected)?, "sidecar no longer published")?;
        Ok(live)
    }

    pub(super) fn has_journal(&self) -> io::Result<bool> {
        Ok(!absent(&self.operation)?)
    }

    pub fn rollback(&self) -> io::Result<Outcome> {
        self.change(true, || Ok(()))
    }

    pub(super) fn rollback_bound(&self, expected: &str) -> io::Result<Outcome> {
        self.change_inner(true, true, Some(expected), || Ok(()))
    }

    pub(super) fn change(
        &self,
        rollback: bool,
        after_move: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Outcome> {
        self.change_inner(rollback, true, None, after_move)
    }

    fn change_inner(
        &self,
        rollback: bool,
        allow_move: bool,
        expected: Option<&str>,
        after_move: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Outcome> {
        let _operation = pin_dir(&self.operation)?;
        canonical_directory(&self.operation)?;
        let (_media, _) = self.media()?;
        let record = open(&self.operation.join("intent.json"), false, 1)?;
        let raw = read(&record)?;
        let intent: Intent = serde_json::from_slice(&raw)?;
        require(
            info(&record)?.1 == 1
                && intent.version == 1
                && intent.scope == self.scope
                && intent.witness == self.witness
                && intent.sidecar.volume == self.witness.video.volume
                && hex(&intent.sha256)
                && expected.is_none_or(|expected| intent.sha256 == expected),
            "journal does not match operation witness",
        )?;
        let marker = self.operation.join("rollback");
        let seal = hash(&raw);
        let _marker = if !absent(&marker)? {
            let f = open(&marker, false, 1)?;
            require(
                rollback && read(&f)? == seal.as_bytes() && info(&f)?.1 == 1,
                "operation is sealed for rollback",
            )?;
            Some(f)
        } else {
            None
        };
        let stage = self.operation.join("staged.nfo");
        let vault = self.operation.join("retracted.nfo");
        let (from, to, outcome) = match (
            !absent(&stage)?,
            !absent(&self.live)?,
            !absent(&vault)?,
            rollback,
        ) {
            (false, true, false, false) => {
                Self::sidecar(&self.live, &intent, false)?;
                return Ok(Outcome::Replayed);
            }
            (false, false, true, true) => {
                require(_marker.is_some(), "withdrawn file lacks rollback marker")?;
                Self::sidecar(&vault, &intent, false)?;
                return Ok(Outcome::AlreadyRolledBack);
            }
            (true, false, false, true) => {
                Self::sidecar(&stage, &intent, false)?;
                if _marker.is_none() {
                    create(&marker, seal.as_bytes())?;
                }
                return Ok(Outcome::CancelledBeforePublication);
            }
            (true, false, false, false) => (&stage, &self.live, Outcome::Created),
            (false, true, false, true) => (&self.live, &vault, Outcome::RolledBack),
            _ => return Err(io::Error::other("unexpected file layout")),
        };
        if !allow_move {
            Self::sidecar(from, &intent, false)?;
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "sidecar is staged",
            ));
        }
        let moving = Self::sidecar(from, &intent, true)?;
        if rollback && _marker.is_none() {
            create(&marker, seal.as_bytes())?;
        }
        relocate(&moving, to)?;
        drop(moving);
        after_move()?;
        require(absent(from)?, "source of move still exists")?;
        Self::sidecar(to, &intent, false)?;
        Ok(outcome)
    }
}

#[cfg(test)]
pub(crate) mod tests;
