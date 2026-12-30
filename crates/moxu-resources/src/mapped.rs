//! Experimental mapped staging read. Never expose a Rust slice into a
//! file-backed view: the Windows kernel copies into private owned bytes.
//! ReadProcessMemory reports inaccessible ranges as errors; actual paging
//! device failure isolation is not yet verified on a fault-injection host.
#![allow(unsafe_code)]

use crate::invalid;
use std::{
    ffi::c_void,
    fs::OpenOptions,
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr,
};

type Handle = *mut c_void;
const PAGE_READONLY: u32 = 0x02;
const FILE_MAP_READ: u32 = 0x0004;

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(
        file: Handle,
        attributes: *const c_void,
        protect: u32,
        max_high: u32,
        max_low: u32,
        name: *const u16,
    ) -> Handle;
    fn MapViewOfFile(
        mapping: Handle,
        access: u32,
        offset_high: u32,
        offset_low: u32,
        bytes: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(base: *const c_void) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetCurrentProcess() -> Handle;
    fn ReadProcessMemory(
        process: Handle,
        base: *const c_void,
        buffer: *mut c_void,
        bytes: usize,
        read: *mut usize,
    ) -> i32;
}

struct Mapping(Handle);

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: this non-null, owned mapping handle is closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

struct View(*mut c_void);

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: this is the exact base returned by a successful MapViewOfFile.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

pub(crate) fn read(path: &Path, expected: usize) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new().read(true).share_mode(1).open(path)?;
    let metadata = file.metadata()?;
    if expected == 0
        || expected > moxu_core::lexicon::MAX_RESOURCE_BYTES
        || !metadata.is_file()
        || metadata.len() != expected as u64
    {
        return Err(invalid());
    }
    // SAFETY: open file handle remains alive, read-only protection,
    // unnamed mapping, null security attributes and exact current file size.
    let handle = unsafe {
        CreateFileMappingW(
            file.as_raw_handle(),
            ptr::null(),
            PAGE_READONLY,
            0,
            0,
            ptr::null(),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mapping = Mapping(handle);
    // SAFETY: mapping is valid and kept alive; requested range is the
    // checked file length starting at the aligned offset zero.
    let base = unsafe { MapViewOfFile(mapping.0, FILE_MAP_READ, 0, 0, expected) };
    if base.is_null() {
        return Err(io::Error::last_os_error());
    }
    let view = View(base);
    let mut bytes = vec![0u8; expected];
    let mut copied = 0usize;
    // SAFETY: destination is private initialized storage of exactly the
    // requested length; the mapped view and file remain live. No Rust
    // reference or dereference is constructed from the mapped address.
    // The current-process pseudo-handle is borrowed, not closed.
    let success = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            view.0,
            bytes.as_mut_ptr().cast(),
            expected,
            &mut copied,
        )
    };
    if success == 0 {
        return Err(io::Error::last_os_error());
    }
    if copied != expected {
        return Err(invalid());
    }
    // RAII unmaps and closes before the private bytes leave this function.
    Ok(bytes)
}
