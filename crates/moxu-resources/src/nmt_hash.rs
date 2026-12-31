//! Bounded streaming SHA-256 using Windows CNG. No model-sized allocation.
#![allow(unsafe_code)]
use crate::{invalid, Digest};
use std::{
    ffi::c_void,
    io::{self, Read},
    ptr,
};

type Handle = *mut c_void;
const CHUNK: usize = 64 * 1024;

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        algorithm: *mut Handle,
        id: *const u16,
        implementation: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(algorithm: Handle, flags: u32) -> i32;
    fn BCryptCreateHash(
        algorithm: Handle,
        hash: *mut Handle,
        object: *mut u8,
        object_len: u32,
        secret: *const u8,
        secret_len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: Handle, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: Handle, output: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: Handle) -> i32;
}

struct Algorithm(Handle);
impl Drop for Algorithm {
    fn drop(&mut self) {
        // SAFETY: unique provider returned by the successful open.
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

struct Hash(Handle);
impl Drop for Hash {
    fn drop(&mut self) {
        // SAFETY: unique hash returned by the successful create.
        unsafe { BCryptDestroyHash(self.0) };
    }
}

fn check(status: i32) -> io::Result<()> {
    if status < 0 {
        Err(io::Error::other("Windows streaming SHA-256 failed"))
    } else {
        Ok(())
    }
}

pub(crate) fn exact(reader: &mut impl Read, expected: u64) -> io::Result<Digest> {
    let name: [u16; 7] = [83, 72, 65, 50, 53, 54, 0]; // SHA256
    let mut algorithm = ptr::null_mut();
    // SAFETY: terminated UTF-16 algorithm name, valid output slot, default provider.
    check(unsafe { BCryptOpenAlgorithmProvider(&mut algorithm, name.as_ptr(), ptr::null(), 0) })?;
    let algorithm = Algorithm(algorithm);
    let mut hash = ptr::null_mut();
    // SAFETY: Windows 7+ permits CNG-managed object allocation with null/0.
    // No secret or reusable state; provider outlives hash.
    check(unsafe {
        BCryptCreateHash(
            algorithm.0,
            &mut hash,
            ptr::null_mut(),
            0,
            ptr::null(),
            0,
            0,
        )
    })?;
    let hash = Hash(hash);
    let mut buffer = vec![0_u8; CHUNK];
    let mut remaining = expected;
    while remaining != 0 {
        let count = remaining.min(CHUNK as u64) as usize;
        reader.read_exact(&mut buffer[..count])?;
        // SAFETY: initialized slice of count <= CHUNK, live synchronous hash.
        check(unsafe { BCryptHashData(hash.0, buffer.as_ptr(), count as u32, 0) })?;
        remaining -= count as u64;
    }
    if reader.read(&mut buffer[..1])? != 0 {
        return Err(invalid());
    }
    let mut output = [0; 32];
    // SAFETY: SHA-256 output buffer is exactly 32 bytes.
    check(unsafe { BCryptFinishHash(hash.0, output.as_mut_ptr(), 32, 0) })?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_match_independent_one_shot_and_reject_length_changes() {
        let data = vec![0x5a; CHUNK * 2 + 17];
        let expected = crate::sha256(&data).unwrap();
        assert_eq!(
            exact(&mut data.as_slice(), data.len() as u64).unwrap(),
            expected
        );
        assert!(exact(&mut data.as_slice(), data.len() as u64 - 1).is_err());
        assert!(exact(&mut data.as_slice(), data.len() as u64 + 1).is_err());
        assert_eq!(
            exact(&mut [].as_slice(), 0).unwrap(),
            crate::sha256(&[]).unwrap()
        );
    }
}
