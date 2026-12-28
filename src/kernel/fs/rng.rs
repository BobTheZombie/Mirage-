//! Virtual read-only hardware entropy device, with conventional aliases.
use super::{CStat,CDirEntry,DT_CHR,S_IFCHR,VfsError};
pub const NAMES:[&str;3]=["rng","urandom","random"];
const INODE:u64=u64::MAX-5;
pub fn matches(path:&str)->bool{matches!(path,"/dev/rng"|"/dev/urandom"|"/dev/random")}
pub fn matches_name(name:&str)->bool{NAMES.contains(&name)}
pub const fn stat()->CStat{
    CStat{st_dev:0,st_ino:INODE,st_mode:(S_IFCHR as u32)|0o444,
        st_nlink:3,st_uid:0,st_gid:0,st_rdev:0x108,st_size:0,
        st_blksize:4096,st_blocks:0,st_atime:0,st_atime_nsec:0,
        st_mtime:0,st_mtime_nsec:0,st_ctime:0,st_ctime_nsec:0}
}
pub fn dirent(index:usize)->CDirEntry{
    let mut e=CDirEntry::empty();e.d_ino=INODE;e.d_off=(4+index) as i64;e.d_type=DT_CHR;
    let name=NAMES[index].as_bytes();e.d_name[..name.len()].copy_from_slice(name);e
}
pub(crate) fn read(out:&mut [u8])->Result<usize,VfsError>{
    use crate::arch::x86_64::rng::{self,Error};
    rng::read(out).map_err(|e|match e{Error::Unavailable=>VfsError::NoDevice,Error::Failed=>VfsError::Io})
}
