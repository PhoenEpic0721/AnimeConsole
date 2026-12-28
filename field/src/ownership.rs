//! AC01 P5 interoperability for existing local Windows directories. A lease
//! protects one transaction. Cutover authorization and journal recovery are
//! separate requirements. The observer never acquires a write lease.
#![allow(unsafe_code)]

use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf, Prefix},
    ptr,
    rc::Rc,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_LOCK_VIOLATION, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Globalization::{LCMAP_LOWERCASE, LCMapStringEx},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    },
    System::{
        IO::OVERLAPPED,
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "unsupported P5 lock path")
}

fn key_path(path: &Path) -> io::Result<String> {
    // P5 preserves an explicit extended prefix and has fallback rules for
    // missing paths. We only accept ordinary absolute, existing drive paths.
    if !path.is_absolute()
        || !matches!(path.components().next(),
        Some(std::path::Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Err(invalid());
    }
    // Python abspath collapses parent components before it follows links.
    let normalized = std::path::absolute(path)?;
    let mut simple = PathBuf::new();
    for part in normalized.components() {
        if part == std::path::Component::ParentDir {
            simple.pop();
        } else {
            simple.push(part);
        }
    }
    let canonical = fs::canonicalize(&simple)?;
    if !canonical.is_dir() {
        return Err(invalid());
    }
    let canonical = canonical.to_str().ok_or_else(invalid)?;
    let path = canonical.strip_prefix(r"\\?\").ok_or_else(invalid)?;
    let ordinary = Path::new(path);
    if path.ends_with([' ', '.'])
        || !ordinary.is_absolute()
        || !matches!(ordinary.components().next(),
        Some(std::path::Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || fs::canonicalize(ordinary)?.to_str() != Some(canonical)
    {
        return Err(invalid());
    }
    let src: Vec<u16> = path.encode_utf16().collect();
    let size = i32::try_from(src.len()).map_err(|_| invalid())?;
    // Match ntpath.normcase's Windows invariant lowercase, including non-ASCII.
    let locale = [0u16];
    let len = unsafe {
        LCMapStringEx(
            locale.as_ptr(),
            LCMAP_LOWERCASE,
            src.as_ptr(),
            size,
            ptr::null_mut(),
            0,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if len <= 0 {
        return Err(io::Error::last_os_error());
    }
    let mut dst = vec![0u16; len as usize];
    let written = unsafe {
        LCMapStringEx(
            locale.as_ptr(),
            LCMAP_LOWERCASE,
            src.as_ptr(),
            size,
            dst.as_mut_ptr(),
            len,
            ptr::null(),
            ptr::null(),
            0,
        )
    };
    if written != len {
        return Err(io::Error::last_os_error());
    }
    String::from_utf16(&dst).map_err(|_| invalid())
}

fn digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

fn name(key: &str) -> String {
    format!(r"Local\AnimeConsole.Lock.v1.{}", &digest(key)[..32])
}

pub fn resource_names(roots: &[&Path]) -> io::Result<Vec<String>> {
    if roots.is_empty() {
        return Err(invalid());
    }
    roots
        .iter()
        .map(|p| Ok(name(&format!("resource:{}", key_path(p)?))))
        .collect::<io::Result<BTreeSet<_>>>()
        .map(|v| v.into_iter().collect())
}

pub fn scheduler_names(data: &Path) -> io::Result<[String; 2]> {
    let tag = digest(&key_path(data)?);
    Ok(["windows_task", "process_local"].map(|mode| {
        name(&format!(
            "anime-console-scheduler-mode-gate-v1:{}:{mode}",
            &tag[..24]
        ))
    }))
}

struct Mutex {
    handle: HANDLE,
    abandoned: bool,
}

impl Mutex {
    fn try_take(name: &str) -> io::Result<Option<Self>> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        if matches!(status, WAIT_OBJECT_0 | WAIT_ABANDONED) {
            return Ok(Some(Self {
                handle,
                abandoned: status == WAIT_ABANDONED,
            }));
        }
        let error = io::Error::last_os_error();
        unsafe {
            CloseHandle(handle);
        }
        if status == WAIT_TIMEOUT {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

impl Drop for Mutex {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.handle);
            CloseHandle(self.handle);
        }
    }
}

// File-handle closure releases the byte-range lock. Deny shared delete and
// reject links so a different pathname cannot replace the held lock file.
struct ByteLock(File);

impl ByteLock {
    fn try_take(dir: &Path) -> io::Result<Option<Self>> {
        key_path(dir)?;
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(3)
            .custom_flags(0x0020_0000)
            .open(dir.join("filesystem-write.lock"))?;
        let m = file.metadata()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if !m.is_file() || m.file_attributes() & 0x400 != 0 || info.nNumberOfLinks != 1 {
            return Err(invalid());
        }
        let mut offset: OVERLAPPED = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut offset,
            )
        };
        if rc != 0 {
            return Ok(Some(Self(file)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

pub struct Lease {
    bytes: Option<ByteLock>,
    mutexes: Vec<Mutex>,
    // Windows named mutexes must be released by the thread that took them.
    _thread: std::marker::PhantomData<Rc<()>>,
}

impl Lease {
    pub fn try_take(
        data: &Path,
        media: &[&Path],
        file_lock_dir: Option<&Path>,
        scheduler: bool,
    ) -> io::Result<Option<Self>> {
        let mut roots = vec![data];
        roots.extend_from_slice(media);
        let resources = resource_names(&roots)?;
        let modes = if scheduler {
            scheduler_names(data)?.to_vec()
        } else {
            Vec::new()
        };
        let mut lease = Self {
            bytes: None,
            mutexes: Vec::new(),
            _thread: std::marker::PhantomData,
        };
        for name in modes.iter().chain(&resources) {
            let Some(m) = Mutex::try_take(name)? else {
                return Ok(None);
            };
            lease.mutexes.push(m);
        }
        if let Some(dir) = file_lock_dir {
            let Some(bytes) = ByteLock::try_take(dir)? else {
                return Ok(None);
            };
            lease.bytes = Some(bytes);
        }
        Ok(Some(lease))
    }

    /// Advisory only. If the last kernel handle closed, a subsequent CreateMutexW
    /// may create a fresh mutex. Recovery must always consult the durable journal.
    pub fn observed_abandonment(&self) -> bool {
        self.mutexes.iter().any(|m| m.abandoned)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(ByteLock(file)) = self.bytes.take() {
            drop(file);
        }
        while let Some(m) = self.mutexes.pop() {
            drop(m);
        }
    }
}
