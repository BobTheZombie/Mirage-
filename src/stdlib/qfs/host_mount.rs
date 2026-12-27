//! Narrow C ABI for the Linux libfuse3 frontend. All filesystem operations
//! reuse QFS's validated block-backed implementation, not a second parser.
use super::StdQfsBlockDevice;
use crate::kernel::fs::{
    file::{File, OpenFlags}, inode::DirEntry, path::Path,
    permissions::{Credentials, Permissions}, qfs::QfsFileSystem,
    qfs_format::{QfsTimeChange, QfsTimestamp}, vfs::{FileSystem, VfsError}, CStat,
};
use std::{ffi::{c_char, CStr}, os::fd::FromRawFd, ptr, slice};

type Fs = QfsFileSystem;
type Result<T> = std::result::Result<T, VfsError>;
const ROOT: Credentials = Credentials::kernel();
fn result(r: Result<()>) -> i32 { r.map_or_else(|e| -e.linux_errno(), |_| 0) }
fn count(r: Result<usize>) -> i32 {
    r.and_then(|n| i32::try_from(n).map_err(|_| VfsError::InvalidArgument))
        .unwrap_or_else(|e| -e.linux_errno())
}
unsafe fn path<'a>(raw: *const c_char) -> Result<Path<'a>> {
    if raw.is_null() { return Err(VfsError::InvalidArgument); }
    let s = CStr::from_ptr(raw).to_str().map_err(|_| VfsError::InvalidArgument)?;
    // The Linux VFS resolves dot/dotdot and symlinks before passing paths.
    // Reject noncanonical components rather than reinterpreting them.
    if s.split('/').any(|c| c == "." || c == "..") { return Err(VfsError::InvalidArgument); }
    Ok(Path::new(s)?)
}
unsafe fn file<'a>(handle: u64) -> &'a File { &*(handle as *const File) }

// fd has already been opened and exclusively locked by the C frontend.
// Ownership of the descriptor transfers here, including on failure.
#[no_mangle]
extern "C" fn qfs_mount_open(fd: i32, read_only: i32) -> *mut Fs {
    let backing = unsafe { std::fs::File::from_raw_fd(fd) };
    let device = match StdQfsBlockDevice::new(backing) {
        Ok(d) => Box::new(d),
        Err(e) => { eprintln!("qfs-mount: block adapter: {e:?}"); return ptr::null_mut(); }
    };
    // QFS's device reference is static. Keep its allocation until close;
    // the frontend is foreground and holds the mount for one process.
    let raw = Box::into_raw(device);
    let fs = Box::new(Fs::new_on_block_device(read_only != 0, unsafe { &*raw }));
    if let Err(e) = fs.refresh_from_block_device() {
        eprintln!("qfs-mount: QFS validation/recovery failed: {e:?}");
        drop(fs);
        unsafe { drop(Box::from_raw(raw)); }
        return ptr::null_mut();
    }
    if fs.usage().is_none() {
        eprintln!("qfs-mount: requires extended QFS");
        drop(fs);
        unsafe { drop(Box::from_raw(raw)); }
        return ptr::null_mut();
    }
    Box::into_raw(fs)
}

#[no_mangle]
unsafe extern "C" fn qfs_mount_close(fs: *mut Fs) -> i32 {
    let fs = Box::from_raw(fs);
    let r = result(fs.sync_volume());
    let device = fs.block_device().unwrap() as *const dyn crate::kernel::device::BlockStorageDevice
        as *const StdQfsBlockDevice as *mut StdQfsBlockDevice;
    drop(fs);
    drop(Box::from_raw(device));
    r
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_stat(fs: &Fs, p: *const c_char, h: u64, out: *mut CStat) -> i32 {
    result((|| {
        let s = if h == 0 { fs.c_stat(path(p)?)? } else { fs.c_fstat(file(h))? };
        out.write(s); Ok(())
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_usage(fs: &Fs, out: *mut u64) -> i32 {
    result((|| {
        let (total, free, inodes, free_inodes) = fs.usage().ok_or(VfsError::Unsupported)?;
        ptr::copy_nonoverlapping([total, free, inodes, free_inodes].as_ptr(), out, 4);
        Ok(())
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_file_open(fs: &Fs, p: *const c_char, flags: u32, mode: u16, out: *mut u64) -> i32 {
    result((|| {
        let f = fs.open_with_mode(path(p)?, OpenFlags::from_bits(flags), Permissions::new(mode, 0, 0), ROOT)?;
        *out = Box::into_raw(Box::new(f)) as u64; Ok(())
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_file_release(fs: &Fs, h: u64) -> i32 {
    result(fs.close(*Box::from_raw(h as *mut File)))
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_read(fs: &Fs, h: u64, buf: *mut u8, len: usize, offset: u64) -> i32 {
    count(fs.pread(file(h), slice::from_raw_parts_mut(buf, len), offset))
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_write(fs: &Fs, h: u64, buf: *const u8, len: usize, offset: u64) -> i32 {
    let f = file(h);
    if f.is_append() {
        count(fs.lookup_inode(f.inode()).and_then(|m| fs.pwrite(f, slice::from_raw_parts(buf, len), m.size)))
    } else { count(fs.pwrite(f, slice::from_raw_parts(buf, len), offset)) }
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_sync(fs: &Fs) -> i32 { result(fs.sync_volume()) }
#[no_mangle]
unsafe extern "C" fn qfs_mount_dirent(fs: &Fs, p: *const c_char, off: usize, name: *mut u8) -> i32 {
    count((|| {
        let mut entry = [DirEntry::empty()];
        let n = fs.readdir(path(p)?, off, &mut entry)?;
        if n == 1 {
            let bytes = entry[0].name().as_bytes();
            ptr::copy_nonoverlapping(bytes.as_ptr(), name, bytes.len());
            name.add(bytes.len()).write(0);
        }
        Ok(n)
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_mkdir(fs: &Fs, p: *const c_char, mode: u16) -> i32 {
    result(path(p).and_then(|p| fs.mkdir(p, Permissions::new(mode, 0, 0), ROOT)))
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_remove(fs: &Fs, p: *const c_char, dir: i32) -> i32 {
    result(path(p).and_then(|p| if dir != 0 { fs.rmdir(p, ROOT) } else { fs.unlink(p, ROOT) }))
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_rename(fs: &Fs, a: *const c_char, b: *const c_char, link: i32) -> i32 {
    result((|| { let (a,b) = (path(a)?,path(b)?);
        if link != 0 { fs.link(a,b,ROOT) } else { fs.rename(a,b,ROOT) }
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_symlink(fs: &Fs, target: *const c_char, p: *const c_char) -> i32 {
    result((|| {
        let t = CStr::from_ptr(target).to_str().map_err(|_| VfsError::InvalidArgument)?;
        fs.symlink(t, path(p)?, ROOT)
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_readlink(fs: &Fs, p: *const c_char, buf: *mut u8, len: usize) -> i32 {
    if len == 0 { return -22; }
    result((|| {
        let n = fs.readlink(path(p)?, slice::from_raw_parts_mut(buf, len-1))?;
        buf.add(n).write(0);
        Ok(())
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_truncate(fs: &Fs, p: *const c_char, h: u64, size: u64) -> i32 {
    result(if h == 0 { path(p).and_then(|p| fs.truncate(p,size,ROOT)) }
        else { fs.ftruncate(file(h),size,ROOT) })
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_chmod(fs: &Fs, p: *const c_char, h: u64, mode: u16) -> i32 {
    result(if h == 0 { path(p).and_then(|p| fs.chmod(p,mode,ROOT)) }
        else { fs.fchmod(file(h),mode,ROOT) })
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_chown(fs: &Fs, p: *const c_char, h: u64, uid: u32, gid: u32) -> i32 {
    result((|| {
        let stat = if h == 0 { fs.stat(path(p)?)? } else { fs.fstat(file(h))? };
        let uid = if uid == u32::MAX { stat.uid } else { u16::try_from(uid).map_err(|_| VfsError::InvalidArgument)? };
        let gid = if gid == u32::MAX { stat.gid } else { u16::try_from(gid).map_err(|_| VfsError::InvalidArgument)? };
        if h == 0 { fs.chown(path(p)?,uid,gid,ROOT) } else { fs.fchown(file(h),uid,gid,ROOT) }
    })())
}
#[no_mangle]
unsafe extern "C" fn qfs_mount_utime(fs: &Fs, p: *const c_char, h: u64, a: i64, an: i64, m: i64, mn: i64) -> i32 {
    fn change(sec: i64, nsec: i64) -> Result<QfsTimeChange> {
        match nsec {
            -1 => Ok(QfsTimeChange::Now),
            -2 => Ok(QfsTimeChange::Omit),
            0..=999_999_999 => Ok(QfsTimeChange::Exact(QfsTimestamp {sec,nsec:nsec as u32})),
            _ => Err(VfsError::InvalidArgument),
        }
    }
    result((|| {
        let changes = [change(a,an)?,change(m,mn)?];
        if h == 0 { fs.set_times(Some(path(p)?),None,changes,true,ROOT) }
        else { fs.set_times(None,Some(file(h).inode()),changes,true,ROOT) }
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::IntoRawFd;
    #[test]
    fn host_mount_roundtrip() {
        let image = std::env::temp_dir().join(format!("mirage-host-mount-{}.img",std::process::id()));
        super::super::mkfs_image(&image, 1+2*crate::kernel::fs::qfs_format::QFS_BOOK_PAGES as u64*crate::kernel::fs::qfs_format::QFS_PAGE_SECTORS as u64).unwrap();
        let p = b"/hello\0".as_ptr().cast();
        let fs = qfs_mount_open(std::fs::OpenOptions::new().read(true).write(true).open(&image).unwrap().into_raw_fd(),0);
        assert!(!fs.is_null());
        unsafe {
            let mut h = 0;
            assert_eq!(qfs_mount_file_open(&*fs,p,OpenFlags::RDWR.union(OpenFlags::CREATE).bits(),0o644,&mut h),0);
            assert_eq!(qfs_mount_write(&*fs,h,b"hello".as_ptr(),5,0),5);
            assert_eq!(qfs_mount_utime(&*fs,p,h,42,123,42,456),0);
            assert_eq!(qfs_mount_file_release(&*fs,h),0);
            let mut name=[0u8;33];
            assert_eq!(qfs_mount_dirent(&*fs,b"/\0".as_ptr().cast(),2,name.as_mut_ptr()),1);
            assert_eq!(&name[..6],b"hello\0");
            assert_eq!(qfs_mount_close(fs),0);
        }
        let fs = qfs_mount_open(std::fs::File::open(&image).unwrap().into_raw_fd(),1);
        assert!(!fs.is_null());
        unsafe {
            let mut h=0;
            let mut data=[0;5];
            assert_eq!(qfs_mount_file_open(&*fs,p,OpenFlags::RDONLY.bits(),0,&mut h),0);
            let mut stat=std::mem::MaybeUninit::uninit();
            assert_eq!(qfs_mount_stat(&*fs,p,h,stat.as_mut_ptr()),0);
            assert_eq!(stat.assume_init().st_mtime,42);
            assert_eq!(qfs_mount_read(&*fs,h,data.as_mut_ptr(),5,0),5);
            assert_eq!(&data,b"hello");
            assert_eq!(qfs_mount_file_release(&*fs,h),0);
            assert_eq!(qfs_mount_remove(&*fs,p,0),-30);
            assert_eq!(qfs_mount_close(fs),0);
        }
        std::fs::remove_file(image).unwrap();
    }
}
