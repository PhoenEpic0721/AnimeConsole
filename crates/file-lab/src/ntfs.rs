//! Handle based identity for the synthetic, local NTFS volume only.
#![allow(unsafe_code)]
use super::*;
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, RawHandle},
};

#[derive(Default)]
#[repr(C)]
struct ByHandle {
    attributes: u32,
    times: [u32; 6],
    volume: u32,
    high: u32,
    low: u32,
    links: u32,
    index_high: u32,
    index_low: u32,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(h: RawHandle, out: *mut ByHandle) -> i32;
    fn GetVolumeInformationByHandleW(
        h: RawHandle,
        label: *mut u16,
        len: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        name: *mut u16,
        capacity: u32,
    ) -> i32;
    fn SetFileInformationByHandle(h: RawHandle, class: i32, info: *const u8, size: u32) -> i32;
}
fn win(result: i32) -> Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}
pub fn info(file: &File) -> Result<(Identity, u32)> {
    let mut data = ByHandle::default();
    let mut fsname = [0u16; 32];
    let null = std::ptr::null_mut();
    // SAFETY: valid borrowed file and initialized C buffers of the indicated sizes.
    unsafe {
        win(GetFileInformationByHandle(file.as_raw_handle(), &mut data))?;
        win(GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            null,
            null,
            null,
            fsname.as_mut_ptr(),
            32,
        ))?;
    }
    require(fsname[..5] == [78, 84, 70, 83, 0] && data.attributes & (0x400 | 0x10) == 0)?;
    let index = (u64::from(data.index_high) << 32) | u64::from(data.index_low);
    require(index != 0 && data.links > 0)?;
    Ok((
        Identity {
            volume: data.volume,
            index,
        },
        data.links,
    ))
}

// FILE_RENAME_INFO uses an aligned 64-bit root handle and a UTF-16 byte count.
// A zero Flags field means no replacement. Move only the already checked handle.
#[repr(C)]
struct Rename {
    flags: u32,
    root: usize,
    bytes: u32,
    path: [u16; 1024],
}
pub fn relocate(file: &File, dest: &Path) -> Result<()> {
    let name: Vec<_> = dest.as_os_str().encode_wide().collect();
    let mut data = Rename {
        flags: 0,
        root: 0,
        bytes: 0,
        path: [0; 1024],
    };
    require(dest.is_absolute() && name.len() < data.path.len() && !name.contains(&0))?;
    data.path[..name.len()].copy_from_slice(&name);
    data.bytes = (name.len() * 2) as u32;
    // SAFETY: FileRenameInfo (3) consumes this live, bounded repr(C) buffer synchronously.
    win(unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            3,
            std::ptr::from_ref(&data).cast(),
            size_of::<Rename>() as u32,
        )
    })
}
