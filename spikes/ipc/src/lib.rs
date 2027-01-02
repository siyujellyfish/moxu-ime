//! Bounded wire-format spike. No input content logging.
#![deny(unsafe_code)]
// The sole audited Win32 boundary; wire and worker modules still deny unsafe.
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod client;
#[cfg(windows)]
pub mod dictionary;
use std::io::{self, Read, Write};

#[cfg(windows)]
#[allow(unsafe_code)]
mod nmt_job;
#[cfg(windows)]
pub mod nmt_process;
#[cfg(windows)]
pub mod nmt_route;
#[cfg(windows)]
pub mod nmt_service;
#[cfg(windows)]
pub mod nmt_supervisor;
pub mod paging;
pub mod query;
pub mod selection;
pub mod worker;

pub const MAX_PAYLOAD: usize = 4096;
const MAGIC: [u8; 4] = *b"MOXU";
const VERSION: u16 = 1;

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: u16,
    pub request_id: u64,
    pub payload: Vec<u8>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid MoXu frame")
}

impl Frame {
    pub fn write_to(&self, mut writer: impl Write) -> io::Result<()> {
        if self.payload.len() > MAX_PAYLOAD || !matches!(self.kind, 1 | 2) || self.request_id == 0 {
            return Err(invalid());
        }
        let mut header = [0; 20];
        header[..4].copy_from_slice(&MAGIC);
        header[4..6].copy_from_slice(&VERSION.to_le_bytes());
        header[6..8].copy_from_slice(&self.kind.to_le_bytes());
        header[8..16].copy_from_slice(&self.request_id.to_le_bytes());
        header[16..20].copy_from_slice(&(self.payload.len() as u32).to_le_bytes());
        writer.write_all(&header)?;
        writer.write_all(&self.payload)
    }

    pub fn read_from(mut reader: impl Read) -> io::Result<Self> {
        let mut header = [0; 20];
        reader.read_exact(&mut header)?;
        let version = u16::from_le_bytes([header[4], header[5]]);
        let kind = u16::from_le_bytes([header[6], header[7]]);
        let request_id = u64::from_le_bytes(header[8..16].try_into().map_err(|_| invalid())?);
        let length = u32::from_le_bytes(header[16..20].try_into().map_err(|_| invalid())?) as usize;
        if header[..4] != MAGIC
            || version != VERSION
            || !matches!(kind, 1 | 2)
            || request_id == 0
            || length > MAX_PAYLOAD
        {
            return Err(invalid());
        }
        let mut payload = vec![0; length];
        reader.read_exact(&mut payload)?;
        Ok(Self {
            kind,
            request_id,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            kind: 1,
            request_id: 7,
            payload: b"synthetic".to_vec(),
        }
    }

    #[test]
    fn roundtrip_and_two_frames() {
        let mut wire = Vec::new();
        frame().write_to(&mut wire).unwrap();
        frame().write_to(&mut wire).unwrap();
        let mut input = wire.as_slice();
        assert_eq!(Frame::read_from(&mut input).unwrap(), frame());
        assert_eq!(Frame::read_from(&mut input).unwrap(), frame());
        assert!(input.is_empty());
    }

    #[test]
    fn rejects_truncated_and_oversized() {
        let mut wire = Vec::new();
        frame().write_to(&mut wire).unwrap();
        for n in 0..wire.len() {
            assert!(Frame::read_from(&wire[..n]).is_err());
        }
        wire[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            Frame::read_from(wire.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejects_bad_magic_version_kind_and_id() {
        let mut wire = Vec::new();
        frame().write_to(&mut wire).unwrap();
        for offset in [0, 4, 6, 8] {
            let mut corrupted = wire.clone();
            corrupted[offset] = 0;
            assert!(Frame::read_from(corrupted.as_slice()).is_err());
        }
        let mut too_large = frame();
        too_large.payload = vec![0; MAX_PAYLOAD + 1];
        assert!(too_large.write_to(Vec::new()).is_err());
    }
}
