//! Mirage userspace syscall shim used by the no_std Spider-rs build.
//!
//! Syscall numbers are imported from the shared `mirage-abi` crate so the
//! no_std Spider runtime and kernel consume the same append-only ABI table.

pub use mirage_abi::syscall::{
    SYS_CLOSE, SYS_EXIT, SYS_GETDENTS64, SYS_GETPID, SYS_OPENAT, SYS_READ, SYS_SPAWN, SYS_WAIT,
    SYS_WRITE, SYS_YIELD,
};

#[inline(always)]
pub unsafe fn syscall0(number: usize) -> isize {
    #[cfg(target_arch = "x86_64")]
    {
        let ret: isize;
        core::arch::asm!(
            "syscall",
            inlateout("rax") number as isize => ret,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
        ret
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = number;
        -38
    }
}

#[inline(always)]
pub unsafe fn syscall1(number: usize, arg0: usize) -> isize {
    #[cfg(target_arch = "x86_64")]
    {
        let ret: isize;
        core::arch::asm!(
            "syscall",
            inlateout("rax") number as isize => ret,
            in("rdi") arg0,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
        ret
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (number, arg0);
        -38
    }
}

#[inline(always)]
pub unsafe fn syscall3(number: usize, arg0: usize, arg1: usize, arg2: usize) -> isize {
    #[cfg(target_arch = "x86_64")]
    {
        let ret: isize;
        core::arch::asm!(
            "syscall",
            inlateout("rax") number as isize => ret,
            in("rdi") arg0,
            in("rsi") arg1,
            in("rdx") arg2,
            // Mirage's read/write ABI inspects argument 3 even for
            // legacy three-argument callers. Never pass stale R10.
            in("r10") 0usize,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
        ret
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (number, arg0, arg1, arg2);
        -38
    }
}

#[inline(always)]
pub unsafe fn syscall4(number: usize, arg0: usize, arg1: usize, arg2: usize, arg3: usize) -> isize {
    #[cfg(target_arch = "x86_64")]
    {
        let ret: isize;
        core::arch::asm!(
            "syscall",
            inlateout("rax") number as isize => ret,
            in("rdi") arg0,
            in("rsi") arg1,
            in("rdx") arg2,
            in("r10") arg3,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
        ret
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (number, arg0, arg1, arg2, arg3);
        -38
    }
}

pub fn write(fd: usize, bytes: &[u8]) -> isize {
    unsafe { syscall3(SYS_WRITE, fd, bytes.as_ptr() as usize, bytes.len()) }
}

pub fn yield_now() {
    let _ = unsafe { syscall0(SYS_YIELD) };
}

pub fn getpid() -> isize {
    unsafe { syscall0(SYS_GETPID) }
}

pub fn exit(status: i32) -> ! {
    let _ = unsafe { syscall1(SYS_EXIT, status as usize) };
    loop {
        core::hint::spin_loop();
    }
}

pub fn spawn(path: &str, argv: &[&str], env: &[(&str, &str)]) -> Result<isize, isize> {
    if argv.len() > 16 || env.len() > 16 { return Err(-22); }
    let mut env_strings = [[0u8; 129]; 16];
    let mut env_ptrs = [0usize; 16];
    for (i, (key, value)) in env.iter().enumerate() {
        if key.is_empty() || key.as_bytes().contains(&b'=') || key.as_bytes().contains(&0) || value.as_bytes().contains(&0) || key.len() + value.len() + 1 >= 129 { return Err(-22); }
        let n = key.len();
        env_strings[i][..n].copy_from_slice(key.as_bytes());
        env_strings[i][n] = b'=';
        env_strings[i][n+1..n+1+value.len()].copy_from_slice(value.as_bytes());
        env_ptrs[i] = env_strings[i].as_ptr() as usize;
    }
    let mut strings = [[0u8; 129]; 16];
    let mut pointers = [0usize; 16];
    for (i, arg) in argv.iter().enumerate() {
        if arg.len() >= strings[i].len() || arg.as_bytes().contains(&0) { return Err(-22); }
        strings[i][..arg.len()].copy_from_slice(arg.as_bytes());
        pointers[i] = strings[i].as_ptr() as usize;
    }
    #[cfg(target_arch = "x86_64")]
    let ret: isize = unsafe {
        let result;
        core::arch::asm!("syscall",
            inlateout("rax") SYS_SPAWN as isize => result,
            in("rdi") path.as_ptr() as usize, in("rsi") path.len(),
            in("rdx") pointers.as_ptr() as usize, in("r10") argv.len(),
            in("r8") env_ptrs.as_ptr() as usize, in("r9") env.len(),
            lateout("rcx") _, lateout("r11") _, options(nostack));
        result
    };
    #[cfg(not(target_arch = "x86_64"))]
    let ret = -38;
    if ret < 0 { Err(ret) } else { Ok(ret) }
}

pub fn wait(pid: isize) -> Result<isize, isize> {
    // The native wait4 path blocks the supervisor on child state changes.
    // A wake returns QueueEmpty/EAGAIN; retry to collect the zombie status.
    // Handle both the native encoded error and the libc errno representation.
    use mirage_abi::syscall::{MIRAGE_SYSCALL_ERROR_BIT,SyscallErrorCode,MIRAGE_EAGAIN};
    let retry=(MIRAGE_SYSCALL_ERROR_BIT|SyscallErrorCode::QueueEmpty.raw()) as isize;
    loop {
        let mut status = 0i32;
        let ret = unsafe { syscall3(SYS_WAIT, pid as usize, &mut status as *mut i32 as usize, 0) };
        if ret==retry || ret==-(MIRAGE_EAGAIN as isize){continue;}
        if ret < 0 { return Err(ret); }
        if ret == 0 { continue; }
        return Ok(status as isize);
    }
}

/// Park terminal supervisor failure/exit paths without a yield syscall storm.
pub fn idle_wait(){
    #[repr(C)]
    struct Timespec{sec:i64,nsec:i64}
    let delay=Timespec{sec:1,nsec:0};
    let _=unsafe{syscall3(mirage_abi::syscall::MIRAGE_SYSCALL_NANOSLEEP as usize,&delay as *const Timespec as usize,0,0)};
}

pub fn open(path: &str) -> Result<isize, isize> {
    // openat(AT_FDCWD, path, O_RDONLY, 0). The kernel path ABI consumes a
    // NUL-terminated userspace string, so build a bounded stack copy instead
    // of assuming Rust string literals carry a trailing NUL.
    const AT_FDCWD: usize = usize::MAX - 99;
    let bytes = path.as_bytes();
    if bytes.len() >= 256 {
        return Err(-36);
    }
    let mut nul_path = [0u8; 256];
    let mut index = 0usize;
    while index < bytes.len() {
        nul_path[index] = bytes[index];
        index += 1;
    }
    let ret = unsafe { syscall4(SYS_OPENAT, AT_FDCWD, nul_path.as_ptr() as usize, 0, 0) };
    if ret >= 0 {
        Ok(ret)
    } else {
        Err(ret)
    }
}

/// True for retryable I/O errors in either Mirage's raw trap encoding
/// or a translated negative errno. Do not mistake a transient empty
/// input queue for a closed or invalid descriptor.
pub fn read_retryable(error: isize) -> bool {
    use mirage_abi::syscall::{SyscallErrorCode, MIRAGE_SYSCALL_ERROR_BIT, MIRAGE_EAGAIN, MIRAGE_EINTR};
    let raw = error as u64;
    raw == (MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::QueueEmpty.raw())
        || raw == (MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::Interrupted.raw())
        || raw == (MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::RestartTerminal.raw())
        || error == -(MIRAGE_EAGAIN as isize)
        || error == -(MIRAGE_EINTR as isize)
}

/// Waitable raw TTY read: the kernel registers an I/O waiter on an empty
/// queue and wakes the thread when input is available. Retry EAGAIN after
/// waking. The legacy read() path remains available for nonblocking callers.
pub fn read_waitable(fd:usize,buffer:&mut [u8])->Result<usize,isize>{
    let ret=unsafe{syscall4(SYS_READ,fd,buffer.as_mut_ptr() as usize,buffer.len(),1)};
    if ret>=0{Ok(ret as usize)}else{Err(ret)}
}

pub fn read(fd: usize, buffer: &mut [u8]) -> Result<usize, isize> {
    let ret = unsafe { syscall3(SYS_READ, fd, buffer.as_mut_ptr() as usize, buffer.len()) };
    if ret >= 0 {
        Ok(ret as usize)
    } else {
        Err(ret)
    }
}

pub fn close(fd: usize) -> Result<(), isize> {
    let ret = unsafe { syscall1(SYS_CLOSE, fd) };
    if ret >= 0 {
        Ok(())
    } else {
        Err(ret)
    }
}

// Mirage GETDENTS64 consumes a count of fixed CDirEntry records.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct DirEntry {
    pub ino: u64, pub offset: i64, pub reclen: u16, pub kind: u8, pub name: [u8; 33],
}
impl DirEntry {
    pub const fn empty() -> Self { Self { ino: 0, offset: 0, reclen: 0, kind: 0, name: [0; 33] } }
}
pub fn read_entries(fd: usize, entries: &mut [DirEntry]) -> Result<usize, isize> {
    let ret = unsafe { syscall3(SYS_GETDENTS64, fd, entries.as_mut_ptr() as usize, entries.len()) };
    if ret < 0 { Err(ret) } else { Ok(ret as usize) }
}
pub fn read_dir(fd: usize, buffer: &mut [u8]) -> Result<usize, isize> {
    let mut entries = [DirEntry::empty(); 8];
    let size = core::mem::size_of::<DirEntry>();
    let capacity = (buffer.len() / size).min(entries.len());
    let count = read_entries(fd, &mut entries[..capacity])?;
    if count > capacity { return Err(-5); }
    for (i, entry) in entries[..count].iter().enumerate() {
        let out = &mut buffer[i*size..(i+1)*size];
        out.fill(0);
        out[..8].copy_from_slice(&entry.ino.to_ne_bytes());
        out[8..16].copy_from_slice(&entry.offset.to_ne_bytes());
        out[16..18].copy_from_slice(&(size as u16).to_ne_bytes());
        out[18] = entry.kind;
        out[19..52].copy_from_slice(&entry.name);
    }
    Ok(count * size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mirage_abi::syscall as abi;

    #[test]
    fn userspace_syscall_constants_match_shared_kernel_abi() {
        assert_eq!(SYS_GETPID as u64, abi::MIRAGE_SYSCALL_GETPID);
        assert_eq!(SYS_SPAWN as u64, abi::MIRAGE_SYSCALL_SPAWN);
        assert_eq!(SYS_OPENAT as u64, abi::MIRAGE_SYSCALL_OPENAT);
        assert_eq!(SYS_CLOSE as u64, abi::MIRAGE_SYSCALL_CLOSE);
        assert_eq!(SYS_READ as u64, abi::MIRAGE_SYSCALL_READ);
        assert_eq!(SYS_WRITE as u64, abi::MIRAGE_SYSCALL_WRITE);
        assert_eq!(SYS_GETDENTS64 as u64, abi::MIRAGE_SYSCALL_GETDENTS64);
        assert_eq!(SYS_EXIT as u64, abi::MIRAGE_SYSCALL_EXIT);
        assert_eq!(SYS_WAIT as u64, abi::MIRAGE_SYSCALL_WAIT4);
        assert_eq!(SYS_YIELD as u64, abi::MIRAGE_SYSCALL_YIELD);
    }
}

#[cfg(test)]
mod read_retry_tests {
    use super::*;
    use mirage_abi::syscall::{SyscallErrorCode, MIRAGE_SYSCALL_ERROR_BIT};

    #[test]
    fn retries_only_transient_input_errors() {
        for code in [SyscallErrorCode::QueueEmpty, SyscallErrorCode::Interrupted] {
            assert!(read_retryable((MIRAGE_SYSCALL_ERROR_BIT | code.raw()) as isize));
        }
        assert!(read_retryable(-11));
        assert!(read_retryable(-4));
        assert!(!read_retryable((MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::BadFileDescriptor.raw()) as isize));
        assert!(!read_retryable((MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::BadAddress.raw()) as isize));
        assert!(!read_retryable(-9));
        assert!(!read_retryable(0));
    }
}
