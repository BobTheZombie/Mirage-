//! Native zero-filled character device; no filesystem blocks or device I/O.
use super::{CStat, CDirEntry, S_IFCHR, DT_CHR};
pub const PATH: &str = "/dev/zero";
const INODE: u64 = u64::MAX-4;
pub fn matches(path: &str) -> bool { path == PATH }
pub const fn stat() -> CStat {
    CStat { st_dev:0, st_ino:INODE, st_mode:(S_IFCHR as u32)|0o666,
        st_nlink:1, st_uid:0, st_gid:0, st_rdev:0x105, st_size:0,
        st_blksize:4096, st_blocks:0, st_atime:0, st_atime_nsec:0,
        st_mtime:0, st_mtime_nsec:0, st_ctime:0, st_ctime_nsec:0 }
}
pub fn dirent() -> CDirEntry {
    let mut e=CDirEntry::empty();
    e.d_ino=INODE; e.d_off=3; e.d_type=DT_CHR;
    e.d_name[..4].copy_from_slice(b"zero"); e
}
pub fn read(buffer: &mut [u8]) -> usize {
    buffer.fill(0);
    buffer.len()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata_and_zero_fill() {
        assert_eq!(stat().st_mode,0o20666);
        assert_eq!(stat().st_rdev,0x105);
        assert_ne!(stat().st_ino,crate::kernel::fs::null::stat().st_ino);
        assert_eq!(dirent().d_ino,stat().st_ino);
        assert_eq!(&dirent().d_name[..5],b"zero\0");
        let mut data=[0xff;8193];
        assert_eq!(read(&mut data),8193);
        assert!(data.iter().all(|&b|b==0));
        assert_eq!(read(&mut []),0);
    }
}
