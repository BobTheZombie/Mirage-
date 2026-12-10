//! Native console device identity shared by inherited and reopened descriptors.
use super::{CStat, CDirEntry, S_IFCHR, DT_CHR};
pub const PATH: &str = "/dev/console";
const INODE: u64 = u64::MAX-3;
pub fn matches(path: &str) -> bool { path == PATH }
pub const fn stat() -> CStat {
    CStat{st_dev:0,st_ino:INODE,st_mode:(S_IFCHR as u32)|0o666,
        st_nlink:1,st_uid:0,st_gid:0,st_rdev:0x501,st_size:0,
        st_blksize:1,st_blocks:0,st_atime:0,st_atime_nsec:0,
        st_mtime:0,st_mtime_nsec:0,st_ctime:0,st_ctime_nsec:0}
}
pub fn dirent() -> CDirEntry {
    let mut e=CDirEntry::empty();e.d_ino=INODE;e.d_off=2;e.d_type=DT_CHR;
    e.d_name[..7].copy_from_slice(b"console");e
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metadata() {
        assert_eq!(stat().st_mode,0o20666);
        assert_eq!(dirent().d_ino,stat().st_ino);
        assert_eq!(&dirent().d_name[..8],b"console\0");
    }
}
