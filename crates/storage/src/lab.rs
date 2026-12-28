//! Test-only location policy. No incoming directory, environment override or URI.
use crate::{Error, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub(crate) struct Slot {
    pub id: String,
    pub file: PathBuf,
}

fn directory(dir: &Path, create: bool) -> Result<()> {
    if create {
        match fs::create_dir(dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err(Error::InvalidPath);
    }
    Ok(())
}

fn root(create: bool) -> Result<PathBuf> {
    let mut base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .ok_or(Error::InvalidPath)?
        .to_owned();
    directory(&base, false)?;
    for name in [".local", "storage-lab"] {
        base.push(name);
        directory(&base, create)?;
    }
    Ok(base)
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return Err(Error::InvalidPath);
    }
    Ok(meta)
}

impl Slot {
    fn at(id: &str, backup: bool, create: bool) -> Result<Self> {
        if id.len() != 48
            || !id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::InvalidPath);
        }
        let dir = root(create)?.join(id);
        if create {
            fs::create_dir(&dir)?;
        }
        directory(&dir, false)?;
        let file = dir.join(if backup {
            "backup.sqlite3"
        } else {
            "state.sqlite3"
        });
        Ok(Self {
            id: id.into(),
            file,
        })
    }

    pub fn existing(id: &str, backup: bool) -> Result<Self> {
        Self::at(id, backup, false)
    }

    pub fn fresh(backup: bool) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::InvalidPath)?
            .as_nanos();
        let id = format!(
            "{:08x}{:08x}{tick:032x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let slot = Self::at(&id, backup, true)?;
        File::create_new(&slot.file)?;
        Ok(slot)
    }

    // A partial copy is not openable even if the process stopped after the
    // last SQLite commit. Publish the marker only after reopening and checking.
    pub fn seal(&self) -> Result<()> {
        File::create_new(self.file.with_extension("ready"))?;
        Ok(())
    }

    pub fn lock(&self) -> Result<File> {
        let marker = self.file.with_extension("ready");
        regular(&marker)?;
        Ok(File::options().read(true).share_mode(0).open(marker)?)
    }

    pub fn pin(&self, writable: bool) -> Result<File> {
        let meta = regular(&self.file)?;
        if meta.len() < 100 {
            return Err(Error::Corrupt);
        }
        if writable && meta.permissions().readonly() {
            return Err(Error::Access);
        }
        for suffix in ["-journal", "-wal", "-shm"] {
            let mut sibling = self.file.as_os_str().to_owned();
            sibling.push(suffix);
            match fs::symlink_metadata(sibling) {
                Ok(_) => return Err(Error::Sidecar),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        // Do not allow rename/delete while SQLite is using the checked file.
        let mut file = File::options()
            .read(true)
            .share_mode(if writable { 3 } else { 1 })
            .open(&self.file)?;
        check_single_link(&file)?;
        // Refuse WAL even if its sidecars are absent: opening such a DB can
        // recreate sidecars before we get a chance to validate its identity.
        let mut header = [0; 20];
        file.read_exact(&mut header)?;
        if &header[..16] != b"SQLite format 3\0" {
            return Err(Error::Corrupt);
        }
        if header[18..] != [1, 1] {
            return Err(Error::UnsupportedJournal);
        }
        file.rewind()?;
        Ok(file)
    }

    pub fn hash(&self) -> Result<String> {
        let mut file = self.pin(false)?;
        let mut sha = Sha256::new();
        io::copy(&mut file, &mut sha)?;
        Ok(format!("{:x}", sha.finalize()))
    }
}

#[allow(unsafe_code)]
fn check_single_link(file: &File) -> Result<()> {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    #[repr(C)]
    #[derive(Default)]
    struct StandardInfo {
        allocated: i64,
        end: i64,
        links: u32,
        deleting: u8,
        directory: u8,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            file: RawHandle,
            class: i32,
            info: *mut StandardInfo,
            len: u32,
        ) -> i32;
    }
    let mut info = StandardInfo::default();
    // SAFETY: borrowed open file, FileStandardInfo (1), correctly sized Win32 buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            1,
            &mut info,
            size_of::<StandardInfo>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    if info.links != 1 || info.deleting != 0 || info.directory != 0 {
        return Err(Error::InvalidPath);
    }
    Ok(())
}
