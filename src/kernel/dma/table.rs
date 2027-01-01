//! AMD IOMMU 3-level, 4 KiB translation format (AMD publication 48882,
//! Rev 3.09, page translation table formats). Constructed offline only.
pub(super) const PAGE: usize = 4096;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;
const PRESENT: u64 = 1;
const READ: u64 = 1 << 61;
const WRITE: u64 = 1 << 62;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction { FromMemory, ToMemory, Bidirectional }
impl Direction {
    fn bits(self) -> u64 {
        match self { Self::FromMemory => READ, Self::ToMemory => WRITE, Self::Bidirectional => READ | WRITE }
    }
}
pub(super) fn valid_frame(address: u64) -> bool {
    address != 0 && address & !ADDRESS == 0
}
pub(super) fn indices(iova: u64) -> Option<[usize; 3]> {
    if iova >= 1 << 39 || iova & (PAGE as u64 - 1) != 0 { return None; }
    Some([((iova >> 30) & 511) as usize, ((iova >> 21) & 511) as usize, ((iova >> 12) & 511) as usize])
}
pub(super) fn directory(frame: u64, next_level: u8) -> Option<u64> {
    if !valid_frame(frame) || !matches!(next_level, 1 | 2) { return None; }
    Some(frame | PRESENT | READ | WRITE | (u64::from(next_level) << 9))
}
pub(super) fn leaf(frame: u64, direction: Direction) -> Option<u64> {
    if !valid_frame(frame) { return None; }
    Some(frame | PRESENT | direction.bits())
}
/// Decode only canonical entries this subsystem constructs; no huge pages,
/// skipped levels, unknown flags or reserved bits are accepted.
pub(super) fn resolve_directory(entry: u64, level: u8) -> Option<u64> {
    let frame = entry & ADDRESS;
    if directory(frame, level)? == entry { Some(frame) } else { None }
}
pub(super) fn resolve_leaf(entry: u64, direction: Direction) -> Option<u64> {
    let frame = entry & ADDRESS;
    if leaf(frame, direction)? == entry { Some(frame) } else { None }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoding_and_permissions() {
        assert_eq!(directory(0x1234_5000, 2), Some(0x6000_0000_1234_5401));
        assert_eq!(leaf(0x1234_5000, Direction::FromMemory), Some(0x2000_0000_1234_5001));
        assert_eq!(leaf(0x1234_5000, Direction::ToMemory), Some(0x4000_0000_1234_5001));
        assert_eq!(resolve_leaf(leaf(0x1234_5000, Direction::Bidirectional).unwrap(), Direction::FromMemory), None);
        assert_eq!(resolve_directory(directory(0x1234_5000, 2).unwrap(), 1), None);
        assert_eq!(resolve_leaf(0, Direction::Bidirectional), None);
    }
    #[test]
    fn rejects_invalid_frames_and_iovas() {
        for frame in [0, 1, 0x1001, 1 << 52, u64::MAX] {
            assert_eq!(leaf(frame, Direction::Bidirectional), None);
        }
        assert_eq!(indices(0x20_1000), Some([0, 1, 1]));
        assert_eq!(indices((1 << 39) - 4096), Some([511, 511, 511]));
        assert_eq!(indices(1 << 39), None);
        assert_eq!(indices(0x1001), None);
        assert_eq!(directory(0x1000, 0), None);
    }
}
