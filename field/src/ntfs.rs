//! Handle-based primitives shared by the isolated writers.
#![allow(unsafe_code)]

use crate::nfo::FileIdentity;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, RawHandle},
    },
    path::Path,
};

const NOFOLLOW: u32 = 0x0020_0000;
const DIRECTORY: u32 = 0x0200_0000;
const REPARSE: u32 = 0x400;

#[repr(C)]
#[derive(Default)]
struct ByHandle {
    attributes: u32,
    times: [u32; 6],
    volume: u32,
    size_high: u32,
    size_low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}

#[repr(C)]
struct Rename {
    flags: u32,
    root: usize,
    bytes: u32,
    name: [u16; 1024],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(file: RawHandle, out: *mut ByHandle) -> i32;
    fn GetVolumeInformationByHandleW(
        file: RawHandle,
        label: *mut u16,
        len: u32,
        serial: *mut u32,
        max_name: *mut u32,
        flags: *mut u32,
        fs_name: *mut u16,
        capacity: u32,
    ) -> i32;
    fn SetFileInformationByHandle(file: RawHandle, class: i32, info: *const u8, size: u32) -> i32;
}

pub(super) fn require(ok: bool, why: &'static str) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(why))
    }
}

pub(super) fn info(file: &File) -> io::Result<(FileIdentity, u32)> {
    let mut raw = ByHandle::default();
    let mut name = [0; 32];
    let null = std::ptr::null_mut::<u32>();
    let h = file.as_raw_handle();
    // SAFETY: all pointers are either null for unused fields or valid bounded outputs.
    if unsafe { GetFileInformationByHandle(h, &mut raw) } == 0
        || unsafe {
            GetVolumeInformationByHandleW(
                h,
                std::ptr::null_mut(),
                0,
                null,
                null,
                null,
                name.as_mut_ptr(),
                32,
            )
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    require(
        name[..5] == [78, 84, 70, 83, 0] && raw.attributes & (REPARSE | 0x10) == 0,
        "regular NTFS file required",
    )?;
    let join = |hi, lo| (u64::from(hi) << 32) | u64::from(lo);
    Ok((
        FileIdentity {
            volume: raw.volume,
            index: join(raw.index_high, raw.index_low),
            bytes: join(raw.size_high, raw.size_low),
        },
        raw.links,
    ))
}

pub(super) fn relocate(file: &File, dest: &Path) -> io::Result<()> {
    let name: Vec<_> = dest.as_os_str().encode_wide().collect();
    let mut raw = Rename {
        flags: 0,
        root: 0,
        bytes: 0,
        name: [0; 1024],
    };
    require(
        dest.is_absolute() && name.len() < raw.name.len() && !name.contains(&0),
        "invalid rename path",
    )?;
    raw.name[..name.len()].copy_from_slice(&name);
    raw.bytes = (name.len() * 2) as u32;
    // SAFETY: FileRenameInfo (3) receives a live aligned buffer. Zero flags forbid overwrite.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            3,
            std::ptr::from_ref(&raw).cast(),
            size_of::<Rename>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = File::create_new(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

pub(super) fn read(file: &File) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    file.take(256 * 1024 + 1).read_to_end(&mut bytes)?;
    require(bytes.len() <= 256 * 1024, "file exceeds read limit")?;
    Ok(bytes)
}

pub(super) fn open(path: &Path, moving: bool, share: u32) -> io::Result<File> {
    let file = File::options()
        .access_mode(0x8000_0000 | if moving { 0x10000 } else { 0 })
        .share_mode(share)
        .custom_flags(NOFOLLOW)
        .open(path)?;
    info(&file)?;
    Ok(file)
}

pub(super) fn absent(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}

pub(super) fn pin_dir(path: &Path) -> io::Result<File> {
    let f = File::options()
        .access_mode(0x80)
        .share_mode(3)
        .custom_flags(NOFOLLOW | DIRECTORY)
        .open(path)?;
    let m = f.metadata()?;
    require(
        m.is_dir() && m.file_attributes() & REPARSE == 0,
        "directory is a reparse point",
    )?;
    Ok(f)
}
