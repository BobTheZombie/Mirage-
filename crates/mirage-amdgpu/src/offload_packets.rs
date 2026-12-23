//! Offline SDMA4/GFX9 packet encoding only; never submits to hardware.
//! Ranges are metadata, not proof of pinned GPU VM mappings or authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PacketError { Empty, Overflow, OutOfRange, Overlap, TooLarge }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GpuRange { base: u64, len: u64 }
impl GpuRange {
    pub fn new(base: u64, len: u64) -> Result<Self, PacketError> {
        if len == 0 { return Err(PacketError::Empty); }
        base.checked_add(len).ok_or(PacketError::Overflow)?;
        Ok(Self { base, len })
    }
    fn resolve(self, offset: u64, len: u64) -> Result<u64, PacketError> {
        if len == 0 { return Err(PacketError::Empty); }
        let end = offset.checked_add(len).ok_or(PacketError::Overflow)?;
        if end > self.len { return Err(PacketError::OutOfRange); }
        self.base.checked_add(offset).ok_or(PacketError::Overflow)
    }
}
pub const SDMA_COPY_MAX: u64 = 1 << 22;
/// Seven-dword SDMA4 linear copy. GPU virtual addresses in one context.
/// Reject VA overlap; backend must additionally prevent physical aliases.
pub fn sdma_copy_packet(src: GpuRange, src_offset: u64, dst: GpuRange,
                        dst_offset: u64, bytes: u64) -> Result<[u32; 7], PacketError> {
    if bytes > SDMA_COPY_MAX { return Err(PacketError::TooLarge); }
    let s = src.resolve(src_offset, bytes)?;
    let d = dst.resolve(dst_offset, bytes)?;
    if s < d + bytes && d < s + bytes { return Err(PacketError::Overlap); }
    Ok([1, (bytes - 1) as u32, 0, s as u32, (s >> 32) as u32,
        d as u32, (d >> 32) as u32])
}
/// GFX9 direct dispatch for a preconfigured shader. Limits must come from
/// the trusted queue/shader configuration, never untrusted client claims.
pub fn gfx9_dispatch_packet(grid: [u32; 3], limits: [u32; 3],
                            max_total: u64) -> Result<[u32; 5], PacketError> {
    let mut total = 1u64;
    for i in 0..3 {
        if grid[i] == 0 { return Err(PacketError::Empty); }
        if grid[i] > limits[i] { return Err(PacketError::TooLarge); }
        total = total.checked_mul(grid[i] as u64).ok_or(PacketError::Overflow)?;
    }
    if total > max_total { return Err(PacketError::TooLarge); }
    Ok([0xc003_1500, grid[0], grid[1], grid[2], 1])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sdma_layout_and_bounds() {
        let a=GpuRange::new(0x1_0000_1000,4096).unwrap();
        let b=GpuRange::new(0x2_0000_2000,4096).unwrap();
        assert_eq!(sdma_copy_packet(a,16,b,32,256),Ok([1,255,0,0x1010,1,0x2020,2]));
        assert_eq!(sdma_copy_packet(a,0,b,0,0),Err(PacketError::Empty));
        assert_eq!(sdma_copy_packet(a,4000,b,0,128),Err(PacketError::OutOfRange));
        assert_eq!(sdma_copy_packet(a,0,a,8,32),Err(PacketError::Overlap));
        assert_eq!(sdma_copy_packet(a,0,b,0,SDMA_COPY_MAX+1),Err(PacketError::TooLarge));
        assert_eq!(GpuRange::new(u64::MAX,1),Err(PacketError::Overflow));
    }
    #[test]
    fn dispatch_layout_and_bounds() {
        assert_eq!(gfx9_dispatch_packet([8,4,2],[64;3],64),Ok([0xc003_1500,8,4,2,1]));
        assert_eq!(gfx9_dispatch_packet([0,1,1],[64;3],64),Err(PacketError::Empty));
        assert_eq!(gfx9_dispatch_packet([65,1,1],[64;3],64),Err(PacketError::TooLarge));
        assert_eq!(gfx9_dispatch_packet([8,4,2],[64;3],63),Err(PacketError::TooLarge));
        assert_eq!(gfx9_dispatch_packet([u32::MAX;3],[u32::MAX;3],u64::MAX),Err(PacketError::Overflow));
    }
}
