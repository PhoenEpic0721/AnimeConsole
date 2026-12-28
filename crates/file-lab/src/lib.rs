//! Non-production NTFS rehearsal. No paths, arbitrary data, preview plans or
//! service objects are accepted. All names and fixture contents are fixed here.
#![deny(unsafe_code)]
mod ntfs;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const VIDEO: &str = "Clouds S01E01.mkv";
const INFO: &str = "Clouds S01E01.nfo";
const DOWNLOAD: &str = "seed.sample";
const ORIGINAL: &str = "independent.sample";
const BODY: &[u8] = b"AC02 synthetic video 01\n";
const NFO:&[u8]=b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><episodedetails><title>Clouds &amp; Sea</title><season>1</season><episode>1</episode><uniqueid type=\"ac02\">lab-01</uniqueid></episodedetails>";
const REPARSE: u32 = 0x400;
const NOFOLLOW: u32 = 0x0020_0000;
const DIRECTORY: u32 = 0x0200_0000;
const DELETE_ACCESS: u32 = 0x10000;
const READ_ACCESS: u32 = 0x8000_0000;
#[derive(Eq, PartialEq, Debug)]
pub enum Error {
    Conflict,
    NotApproved,
    Expired,
    Interrupted,
    Io(io::ErrorKind),
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn require(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Conflict) }
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn create(path: &Path, content: &[u8]) -> Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(content)?;
    f.sync_all()?;
    Ok(())
}
fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            require(m.is_file() && m.file_attributes() & REPARSE == 0)?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn pin_dir(dir: &Path, make: bool) -> Result<File> {
    if make {
        match fs::create_dir(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    let f = File::options()
        .access_mode(0x80)
        .share_mode(3)
        .custom_flags(DIRECTORY | NOFOLLOW)
        .open(dir)?;
    let meta = f.metadata()?;
    require(meta.is_dir() && meta.file_attributes() & REPARSE == 0)?;
    Ok(f)
}
fn open(path: &Path, moving: bool) -> Result<File> {
    require(present(path)?)?;
    let f = File::options()
        .access_mode(READ_ACCESS | if moving { DELETE_ACCESS } else { 0 })
        .custom_flags(NOFOLLOW)
        .share_mode(1)
        .open(path)?;
    ntfs::info(&f)?;
    Ok(f)
}
fn bytes(f: &File, limit: u64) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    f.take(limit + 1).read_to_end(&mut b)?;
    require(b.len() as u64 <= limit)?;
    Ok(b)
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Identity {
    volume: u32,
    index: u64,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    slot: String,
    source: Identity,
    history: Identity,
    nfo: Identity,
    source_hash: String,
    nfo_hash: String,
    issued: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct Ticket {
    pub slot: String,
    pub digest: String,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Publish,
    Retire,
    Restore,
    Rollback,
}
const SEQUENCE: [Action; 4] = [
    Action::Publish,
    Action::Retire,
    Action::Restore,
    Action::Rollback,
];
impl Action {
    fn locations(self) -> (&'static str, &'static str) {
        match self {
            Self::Publish => ("staging", "library"),
            Self::Retire | Self::Rollback => ("library", "vault"),
            Self::Restore => ("vault", "library"),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    Never,
    AfterIntent,
    AfterVideo,
    AfterNfo,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Outcome {
    Committed,
    Replayed,
}
struct Lab {
    root: PathBuf,
    _pins: Vec<File>,
}
impl Lab {
    fn at(id: &str, new: bool) -> Result<Self> {
        require(
            id.len() == 48
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        )?;
        let mut root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .ok_or(Error::Conflict)?
            .to_owned();
        let mut pins = vec![pin_dir(&root, false)?];
        for d in [".local", "file-lab"] {
            root.push(d);
            pins.push(pin_dir(&root, new)?);
        }
        root.push(id);
        if new {
            fs::create_dir(&root)?;
        }
        pins.push(pin_dir(&root, false)?);
        for d in ["staging", "library", "vault"] {
            let p = root.join(d);
            if new {
                fs::create_dir(&p)?;
            }
            pins.push(pin_dir(&p, false)?);
        }
        Ok(Self { root, _pins: pins })
    }
    fn path(&self, dir: &str, name: &str) -> PathBuf {
        self.root.join(dir).join(name)
    }
    fn read(&self, name: &str) -> Result<Vec<u8>> {
        let f = open(&self.root.join(name), false)?;
        require(ntfs::info(&f)?.1 == 1)?;
        bytes(&f, 4096)
    }
    fn layout(&self, record: &Record) -> Result<Layout> {
        let (source, count) = inspect(&self.root.join(DOWNLOAD), BODY)?;
        let (history, links) = inspect(&self.root.join(ORIGINAL), BODY)?;
        require(
            source == record.source && history == record.history && source != history && links == 1,
        )?;
        let mut layout = Layout {
            video: None,
            nfo: None,
        };
        for dir in ["staging", "library", "vault"] {
            let v = self.path(dir, VIDEO);
            let n = self.path(dir, INFO);
            if present(&v)? {
                require(
                    layout.video.is_none() && dir != "staging" && inspect(&v, BODY)? == (source, 2),
                )?;
                layout.video = Some(dir);
            }
            if present(&n)? {
                require(layout.nfo.is_none() && inspect(&n, NFO)? == (record.nfo, 1))?;
                layout.nfo = Some(dir);
            }
        }
        require(count == 1 + u32::from(layout.video.is_some()) && layout.nfo.is_some())?;
        Ok(layout)
    }
    fn transfer(
        &self,
        from: &str,
        to: &str,
        name: &str,
        id: Identity,
        expected: &[u8],
    ) -> Result<()> {
        let target = self.path(to, name);
        require(!present(&target)?)?;
        let f = open(&self.path(from, name), true)?;
        require(
            ntfs::info(&f)? == (id, if name == VIDEO { 2 } else { 1 })
                && bytes(&f, 4096)? == expected,
        )?;
        ntfs::relocate(&f, &target)
    }
}
#[derive(Debug, Eq, PartialEq)]
struct Layout {
    video: Option<&'static str>,
    nfo: Option<&'static str>,
}
fn inspect(path: &Path, expected: &[u8]) -> Result<(Identity, u32)> {
    let f = open(path, false)?;
    require(bytes(&f, 4096)? == expected)?;
    ntfs::info(&f)
}
fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Expired)?
        .as_secs())
}

/// Always create a fresh sample, including an independent file with identical bytes.
pub fn prepare() -> Result<Ticket> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Expired)?
        .as_nanos();
    let slot = format!(
        "{:08x}{:08x}{tick:032x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let lab = Lab::at(&slot, true)?;
    let make = |p: PathBuf, b: &[u8]| -> Result<Identity> {
        create(&p, b)?;
        let (id, n) = inspect(&p, b)?;
        require(n == 1)?;
        Ok(id)
    };
    let record = Record {
        schema: 1,
        slot: slot.clone(),
        issued: now()?,
        source: make(lab.root.join(DOWNLOAD), BODY)?,
        history: make(lab.root.join(ORIGINAL), BODY)?,
        nfo: make(lab.path("staging", INFO), NFO)?,
        source_hash: hash(BODY),
        nfo_hash: hash(NFO),
    };
    require(record.nfo.volume == record.source.volume && record.source != record.history)?;
    let body = serde_json::to_vec(&record).map_err(|_| Error::Conflict)?;
    create(&lab.root.join("plan.json"), &body)?;
    create(&lab.root.join("single.lock"), b"AC02")?;
    Ok(Ticket {
        slot,
        digest: hash(&body),
    })
}
fn write_step(lab: &Lab, index: usize, entry: &[u8]) -> Result<()> {
    let name = format!("step-{index}.json");
    create(&lab.root.join(&name), entry)?;
    require(lab.read(&name)? == entry)
}
fn journal(digest: &str) -> Vec<Vec<u8>> {
    let mut prior = digest.to_owned();
    let mut steps = vec![];
    for action in SEQUENCE {
        for phase in ["intent", "committed"] {
            let entry =
                serde_json::to_vec(&(steps.len(), action, phase, &prior)).expect("fixed journal");
            prior = hash(&entry);
            steps.push(entry);
        }
    }
    steps
}

/// A ticket is specific to one lab, a fixed sequence and an explicit approval.
/// Re-reading a committed older action returns its result without reversing later work.
pub fn execute(ticket: &Ticket, action: Action, approve: bool, stop: Stop) -> Result<Outcome> {
    execute_at(ticket, action, approve, stop, now()?)
}
fn execute_at(
    ticket: &Ticket,
    action: Action,
    approve: bool,
    stop: Stop,
    wall: u64,
) -> Result<Outcome> {
    if !approve {
        return Err(Error::NotApproved);
    }
    let lab = Lab::at(&ticket.slot, false)?;
    let guard = File::options()
        .read(true)
        .share_mode(0)
        .custom_flags(NOFOLLOW)
        .open(lab.root.join("single.lock"))?;
    require(ntfs::info(&guard)?.1 == 1 && bytes(&guard, 4)? == b"AC02")?;
    let raw = lab.read("plan.json")?;
    require(hash(&raw) == ticket.digest)?;
    let r: Record = serde_json::from_slice(&raw).map_err(|_| Error::Conflict)?;
    require(
        r.schema == 1
            && r.slot == ticket.slot
            && r.source_hash == hash(BODY)
            && r.nfo_hash == hash(NFO)
            && r.nfo.volume == r.source.volume,
    )?;
    let steps = journal(&ticket.digest);
    let mut count = 0;
    for (i, expected) in steps.iter().enumerate() {
        let name = format!("step-{i}.json");
        if present(&lab.root.join(&name))? {
            require(i == count && lab.read(&name)? == *expected)?;
            count += 1;
        }
    }
    require(!present(&lab.root.join("step-8.json"))?)?;
    let index = SEQUENCE
        .iter()
        .position(|v| *v == action)
        .ok_or(Error::Conflict)?
        * 2;
    let layout = lab.layout(&r)?;
    if index + 2 <= count {
        let committed = SEQUENCE[count / 2 - 1].locations().1;
        require(
            count % 2 == 0
                && layout
                    == Layout {
                        video: Some(committed),
                        nfo: Some(committed),
                    },
        )?;
        return Ok(Outcome::Replayed);
    }
    require(index == count || index + 1 == count)?;
    if !(r.issued..=r.issued.saturating_add(900)).contains(&wall) {
        return Err(Error::Expired);
    }
    let (from, to) = action.locations();
    let before = Layout {
        video: (action != Action::Publish).then_some(from),
        nfo: Some(from),
    };
    let middle = Layout {
        video: Some(to),
        nfo: Some(from),
    };
    let after = Layout {
        video: Some(to),
        nfo: Some(to),
    };
    if index == count {
        require(layout == before)?;
        write_step(&lab, index, &steps[index])?;
    } else {
        require(layout == before || layout == middle || layout == after)?;
    }
    if stop == Stop::AfterIntent {
        return Err(Error::Interrupted);
    }
    if layout == before {
        if action == Action::Publish {
            let src = lab.root.join(DOWNLOAD);
            let pin = open(&src, false)?;
            require(ntfs::info(&pin)? == (r.source, 1) && bytes(&pin, 4096)? == BODY)?;
            fs::hard_link(src, lab.path(to, VIDEO))?;
        } else {
            lab.transfer(from, to, VIDEO, r.source, BODY)?;
        }
    }
    if stop == Stop::AfterVideo {
        return Err(Error::Interrupted);
    }
    if layout != after {
        require(lab.layout(&r)? == middle)?;
        lab.transfer(from, to, INFO, r.nfo, NFO)?;
    }
    if stop == Stop::AfterNfo {
        return Err(Error::Interrupted);
    }
    require(lab.layout(&r)? == after)?;
    write_step(&lab, index + 1, &steps[index + 1])?;
    Ok(Outcome::Committed)
}
#[cfg(test)]
mod tests;
