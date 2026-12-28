//! Renoir firmware containers. See docs/AMDGPU-RENOIR.md for format provenance.
//! Container admission is NOT PSP authentication or successful ASIC upload.
use alloc::vec::Vec;

pub const MAX_BLOB: usize = 2 * 1024 * 1024;
pub const NAMES: [&str; 8] = ["renoir_asd.bin", "renoir_sdma.bin", "renoir_ce.bin",
    "renoir_pfp.bin", "renoir_me.bin", "renoir_mec.bin", "renoir_mec2.bin", "renoir_rlc.bin"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error { Invalid, TooLarge, NoMemory }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub header_version: (u16, u16),
    pub ip_version: (u16, u16),
    pub version: u32,
    pub payload_offset: usize,
    pub payload_bytes: usize,
    pub crc32: u32,
    pub calculated_crc32: u32,
}
fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 { c = (c >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(c & 1)); }
    }
    !c
}
impl Header {
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() > MAX_BLOB { return Err(Error::TooLarge); }
        if data.len() < 32 { return Err(Error::Invalid); }
        let u32_at = |i| u32::from_le_bytes(data[i..i+4].try_into().unwrap());
        let u16_at = |i| u16::from_le_bytes(data[i..i+2].try_into().unwrap());
        let total = u32_at(0) as usize;
        let header = u32_at(4) as usize;
        let bytes = u32_at(20) as usize;
        let offset = u32_at(24) as usize;
        if total != data.len() || header < 32 || header > offset || bytes == 0 ||
            offset % 4 != 0 || offset.checked_add(bytes).is_none_or(|end| end > total) ||
            u16_at(8) == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self { header_version: (u16_at(8), u16_at(10)),
            ip_version: (u16_at(12), u16_at(14)), version: u32_at(16),
            payload_offset: offset, payload_bytes: bytes, crc32: u32_at(28),
            calculated_crc32: crc32(&data[offset..offset+bytes]) })
    }
}
pub struct Blob { pub header: Header, bytes: Vec<u8> }
impl Blob {
    pub fn load(data: &[u8]) -> Result<Self, Error> {
        if data.len() > MAX_BLOB { return Err(Error::TooLarge); }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(data.len()).map_err(|_| Error::NoMemory)?;
        bytes.extend_from_slice(data);
        Self::from_owned(bytes)
    }
    pub fn from_owned(bytes: Vec<u8>) -> Result<Self, Error> {
        let header = Header::parse(&bytes)?;
        // CRC is telemetry: container variants differ and CRC is not a signature.
        Ok(Self { header, bytes })
    }
    pub fn len(&self) -> usize { self.bytes.len() }
    pub fn payload(&self) -> &[u8] {
        &self.bytes[self.header.payload_offset..self.header.payload_offset+self.header.payload_bytes]
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_container_and_preserves_payload() {
        let mut b = [0u8; 41];
        b[0..4].copy_from_slice(&41u32.to_le_bytes());
        b[4..8].copy_from_slice(&32u32.to_le_bytes());
        b[8]=1;
        b[20..24].copy_from_slice(&9u32.to_le_bytes());
        b[24..28].copy_from_slice(&32u32.to_le_bytes());
        b[32..].copy_from_slice(b"123456789");
        let h=Blob::load(&b).unwrap();
        assert_eq!(h.header.calculated_crc32,0xcbf43926);
        assert_eq!(h.payload(),b"123456789");
        b[24]=36; assert!(Header::parse(&b).is_err());
        b[24]=28; assert!(Header::parse(&b).is_err());
        b[24]=32; b[0]=40; assert!(Header::parse(&b).is_err());
    }
}
