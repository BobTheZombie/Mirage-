//! Core kernel primitives: process lifecycle, scheduling, IPC routing, and
//! multi-core orchestration.

pub mod block;
pub mod boot_diagnostics;
pub mod boot_phase;
pub mod boot_runtime;
pub mod boot_screen;
pub mod boot_status;
pub mod cpu;
pub mod debug_shell;
pub mod device;
pub mod dispatch;
pub mod elf;
pub mod exec;
pub mod fs;
pub mod futex;
pub(crate) mod graphics;
pub(crate) mod dma;
pub mod input;
pub mod audio;
pub mod ipc;
pub mod kso;
pub mod memory;
pub mod mmio;
pub mod partition;
pub mod platform;
pub mod process;
pub mod root;
pub mod services;
pub mod spider_pid1;
pub mod sync;
pub mod syscall;
pub mod thread;
pub mod time;
pub mod timer;
mod tty_line;
mod local_socket;
pub mod userspace;

use crate::arch::x86_64::{
    self,
    boot::{BootInfo, BootModules, FramebufferInfo},
    clock, ThreadRunOutcome, ThreadSliceRunContext,
};
use crate::kernel::boot_phase::{
    boot_phase_detected, boot_phase_failed, boot_phase_online, boot_phase_skipped,
    boot_phase_start, BootPhase,
};
use crate::kernel::cpu::CpuCoreState;
use crate::kernel::device::{
    DeviceDescriptor, DeviceError as DriverError, DeviceId, DeviceKind, DeviceManager,
    MirageDeviceDescriptor,
};
use crate::kernel::exec::{CloneTaskRequest, SpawnTaskRequest};
use crate::kernel::fs::inode::InodeKind;
use crate::kernel::fs::{
    open_flags_from_libc, permissions_from_libc_mode, syscall_error_code_from_vfs, AccessMode,
    CDirEntry, CStat, ConsoleDescriptor, DescriptorFlags, DescriptorObject, DirEntry, EventFdId,
    Ext4Backend, FileDescriptionId, FileSystem, FileTable, FileTableError, FsCredentials, Path,
    PathError, PipeDirection, PipeEndpoint, PipeId, QfsFileSystem, SocketHandle, SsdUsbOptions,
    SuperBlock, VfsError, MAX_PATH_BYTES,
};
use crate::kernel::futex::{FutexKey, FutexTable, MAX_FUTEX_WAITERS};
use crate::kernel::ipc::{Message, MessagePayload, MessageQueue, MessageQueueError};
use crate::kernel::memory::MemoryProtection;
use crate::kernel::process::{
    ChildWaitSelector, ExecRequest, ExecServiceDaemon, ExecSignatureMetadata, ExecVectorMetadata,
    ExitStatus, ProcessControlBlock, ProcessFileTableError, ProcessGroupId, ProcessId, ProcessPath,
    ProcessPriority, ProcessState, SessionId, SignalAction, SignalMask, MAX_EXEC_ARGS,
    MAX_EXEC_ENVS, MAX_SUPPLEMENTARY_GROUPS, SIGCHLD, SIGKILL, SIGTERM,
};
use crate::kernel::services::network::{
    NetworkIpcRequest, NetworkOpcode, NetworkRecvmsgRequest, NetworkRequestHeader,
    NetworkSendmsgRequest, NetworkSockaddrRequest, NetworkSocketRequest,
};
use crate::kernel::services::registry::{
    ServiceId as RegistryServiceId, ServiceRegistry, ServiceRegistryError, MAX_DEVICE_CLAIMS,
    MAX_SERVICE_REGISTRATIONS,
};
use crate::kernel::syscall::{
    SyscallContext, SyscallErrorCode, SyscallNumber, MIRAGE_SYSCALL_ERROR_BIT,
};
use crate::kernel::thread::{
    CpuContext, PrivilegeMode, ThreadControlBlock, ThreadId, ThreadState, MAX_THREADS,
};
use crate::kernel::time::KERNEL_TIME;
use crate::kernel::timer::{TimerError, TimerManager, MAX_PROCESS_TIMERS, MAX_SLEEP_ENTRIES};
use crate::subkernel::{
    CapabilityId, CapabilityObject, CapabilityRight, CapabilityRights, Credentials, DeviceSecurity,
    IsolationError, SecurityClass, SecurityKernel,
};
use core::cmp::min;
use core::ptr::NonNull;
use mirage_mtss::{
    AddressSpaceId as MtssAddressSpaceId, CoreMtss, CoreMtssError, CoreTask, CoreTaskId,
    CoreThread, CpuId as MtssCpuId, Mtss, MtssConfig, MtssError, MtssThreadScheduleRecord,
    Priority as MtssPriority, ScheduleDecision, StackRange, TaskId as MtssTaskId,
    ThreadId as MtssThreadId, Timeslice as MtssTimeslice, UserProgramImage, UserThreadPreflight,
};

pub type KernelThreadScheduleRecord =
    MtssThreadScheduleRecord<ThreadId, ProcessId, ProcessPriority>;

pub const MAX_PROCESSES: usize = 64;
pub const MESSAGE_DEPTH: usize = 16;
// Keep enough logical device slots for early architecture drivers (serial, PS/2,
// optional USB/EC input, Limine module block media, AHCI SATA/ATAPI) plus
// core kernel service devices registered during BootInfoApplied. A full QEMU
// boot with one module-backed rootfs and ATAPI media can exceed twelve slots.
pub const MAX_DEVICES: usize = 24;
pub const MAX_OPEN_FILES: usize = syscall::MIRAGE_OPEN_MAX;
pub const MAX_KERNEL_PIPES: usize = 32;
pub const MAX_KERNEL_EVENTFDS: usize = 32;
const PIPE_BUFFER_BYTES: usize = 4096;

const AT_FDCWD: i32 = -100;
const SEEK_SET: u64 = 0;
const SEEK_CUR: u64 = 1;
const SEEK_END: u64 = 2;
const AT_REMOVEDIR: u64 = 0x200;
const AT_SYMLINK_FOLLOW: u64 = 0x400;
const RENAME_NOREPLACE: u64 = 1;
const F_DUPFD: u64 = 0;
const F_GETFD: u64 = 1;
const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const F_DUPFD_CLOEXEC: u64 = 1030;
const FD_CLOEXEC: u64 = 1;
const O_CLOEXEC_RAW: u64 = 0o02000000;
const O_NONBLOCK_RAW: u64 = 0o0004000;
const O_DIRECT_RAW: u64 = 0o0040000;
const PIPE2_SUPPORTED_FLAGS: u64 = O_CLOEXEC_RAW | O_NONBLOCK_RAW;
const EFD_SEMAPHORE: u64 = 1;
const EFD_CLOEXEC: u64 = O_CLOEXEC_RAW;
const EFD_NONBLOCK: u64 = O_NONBLOCK_RAW;
const EVENTFD_SUPPORTED_FLAGS: u64 = EFD_SEMAPHORE | EFD_CLOEXEC | EFD_NONBLOCK;
const POLLIN: i16 = 0x0001;
const POLLPRI: i16 = 0x0002;
const POLLOUT: i16 = 0x0004;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;
const FIONREAD: u64 = 0x541b;
const BLKSSZGET: u64 = 0x1268;
const BLKGETSIZE64: u64 = 0x80081272;
const MIRAGE_IOCTL_DEVICE_INFO: u64 = 0x4d01;
const FUTEX_WAIT: u64 = 0;
const FUTEX_WAKE: u64 = 1;
const FUTEX_PRIVATE_FLAG: u64 = 0x80;
const FUTEX_CMD_MASK: u64 = !(FUTEX_PRIVATE_FLAG);
const ARCH_SET_GS: u64 = 0x1001;
const ARCH_SET_FS: u64 = 0x1002;
const ARCH_GET_FS: u64 = 0x1003;
const ARCH_GET_GS: u64 = 0x1004;
const USER_CANONICAL_LIMIT: u64 = 0x0000_8000_0000_0000;

const DEFAULT_ROOT_FILESYSTEM: &[u8] = b"qfs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PipeObject {
    buffer: [u8; PIPE_BUFFER_BYTES],
    head: usize,
    len: usize,
    readers: u16,
    writers: u16,
}

impl PipeObject {
    const fn new() -> Self {
        Self {
            buffer: [0; PIPE_BUFFER_BYTES],
            head: 0,
            len: 0,
            readers: 1,
            writers: 1,
        }
    }

    const fn is_readable(self) -> bool {
        self.len > 0 || self.writers == 0
    }

    const fn is_writable(self) -> bool {
        self.readers > 0 && self.len < PIPE_BUFFER_BYTES
    }

    fn read(&mut self, out: &mut [u8]) -> usize {
        let count = min(out.len(), self.len);
        let mut idx = 0usize;
        while idx < count {
            out[idx] = self.buffer[self.head];
            self.head = (self.head + 1) % PIPE_BUFFER_BYTES;
            idx += 1;
        }
        self.len -= count;
        count
    }

    fn write(&mut self, data: &[u8]) -> usize {
        let count = min(data.len(), PIPE_BUFFER_BYTES - self.len);
        let mut idx = 0usize;
        while idx < count {
            let tail = (self.head + self.len) % PIPE_BUFFER_BYTES;
            self.buffer[tail] = data[idx];
            self.len += 1;
            idx += 1;
        }
        count
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EventFdObject {
    counter: u64,
    semaphore: bool,
}

impl EventFdObject {
    const fn new(counter: u64, semaphore: bool) -> Self {
        Self { counter, semaphore }
    }

    const fn is_readable(self) -> bool {
        self.counter > 0
    }

    const fn is_writable(self) -> bool {
        self.counter <= u64::MAX - 2
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MiragePollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

/// Native LP64 statvfs ABI, mirrored by libmirage/sys/statvfs.h.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MirageStatvfs {
    bsize: u64, frsize: u64, blocks: u64, bfree: u64, bavail: u64,
    files: u64, ffree: u64, favail: u64, fsid: u64, flag: u64, namemax: u64,
}
const _: () = assert!(core::mem::size_of::<MirageStatvfs>() == 88);

// Versioned extension; never write beyond the legacy 88-byte payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MirageStatvfsTyped {
    usage: MirageStatvfs,
    fs_type: u64,
    basetype: [u8; 16],
}
const _: () = assert!(core::mem::size_of::<MirageStatvfsTyped>() == 112);

const UTS_LEN: usize = mirage_abi::syscall::MIRAGE_HOST_NAME_MAX + 1;

const fn uts_field(text: &str) -> [u8; UTS_LEN] {
    let mut field = [0; UTS_LEN];
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < UTS_LEN - 1 {
        field[i] = bytes[i];
        i += 1;
    }
    field
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MirageUtsname {
    sysname: [u8; UTS_LEN],
    nodename: [u8; UTS_LEN],
    release: [u8; UTS_LEN],
    version: [u8; UTS_LEN],
    machine: [u8; UTS_LEN],
}
const _: () = assert!(core::mem::size_of::<MirageUtsname>() == 5 * UTS_LEN);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootMountSource {
    BuiltInBlockQfs,
    BootModuleQfs { index: u64 },
    BootModuleExt4 { index: u64 },
    DiscoveredBlockQfs,
    DiscoveredBlockExt4,
}

// Shared roots are allocated and reference-counted only after heap/device
// initialization. The early const root remains inline. The shared wrapper
// is constructed exclusively with the driver's explicit SMP-safe view.
#[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
pub(crate) struct SharedQfs(QfsFileSystem);
#[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
unsafe impl Send for SharedQfs{}
#[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
unsafe impl Sync for SharedQfs{}
#[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
impl SharedQfs{
    pub(crate) fn service_writeback(&self,now:u128){self.0.service_writeback(now);}
}

enum QfsRoot{
    Inline(QfsFileSystem),
    #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
    Shared(alloc::sync::Arc<SharedQfs>),
}
impl core::ops::Deref for QfsRoot{
    type Target=QfsFileSystem;
    fn deref(&self)->&QfsFileSystem{
        match self{
            Self::Inline(fs)=>fs,
            #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
            Self::Shared(fs)=>&fs.0,
        }
    }
}
impl QfsRoot{
    #[cfg(feature="qfs-writeback")]
    fn service_deferred(&self,now:u128){
        #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
        if let Self::Shared(fs)=self{
            // A pending job owns its own Arc. Never hold a borrow into
            // the movable Kernel across independent AP execution.
            if x86_64::qfs_background_inflight(){return;}
            if !fs.0.writeback_due(now){return;}
            if x86_64::submit_qfs_background(fs.clone(),now){return;}
        }
        self.service_writeback(now);
    }
}
enum RootFileSystem {
    Qfs(QfsRoot),
    Ext4(Ext4Backend<'static>),
}

impl RootFileSystem {
    pub const fn new() -> Self {
        Self::Qfs(QfsRoot::Inline(QfsFileSystem::new_on_block_device(
            false,
            crate::kernel::device::built_in_block_storage(),
        )))
    }

    fn mount_qfs(
        &mut self,
        read_only: bool,
        device: &'static dyn crate::kernel::device::BlockStorageDevice,
        device_id: u16,
    ) -> Result<(), VfsError> {
        #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
        {
            x86_64::finish_qfs_background();
            if !read_only{
                if let Some(view)=device.smp_view(){
                    // All accesses use this Sync view, not the original
                    // potentially BSP-only device object.
                    let mut next=QfsFileSystem::new_on_block_device(read_only,view);
                    next.set_device_id(device_id);
                    next.refresh_from_block_device()?;
                    *self=Self::Qfs(QfsRoot::Shared(alloc::sync::Arc::new(SharedQfs(next))));
                    return Ok(());
                }
            }
        }
        let mut next = QfsFileSystem::new_on_block_device(read_only, device);
        next.set_device_id(device_id);
        next.refresh_from_block_device()?;
        *self = Self::Qfs(QfsRoot::Inline(next));
        Ok(())
    }

    fn mount_ext4(
        &mut self,
        device: &'static dyn crate::kernel::device::BlockStorageDevice,
    ) -> Result<(), VfsError> {
        #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
        x86_64::finish_qfs_background();
        boot_phase_start(BootPhase::Ext4);
        let mut superblock = [0u8; 1024];
        if let Err(error) = read_ext4_superblock(device, &mut superblock) {
            boot_phase_skipped(BootPhase::Ext4, "superblock unavailable");
            return Err(error);
        }
        let backend =
            match Ext4Backend::mount(device, &superblock, SsdUsbOptions::flash_friendly(8)) {
                Ok(backend) => backend,
                Err(crate::kernel::fs::Ext4Error::BadMagic) => {
                    boot_phase_skipped(BootPhase::Ext4, "no ext4 superblock");
                    return Err(VfsError::InvalidSuperblock);
                }
                Err(_) => {
                    boot_phase_failed(BootPhase::Ext4, "mount failed");
                    return Err(VfsError::Unsupported);
                }
            };
        boot_phase_detected(BootPhase::Ext4);
        *self = Self::Ext4(backend);
        boot_phase_online(BootPhase::Ext4);
        Ok(())
    }
}

impl FileSystem for RootFileSystem {
    fn root_inode(&self) -> crate::kernel::fs::InodeId {
        match self {
            Self::Qfs(fs) => fs.root_inode(),
            Self::Ext4(fs) => fs.root_inode(),
        }
    }
    fn super_block(&self) -> SuperBlock {
        match self {
            Self::Qfs(fs) => fs.super_block(),
            Self::Ext4(fs) => fs.super_block(),
        }
    }
    fn lookup(&self, path: Path<'_>) -> Result<crate::kernel::fs::InodeMetadata, VfsError> {
        if fs::procfs::contains(path.as_str()) { return fs::procfs::lookup(path); }
        match self {
            Self::Qfs(fs) => fs.lookup(path),
            Self::Ext4(fs) => fs.lookup(path),
        }
    }
    fn open(
        &self,
        path: Path<'_>,
        flags: crate::kernel::fs::OpenFlags,
        credentials: FsCredentials,
    ) -> Result<crate::kernel::fs::File, VfsError> {
        if fs::procfs::contains(path.as_str()) { return fs::procfs::open(path, flags); }
        match self {
            Self::Qfs(fs) => fs.open(path, flags, credentials),
            Self::Ext4(fs) => fs.open(path, flags, credentials),
        }
    }
    fn open_with_mode(&self,path: Path<'_>,flags: fs::OpenFlags,mode: fs::Permissions,credentials: FsCredentials) -> Result<fs::File,VfsError> {
        if fs::procfs::contains(path.as_str()) { return fs::procfs::open(path, flags); }
        match self {
            Self::Qfs(fs)=>fs.open_with_mode(path,flags,mode,credentials),
            Self::Ext4(fs)=>fs.open_with_mode(path,flags,mode,credentials),
        }
    }
    fn close(&self, file: crate::kernel::fs::File) -> Result<(), VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Ok(()); }
        match self {
            Self::Qfs(fs) => fs.close(file),
            Self::Ext4(fs) => fs.close(file),
        }
    }
    fn write(&self, file: &mut fs::File, data: &[u8]) -> Result<usize, VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.write(file, data),
            Self::Ext4(fs) => fs.write(file, data),
        }
    }
    fn pread(
        &self,
        file: &crate::kernel::fs::File,
        buffer: &mut [u8],
        offset: u64,
    ) -> Result<usize, VfsError> {
        if let Some(node) = fs::procfs::Node::from_inode(file.inode()) { return Err(if node.is_dir() { VfsError::IsDirectory } else { VfsError::Unsupported }); }
        match self {
            Self::Qfs(fs) => fs.pread(file, buffer, offset),
            Self::Ext4(fs) => fs.pread(file, buffer, offset),
        }
    }
    fn pwrite(
        &self,
        file: &crate::kernel::fs::File,
        data: &[u8],
        offset: u64,
    ) -> Result<usize, VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.pwrite(file, data, offset),
            Self::Ext4(fs) => fs.pwrite(file, data, offset),
        }
    }
    fn mkdir(
        &self,
        path: Path<'_>,
        mode: crate::kernel::fs::Permissions,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.mkdir(path, mode, credentials),
            Self::Ext4(fs) => fs.mkdir(path, mode, credentials),
        }
    }
    fn rmdir(&self, path: Path<'_>, credentials: FsCredentials) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.rmdir(path, credentials),
            Self::Ext4(fs) => fs.rmdir(path, credentials),
        }
    }
    fn unlink(&self, path: Path<'_>, credentials: FsCredentials) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.unlink(path, credentials),
            Self::Ext4(fs) => fs.unlink(path, credentials),
        }
    }
    fn rename(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(old_path.as_str()) || fs::procfs::contains(new_path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.rename(old_path, new_path, credentials),
            Self::Ext4(fs) => fs.rename(old_path, new_path, credentials),
        }
    }
    fn link(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(old_path.as_str()) || fs::procfs::contains(new_path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.link(old_path, new_path, credentials),
            Self::Ext4(fs) => fs.link(old_path, new_path, credentials),
        }
    }
    fn symlink(
        &self,
        target: &str,
        link_path: Path<'_>,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(link_path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.symlink(target, link_path, credentials),
            Self::Ext4(fs) => fs.symlink(target, link_path, credentials),
        }
    }
    fn readlink(&self, path: Path<'_>, buffer: &mut [u8]) -> Result<usize, VfsError> {
        if fs::procfs::contains(path.as_str()) { fs::procfs::lookup(path)?; return Err(VfsError::InvalidArgument); }
        match self {
            Self::Qfs(fs) => fs.readlink(path, buffer),
            Self::Ext4(fs) => fs.readlink(path, buffer),
        }
    }
    fn stat(&self, path: Path<'_>) -> Result<crate::kernel::fs::Stat, VfsError> {
        if fs::procfs::contains(path.as_str()) { return fs::procfs::lookup(path).map(fs::Stat::from_metadata); }
        match self {
            Self::Qfs(fs) => fs.stat(path),
            Self::Ext4(fs) => fs.stat(path),
        }
    }
    fn fstat(&self, file: &crate::kernel::fs::File) -> Result<crate::kernel::fs::Stat, VfsError> {
        if let Some(node) = fs::procfs::Node::from_inode(file.inode()) { return Ok(fs::Stat::from_metadata(node.metadata())); }
        match self {
            Self::Qfs(fs) => fs.fstat(file),
            Self::Ext4(fs) => fs.fstat(file),
        }
    }
    fn lookup_inode(
        &self,
        inode: crate::kernel::fs::InodeId,
    ) -> Result<crate::kernel::fs::InodeMetadata, VfsError> {
        if let Some(node) = fs::procfs::Node::from_inode(inode) { return Ok(node.metadata()); }
        match self {
            Self::Qfs(fs) => fs.lookup_inode(inode),
            Self::Ext4(fs) => fs.lookup_inode(inode),
        }
    }
    fn chmod(&self, path: Path<'_>, mode: u16, credentials: FsCredentials) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.chmod(path, mode, credentials),
            Self::Ext4(fs) => fs.chmod(path, mode, credentials),
        }
    }
    fn fchmod(&self, file: &crate::kernel::fs::File, mode: u16, credentials: FsCredentials) -> Result<(), VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.fchmod(file, mode, credentials),
            Self::Ext4(fs) => fs.fchmod(file, mode, credentials),
        }
    }
    fn fchown(
        &self,
        file: &crate::kernel::fs::File,
        uid: u16,
        gid: u16,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.fchown(file, uid, gid, credentials),
            Self::Ext4(fs) => fs.fchown(file, uid, gid, credentials),
        }
    }

    fn chown(
        &self,
        path: Path<'_>,
        uid: u16,
        gid: u16,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.chown(path, uid, gid, credentials),
            Self::Ext4(fs) => fs.chown(path, uid, gid, credentials),
        }
    }
    fn truncate(
        &self,
        path: Path<'_>,
        size: u64,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::contains(path.as_str()) { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.truncate(path, size, credentials),
            Self::Ext4(fs) => fs.truncate(path, size, credentials),
        }
    }
    fn ftruncate(
        &self,
        file: &crate::kernel::fs::File,
        size: u64,
        credentials: FsCredentials,
    ) -> Result<(), VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Err(VfsError::ReadOnly); }
        match self {
            Self::Qfs(fs) => fs.ftruncate(file, size, credentials),
            Self::Ext4(fs) => fs.ftruncate(file, size, credentials),
        }
    }
    fn fsync(&self, file: &crate::kernel::fs::File) -> Result<(), VfsError> {
        if fs::procfs::Node::from_inode(file.inode()).is_some() { return Ok(()); }
        match self {
            Self::Qfs(fs) => fs.fsync(file),
            Self::Ext4(fs) => fs.fsync(file),
        }
    }
    fn readdir(
        &self,
        path: Path<'_>,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, VfsError> {
        if fs::procfs::contains(path.as_str()) { return fs::procfs::lookup(path).and_then(|meta| self.readdir_inode(meta.id, offset, entries)); }
        if path.as_str() == "/" { return self.readdir_inode(self.root_inode(), offset, entries); }
        match self {
            Self::Qfs(fs) => fs.readdir(path, offset, entries),
            Self::Ext4(fs) => fs.readdir(path, offset, entries),
        }
    }
    fn readdir_inode(
        &self,
        inode: crate::kernel::fs::InodeId,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, VfsError> {
        if let Some(node) = fs::procfs::Node::from_inode(inode) { return fs::procfs::readdir(node, offset, entries); }
        if inode == self.root_inode() {
            return fs::procfs::root_readdir(offset, entries, |raw, entry| match self {
                Self::Qfs(fs) => fs.readdir_inode(inode, raw, entry),
                Self::Ext4(fs) => fs.readdir_inode(inode, raw, entry),
            });
        }
        match self {
            Self::Qfs(fs) => fs.readdir_inode(inode, offset, entries),
            Self::Ext4(fs) => fs.readdir_inode(inode, offset, entries),
        }
    }
}

#[derive(Clone, Copy)]
struct BootModuleBlockState {
    base: *const u8,
    size: usize,
}

unsafe impl Send for BootModuleBlockState {}

struct BootModuleBlockDevice {
    state: crate::kernel::sync::SpinLock<BootModuleBlockState>,
}

impl BootModuleBlockDevice {
    const fn new() -> Self {
        Self {
            state: crate::kernel::sync::SpinLock::new(BootModuleBlockState {
                base: core::ptr::null(),
                size: 0,
            }),
        }
    }

    fn configure(&self, base: *const u8, size: usize) {
        *self.state.lock() = BootModuleBlockState { base, size };
    }
}

impl crate::kernel::device::BlockStorageDevice for BootModuleBlockDevice {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        (self.state.lock().size / 512) as u64
    }
    fn read_sectors(
        &self,
        first_sector: u64,
        buffer: &mut [u8],
    ) -> Result<usize, crate::kernel::device::DeviceError> {
        if buffer.len() % 512 != 0 {
            return Err(crate::kernel::device::DeviceError::BufferTooSmall);
        }
        let state = self.state.lock();
        let start = (first_sector as usize)
            .checked_mul(512)
            .ok_or(crate::kernel::device::DeviceError::Unsupported)?;
        let end = start
            .checked_add(buffer.len())
            .ok_or(crate::kernel::device::DeviceError::Unsupported)?;
        if state.base.is_null() || end > state.size {
            return Err(crate::kernel::device::DeviceError::BufferTooSmall);
        }
        let src = unsafe { core::slice::from_raw_parts(state.base.add(start), buffer.len()) };
        buffer.copy_from_slice(src);
        Ok(buffer.len())
    }
    fn write_sectors(
        &self,
        _first_sector: u64,
        _data: &[u8],
    ) -> Result<usize, crate::kernel::device::DeviceError> {
        Err(crate::kernel::device::DeviceError::Unsupported)
    }
    fn flush(&self) -> Result<(), crate::kernel::device::DeviceError> {
        Ok(())
    }
    fn discard(
        &self,
        _first_sector: u64,
        _sector_count: u64,
    ) -> Result<(), crate::kernel::device::DeviceError> {
        Err(crate::kernel::device::DeviceError::Unsupported)
    }
}

static BOOT_MODULE_BLOCK_DEVICE: BootModuleBlockDevice = BootModuleBlockDevice::new();

fn read_ext4_superblock(
    device: &'static dyn crate::kernel::device::BlockStorageDevice,
    out: &mut [u8; 1024],
) -> Result<(), VfsError> {
    let sector_size = device.sector_size();
    if sector_size == 0 || sector_size > out.len() || 1024 % sector_size != 0 {
        return Err(VfsError::Unsupported);
    }
    let first_sector = (1024 / sector_size) as u64;
    let sectors = out.len() / sector_size;
    device
        .read_sectors(first_sector, &mut out[..sectors * sector_size])
        .map_err(|_| VfsError::Unsupported)?;
    Ok(())
}

// A component boundary matters: /build-other is not inside /build.
fn path_within_root(path:&str, root:&str)->bool {
    path.starts_with('/') && (root=="/" || path==root ||
        path.strip_prefix(root).is_some_and(|suffix|suffix.starts_with('/')))
}

struct KernelPathBuf {
    bytes: [u8; MAX_PATH_BYTES],
    len: usize,
}

impl KernelPathBuf {
    fn from_str(raw: &str) -> KernelResult<Self> {
        let mut bytes = [0u8; MAX_PATH_BYTES];
        if raw.is_empty() || raw.len() > MAX_PATH_BYTES {
            return Err(KernelError::Filesystem(VfsError::InvalidPath(
                PathError::TooLong,
            )));
        }
        bytes[..raw.len()].copy_from_slice(raw.as_bytes());
        Ok(Self {
            bytes,
            len: raw.len(),
        })
    }

    fn as_str(&self) -> &str {
        unsafe { core::str::from_utf8_unchecked(&self.bytes[..self.len]) }
    }

    fn as_path(&self) -> KernelResult<Path<'_>> {
        Path::new(self.as_str()).map_err(map_path_error)
    }

    fn push_component(&mut self, component: &str) -> KernelResult<()> {
        if component.is_empty() || component == "." {
            return Ok(());
        }
        if component == ".." {
            while self.len > 1 && self.bytes[self.len - 1] == b'/' {
                self.len -= 1;
            }
            while self.len > 1 && self.bytes[self.len - 1] != b'/' {
                self.len -= 1;
            }
            if self.len > 1 {
                self.len -= 1;
            }
            return Ok(());
        }
        if component.len() > crate::kernel::fs::MAX_COMPONENT_BYTES {
            return Err(KernelError::Filesystem(VfsError::NameTooLong));
        }
        let extra = if self.len == 1 {
            component.len()
        } else {
            component.len() + 1
        };
        if self.len + extra > MAX_PATH_BYTES {
            return Err(KernelError::Filesystem(VfsError::InvalidPath(
                PathError::TooLong,
            )));
        }
        if self.len != 1 {
            self.bytes[self.len] = b'/';
            self.len += 1;
        }
        self.bytes[self.len..self.len + component.len()].copy_from_slice(component.as_bytes());
        self.len += component.len();
        Ok(())
    }
}

fn is_supported_root_filesystem(filesystem_type: &[u8]) -> bool {
    matches!(filesystem_type, b"qfs" | b"ext4" | b"ssd_usb" | b"ssd-usb")
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageTimespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MirageItimerspec {
    pub it_interval: MirageTimespec,
    pub it_value: MirageTimespec,
}

#[derive(Debug, Clone, Copy)]
pub enum KernelError {
    ProcessTableFull,
    SchedulerFull,
    UnknownProcess,
    UnknownThread,
    ThreadTableFull,
    MessageQueueFull,
    MessageQueueEmpty,
    SecurityViolation(IsolationError),
    IsolationFault(IsolationError),
    DeviceNotFound,
    DeviceFault(DriverError),
    InvalidSyscall,
    InvalidArgument,
    InvalidPointer,
    AllocationFailed,
    FileTableFull,
    Filesystem(VfsError),
    TimedOut,
    BrokenPipe,
    Interrupted,
    Loader(crate::kernel::userspace::LoadError),
}

pub type KernelResult<T> = core::result::Result<T, KernelError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MtssReadiness {
    Offline,
    CoreReady,
    SchedulerReady,
    Degraded { reason: &'static str },
    Online,
    Failed { reason: &'static str },
}

/// Evidence from the current runtime generation, not feature flags.
/// Coverage is over admitted executor CPUs, not merely CPUID-detected CPUs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtssHardwareStatus {
    pub initialized: bool,
    pub reference_irqs: u64,
    pub scheduler_ticks: u64,
    pub user_preemptions: u64,
    pub online_cpus: usize,
    pub preempted_cpus: usize,
}

impl MtssHardwareStatus {
    pub const fn timer_ready(&self) -> bool {
        self.initialized && self.reference_irqs != 0 && self.scheduler_ticks != 0
    }
    pub const fn preemption_ready(&self) -> bool {
        self.timer_ready() && self.user_preemptions != 0 && self.preempted_cpus != 0
    }
    pub const fn all_executors_observed(&self) -> bool {
        self.preemption_ready() && self.online_cpus != 0 && self.preempted_cpus == self.online_cpus
    }
    pub const fn state(&self) -> &'static str {
        if !self.initialized { "offline" }
        else if !self.timer_ready() { "waiting_reference_timer" }
        else if !self.preemption_ready() { "waiting_ring3_preemption" }
        else if self.all_executors_observed() { "hardware_preemptive_all_executors_observed" }
        else { "hardware_preemptive_partial_coverage" }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MtssInitReport {
    pub core_ready: bool,
    pub scheduler_ready: bool,
    pub timer_ready: bool,
    pub preemption_ready: bool,
    pub idle_ready: bool,
    pub api_ready: bool,
}

impl MtssInitReport {
    pub const fn readiness(&self) -> MtssReadiness {
        if !self.core_ready {
            return MtssReadiness::Offline;
        }
        if !self.scheduler_ready {
            return MtssReadiness::CoreReady;
        }
        if !self.idle_ready {
            return MtssReadiness::Failed {
                reason: "idle task unavailable",
            };
        }
        if !self.api_ready {
            return MtssReadiness::Failed {
                reason: "MTSS API unavailable",
            };
        }
        if !self.timer_ready {
            return MtssReadiness::Degraded {
                reason: "timer backend pending",
            };
        }
        if !self.preemption_ready {
            return MtssReadiness::Degraded {
                reason: "preemption backend pending",
            };
        }
        MtssReadiness::Online
    }

    pub const fn core_ready(&self) -> bool {
        self.core_ready
    }

    pub const fn scheduler_ready(&self) -> bool {
        self.core_ready && self.scheduler_ready
    }

    pub const fn can_create_tasks(&self) -> bool {
        self.core_ready && self.api_ready
    }

    pub const fn can_mark_runnable(&self) -> bool {
        self.core_ready && self.scheduler_ready && self.idle_ready && self.api_ready
    }

    pub const fn can_cooperative_schedule(&self) -> bool {
        self.core_ready && self.scheduler_ready && self.idle_ready && self.api_ready
    }

    pub const fn preemption_ready(&self) -> bool {
        self.core_ready
            && self.scheduler_ready
            && self.timer_ready
            && self.preemption_ready
            && self.idle_ready
            && self.api_ready
    }

    pub const fn is_fully_online(&self) -> bool {
        self.preemption_ready()
    }

    pub const fn pid1_handoff_allowed(&self, require_preemption_for_userspace: bool) -> bool {
        self.pid1_handoff_blocker(require_preemption_for_userspace)
            .is_none()
    }

    pub const fn pid1_handoff_blocker(
        &self,
        require_preemption_for_userspace: bool,
    ) -> Option<&'static str> {
        if !self.core_ready {
            return Some("MTSS core not ready");
        }
        if !self.scheduler_ready {
            return Some("MTSS scheduler not ready");
        }
        if !self.idle_ready {
            return Some("idle task unavailable");
        }
        if !self.api_ready {
            return Some("MTSS task API unavailable");
        }
        if require_preemption_for_userspace && !self.preemption_ready() {
            return Some("policy requires timer/preemption before userspace");
        }
        None
    }

    pub const fn required_components_ready(&self) -> bool {
        self.is_fully_online()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessExitReport {
    pub pid: ProcessId,
    pub status: ExitStatus,
}

const EMPTY_DEVICE_DESCRIPTOR: DeviceDescriptor = DeviceDescriptor::new(
    DeviceId::new(0),
    DeviceKind::SerialConsole,
    "",
    DeviceSecurity::new(SecurityClass::Public, false),
);

// A bounded active-wait index, not a second source of thread ownership.
// TCB wait records remain authoritative. Stale slots are lazily discarded
// when a thread exits or its slot is reused; registration sets the bit again.
#[derive(Clone,Copy)]
struct WaitSlots{bits:[u64;(MAX_THREADS+63)/64]}
impl WaitSlots{
    const fn new()->Self{Self{bits:[0;(MAX_THREADS+63)/64]}}
    fn insert(&mut self,i:usize){self.bits[i/64]|=1u64<<(i%64);}
    fn remove(&mut self,i:usize){self.bits[i/64]&=!(1u64<<(i%64));}
    fn count(&self)->usize{self.bits.iter().map(|v|v.count_ones() as usize).sum()}
    fn pop_first(&mut self)->Option<usize>{
        for (word,bits) in self.bits.iter_mut().enumerate(){
            if *bits==0{continue;}
            let bit=bits.trailing_zeros() as usize;
            *bits&=*bits-1;
            return Some(word*64+bit);
        }
        None
    }
}

pub struct Kernel<const MAX_PROC: usize, const MSG_DEPTH: usize> {
    process_table: [Option<ProcessControlBlock<MAX_OPEN_FILES>>; MAX_PROC],
    ipc_queues: [MessageQueue<MSG_DEPTH>; MAX_PROC],
    mtss_scheduler: Mtss<MAX_PROCESSES, MAX_THREADS, MAX_THREADS, MAX_THREADS>,
    mtss_core: CoreMtss<MAX_PROCESSES, MAX_THREADS, MAX_THREADS>,
    mtss_initialized: bool,
    mtss_ticks: u64,
    mtss_reference_baseline: u64,
    mtss_batch_compute_streak: u8,
    mtss_batch_window_limit: u64,
    mtss_batch_admission_ns: u64,
    mtss_batch_execution_ns: u64,
    mtss_batch_completion_ns: u64,
    mtss_preempt_baseline: [u64; cpu::MAX_CORES],
    pending_mtss_decision: Option<KernelThreadScheduleRecord>,
    security: SecurityKernel<MAX_PROC>,
    devices: DeviceManager<MAX_DEVICES>,
    service_registry: ServiceRegistry<MAX_SERVICE_REGISTRATIONS, MAX_DEVICE_CLAIMS>,
    root_fs: RootFileSystem,
    hostname: [u8; UTS_LEN],
    boot_runtime_image: Option<crate::kernel::boot_runtime::BootRuntimeRamFs>,
    terminal_owner: Option<ProcessId>,
    terminal_foreground: Option<ProcessId>,
    terminal_job_group: Option<ProcessGroupId>,
    terminal_controller: Option<ProcessId>,
    terminal_line: tty_line::TerminalLine,
    terminal_input_epoch:u64,
    io_wait_slots:WaitSlots,
    #[cfg(feature="qfs-mtss-workers")]
    storage_wait_slots:WaitSlots,
    boot_dispatcher_pid: Option<ProcessId>,
    boot_m1_pid: Option<ProcessId>,
    pid1_syscall_seen: bool,
    runtime_restart_requested: bool,
    runtime_power_action: u64,
    runtime_generation: u64,
    open_files: FileTable<MAX_OPEN_FILES>,
    core_states: [CpuCoreState; cpu::MAX_CORES],
    thread_table: [Option<ThreadControlBlock>; MAX_THREADS],
    timers: TimerManager<MAX_SLEEP_ENTRIES, MAX_PROCESS_TIMERS>,
    pipes: [Option<PipeObject>; MAX_KERNEL_PIPES],
    eventfds: [Option<EventFdObject>; MAX_KERNEL_EVENTFDS],
    local_sockets: local_socket::LocalSockets,
    futexes: FutexTable<MAX_FUTEX_WAITERS>,
    next_pid: u64,
    next_thread: u64,
    message_sequence: u64,
    next_socket_handle: u64,
}

impl<const MAX_PROC: usize, const MSG_DEPTH: usize> Kernel<MAX_PROC, MSG_DEPTH> {
    const THREAD_CAPACITY: usize = MAX_THREADS;

    const fn schedule_record(
        thread: ThreadId,
        process: ProcessId,
        priority: ProcessPriority,
    ) -> KernelThreadScheduleRecord {
        MtssThreadScheduleRecord::new(thread, process, priority, priority.time_slice())
    }

    const fn new_mtss_scheduler() -> Mtss<MAX_PROCESSES, MAX_THREADS, MAX_THREADS, MAX_THREADS> {
        Mtss::new(
            MtssConfig::new(MtssCpuId::new(0)).with_default_timeslice(MtssTimeslice::from_ticks(4)),
        )
    }

    const fn mtss_task_id(pid: ProcessId) -> MtssTaskId {
        MtssTaskId::new(pid.raw())
    }

    const fn mtss_thread_id(thread: ThreadId) -> MtssThreadId {
        MtssThreadId::new(thread.raw())
    }

    const fn mtss_priority(priority: ProcessPriority) -> MtssPriority {
        match priority {
            ProcessPriority::Critical => MtssPriority::CRITICAL,
            ProcessPriority::High => MtssPriority::HIGH,
            ProcessPriority::Normal => MtssPriority::NORMAL,
            ProcessPriority::Low => MtssPriority::LOW,
        }
    }

    fn schedule_record_from_mtss(
        &self,
        decision: ScheduleDecision,
    ) -> Option<KernelThreadScheduleRecord> {
        let thread = ThreadId::new(decision.next.raw());
        let index = self.locate_thread(thread).ok()?;
        let tcb = self.thread_table[index]?;
        if self.process_table[self.locate_process(tcb.process).ok()?].is_some_and(|p|p.job_stopped){return None;}
        Some(Self::schedule_record(tcb.id, tcb.process, tcb.priority))
    }

    pub(super) fn mtss_create_task(
        &mut self,
        pid: ProcessId,
        parent: Option<ProcessId>,
        address_space_root: u64,
        priority: ProcessPriority,
    ) -> KernelResult<()> {
        self.mtss_scheduler
            .create_task(
                Self::mtss_task_id(pid),
                parent.map(Self::mtss_task_id),
                MtssAddressSpaceId::new(if address_space_root == 0 {
                    pid.raw()
                } else {
                    address_space_root
                }),
                Self::mtss_priority(priority),
            )
            .map(|_| ())
            .map_err(map_mtss_error)
    }

    pub(super) fn mtss_create_thread(
        &mut self,
        pid: ProcessId,
        thread: ThreadId,
        priority: ProcessPriority,
    ) -> KernelResult<()> {
        self.mtss_scheduler
            .create_thread(
                Self::mtss_task_id(pid),
                Self::mtss_thread_id(thread),
                Self::mtss_priority(priority),
            )
            .map(|_| ())
            .map_err(map_mtss_error)
    }

    pub(super) fn mtss_enqueue_thread(&mut self, thread: ThreadId) -> KernelResult<()> {
        self.mtss_scheduler
            .enqueue_thread(Self::mtss_thread_id(thread))
            .map_err(map_mtss_error)
    }

    fn mtss_mark_process_running(&mut self, pid: ProcessId) -> KernelResult<()> {
        match self
            .mtss_scheduler
            .mark_task_running(Self::mtss_task_id(pid))
        {
            Ok(()) | Err(MtssError::InvalidTask) => Ok(()),
            Err(err) => Err(map_mtss_error(err)),
        }
    }

    fn mtss_mark_process_ready(&mut self, pid: ProcessId) -> KernelResult<()> {
        match self.mtss_scheduler.mark_task_ready(Self::mtss_task_id(pid)) {
            Ok(()) | Err(MtssError::InvalidTask) => Ok(()),
            Err(err) => Err(map_mtss_error(err)),
        }
    }

    fn mtss_block_process(&mut self, pid: ProcessId) -> KernelResult<()> {
        match self.mtss_scheduler.block_task(Self::mtss_task_id(pid)) {
            Ok(()) | Err(MtssError::InvalidTask) => Ok(()),
            Err(err) => Err(map_mtss_error(err)),
        }
    }

    fn set_process_ready_via_mtss(&mut self, pid: ProcessId, index: usize) -> KernelResult<()> {
        if self.process_table[index].is_some_and(|p| p.job_stopped) {return Ok(());}
        self.mtss_mark_process_ready(pid)?;
        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.state = ProcessState::Ready;
        }
        Ok(())
    }

    fn set_process_running_via_mtss(&mut self, pid: ProcessId, index: usize) -> KernelResult<()> {
        self.mtss_mark_process_running(pid)?;
        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.state = ProcessState::Running;
        }
        Ok(())
    }

    fn set_process_blocked_via_mtss(&mut self, pid: ProcessId, index: usize) -> KernelResult<()> {
        self.mtss_block_process(pid)?;
        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.state = ProcessState::Blocked;
        }
        Ok(())
    }

    pub const fn new() -> Self {
        Self {
            process_table: [None; MAX_PROC],
            ipc_queues: [MessageQueue::new(); MAX_PROC],
            mtss_scheduler: Self::new_mtss_scheduler(),
            mtss_core: CoreMtss::new(),
            mtss_initialized: false,
            mtss_ticks: 0,
            mtss_reference_baseline: 0,
            mtss_batch_compute_streak: 0,
            mtss_batch_window_limit: 1,
            mtss_batch_admission_ns: 0,
            mtss_batch_execution_ns: 0,
            mtss_batch_completion_ns: 0,
            mtss_preempt_baseline: [0; cpu::MAX_CORES],
            pending_mtss_decision: None,
            security: SecurityKernel::new(),
            devices: DeviceManager::new(),
            service_registry: ServiceRegistry::new(),
            root_fs: RootFileSystem::new(),
            hostname: uts_field("mirage"),
            boot_runtime_image: None,
            terminal_owner: None,
            terminal_foreground: None,
            terminal_job_group: None,
            terminal_controller: None,
            terminal_line: tty_line::TerminalLine::new(),
            terminal_input_epoch:0,
            io_wait_slots:WaitSlots::new(),
            #[cfg(feature="qfs-mtss-workers")]
            storage_wait_slots:WaitSlots::new(),
            boot_dispatcher_pid: None,
            boot_m1_pid: None,
            pid1_syscall_seen: false,
            runtime_restart_requested: false,
            runtime_power_action: 0,
            runtime_generation: 0,
            open_files: FileTable::new(),
            core_states: [CpuCoreState::new(); cpu::MAX_CORES],
            thread_table: [None; MAX_THREADS],
            timers: TimerManager::new(),
            pipes: [None; MAX_KERNEL_PIPES],
            eventfds: [None; MAX_KERNEL_EVENTFDS],
            local_sockets: local_socket::LocalSockets::new(),
            futexes: FutexTable::new(),
            next_pid: 1,
            next_thread: 1,
            message_sequence: 0,
            next_socket_handle: 1,
        }
    }

    pub fn bootstrap(&mut self) {
        self.bootstrap_with_framebuffer(None);
    }

    pub fn bootstrap_with_framebuffer(&mut self, framebuffer: Option<FramebufferInfo>) {
        let _ = self.bootstrap_with_boot_info_and_framebuffer(None, framebuffer);
    }

    pub fn bootstrap_with_boot_info(&mut self, boot_info: &BootInfo) -> KernelResult<()> {
        self.bootstrap_with_boot_info_and_framebuffer(Some(boot_info), boot_info.framebuffer)
    }

    fn bootstrap_with_boot_info_and_framebuffer(
        &mut self,
        boot_info: Option<&BootInfo>,
        framebuffer: Option<FramebufferInfo>,
    ) -> KernelResult<()> {
        self.mtss_scheduler = Self::new_mtss_scheduler();
        self.mtss_core = CoreMtss::new();
        self.mtss_initialized = false;
        self.mtss_ticks = 0;
        self.pending_mtss_decision = None;
        self.hostname = uts_field("mirage");
        self.security.reset();
        self.devices.reset();
        self.boot_runtime_image = None;
        self.boot_dispatcher_pid = None;
        self.boot_m1_pid = None;
        self.pid1_syscall_seen = false;
        self.runtime_restart_requested = false;
        self.runtime_power_action = 0;
        self.runtime_generation = 0;
        self.service_registry.reset();
        self.open_files.clear();
        self.timers.reset();
        self.io_wait_slots=WaitSlots::new();
        #[cfg(feature="qfs-mtss-workers")]
        {self.storage_wait_slots=WaitSlots::new();}
        self.pipes = [None; MAX_KERNEL_PIPES];
        self.eventfds = [None; MAX_KERNEL_EVENTFDS];
        self.local_sockets=local_socket::LocalSockets::new();
        self.futexes.reset();
        self.next_pid = 1;
        self.next_thread = 1;
        self.message_sequence = 0;
        self.next_socket_handle = 1;
        #[cfg(all(feature="hw-mtss-clock",target_os="none",not(feature="emergency-boot"),not(test)))]
        if let Some(info)=boot_info{x86_64::clock::prepare_hpet(info);}
        KERNEL_TIME.init(clock::DEFAULT_FREQUENCY_HZ);
        #[cfg(all(feature="hw-mtss-kthreads",target_os="none",not(feature="emergency-boot"),not(test)))]
        x86_64::kthreads::boot_probe();

        let mut idx = 0;
        while idx < MAX_PROC {
            self.process_table[idx] = None;
            self.ipc_queues[idx].clear();
            idx += 1;
        }

        idx = 0;
        while idx < Self::THREAD_CAPACITY {
            self.thread_table[idx] = None;
            idx += 1;
        }

        idx = 0;
        while idx < cpu::MAX_CORES {
            self.core_states[idx] = CpuCoreState::new();
            idx += 1;
        }
        idx = 0;
        while idx < cpu::MAX_CORES {
            self.core_states[idx].set_kernel_stack_top(x86_64::kernel_stack_top(idx));
            idx += 1;
        }
        if cpu::MAX_CORES > 0 {
            self.core_states[0].online();
        }

        let device_install_result = if let Some(boot_info) = boot_info {
            self.devices
                .install_core_devices_with_boot_info(Some(boot_info))
        } else {
            self.devices
                .install_core_devices_with_framebuffer(framebuffer)
        };
        match device_install_result {
            Ok(()) => crate::arch::x86_64::uart16550::early_print(format_args!(
                "[bootdiag] kernel bootstrap core device install completed\n"
            )),
            Err(error) if error.is_fatal_during_boot_info_applied() => {
                crate::arch::x86_64::uart16550::early_print(format_args!(
                    "[bootdiag] kernel bootstrap core device install FATAL DeviceError::{:?}; stopping BootInfoApplied\n",
                    error
                ));
                return Err(KernelError::DeviceFault(error));
            }
            Err(error) => {
                crate::arch::x86_64::uart16550::early_print(format_args!(
                    "[bootdiag] kernel bootstrap core device install DEGRADED DeviceError::{:?}; PID1 handoff remains eligible if required dependencies are ready\n",
                    error
                ));
            }
        }
        Ok(())
    }

    /// Request a same-image kernel runtime restart. Never re-enter the
    /// bootstrap, reset live page tables, or clear static hardware state.
    fn syscall_kernel_restart(&mut self,context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        // Explicit confirmation protects against accidental ABI invocation.
        let action=context.arg(1);
        let check=context.arg(2);
        if context.arg(0)!=0x4d49524147455253 || action>2 || check>1 ||
            (3..6).any(|i|context.arg(i)!=0) || (action==0 && check!=0){
            return Err(KernelError::InvalidArgument);
        }
        if action!=0{
            let plan=x86_64::acpi::power_plan(action)
                .filter(|plan|x86_64::acpi::power_preflight(*plan))
                .ok_or(KernelError::Filesystem(VfsError::Unsupported))?;
            let _=plan;
            if check==1{return Ok(0);}
        }
        self.request_runtime_restart()?;
        self.runtime_power_action=action;
        Ok(0)
    }

    fn runtime_restart_image(&self)->KernelResult<&'static [u8]>{
        use crate::kernel::{boot_runtime,userspace::elf_loader};
        let fs=self.boot_runtime_image.as_ref().ok_or(KernelError::Filesystem(VfsError::Unsupported))?;
        let image=fs.file_bytes(boot_runtime::BOOTRT_MOUNTED_ENTRY)
            .ok_or(KernelError::Filesystem(VfsError::NotFound))?;
        let dispatcher=fs.file_bytes(boot_runtime::BOOTRT_MOUNTED_DISPATCHER)
            .ok_or(KernelError::Filesystem(VfsError::NotFound))?;
        elf_loader::validate_elf64(image).map_err(KernelError::Loader)?;
        elf_loader::validate_elf64(dispatcher).map_err(KernelError::Loader)?;
        Ok(image)
    }

    fn sync_runtime_restart_root(&self)->KernelResult<()>{
        #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
        x86_64::finish_qfs_background();
        match &self.root_fs{
            RootFileSystem::Qfs(fs)=>fs.sync_for_runtime_restart().map_err(KernelError::Filesystem),
            RootFileSystem::Ext4(_)=>Err(KernelError::Filesystem(VfsError::Unsupported)),
        }
    }

    /// May be invoked by the trusted debug shell or authorized syscall.
    /// Admission is non-destructive; failure leaves the old runtime running.
    pub fn request_runtime_restart(&mut self)->KernelResult<()>{
        if !cfg!(feature="full-boot") || !self.mtss_initialized{
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        if self.runtime_restart_requested{
            return Err(KernelError::Filesystem(VfsError::InvalidArgument));
        }
        #[cfg(all(feature="hw-mtss-kthreads",target_os="none",not(feature="emergency-boot"),not(test)))]
        if x86_64::kthreads::active()!=0{return Err(KernelError::Filesystem(VfsError::Busy));}
        #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
        if x86_64::owned_storage_active()!=0{return Err(KernelError::Filesystem(VfsError::Busy));}
        self.runtime_restart_image()?;
        self.sync_runtime_restart_root()?;
        self.runtime_restart_requested=true;
        Ok(())
    }

    pub fn runtime_restart_pending(&self)->bool{self.runtime_restart_requested}
    pub fn runtime_generation(&self)->u64{self.runtime_generation}

    // Only the BSP scheduler loop calls this, with every hardware user
    // executor joined and all storage worker calls returned. The device
    // registry, kernel page tables, IRQs, timers and DMA ownership stay live.
    fn reset_runtime_state(&mut self)->KernelResult<()>{
        // Close each descriptor explicitly so a close/writeback error
        // cannot be hidden by ordinary process-exit cleanup.
        for index in 0..MAX_PROC{
            if let Some(p)=self.process_table[index].as_mut(){
                let closed=p.files.clear();
                for description in closed.iter().flatten(){
                    self.close_open_description(*description)?;
                }
            }
        }
        // Closing an unlinked file can itself commit metadata.
        self.sync_runtime_restart_root()?;
        for index in 0..MAX_PROC{
            if let Some(p)=self.process_table[index]{
                if p.state!=ProcessState::Zombie{
                    let _=self.exit_process(p.pid,ExitStatus::signaled(SIGTERM));
                }
                self.process_table[index]=None;
            }
            self.ipc_queues[index].clear();
        }
        graphics::reset();
        audio::reset();
        input::release_owner(input::grab_owner());
        self.security.reset();
        self.service_registry.reset();
        self.open_files.clear();
        self.timers.reset();
        self.io_wait_slots=WaitSlots::new();
        #[cfg(feature="qfs-mtss-workers")]
        {self.storage_wait_slots=WaitSlots::new();}
        self.futexes.reset();
        self.pipes=[None;MAX_KERNEL_PIPES];
        self.eventfds=[None;MAX_KERNEL_EVENTFDS];
        self.local_sockets=local_socket::LocalSockets::new();
        self.thread_table.fill(None);
        self.terminal_owner=None;
        self.terminal_foreground=None;
        self.terminal_controller=None;
        self.terminal_job_group=None;
        self.terminal_line=tty_line::TerminalLine::new();
        self.terminal_input_epoch=0;
        self.boot_dispatcher_pid=None;
        self.boot_m1_pid=None;
        self.pid1_syscall_seen=false;
        self.pending_mtss_decision=None;
        self.mtss_initialized=false;
        self.mtss_scheduler=Self::new_mtss_scheduler();
        self.mtss_core=CoreMtss::new();
        self.mtss_ticks=0;
        self.next_pid=1;
        // Keep thread IDs and socket/message sequences monotonic across
        // generations. AP diagnostic history cannot alias a new thread.
        for (index,core) in self.core_states.iter_mut().enumerate(){
            *core=CpuCoreState::new();
            core.set_kernel_stack_top(x86_64::kernel_stack_top(index));
        }
        self.core_states[0].online();
        Ok(())
    }

    /// Run once at the outer joined scheduling boundary. A preflight
    /// failure cancels the request; a failure after teardown is returned
    /// to the BSP, which must halt rather than resume a partial runtime.
    pub fn service_runtime_restart(&mut self,supervisor:&crate::supervisor::Supervisor)->KernelResult<bool>{
        if !self.runtime_restart_requested{return Ok(false);}
        self.runtime_restart_requested=false;
        let action=core::mem::replace(&mut self.runtime_power_action,0);
        let plan=if action==0{None}else{
            match x86_64::acpi::power_plan(action).filter(|plan|x86_64::acpi::power_preflight(*plan)){
                Some(plan)=>Some(plan),
                None=>{crate::kprintln!("[power] cancelled: firmware transition unavailable");return Ok(false);}
            }
        };
        let image=match self.runtime_restart_image().and_then(|image|{
            self.sync_runtime_restart_root()?;Ok(image)
        }){
            Ok(image)=>image,
            Err(e)=>{
                crate::kprintln!("[restart] cancelled before teardown: {:?}",e);
                return Ok(false);
            }
        };
        #[cfg(all(target_os="none",not(test),not(feature="emergency-boot")))]
        if x86_64::paging::switch_address_space(0).is_none(){
            crate::kprintln!("[restart] cancelled: kernel address space unavailable");
            return Ok(false);
        }
        if plan.is_some(){crate::kprintln!("[power] closing runtime and synchronizing QFS");}
        else{crate::kprintln!("[restart] rebuilding kernel runtime; hardware retained");}
        self.reset_runtime_state()?;
        if let Some(plan)=plan{
            crate::kprintln!("[power] issuing experimental ACPI transition: {:?}",plan);
            x86_64::acpi::execute_power(plan);
            crate::kprintln!("[power] transition returned: HALT, hardware power operation failed");
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        self.reserve_boot_pid1()?;
        if !supervisor.bootstrap_services(self).all_running(){
            return Err(KernelError::InvalidArgument);
        }
        self.kernel_mtss_init()?;
        self.bootstrap_spider_rs_pid1_from_image(image)?;
        self.runtime_generation=self.runtime_generation.saturating_add(1);
        crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::Pid1,
            crate::kernel::kso::KsoState::Degraded,"runnable after runtime restart");
        crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::SystemDispatcher,
            crate::kernel::kso::KsoState::WaitingDeps,"PID1 runtime restart");
        crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::M1Terminal,
            crate::kernel::kso::KsoState::WaitingDeps,"dispatcher runtime restart");
        crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::Userspace,
            crate::kernel::kso::KsoState::WaitingDeps,"PID1 runtime restart");
        crate::kprintln!("[restart] runtime generation={} PID1 admitted",self.runtime_generation);
        Ok(true)
    }

    pub fn install_boot_runtime_image(&mut self, runtime: crate::kernel::boot_runtime::BootRuntimeRamFs) {
        self.boot_runtime_image = Some(runtime);
    }

    pub fn mount_root_from_boot_sources(
        &mut self,
        modules: BootModules,
    ) -> KernelResult<RootMountSource> {
        // Removable root images are opt-in and never fall back to an internal disk.
        if cfg!(feature="qfs-root-usb") {
            let mut descriptors=[EMPTY_DEVICE_DESCRIPTOR;MAX_DEVICES];
            let count=self.devices.enumerate(&mut descriptors);
            for descriptor in &descriptors[..count] {
                if descriptor.kind==DeviceKind::BlockStorage && descriptor.name=="usb0p2" {
                    let device=self.devices.block_storage_static(descriptor.id).map_err(|_|KernelError::Filesystem(VfsError::NoDevice))?;
                    #[cfg(feature="qfs-root-usb")]
                    let read_only=x86_64::xhci_keyboard::qfs_root_read_only();
                    #[cfg(not(feature="qfs-root-usb"))]
                    let read_only=true;
                    crate::boot_trace_substep!("[usb qfs 05]", if read_only {"mount read-only native QFS root"}else{"mount writable native QFS root"});
                    if let Err(error)=self.root_fs.mount_qfs(read_only,device,descriptor.id.raw()) {
                        crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,
                            "USB QFS", "partition admitted but filesystem mount failed");
                        crate::kprintln!("[QFS] USB mount failed: {:?}",error);
                        return Err(KernelError::Filesystem(error));
                    }
                    crate::boot_trace_substep!("[usb qfs 06]", if read_only {"read-only native QFS root mounted"}else{"writable native QFS root mounted"});
                    crate::kprintln!("[QFS] {} native root mounted on usb0p2",if read_only {"read-only"}else{"writable"});
                    return Ok(RootMountSource::DiscoveredBlockQfs);
                }
            }
            crate::kernel::boot_diagnostics::log(crate::kernel::boot_diagnostics::BootLogLevel::Error,
                "USB QFS", "usb0p2 unavailable; see BOT/GPT diagnostics");
            crate::kprintln!("[QFS] USB root partition missing; no internal disk fallback");
            return Err(KernelError::Filesystem(VfsError::NoDevice));
        }
        // Explicit QFS root build selects a named hardware namespace before
        // the ISO's read-only recovery module. Never silently fall back.
        if cfg!(feature="qfs-root-nvme") {
            let mut descriptors=[EMPTY_DEVICE_DESCRIPTOR;MAX_DEVICES];
            let count=self.devices.enumerate(&mut descriptors);
            for descriptor in &descriptors[..count] {
                if descriptor.kind==DeviceKind::BlockStorage && descriptor.name=="nvme0n1" {
                    let device=self.devices.block_storage_static(descriptor.id).map_err(|_|KernelError::Filesystem(VfsError::NoDevice))?;
                    self.root_fs.mount_qfs(false,device,descriptor.id.raw()).map_err(KernelError::Filesystem)?;
                    crate::kprintln!("[QFS] writable native root mounted on nvme0n1");
                    return Ok(RootMountSource::DiscoveredBlockQfs);
                }
            }
            return Err(KernelError::Filesystem(VfsError::NoDevice));
        }
        let mut index = 0u64;
        while index < modules.len() {
            if let Some(module) = modules.module(index) {
                if module.size >= 512 {
                    BOOT_MODULE_BLOCK_DEVICE
                        .configure(module.base.0 as *const u8, module.size as usize);
                    if self
                        .root_fs
                        .mount_qfs(true, &BOOT_MODULE_BLOCK_DEVICE, 0)
                        .is_ok()
                    {
                        return Ok(RootMountSource::BootModuleQfs { index });
                    }
                    if self.root_fs.mount_ext4(&BOOT_MODULE_BLOCK_DEVICE).is_ok() {
                        return Ok(RootMountSource::BootModuleExt4 { index });
                    }
                }
            }
            index += 1;
        }

        let mut descriptors = [EMPTY_DEVICE_DESCRIPTOR; MAX_DEVICES];
        let count = self.devices.enumerate(&mut descriptors);
        let mut device_index = 0usize;
        while device_index < count {
            let descriptor = descriptors[device_index];
            if descriptor.kind == DeviceKind::BlockStorage {
                if let Ok(device) = self.devices.block_storage_static(descriptor.id) {
                    if self.root_fs.mount_ext4(device).is_ok() {
                        return Ok(RootMountSource::DiscoveredBlockExt4);
                    }
                    if self.root_fs.mount_qfs(false, device, descriptor.id.raw()).is_ok() {
                        return Ok(RootMountSource::DiscoveredBlockQfs);
                    }
                }
            }
            device_index += 1;
        }

        let built_in = crate::kernel::device::built_in_block_storage();
        if self.root_fs.mount_ext4(built_in).is_ok() {
            return Ok(RootMountSource::DiscoveredBlockExt4);
        }
        if self.root_fs.mount_qfs(false, built_in, 0).is_ok() {
            return Ok(RootMountSource::DiscoveredBlockQfs);
        }
        Err(KernelError::Filesystem(VfsError::NotFound))
    }

    pub fn bootstrap_userspace_init(&mut self) -> KernelResult<(ProcessId, &'static str)> {
        const INIT_CANDIDATES: [&str; 4] =
            ["/sbin/spider-rs", "/sbin/init", "/bin/init", "/bin/sh"];
        let init = self.spawn_initial_process(Credentials::system())?;
        let mut idx = 0usize;
        while idx < INIT_CANDIDATES.len() {
            match self.exec_bootstrap_path(init, INIT_CANDIDATES[idx]) {
                Ok(()) => return Ok((init, INIT_CANDIDATES[idx])),
                Err(_) => {
                    idx += 1;
                }
            }
        }
        self.terminate_process(init);
        Err(KernelError::Filesystem(VfsError::NotFound))
    }

    fn exec_bootstrap_path(&mut self, pid: ProcessId, raw_path: &str) -> KernelResult<()> {
        let resolved = KernelPathBuf::from_str(raw_path)?;
        let path = resolved.as_path()?;
        let stat = self.root_fs.stat(path).map_err(KernelError::Filesystem)?;
        if stat.kind != InodeKind::RegularFile {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        let argv = ExecVectorMetadata::empty();
        let envp = ExecVectorMetadata::empty();
        let image = self.load_exec_image(pid, &resolved, stat, argv, envp)?;
        let request = ExecRequest::new(
            pid,
            ProcessPath::from_path(path),
            argv,
            envp,
            Credentials::system(),
            image,
        );
        self.exec_task(request, None)
    }

    pub fn bring_up_secondary_cores(&mut self, count: usize) {
        #[cfg(test)]
        {
            let mut idx=1usize;
            while idx<cpu::MAX_CORES && idx<=count{self.core_states[idx].online();idx+=1;}
        }
        #[cfg(not(test))]
        {
            // Until AP startup, private GDT/TSS, TLB shootdowns, and SMP
            // MTSS dispatch ownership are available, never mark logical
            // slots as actual hardware CPUs or dispatch on the BSP as APs.
            let _=count;
        }
    }

    pub fn online_core_count(&self) -> usize {
        let mut count = 0usize;
        let mut idx = 0usize;
        while idx < cpu::MAX_CORES {
            if self.core_states[idx].online {
                count += 1;
            }
            idx += 1;
        }
        count
    }

    /// Initialize MTSS and begin a fresh hardware-evidence generation.
    /// Do not claim timer or context-switch readiness before actual delivery.
    pub fn kernel_mtss_init(&mut self) -> Result<MtssInitReport, KernelError> {
        self.mtss_core = CoreMtss::new();
        self.mtss_scheduler = Self::new_mtss_scheduler();
        self.mtss_initialized = false;
        self.mtss_ticks = 0;
        self.pending_mtss_decision = None;

        let kernel_stack_top = x86_64::kernel_stack_top(0);
        let kernel_stack =
            StackRange::new(kernel_stack_top.saturating_sub(0x4000), kernel_stack_top);
        self.mtss_core
            .init_with_idle(kernel_stack)
            .map_err(map_core_mtss_error)?;

        #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
        {
            let online=x86_64::executor_mask();
            self.mtss_scheduler.set_executor_set(online);
            for cpu in 0..cpu::MAX_CORES {
                self.core_states[cpu].online=online.contains(cpu);
                self.mtss_scheduler.set_cpu_node(cpu,x86_64::executor_node(cpu));
            }
        }
        self.mtss_batch_compute_streak=0;
        self.mtss_batch_window_limit=1;
        self.mtss_batch_admission_ns=0;
        self.mtss_batch_execution_ns=0;
        self.mtss_batch_completion_ns=0;
        self.mtss_reference_baseline = x86_64::timer_ticks();
        for id in 0..cpu::MAX_CORES {
            self.mtss_preempt_baseline[id] = x86_64::user_timer_traps_on(id);
        }
        self.mtss_initialized = true;

        let hardware = self.mtss_hardware_status();
        Ok(MtssInitReport {
            core_ready: true,
            scheduler_ready: true,
            timer_ready: hardware.timer_ready(),
            preemption_ready: hardware.preemption_ready(),
            idle_ready: true,
            api_ready: true,
        })
    }

    /// Number of real ring-3 timer returns on this CPU since MTSS init.
    pub fn mtss_cpu_preemptions(&self, id: usize) -> u64 {
        if !self.mtss_initialized || id >= cpu::MAX_CORES { return 0; }
        x86_64::user_timer_traps_on(id).saturating_sub(self.mtss_preempt_baseline[id])
    }

    pub fn mtss_hardware_status(&self) -> MtssHardwareStatus {
        let mut status = MtssHardwareStatus {
            initialized: self.mtss_initialized,
            reference_irqs: if self.mtss_initialized {
                x86_64::timer_ticks().saturating_sub(self.mtss_reference_baseline)
            } else { 0 },
            scheduler_ticks: self.mtss_ticks,
            user_preemptions: 0,
            online_cpus: 0,
            preempted_cpus: 0,
        };
        for (id, core) in self.core_states.iter().enumerate() {
            if !core.online { continue; }
            status.online_cpus += 1;
            let count = self.mtss_cpu_preemptions(id);
            status.user_preemptions = status.user_preemptions.saturating_add(count);
            if count != 0 { status.preempted_cpus += 1; }
        }
        status
    }

    /// Let MTSS account the timer tick before kernel-owned timer, wakeup, and
    /// interrupt-delivery mechanics run.
    ///
    /// The MTSS call is the interrupt-path accounting API: it advances MTSS time,
    /// decrements the running micro-thread's time slice, sets `need_resched` on
    /// expiry, and avoids blocking or heap allocation.  This milestone has no
    /// architecture preemption-disable counter wired into `Kernel`, so the tick
    /// is reported as preemptible; MTSS still supports deferred rescheduling when
    /// a backend passes `preemption_disabled = true`.
    pub fn kernel_on_timer_tick(&mut self) {
        if self.mtss_initialized {
            self.mtss_ticks = self.mtss_ticks.saturating_add(1);
            let _ = self
                .mtss_scheduler
                .on_timer_tick_with_preemption_disabled(false);
        }
    }

    /// Ask MTSS for the next runnable micro-thread. CPU entry, address-space
    /// switching, syscall entry, and capability checks remain kernel-owned.
    pub fn kernel_schedule_next(&mut self) -> Option<KernelThreadScheduleRecord> {
        if let Some(decision) = self.pending_mtss_decision.take() {
            if self.locate_process(decision.process).ok().and_then(|i|self.process_table[i]).is_some_and(|p|!p.job_stopped && p.state!=ProcessState::Zombie){return Some(decision);}
        }
        self.mtss_scheduler
            .pick_next()
            .ok()
            .flatten()
            .and_then(|decision| self.schedule_record_from_mtss(decision))
    }

    /// Attempt the Spider-rs PID 1 launch path without faking ring-3 entry.
    ///
    /// The current milestone validates the ordering and loader availability. If
    /// the ELF/rootfs byte path or architecture userspace entry is missing, the
    /// caller must mark Spider-rs as `Stub` or `Failed`, not `Online`.
    pub fn bootstrap_spider_rs_pid1(&mut self) -> KernelResult<ProcessId> {
        if !self.mtss_initialized {
            return Err(KernelError::InvalidArgument);
        }
        match crate::kernel::userspace::load_elf_from_file("/sbin/spider-rs") {
            Ok(_program) => Err(KernelError::InvalidArgument),
            Err(_) => Err(KernelError::Filesystem(VfsError::NotFound)),
        }
    }

    /// Launch Spider-rs from the immutable Boot Runtime image as a userspace task.
    ///
    /// This path reads bytes from RAMFS, validates the ELF entry, and creates an
    /// MTSS-visible process. It never calls Spider-rs as a kernel function.
    pub fn bootstrap_spider_rs_pid1_from_image(&mut self, image: &[u8]) -> KernelResult<ProcessId> {
        if !self.mtss_initialized {
            return Err(KernelError::InvalidArgument);
        }
        let parsed = crate::kernel::userspace::elf_loader::parse_elf64(image)
            .map_err(KernelError::Loader)?;
        crate::kernel::userspace::elf_loader::validate_elf64(image).map_err(KernelError::Loader)?;
        self.admit_pid1_through_mtss(image, parsed)
    }

    /// Reserve the conventional init PID before boot services allocate tasks.
    pub fn reserve_boot_pid1(&mut self) -> KernelResult<()> {
        if self.next_pid != 1 || self.locate_process(ProcessId::new(1)).is_ok() {
            return Err(KernelError::InvalidArgument);
        }
        self.next_pid = 2;
        Ok(())
    }

    fn admit_pid1_through_mtss(
        &mut self,
        image: &[u8],
        parsed: crate::kernel::userspace::elf_loader::ParsedElf,
    ) -> KernelResult<ProcessId> {
        #[cfg(test)]
        let _ = image;
        if self.locate_process(ProcessId::new(1)).is_ok() {
            return Err(KernelError::InvalidArgument);
        }
        let entry_point = parsed.entry.0;
        self.dump_pid1_elf_diagnostics(parsed, false, 0, false);
        #[cfg(test)]
        let address_space_root =
            mirage_mtss::AddressSpaceId::new(CoreTaskId::FIRST_USERSPACE.raw()).raw();
        #[cfg(not(test))]
        let address_space_root =
            crate::kernel::memory::create_user_address_space(ProcessId::new(1))
                .ok_or(KernelError::AllocationFailed)?;
        let address_space = mirage_mtss::AddressSpaceId::new(address_space_root);
        #[cfg(not(test))]
        self.map_pid1_elf_image(ProcessId::new(1), address_space_root, image, parsed)?;
        #[cfg(not(test))]
        let stack = crate::kernel::userspace::memory::allocate_user_stack(address_space, 0x20_000)
            .map_err(|_| {
                KernelError::Loader(crate::kernel::userspace::LoadError::StackBuildFailed)
            })?;
        #[cfg(not(test))]
        let stack_top = self
            .build_pid1_initial_stack(address_space_root, stack, b"spider-rs\0")
            .map_err(KernelError::Loader)?;
        #[cfg(test)]
        let stack_top = 0x0000_7fff_feff_ffc0;
        #[cfg(test)]
        let stack = crate::kernel::userspace::memory::UserStack {
            bottom: crate::kernel::userspace::memory::VirtAddr(0x0000_7fff_fee0_0000),
            top: crate::kernel::userspace::memory::VirtAddr(0x0000_7fff_ff00_0000),
            size: 0x20_000,
        };
        #[cfg(not(test))]
        let mapping_preflight =
            self.preflight_pid1_user_entry(address_space_root, entry_point, stack_top)?;
        #[cfg(test)]
        let mapping_preflight = UserThreadPreflight {
            canonical_rip: entry_point < USER_CANONICAL_LIMIT,
            canonical_rsp: stack_top < USER_CANONICAL_LIMIT && (stack_top & 0xf) == 0,
            executable_user_rip_mapping: true,
            writable_user_stack_mapping: true,
            valid_user_cs: true,
            valid_user_ss: true,
            valid_kernel_stack: true,
            valid_tss_rsp0: true,
            valid_address_space: address_space_root != 0,
            valid_cr3: address_space_root != 0,
        };
        #[cfg(not(test))]
        self.dump_pid1_elf_diagnostics(parsed, true, stack_top, true);
        let user_stack = StackRange::new(stack.bottom.0, stack.top.0);
        #[cfg(test)]
        let kernel_stack_top: u64 = 0x0000_0000_0001_0000;
        #[cfg(not(test))]
        let kernel_stack_top = x86_64::kernel_stack_top(0);
        if kernel_stack_top == 0 {
            return Err(KernelError::InvalidArgument);
        }
        #[cfg(test)]
        let user_entry_preflight = UserThreadPreflight {
            valid_user_cs: true,
            valid_user_ss: true,
            valid_kernel_stack: kernel_stack_top != 0,
            valid_tss_rsp0: true,
            ..mapping_preflight
        };
        #[cfg(not(test))]
        let user_entry_preflight = UserThreadPreflight {
            valid_user_cs: crate::arch::x86_64::gdt::USER_CODE_SELECTOR == 0x1b,
            valid_user_ss: crate::arch::x86_64::gdt::USER_DATA_SELECTOR == 0x23,
            valid_kernel_stack: kernel_stack_top != 0,
            valid_tss_rsp0: crate::arch::x86_64::gdt::tss_rsp0() != 0,
            ..mapping_preflight
        };
        let mtss_task = self
            .mtss_core
            .spawn_userspace(
                "spider-rs",
                UserProgramImage {
                    entry: entry_point,
                    address_space,
                    user_stack,
                    cr3: address_space_root,
                },
                StackRange::new(kernel_stack_top.saturating_sub(0x4000), kernel_stack_top),
                user_entry_preflight,
            )
            .map_err(map_core_mtss_error)?;

        // Admit the reserved PID with its actual CR3 and initial user frame
        // before adding it to the runnable scheduler queue.
        if mtss_task.raw() != 1 { return Err(KernelError::InvalidArgument); }
        self.next_pid = self.next_pid.max(2);
        let pid = self.create_process_task_with_pid(
            ProcessId::new(1), entry_point, ProcessPriority::Normal, None,
            Credentials::system(),
            Some(CpuContext::new(entry_point, stack_top, PrivilegeMode::User)),
            address_space_root,
        )?;
        self.configure_pid1_user_frame(pid, entry_point, stack_top)?;
        Ok(pid)
    }

    fn configure_pid1_user_frame(
        &mut self,
        pid: ProcessId,
        entry_point: u64,
        stack_pointer: u64,
    ) -> KernelResult<()> {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(tcb) = self.thread_table[idx].as_mut() {
                if tcb.process == pid {
                    tcb.entry_point = entry_point;
                    tcb.stack_pointer = stack_pointer;
                    tcb.context = CpuContext::new(entry_point, stack_pointer, PrivilegeMode::User);
                    tcb.context.rdi = 0;
                    tcb.context.rsi = 0;
                    tcb.context.rdx = 0;
                    return Ok(());
                }
            }
            idx += 1;
        }
        Err(KernelError::UnknownThread)
    }

    fn preflight_pid1_user_entry(
        &self,
        address_space_root: u64,
        entry: u64,
        stack_pointer: u64,
    ) -> KernelResult<UserThreadPreflight> {
        if address_space_root == 0
            || entry == 0
            || entry >= USER_CANONICAL_LIMIT
            || stack_pointer == 0
            || stack_pointer >= USER_CANONICAL_LIMIT
            || (stack_pointer & 0xf) != 0
        {
            return Err(KernelError::InvalidArgument);
        }
        let entry_prot =
            crate::kernel::memory::find_user_mapping_protection(address_space_root, entry, 1)
                .ok_or(KernelError::Loader(
                    crate::kernel::userspace::LoadError::EntryNotMapped,
                ))?;
        if !entry_prot.read || !entry_prot.execute {
            return Err(KernelError::Loader(
                crate::kernel::userspace::LoadError::EntryNotMapped,
            ));
        }
        let stack_probe = stack_pointer.saturating_sub(8);
        let stack_prot =
            crate::kernel::memory::find_user_mapping_protection(address_space_root, stack_probe, 8)
                .ok_or(KernelError::Loader(
                    crate::kernel::userspace::LoadError::StackBuildFailed,
                ))?;
        if !stack_prot.read || !stack_prot.write {
            return Err(KernelError::Loader(
                crate::kernel::userspace::LoadError::StackBuildFailed,
            ));
        }
        crate::arch::x86_64::early_console::panic_write_fmt(format_args!(
            "[user-entry preflight]\npid=1\nrip={:#x}\nrsp={:#x}\ncr3={:#x}\ncs=ring3-validated-by-arch-pending\nss=ring3-validated-by-arch-pending\nrflags=0x202\nentry_mapped=true\nstack_mapped=true\n",
            entry, stack_pointer, address_space_root
        ));
        Ok(UserThreadPreflight {
            canonical_rip: true,
            canonical_rsp: true,
            executable_user_rip_mapping: true,
            writable_user_stack_mapping: true,
            valid_user_cs: false,
            valid_user_ss: false,
            valid_kernel_stack: false,
            valid_tss_rsp0: false,
            valid_address_space: true,
            valid_cr3: true,
        })
    }

    fn dump_pid1_elf_diagnostics(
        &self,
        parsed: crate::kernel::userspace::elf_loader::ParsedElf,
        entry_mapped: bool,
        stack_pointer: u64,
        stack_mapped: bool,
    ) {
        crate::arch::x86_64::early_console::panic_write_fmt(format_args!(
            "[pid1-loader] ELF entry: {:#x} entry mapped: {} stack: {:#x} stack mapped: {}\n",
            parsed.entry.0, entry_mapped, stack_pointer, stack_mapped
        ));
        let mut idx = 0usize;
        while idx < parsed.segment_count {
            let segment = parsed.segments[idx];
            crate::arch::x86_64::early_console::panic_write_fmt(format_args!(
                "[pid1-loader] PT_LOAD[{}]: vaddr={:#x} memsz={:#x} filesz={:#x} flags={:#x}\n",
                idx, segment.vaddr.0, segment.mem_size, segment.file_size, segment.flags
            ));
            idx += 1;
        }
    }

    fn map_pid1_elf_image(
        &mut self,
        owner: ProcessId,
        address_space_root: u64,
        image: &[u8],
        parsed: crate::kernel::userspace::elf_loader::ParsedElf,
    ) -> KernelResult<()> {
        let mut idx = 0usize;
        while idx < parsed.segment_count {
            let segment = parsed.segments[idx];
            let mapping = crate::kernel::userspace::elf_loader::segment_mapping(
                segment.vaddr,
                segment.file_offset,
                segment.mem_size,
            );
            let base = mapping.map_start;
            let len = mapping.map_len;
            let protection =
                MemoryProtection::new(true, segment.flags & 0x2 != 0, segment.flags & 0x1 != 0);
            let mapped = crate::kernel::memory::mmap_user_fixed(
                owner,
                address_space_root,
                base.0,
                len,
                protection,
            )
            .ok_or(KernelError::Loader(
                crate::kernel::userspace::LoadError::MapSegmentFailed,
            ))?;

            let page_offset = segment.vaddr.0.saturating_sub(base.0) as usize;
            unsafe {
                core::ptr::write_bytes(mapped.as_ptr(), 0, mapped.length);
                core::ptr::copy_nonoverlapping(
                    image.as_ptr().add(segment.file_offset),
                    mapped.as_ptr().add(page_offset),
                    segment.file_size,
                );
            }
            idx += 1;
        }
        Ok(())
    }

    fn build_pid1_initial_stack(
        &self,
        address_space_root: u64,
        stack: crate::kernel::userspace::memory::UserStack,
        argv: &[u8],
    ) -> Result<u64, crate::kernel::userspace::LoadError> {
        let region = crate::kernel::memory::find_user_mapping(
            address_space_root,
            stack.bottom.0,
            stack.size,
            true,
        )
        .ok_or(crate::kernel::userspace::LoadError::StackBuildFailed)?;
        let mut sp = stack.top.0 & !0xf;
        sp = sp
            .checked_sub(argv.len() as u64)
            .ok_or(crate::kernel::userspace::LoadError::StackBuildFailed)?;
        let argv0 = sp;
        let argv_offset = (argv0 - stack.bottom.0) as usize;
        unsafe {
            core::ptr::copy_nonoverlapping(
                argv.as_ptr(),
                region.as_ptr().add(argv_offset),
                argv.len(),
            );
        }
        sp &= !0xf;
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, 0)?; // AT_NULL
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, 0)?; // auxv value
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, 0)?; // envp terminator
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, 0)?; // argv terminator
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, argv0)?;
        push_user_u64(region.as_ptr(), stack.bottom.0, &mut sp, 1)?;
        Ok(sp)
    }

    pub fn mtss_pid1_task(&self) -> Option<CoreTask> {
        self.mtss_core.task(CoreTaskId::FIRST_USERSPACE)
    }

    pub fn mtss_pid1_main_thread(&self) -> Option<CoreThread> {
        let task = self.mtss_pid1_task()?;
        self.mtss_core.thread(task.main_thread)
    }

    /// Complete a kernel-dispatched slice and hand scheduling authority back to MTSS.
    ///
    /// The kernel records the completed slice on its schedule record, but MTSS owns
    /// runnable-state transitions and selects the next runnable thread. Architecture
    /// backends must receive only a thread selected by MTSS, never a kernel-local
    /// requeue choice.
    pub fn kernel_yield_current(
        &mut self,
        mut scheduled: KernelThreadScheduleRecord,
    ) -> Result<Option<KernelThreadScheduleRecord>, KernelError> {
        let _ = scheduled.consume_time_slice();
        let decision = self
            .mtss_scheduler
            .yield_current()
            .map_err(map_mtss_error)?;
        match decision {
            Some(decision) => self
                .schedule_record_from_mtss(decision)
                .map(Some)
                .ok_or(KernelError::UnknownThread),
            None => Ok(None),
        }
    }

    pub fn spawn_initial_process(&mut self, creds: Credentials) -> KernelResult<ProcessId> {
        self.spawn_task(SpawnTaskRequest {
            parent: None,
            entry_point: 0,
            priority: ProcessPriority::Critical,
            credentials: creds,
        })
    }

    pub fn spawn_child_process(
        &mut self,
        parent_pid: ProcessId,
        entry_point: u64,
        priority: ProcessPriority,
        requested_creds: Credentials,
    ) -> KernelResult<ProcessId> {
        self.spawn_task(SpawnTaskRequest {
            parent: Some(parent_pid),
            entry_point,
            priority,
            credentials: requested_creds,
        })
    }

    pub fn spawn_thread(
        &mut self,
        pid: ProcessId,
        entry_point: u64,
        priority: ProcessPriority,
    ) -> KernelResult<ThreadId> {
        self.clone_thread(CloneTaskRequest::legacy_thread(
            pid,
            None,
            entry_point,
            priority,
        ))
    }

    pub fn terminate_process(&mut self, pid: ProcessId) {
        self.exit_process(pid, ExitStatus::signaled(SIGTERM));
    }

    pub fn exit_process(
        &mut self,
        pid: ProcessId,
        status: ExitStatus,
    ) -> Option<ProcessExitReport> {
        input::release_owner(pid.raw());
        audio::release_owner(pid.raw());
        let before=self.nonorphan_groups();
        if let Ok(index) = self.locate_process(pid) {
            if self.terminal_controller == Some(pid) {
                self.terminal_controller = None;
                self.terminal_job_group = None;
                self.terminal_foreground = None;
            } else if self.terminal_foreground == Some(pid) {
                self.terminal_foreground = self.terminal_job_group.and_then(|group|
                    self.process_table.iter().flatten()
                    .find(|p| p.pid != pid && p.process_group == group && p.state != ProcessState::Zombie)
                    .map(|p| p.pid));
                if self.terminal_foreground.is_none() {
                    self.terminal_job_group = None;
                    self.terminal_foreground = self.terminal_controller;
                }
            }
            if self.terminal_owner == Some(pid) {
                self.terminal_foreground = None;
                self.terminal_owner = None;
                self.terminal_line = tty_line::TerminalLine::new();
                self.terminal_job_group = None;
                self.terminal_controller = None;
                #[cfg(feature = "hw-framebuffer")]
                crate::arch::x86_64::framebuffer_console::release_terminal();
            }
            if let Some(pcb) = self.process_table[index].as_ref() {
                if pcb.state == ProcessState::Zombie {
                    return None;
                }
            }
            if let Some(mut pcb) = self.process_table[index].take() {
                self.release_process_file_table(&mut pcb.files);
                pcb.mark_zombie(status);
                self.process_table[index] = Some(pcb);
            }
            self.ipc_queues[index].clear();
            if self
                .mtss_scheduler
                .terminate_task(Self::mtss_task_id(pid))
                .is_ok()
            {
                let _ = self.mtss_scheduler.reap_task(Self::mtss_task_id(pid));
            }
            self.remove_threads_for_process(pid);
            // Never free the page tables currently loaded in CR3.
            #[cfg(not(test))]
            if self.process_table[index].as_ref().is_some_and(|pcb|
                pcb.address_space_root == x86_64::paging::current_address_space_root()) {
                let _ = x86_64::paging::switch_address_space(0);
            }
            graphics::release_owner(pid.raw());
            memory::release_process(pid);
            self.security.revoke_task(pid);
            self.timers.release_process(pid);
            self.futexes.remove_owner(self.futex_owner_for_process(pid));
            let init=ProcessId::new(1);
            let adopt=if pid!=init && self.locate_process(init).ok().and_then(|i|self.process_table[i]).is_some_and(|p|p.state!=ProcessState::Zombie){Some(init)}else{None};
            for child in self.process_table.iter_mut().flatten(){if child.parent==Some(pid){child.parent=adopt;}}
            self.notify_new_orphans(&before);
            // Publish the child report wake before SIGCHLD can interrupt
            // a blocking wait for the same child.
            let _ = self.wake_parent_child_waiters(pid);
            let _ = self.queue_signal_to_parent(pid, SIGCHLD);
            return Some(ProcessExitReport { pid, status });
        }
        None
    }

    pub fn terminate_thread(&mut self, thread: ThreadId) {
        if let Ok(index) = self.locate_thread(thread) {
            if let Some(tcb) = self.thread_table[index] {
                let _ = self
                    .mtss_scheduler
                    .exit_thread(Self::mtss_thread_id(thread));
                self.timers.release_thread(thread);
                self.futexes.remove_thread(thread);
                self.remove_thread_from_cores(thread);
                self.thread_table[index] = None;
                self.update_process_thread_count(tcb.process, false);
            }
        }
    }

    pub fn register_service(
        &mut self,
        authorizer: ProcessId,
        service: RegistryServiceId,
        owner: ProcessId,
    ) -> KernelResult<()> {
        self.security
            .authorize_service_control(authorizer)
            .map_err(KernelError::SecurityViolation)?;
        self.security
            .authorize_service_registration(owner, service.security_class())
            .map_err(KernelError::SecurityViolation)?;
        self.ensure_process_exists(owner)?;
        self.service_registry
            .register(service, owner)
            .map_err(map_service_registry_error)
    }

    pub fn register_endpoint(
        &mut self,
        authorizer: ProcessId,
        service: RegistryServiceId,
        owner: ProcessId,
    ) -> KernelResult<()> {
        self.register_service(authorizer, service, owner)
    }

    pub fn revoke_task(&mut self, pid: ProcessId) {
        self.security.revoke_task(pid);
    }

    pub fn grant_task_capability(
        &mut self,
        owner: ProcessId,
        object: CapabilityObject,
        rights: CapabilityRights,
    ) -> KernelResult<CapabilityId> {
        self.security
            .grant_capability(owner, object, rights)
            .map_err(KernelError::SecurityViolation)
    }

    pub fn revoke_task_capability(&mut self, capability: CapabilityId) -> KernelResult<()> {
        self.security
            .revoke_capability(capability)
            .map_err(KernelError::SecurityViolation)
    }

    pub fn revoke_task_capabilities(&mut self, owner: ProcessId) {
        self.security.revoke_all_capabilities(owner);
    }

    pub fn revoke_service_owner(&mut self, owner: ProcessId) {
        self.service_registry.revoke_owner(owner);
    }

    pub fn check_service_control_capability(&self, pid: ProcessId) -> KernelResult<()> {
        self.security
            .authorize_service_control(pid)
            .map_err(KernelError::SecurityViolation)
    }

    pub fn check_service_registration_capability(
        &self,
        owner: ProcessId,
        service: RegistryServiceId,
    ) -> KernelResult<()> {
        self.security
            .authorize_service_registration(owner, service.security_class())
            .map_err(KernelError::SecurityViolation)
    }

    pub fn service_owner(&self, service: RegistryServiceId) -> Option<ProcessId> {
        self.service_registry.owner(service)
    }

    pub fn send_service_message(
        &mut self,
        sender: ProcessId,
        service: RegistryServiceId,
        payload: MessagePayload,
    ) -> KernelResult<()> {
        let receiver = self
            .service_registry
            .owner(service)
            .ok_or(KernelError::UnknownProcess)?;
        self.send_message(sender, receiver, payload)
    }

    pub fn claim_service_device(
        &mut self,
        owner: ProcessId,
        service: RegistryServiceId,
        device: DeviceId,
    ) -> KernelResult<()> {
        let descriptor = self
            .devices
            .descriptor(device)
            .ok_or(KernelError::DeviceNotFound)?;
        self.security
            .authorize_device_access(
                owner,
                CapabilityObject::PciDevice(descriptor.id.raw() as u64),
                CapabilityRight::Control,
                descriptor.security,
            )
            .map_err(KernelError::SecurityViolation)?;
        self.service_registry
            .claim_device(service, owner, descriptor)
            .map_err(map_service_registry_error)
    }

    pub fn release_service_device(
        &mut self,
        owner: ProcessId,
        service: RegistryServiceId,
        device: DeviceId,
    ) -> KernelResult<()> {
        self.service_registry
            .release_device(service, owner, device)
            .map_err(map_service_registry_error)
    }

    pub fn send_message(
        &mut self,
        sender: ProcessId,
        receiver: ProcessId,
        payload: MessagePayload,
    ) -> KernelResult<()> {
        self.security
            .authorize_ipc(sender, receiver, payload.security_class)
            .map_err(KernelError::SecurityViolation)?;

        let message = Message::new(sender, receiver, self.next_message_sequence(), payload);
        let queue_index = self.locate_process(receiver)?;
        self.ipc_queues[queue_index]
            .push(message)
            .map_err(|MessageQueueError::Full| KernelError::MessageQueueFull)?;

        let mut wake_threads = false;
        if let Some(pcb) = self.process_table[queue_index].as_ref() {
            if pcb.state == ProcessState::Blocked {
                self.set_process_ready_via_mtss(receiver, queue_index)?;
                wake_threads = true;
            }
        }

        if wake_threads {
            if let Err(err) = self.make_threads_ready(receiver) {
                // Sending to a blocked process is transactional: if the wakeup cannot be
                // scheduled, the receiver stays blocked and the just-enqueued message is
                // removed so callers can retry without duplicating delivery.
                let _ = self.set_process_blocked_via_mtss(receiver, queue_index);
                let _ = self.ipc_queues[queue_index].rollback_last_push();
                return Err(err);
            }
        }

        Ok(())
    }

    pub fn receive_message(&mut self, pid: ProcessId) -> KernelResult<Message> {
        let queue_index = self.locate_process(pid)?;
        self.ipc_queues[queue_index]
            .pop()
            .ok_or(KernelError::MessageQueueEmpty)
    }

    pub fn receive_or_block(&mut self, pid: ProcessId) -> KernelResult<Option<Message>> {
        let queue_index = self.locate_process(pid)?;
        if let Some(message) = self.ipc_queues[queue_index].pop() {
            return Ok(Some(message));
        }

        self.block_process_at_index(pid, queue_index);
        Ok(None)
    }

    pub fn block_for_message(&mut self, pid: ProcessId) {
        if let Ok(index) = self.locate_process(pid) {
            self.block_process_at_index(pid, index);
        }
    }

    pub fn wait(&mut self, parent: ProcessId, status: Option<&mut i32>) -> KernelResult<ProcessId> {
        let status_ptr = status.map(|out| out as *mut i32 as u64).unwrap_or(0);
        self.wait_for_child(parent, None, -1, status_ptr, 0)
            .map(ProcessId::new)
    }

    pub fn waitpid(
        &mut self,
        parent: ProcessId,
        pid: i64,
        status: Option<&mut i32>,
        options: u64,
    ) -> KernelResult<ProcessId> {
        let status_ptr = status.map(|out| out as *mut i32 as u64).unwrap_or(0);
        self.wait_for_child(parent, None, pid, status_ptr, options)
            .map(ProcessId::new)
    }

    pub fn queue_thread_syscall(
        &mut self,
        thread: ThreadId,
        number: u64,
        args: [u64; syscall::SYSCALL_MAX_ARGS],
    ) -> KernelResult<()> {
        let index = self.locate_thread(thread)?;
        if let Some(tcb) = self.thread_table[index].as_mut() {
            tcb.prepare_syscall(number, args);
            Ok(())
        } else {
            Err(KernelError::UnknownThread)
        }
    }

    pub fn thread_context(&self, thread: ThreadId) -> KernelResult<CpuContext> {
        let index = self.locate_thread(thread)?;
        self.thread_table[index]
            .map(|tcb| tcb.context)
            .ok_or(KernelError::UnknownThread)
    }

    pub fn handle_syscall(&mut self, number: u64, context: SyscallContext) -> KernelResult<u64> {
        match SyscallNumber::from_raw(number).ok_or(KernelError::InvalidSyscall)? {
            SyscallNumber::GetPid => Ok(context.caller.raw()),
            SyscallNumber::Spawn => self.syscall_spawn(context),
            SyscallNumber::SendIpc => self.syscall_send_ipc(context),
            SyscallNumber::ReceiveIpc => self.syscall_receive_ipc(context),
            SyscallNumber::ReceiveOrBlockIpc => self.syscall_receive_or_block_ipc(context),
            SyscallNumber::BlockForIpc => {
                self.security
                    .authorize_ipc_receive(context.caller)
                    .map_err(KernelError::SecurityViolation)?;
                self.block_for_message(context.caller);
                Ok(0)
            }
            SyscallNumber::EnumerateDevices => self.syscall_enumerate_devices(context),
            SyscallNumber::DeviceInfo => self.syscall_device_info(context),
            SyscallNumber::DeviceRead => self.syscall_device_read(context),
            SyscallNumber::DeviceWrite => self.syscall_device_write(context),
            SyscallNumber::Mmap => self.syscall_mmap(context),
            SyscallNumber::Munmap => self.syscall_munmap(context),
            SyscallNumber::Malloc => self.syscall_malloc(context),
            SyscallNumber::Free => self.syscall_free(context),
            SyscallNumber::Realloc => self.syscall_realloc(context),
            SyscallNumber::MallocAligned => self.syscall_malloc_aligned(context),
            SyscallNumber::OpenAt => self.syscall_openat(context),
            SyscallNumber::Close => self.syscall_close(context),
            SyscallNumber::Read => self.syscall_read(context),
            SyscallNumber::Write => self.syscall_write(context),
            SyscallNumber::Pread64 => self.syscall_pread64(context),
            SyscallNumber::Pwrite64 => self.syscall_pwrite64(context),
            SyscallNumber::Lseek => self.syscall_lseek(context),
            SyscallNumber::Statx => self.syscall_statx(context),
            SyscallNumber::NewFstatAt => self.syscall_newfstatat(context),
            SyscallNumber::Getdents64 => self.syscall_getdents64(context),
            SyscallNumber::MkdirAt => self.syscall_mkdirat(context),
            SyscallNumber::UnlinkAt => self.syscall_unlinkat(context),
            SyscallNumber::RenameAt2 => self.syscall_renameat2(context),
            SyscallNumber::Ftruncate => self.syscall_ftruncate(context),
            SyscallNumber::Fsync => self.syscall_fsync(context),
            SyscallNumber::KernelRestart => self.syscall_kernel_restart(context),
            SyscallNumber::Sync => match &self.root_fs {
                RootFileSystem::Qfs(fs) => fs.sync_volume().map(|_|0).map_err(KernelError::Filesystem),
                RootFileSystem::Ext4(_) => Ok(0),
            },
            SyscallNumber::Mount => self.syscall_mount(context),
            SyscallNumber::Chdir => self.syscall_chdir(context),
            SyscallNumber::Chroot => self.syscall_chroot(context),
            SyscallNumber::Fchdir => self.syscall_fchdir(context),
            SyscallNumber::Getcwd => self.syscall_getcwd(context),
            SyscallNumber::Faccessat => self.syscall_faccessat(context),
            SyscallNumber::Fchmodat => self.syscall_fchmodat(context),
            SyscallNumber::Fchmod => self.syscall_fchmod(context),
            SyscallNumber::Fchownat => self.syscall_fchownat(context),
            SyscallNumber::Symlinkat => self.syscall_symlinkat(context),
            SyscallNumber::Readlinkat => self.syscall_readlinkat(context),
            SyscallNumber::Linkat => self.syscall_linkat(context),
            SyscallNumber::RegisterService => self.syscall_register_service(context),
            SyscallNumber::SendServiceIpc => self.syscall_send_service_ipc(context),
            SyscallNumber::ClaimDevice => self.syscall_claim_device(context),
            SyscallNumber::ReleaseDevice => self.syscall_release_device(context),
            SyscallNumber::Fork => self.syscall_fork(context),
            SyscallNumber::Execve => self.syscall_execve(context),
            SyscallNumber::Exit => self.syscall_exit(context),
            SyscallNumber::Wait4 => self.syscall_wait4(context),
            SyscallNumber::GetPpid => self.syscall_getppid(context),
            SyscallNumber::SetPgid => self.syscall_setpgid(context),
            SyscallNumber::Setsid => self.syscall_setsid(context),
            SyscallNumber::GetPgid => self.syscall_getpgid(context),
            SyscallNumber::GetUid => self.syscall_getuid(context),
            SyscallNumber::GetEuid => self.syscall_geteuid(context),
            SyscallNumber::SetUid => self.syscall_setuid(context),
            SyscallNumber::GetGid => self.syscall_getgid(context),
            SyscallNumber::SetGid => self.syscall_setgid(context),
            SyscallNumber::GetGroups => self.syscall_getgroups(context),
            SyscallNumber::SetGroups => self.syscall_setgroups(context),
            SyscallNumber::RtSigaction => self.syscall_rt_sigaction(context),
            SyscallNumber::RtSigprocmask => self.syscall_rt_sigprocmask(context),
            SyscallNumber::RtSigsuspend => self.syscall_rt_sigsuspend(context),
            SyscallNumber::Kill => self.syscall_kill(context),
            SyscallNumber::RtSigreturn => self.syscall_rt_sigreturn(context),
            SyscallNumber::Siglongjmp => self.syscall_siglongjmp(context),
            SyscallNumber::Sigaltstack => self.syscall_sigaltstack(context),
            SyscallNumber::Sigdepth => {let i=self.locate_thread(context.thread.ok_or(KernelError::UnknownThread)?)?;let t=self.thread_table[i].ok_or(KernelError::UnknownThread)?;if t.process!=context.caller{return Err(KernelError::InvalidArgument);} Ok(t.signal_depth as u64)},
            SyscallNumber::ClockGettime => self.syscall_clock_gettime(context),
            SyscallNumber::ClockGetres => self.syscall_clock_getres(context),
            SyscallNumber::GetRandom => self.syscall_getrandom(context),
            SyscallNumber::AmdPstatePolicy => self.syscall_amd_pstate_policy(context),
            SyscallNumber::CpuFreqControl => self.syscall_cpufreq_control(context),
            SyscallNumber::CpuIdlePolicy => self.syscall_cpuidle_policy(context),
            SyscallNumber::GraphicsControl => self.syscall_graphics_control(context),
            SyscallNumber::InputControl => self.syscall_input_control(context),
            SyscallNumber::AudioControl => {
                if ((context.args[0]==0&&context.args[1]==0)||context.args[0]==6)&&self.process_credentials(context.caller)?.euid!=0{
                    return Err(KernelError::Filesystem(VfsError::PermissionDenied));
                }
                audio::control(context.caller.raw(),context.args)
            },
            SyscallNumber::Nanosleep => self.syscall_nanosleep(context),
            SyscallNumber::TimerCreate => self.syscall_timer_create(context),
            SyscallNumber::TimerSettime => self.syscall_timer_settime(context),
            SyscallNumber::TimerGettime => self.syscall_timer_gettime(context),
            SyscallNumber::TimerDelete => self.syscall_timer_delete(context),
            SyscallNumber::Dup => self.syscall_dup(context),
            SyscallNumber::Dup2 => self.syscall_dup2(context),
            SyscallNumber::Dup3 => self.syscall_dup3(context),
            SyscallNumber::Fcntl => self.syscall_fcntl(context),
            SyscallNumber::Ioctl => self.syscall_ioctl(context),
            SyscallNumber::Pipe2 => self.syscall_pipe2(context),
            SyscallNumber::Poll => self.syscall_poll(context),
            SyscallNumber::Pselect => self.syscall_pselect(context),
            SyscallNumber::Eventfd => self.syscall_eventfd(context),
            SyscallNumber::Socket => self.syscall_socket(context),
            SyscallNumber::Bind => self.syscall_bind(context),
            SyscallNumber::Listen => self.syscall_listen(context),
            SyscallNumber::Accept => self.syscall_accept(context),
            SyscallNumber::Connect => self.syscall_connect(context),
            SyscallNumber::Sendmsg => self.syscall_sendmsg(context),
            SyscallNumber::Recvmsg => self.syscall_recvmsg(context),
            SyscallNumber::Clone => self.syscall_clone(context),
            SyscallNumber::Futex => self.syscall_futex(context),
            SyscallNumber::SetThreadArea => self.syscall_set_thread_area(context),
            SyscallNumber::ArchPrctl => self.syscall_arch_prctl(context),
            SyscallNumber::Yield => self.syscall_yield(context),
            SyscallNumber::UserMap => self.syscall_user_map(context),
            SyscallNumber::UserUnmap => self.syscall_user_unmap(context),
            SyscallNumber::Statvfs => self.syscall_statvfs(context),
            SyscallNumber::StatvfsTyped => self.syscall_statvfs_typed(context),
            SyscallNumber::Uname => self.syscall_uname(context),
            SyscallNumber::Sethostname => self.syscall_sethostname(context),
            SyscallNumber::Gettid => self.syscall_gettid(context),
            SyscallNumber::SchedSetaffinity => self.syscall_affinity(context,true),
            SyscallNumber::SchedGetaffinity => self.syscall_affinity(context,false),
            SyscallNumber::SchedGetcpu => {
                let tid=context.thread.ok_or(KernelError::UnknownThread)?;
                Ok(self.core_states.iter().position(|c|c.current_thread==Some(tid)).unwrap_or(0) as u64)
            },
            SyscallNumber::ThreadExit => self.syscall_thread_exit(context),
            SyscallNumber::Umask => self.syscall_umask(context),
            SyscallNumber::Fchown => self.syscall_fchown(context),
            SyscallNumber::Utimensat => self.syscall_utimensat(context),
            SyscallNumber::Times => self.syscall_times(context),
            SyscallNumber::Alarm => {
                self.ensure_process_exists(context.caller)?;
                let seconds=u32::try_from(context.arg(0)).map_err(|_|KernelError::InvalidArgument)?;
                self.timers.set_alarm(context.caller,KERNEL_TIME.now().as_nanos(),seconds)
                    .map(u64::from).map_err(map_timer_error)
            },
        }
    }

    fn syscall_yield(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.ensure_process_exists(context.caller)?;
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let thread_index = self.locate_thread(thread)?;
        let tcb = self.thread_table[thread_index]
            .as_mut()
            .ok_or(KernelError::UnknownThread)?;
        if tcb.process != context.caller {
            return Err(KernelError::SecurityViolation(
                IsolationError::PolicyViolation,
            ));
        }
        if tcb.state == ThreadState::Terminated {
            return Err(KernelError::UnknownThread);
        }
        if tcb.state == ThreadState::Running {
            tcb.mark_ready();
        }
        Ok(0)
    }

    fn syscall_fork(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.fork_task(context.caller, context.thread)
            .map(|pid| pid.raw())
    }

    fn syscall_execve(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let resolved = self.resolve_user_path(context.caller, AT_FDCWD as u64, context.arg(0))?;
        let path = resolved.as_path()?;
        let stat = self.root_fs.stat(path).map_err(KernelError::Filesystem)?;
        if stat.kind != InodeKind::RegularFile {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if !crate::kernel::fs::Permissions::new(stat.mode, stat.uid, stat.gid).allows(
            self.fs_credentials_for(context.caller)?,
            AccessMode::Execute,
        ) {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }

        let argv = exec_vector_metadata(context.arg(1), MAX_EXEC_ARGS)?;
        let envp = exec_vector_metadata(context.arg(2), MAX_EXEC_ENVS)?;
        if argv.truncated || envp.truncated {
            return Err(KernelError::InvalidArgument);
        }
        let image = self.load_exec_image(context.caller, &resolved, stat, argv, envp)?;
        let request = ExecRequest::new(
            context.caller,
            ProcessPath::from_path(path),
            argv,
            envp,
            self.current_credentials(context.caller)?,
            image,
        );

        self.exec_task(request, context.thread)?;
        Ok(0)
    }

    fn syscall_affinity(&mut self,context:SyscallContext,set:bool)->KernelResult<u64>{
        use mirage_mtss::mtss::CpuSet;
        if context.arg(1)<32 {return Err(KernelError::InvalidArgument);}
        let tid=if context.arg(0)==0{context.thread.ok_or(KernelError::UnknownThread)?}else{ThreadId::new(context.arg(0))};
        let t=self.thread_table[self.locate_thread(tid)?].as_ref().ok_or(KernelError::UnknownThread)?;
        if t.process!=context.caller {return Err(KernelError::InvalidArgument);}
        let mtid=Self::mtss_thread_id(tid);
        let online=self.mtss_scheduler.executor_set();
        if set{
            let words=read_user_value::<[u64;4]>(context.arg(2))?;
            let allowed=CpuSet::from_words(words).intersection(online);
            if allowed.is_empty(){return Err(KernelError::InvalidArgument);}
            self.mtss_scheduler.set_thread_affinity(mtid,allowed).map_err(map_mtss_error)?;
            Ok(0)
        }else{
            let allowed=self.mtss_scheduler.thread_affinity(mtid).map_err(map_mtss_error)?.intersection(online);
            write_user_value(context.arg(2),allowed.words())?;
            Ok(0)
        }
    }

    fn syscall_gettid(&self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let tcb = self.thread_table[self.locate_thread(thread)?].ok_or(KernelError::UnknownThread)?;
        if tcb.process != context.caller { return Err(KernelError::UnknownThread); }
        Ok(thread.raw())
    }

    /// Exit only the calling thread. The optional aligned completion word
    /// is published after MTSS removal, so a joiner cannot free a live stack.
    /// All hardware executors have joined before the BSP handles syscalls.
    fn syscall_thread_exit(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let index = self.locate_thread(thread)?;
        let tcb = self.thread_table[index].ok_or(KernelError::UnknownThread)?;
        if tcb.process != context.caller { return Err(KernelError::UnknownThread); }
        let pindex = self.locate_process(context.caller)?;
        let last = self.process_table[pindex].ok_or(KernelError::UnknownProcess)?.thread_count <= 1;
        let address = context.arg(1);
        let key = if address == 0 { None } else { Some(self.futex_key(context.caller, address)?) };
        if last {
            self.exit_task(context.caller, ExitStatus::exited(context.arg(0) as i32));
            return Ok(0);
        }
        let id = Self::mtss_thread_id(thread);
        self.mtss_scheduler.exit_thread(id).map_err(map_mtss_error)?;
        self.mtss_scheduler.reap_thread(id).map_err(map_mtss_error)?;
        self.timers.release_thread(thread);
        self.futexes.remove_thread(thread);
        self.remove_thread_from_cores(thread);
        self.thread_table[index] = None;
        self.update_process_thread_count(context.caller, false);
        if !self.has_runnable_thread(context.caller) {
            let _ = self.set_process_blocked_via_mtss(context.caller, pindex);
        }
        if self.pending_mtss_decision.is_some_and(|d| d.thread == thread) {
            self.pending_mtss_decision = None;
        }
        if let Some(key) = key {
            // Release publication occurs after the last possible worker
            // instruction and before the joiner can return to userspace.
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            write_user_value(address, 1u32)?;
            let mut woken = [None; MAX_THREADS];
            let count = self.futexes.wake(key, MAX_THREADS, &mut woken);
            self.wake_futex_threads(&woken, count, 0)?;
        }
        Ok(0)
    }

    fn syscall_exit(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let status = ExitStatus::exited(context.arg(0) as i32);
        self.exit_task(context.caller, status);

        if let Some(thread) = context.thread {
            let _ = self
                .mtss_scheduler
                .exit_thread(Self::mtss_thread_id(thread));
            self.remove_thread_from_cores(thread);
        }
        let _ = self
            .mtss_scheduler
            .terminate_task(Self::mtss_task_id(context.caller));

        if context.caller.raw() == 1 {
            crate::kprintln!("SPIDER-RS PID1 [FAILED: exited unexpectedly]");
        }

        Ok(0)
    }

    fn syscall_wait4(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.wait_for_child_usage(
            context.caller,
            context.thread,
            context.arg(0) as i64,
            context.arg(1),
            context.arg(2),
            context.arg(3),
        )
    }

    fn syscall_getppid(&self, context: SyscallContext) -> KernelResult<u64> {
        let index = self.locate_process(context.caller)?;
        Ok(self.process_table[index]
            .as_ref()
            .and_then(|pcb| pcb.parent)
            .map(|pid| pid.raw())
            .unwrap_or(0))
    }

    fn syscall_getpgid(&self, context: SyscallContext) -> KernelResult<u64> {
        let pid = if context.arg(0) == 0 { context.caller } else { ProcessId::new(context.arg(0)) };
        let pcb = self.process_table[self.locate_process(pid)?].ok_or(KernelError::UnknownProcess)?;
        Ok(pcb.process_group.raw())
    }

    // The dispatcher launches Bash without job-control support. Give the
    // console its own session/group before its first instruction; forked
    // commands inherit both and remain foreground without tcsetpgrp.
    // Do not include the privileged dispatcher or its other services.
    fn establish_bash_console_session(&mut self, shell: ProcessId) -> KernelResult<()> {
        let index=self.locate_process(shell)?;
        let pcb=self.process_table[index].as_mut().ok_or(KernelError::UnknownProcess)?;
        let group=ProcessGroupId::new(shell.raw());
        pcb.set_session(SessionId::new(shell.raw()));
        pcb.set_process_group(group);
        self.terminal_job_group=Some(group);
        self.terminal_foreground=None;
        self.terminal_controller=None;
        Ok(())
    }

    fn terminal_can_read(&self, pid: ProcessId) -> bool {
        let Some(owner) = self.terminal_owner else { return false; };
        if let Some(group) = self.terminal_job_group {
            let Some(pcb) = self.locate_process(pid).ok().and_then(|i| self.process_table[i]) else { return false; };
            let Some(terminal) = self.locate_process(owner).ok().and_then(|i| self.process_table[i]) else { return false; };
            pcb.session == terminal.session && pcb.process_group == group
        } else { self.terminal_foreground.unwrap_or(owner) == pid }
    }

    fn syscall_setpgid(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let before=self.nonorphan_groups();
        let target = if context.arg(0) == 0 {
            context.caller
        } else {
            ProcessId::new(context.arg(0))
        };
        let pgid = if context.arg(1) == 0 {
            ProcessGroupId::new(target.raw())
        } else {
            ProcessGroupId::new(context.arg(1))
        };
        let caller_index = self.locate_process(context.caller)?;
        let caller_session = self.process_table[caller_index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?
            .session;
        if pgid.raw() != target.raw() && !self.process_table.iter().flatten().any(|p| p.session == caller_session && p.process_group == pgid && p.state != ProcessState::Zombie) {
            return Err(KernelError::InvalidArgument);
        }
        let target_index = self.locate_process(target)?;
        let target_pcb = self.process_table[target_index]
            .as_mut()
            .ok_or(KernelError::UnknownProcess)?;
        if target != context.caller && target_pcb.parent != Some(context.caller) {
            return Err(KernelError::InvalidArgument);
        }
        if target_pcb.session != caller_session || target_pcb.session.raw() == target.raw() {
            return Err(KernelError::InvalidArgument);
        }
        target_pcb.set_process_group(pgid);
        self.notify_new_orphans(&before);
        Ok(0)
    }

    fn syscall_setsid(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let before=self.nonorphan_groups();
        let index = self.locate_process(context.caller)?;
        let sid = SessionId::new(context.caller.raw());
        let pgid = ProcessGroupId::new(context.caller.raw());
        let pcb = self.process_table[index]
            .as_mut()
            .ok_or(KernelError::UnknownProcess)?;
        if pcb.process_group.raw() == context.caller.raw() {
            return Err(KernelError::InvalidArgument);
        }
        pcb.set_session(sid);
        pcb.set_process_group(pgid);
        self.notify_new_orphans(&before);
        Ok(sid.raw())
    }

    fn syscall_uname(&self, context: SyscallContext) -> KernelResult<u64> {
        self.ensure_process_exists(context.caller)?;
        if context.arg(0) == 0 { return Err(KernelError::InvalidPointer); }
        let info = MirageUtsname {
            sysname: uts_field("Mirage"),
            nodename: self.hostname,
            release: uts_field(env!("CARGO_PKG_VERSION")),
            version: uts_field(concat!("Mirage kernel ", env!("CARGO_PKG_VERSION"))),
            machine: uts_field("x86_64"),
        };
        write_user_value(context.arg(0), info)?;
        Ok(0)
    }

    fn syscall_sethostname(&mut self, context: SyscallContext) -> KernelResult<u64> {
        if self.process_credentials(context.caller)?.euid != 0 {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        let length = context.arg(1);
        if length >= UTS_LEN as u64 { return Err(KernelError::InvalidArgument); }
        if length != 0 && context.arg(0) == 0 { return Err(KernelError::InvalidPointer); }
        let mut next = [0; UTS_LEN];
        if length != 0 {
            let bytes = user_slice(context.arg(0), length as usize)?;
            let used = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
            next[..used].copy_from_slice(&bytes[..used]);
        }
        self.hostname = next;
        Ok(0)
    }

    fn syscall_getuid(&self, context: SyscallContext) -> KernelResult<u64> {
        Ok(self.process_credentials(context.caller)?.uid as u64)
    }

    fn syscall_geteuid(&self, context: SyscallContext) -> KernelResult<u64> {
        Ok(self.process_credentials(context.caller)?.euid as u64)
    }

    fn syscall_getgid(&self, context: SyscallContext) -> KernelResult<u64> {
        Ok(self.process_credentials(context.caller)?.gid as u64)
    }

    fn syscall_setuid(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_credential_update(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let uid = u16::try_from(context.arg(0)).map_err(|_| KernelError::InvalidArgument)?;
        self.process_credentials_mut(context.caller)?.set_uid(uid);
        Ok(0)
    }

    fn syscall_setgid(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_credential_update(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let gid = u16::try_from(context.arg(0)).map_err(|_| KernelError::InvalidArgument)?;
        self.process_credentials_mut(context.caller)?.set_gid(gid);
        Ok(0)
    }

    fn syscall_getgroups(&self, context: SyscallContext) -> KernelResult<u64> {
        let credentials = self.process_credentials(context.caller)?;
        let group_count = credentials.supplementary_group_count();
        if context.arg(0) == 0 {
            return Ok(group_count as u64);
        }
        let capacity = context.arg(0) as usize;
        if capacity < group_count {
            return Err(KernelError::InvalidArgument);
        }
        let groups = user_slice_mut_typed::<u32>(context.arg(1), capacity)?;
        let stored = credentials.supplementary_groups();
        let mut idx = 0usize;
        while idx < group_count {
            groups[idx] = stored[idx] as u32;
            idx += 1;
        }
        Ok(group_count as u64)
    }

    fn syscall_setgroups(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_credential_update(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let count = context.arg(0) as usize;
        if count > MAX_SUPPLEMENTARY_GROUPS {
            return Err(KernelError::InvalidArgument);
        }
        let user_groups = user_slice_typed::<u32>(context.arg(1), count)?;
        let mut groups = [0u16; MAX_SUPPLEMENTARY_GROUPS];
        let mut idx = 0usize;
        while idx < count {
            groups[idx] =
                u16::try_from(user_groups[idx]).map_err(|_| KernelError::InvalidArgument)?;
            idx += 1;
        }
        self.process_credentials_mut(context.caller)?
            .set_supplementary_groups(&groups[..count])
            .map_err(|_| KernelError::InvalidArgument)?;
        Ok(0)
    }

    fn syscall_rt_sigaction(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let signal = context.arg(0) as usize;
        if signal == 0 || signal > crate::kernel::process::MAX_SIGNAL_NUMBER { return Err(KernelError::InvalidArgument); }
        let index = self.locate_process(context.caller)?;
        let pcb = self.process_table[index].as_ref().ok_or(KernelError::UnknownProcess)?;
        let root = pcb.address_space_root;
        let old = pcb.signal_actions[signal];
        let new = if context.arg(1) != 0 {
            if matches!(signal,9|19) { return Err(KernelError::InvalidArgument); }
            let action = read_user_value::<SignalAction>(context.arg(1))?;
            if action.flags & !(crate::kernel::process::SA_NOCLDSTOP|0x08000000|0x40000000|0x80000000) != 0 { return Err(KernelError::InvalidArgument); }
            if action.handler > 1 && (!memory::find_user_mapping_protection(root, action.handler, 1).is_some_and(|p| p.execute)
                || !memory::find_user_mapping_protection(root, context.arg(3), 1).is_some_and(|p| p.execute)) {
                return Err(KernelError::InvalidPointer);
            }
            Some(action)
        } else { None };
        if context.arg(2) != 0 { write_user_value(context.arg(2), old)?; }
        if let Some(action) = new {
            let pcb = self.process_table[index].as_mut().ok_or(KernelError::UnknownProcess)?;
            pcb.signal_actions[signal] = action;
            pcb.signal_restorers[signal] = if action.handler > 1 { context.arg(3) } else { 0 };
        }
        Ok(0)
    }

    fn syscall_rt_sigprocmask(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let index = self.locate_thread(thread)?;
        let tcb = self.thread_table[index].as_mut().ok_or(KernelError::UnknownThread)?;
        if tcb.process != context.caller { return Err(KernelError::InvalidArgument); }
        let old = tcb.signal_mask;
        let requested = if context.arg(1) != 0 {
            let requested = read_user_value::<SignalMask>(context.arg(1))?;
            let mut mask = match context.arg(0) {
                0 => SignalMask::from_bits(old.bits() | requested.bits()),
                1 => SignalMask::from_bits(old.bits() & !requested.bits()),
                2 => requested,
                _ => return Err(KernelError::InvalidArgument),
            };
            mask.remove(9); mask.remove(19);
            Some(mask)
        } else { None };
        if context.arg(2) != 0 { write_user_value(context.arg(2), old)?; }
        if let Some(mask) = requested { tcb.set_signal_mask(mask); }
        Ok(0)
    }

    fn syscall_rt_sigsuspend(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread=context.thread.ok_or(KernelError::UnknownThread)?;
        let ti=self.locate_thread(thread)?;
        let t=self.thread_table[ti].ok_or(KernelError::UnknownThread)?;
        if t.process!=context.caller || t.suspend_mask.is_some(){return Err(KernelError::InvalidArgument);}
        if context.arg(0)==0{return Err(KernelError::InvalidPointer);}
        let mut temporary=read_user_value::<SignalMask>(context.arg(0))?;
        temporary.remove(SIGKILL);temporary.remove(19);
        let pi=self.locate_process(context.caller)?;
        let p=self.process_table[pi].ok_or(KernelError::UnknownProcess)?;
        let pending=p.pending_signals.any_unmasked(temporary,|_|true);
        // BSP owns both signal queue and scheduling transitions, so no
        // signal can be inserted between the mask update and blocking.
        let tcb=self.thread_table[ti].as_mut().ok_or(KernelError::UnknownThread)?;
        tcb.suspend_mask=Some(tcb.signal_mask);
        tcb.signal_mask=temporary;
        if !pending{
            if let Err(e)=self.block_thread(thread){
                if let Some(t)=self.thread_table[ti].as_mut(){t.signal_mask=t.suspend_mask.take().unwrap_or(t.signal_mask);}
                return Err(e);
            }
        }
        // The saved return value is exposed only after a handler runs.
        // Signal return restores the pre-suspend mask from its saved frame.
        Err(KernelError::Interrupted)
    }

    fn syscall_kill(&mut self, context: SyscallContext) -> KernelResult<u64> {
        if context.arg(1) > crate::kernel::process::MAX_SIGNAL_NUMBER as u64 { return Err(KernelError::InvalidArgument); }
        self.send_signal(context.caller, context.arg(0) as i64, context.arg(1) as u8)
    }

    fn syscall_rt_sigreturn(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let index = self.locate_thread(thread)?;
        let tcb = self.thread_table[index].as_mut().ok_or(KernelError::UnknownThread)?;
        if tcb.process != context.caller { return Err(KernelError::InvalidArgument); }
        let (saved, mask, _) = tcb.pop_signal_frame().ok_or(KernelError::InvalidArgument)?;
        tcb.context = saved;
        tcb.signal_mask = mask;
        tcb.finish_signal();
        Ok(0)
    }

    // Restore only the userspace integer ABI registers, never selectors,
    // flags, CR3 or other privileged state from an untrusted jump buffer.
    fn syscall_sigaltstack(&mut self,ctx:SyscallContext)->KernelResult<u64>{
        // Native stack_t: sp, flags (32-bit plus padding), size.
        let i=self.locate_thread(ctx.thread.ok_or(KernelError::UnknownThread)?)?;
        let t=self.thread_table[i].ok_or(KernelError::UnknownThread)?;
        if t.process!=ctx.caller{return Err(KernelError::InvalidArgument);}
        let root=self.process_table[self.locate_process(ctx.caller)?].ok_or(KernelError::UnknownProcess)?.address_space_root;
        let active=t.on_signal_altstack(t.context.rsp);
        let new=if ctx.arg(0)!=0 {
            if active{return Err(KernelError::InvalidArgument);}
            let v=read_user_value::<[u64;3]>(ctx.arg(0))?;
            match v[1] as u32 {
                2=>Some((0,0)),
                0=>{if v[2]<8192 || v[0].checked_add(v[2]).is_none() ||
                    !memory::find_user_mapping_protection(root,v[0],usize::try_from(v[2]).map_err(|_|KernelError::InvalidArgument)?).is_some_and(|p|p.read&&p.write) {
                    return Err(KernelError::InvalidPointer);
                } Some((v[0],v[2]))},
                _=>return Err(KernelError::InvalidArgument),
            }
        }else{None};
        if ctx.arg(1)!=0 {write_user_value(ctx.arg(1),[t.signal_alt_base,if active{1}else if t.signal_alt_size==0{2}else{0},t.signal_alt_size])?;}
        if let Some((base,size))=new{let t=self.thread_table[i].as_mut().ok_or(KernelError::UnknownThread)?;t.signal_alt_base=base;t.signal_alt_size=size;}
        Ok(0)
    }

    fn syscall_siglongjmp(&mut self,ctx:SyscallContext)->KernelResult<u64>{
        let thread=ctx.thread.ok_or(KernelError::UnknownThread)?;
        let i=self.locate_thread(thread)?;
        let current=self.thread_table[i].ok_or(KernelError::UnknownThread)?;
        if current.process!=ctx.caller || current.context.privilege_mode!=PrivilegeMode::User{return Err(KernelError::InvalidArgument);}
        let root=self.process_table[self.locate_process(ctx.caller)?].ok_or(KernelError::UnknownProcess)?.address_space_root;
        let ptr=ctx.arg(0);
        let mut bytes=[0u8;88];
        if !memory::find_user_mapping_protection(root,ptr,88).is_some_and(|p|p.read)
            || !memory::copy_from_user(root,ptr,&mut bytes){return Err(KernelError::InvalidPointer);}
        let mut j=[0u64;11];
        for (i,chunk) in bytes.chunks_exact(8).enumerate(){j[i]=u64::from_le_bytes(chunk.try_into().map_err(|_|KernelError::InvalidArgument)?);}
        let sp=j[6];let ip=j[7];
        if j[8]>1 || sp&7!=0 || !memory::find_user_mapping_protection(root,ip,1).is_some_and(|p|p.execute)
            || !sp.checked_sub(8).and_then(|p|memory::find_user_mapping_protection(root,p,8)).is_some_and(|p|p.read&&p.write) {
            return Err(KernelError::InvalidPointer);
        }
        let t=self.thread_table[i].as_mut().ok_or(KernelError::UnknownThread)?;
        if j[10]>t.signal_depth as u64{return Err(KernelError::InvalidArgument);}
        while t.signal_depth>j[10] as usize {
            let (_,mask,_)=t.pop_signal_frame().ok_or(KernelError::InvalidArgument)?;
            t.signal_mask=mask;
        }
        if j[8]!=0 {let mut mask=SignalMask::from_bits(j[9]);mask.remove(9);mask.remove(19);t.signal_mask=mask;}
        t.context.rbx=j[0];t.context.rbp=j[1];t.context.r12=j[2];t.context.r13=j[3];
        t.context.r14=j[4];t.context.r15=j[5];t.context.rsp=sp;t.context.rip=ip;
        let value=ctx.arg(1) as u32;
        t.context.rax=if value==0{1}else{value as u64};
        t.context.clear_trap();
        Ok(0)
    }

    fn syscall_times(&self,context:SyscallContext)->KernelResult<u64>{
        // Native clock_t is signed LP64. 100 Hz accounting, independent
        // of the PIT's divisor. Kernel time is not separately metered yet.
        let pcb=self.process_table[self.locate_process(context.caller)?].as_ref().ok_or(KernelError::UnknownProcess)?;
        let ticks=|ns:u128| (ns/10_000_000).min(i64::MAX as u128) as i64;
        if context.arg(0)!=0{
            write_user_value(context.arg(0),[ticks(pcb.user_time_ns),0,ticks(pcb.waited_user_time_ns),0])?;
        }
        Ok(ticks(KERNEL_TIME.now().as_nanos()) as u64)
    }

    fn syscall_amd_pstate_policy(&self,context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if (1..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
        if context.arg(0)>3{return Err(KernelError::InvalidArgument);}
        let policy=crate::arch::x86_64::pstate::Policy::from_raw(context.arg(0))
            .ok_or(KernelError::InvalidArgument)?;
        if crate::arch::x86_64::pstate::request_policy(policy){Ok(0)}
        else{Err(KernelError::Filesystem(VfsError::Unsupported))}
    }

    fn syscall_cpufreq_control(&self, context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if context.arg(0)>5 || (1..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
        if crate::arch::x86_64::cpufreq::request(context.arg(0)){Ok(0)}
        else{Err(KernelError::Filesystem(VfsError::Unsupported))}
    }

    fn syscall_cpuidle_policy(&self, context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if crate::arch::x86_64::cpuidle::Policy::from_raw(context.arg(0)).is_none() ||
            (1..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
        if crate::arch::x86_64::cpuidle::request(context.arg(0)){Ok(0)}
        else{Err(KernelError::Filesystem(VfsError::Unsupported))}
    }

    fn syscall_input_control(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let owner = context.caller.raw();
        if context.arg(0) == 2 && (1..6).all(|i| context.arg(i) == 0) {
            input::release_owner(owner); return Ok(0);
        }
        if !self.terminal_can_read(context.caller) {
            input::release_owner(owner);
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        match context.arg(0) {
            0 if (1..6).all(|i| context.arg(i) == 0) => {
                input::grab(owner).map_err(KernelError::Filesystem)?;
                self.terminal_line.flush(); Ok(0)
            }
            1 if context.arg(2) > 0 && context.arg(2) <= 64 && (3..6).all(|i| context.arg(i) == 0) => {
                let output = user_slice_mut_typed::<device::MirageInputEvent>(context.arg(1), context.arg(2) as usize)?;
                input::read_grabbed(owner, output, KERNEL_TIME.now().as_nanos().min(u128::from(u64::MAX)) as u64)
                    .map(|n| n as u64).map_err(KernelError::Filesystem)
            }
            _ => Err(KernelError::InvalidArgument)
        }
    }

    fn syscall_graphics_control(&self, context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0{
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if context.arg(0)==12 {
            if (1..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
            return dma::self_test(&self.security, context.caller);
        }
        if context.arg(0)==13 {
            if context.arg(1)>1||(2..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
            return dma::domain_test(&self.security,context.caller,context.arg(1)==1);
        }
        if context.arg(0)==14 {
            let mode=context.arg(3);
            if mode>9||(4..6).any(|i|context.arg(i)!=0){return Err(KernelError::InvalidArgument);}
            if mode==8||mode==9{
                let len=usize::try_from(context.arg(2)).map_err(|_|KernelError::InvalidArgument)?;
                if mode==8{
                    if !(32..=1800).contains(&len){return Err(KernelError::InvalidArgument);}
                    let mut copy=[0u8;1800];copy[..len].copy_from_slice(user_slice(context.arg(1),len)?);
                    return dma::ax200_link_io(&self.security,context.caller,Some(&copy[..len]),None);
                }
                if len!=1800{return Err(KernelError::InvalidArgument);}
                return dma::ax200_link_io(&self.security,context.caller,None,Some(user_slice_mut(context.arg(1),len)?));
            }
            if mode>=3{
                let selector=context.arg(1);
                if context.arg(2)!=0||(!matches!(mode,6|7)&&selector!=0)||(matches!(mode,6|7)&&(selector==0||selector>>48!=0||selector&(1<<40)!=0)){return Err(KernelError::InvalidArgument);}
                return dma::ax200_control(&self.security,context.caller,mode as u8,selector);
            }
            let len=usize::try_from(context.arg(2)).map_err(|_|KernelError::InvalidArgument)?;
            if !(88..=2*1024*1024).contains(&len){return Err(KernelError::InvalidArgument);}
            return dma::ax200_test(&self.security,context.caller,user_slice(context.arg(1),len)?,mode as u8);
        }
        let max_op=if cfg!(feature="hw-amdgpu-stage3"){16}else{9};
        if context.arg(0)>max_op || (!cfg!(feature="hw-amdgpu") && context.arg(0)>6){return Err(KernelError::InvalidArgument);}
        graphics::control(context.caller.raw(),context.args)
    }

    fn syscall_getrandom(&self, context: SyscallContext) -> KernelResult<u64> {
        if context.arg(2)!=0 || (3..6).any(|i|context.arg(i)!=0) ||
            context.arg(1)>isize::MAX as u64 {return Err(KernelError::InvalidArgument);}
        let count=(context.arg(1) as usize).min(crate::arch::x86_64::rng::MAX_READ);
        let buffer=user_slice_mut(context.arg(0),count)?;
        fs::rng::read(buffer).map(|n|n as u64).map_err(KernelError::Filesystem)
    }

    fn syscall_clock_getres(&self, context: SyscallContext) -> KernelResult<u64> {
        match context.arg(0) {
            0 => { KERNEL_TIME.realtime_nanos().ok_or(KernelError::Filesystem(VfsError::Unsupported))?; }
            1 => {}
            _ => return Err(KernelError::InvalidArgument),
        }
        if context.arg(1)!=0 {
            validate_user_access(context.arg(1),core::mem::size_of::<MirageTimespec>(),true)?;
            write_user_value(context.arg(1),nanos_to_timespec(u128::from(crate::arch::x86_64::clock::resolution_ns())))?;
        }
        Ok(0)
    }

    fn syscall_clock_gettime(&self, context: SyscallContext) -> KernelResult<u64> {
        let nanos = match context.arg(0) {
            0 => KERNEL_TIME.realtime_nanos().ok_or(KernelError::Filesystem(VfsError::Unsupported))?,
            1 => KERNEL_TIME.now().as_nanos(),
            _ => return Err(KernelError::InvalidArgument),
        };
        validate_user_access(context.arg(1),core::mem::size_of::<MirageTimespec>(),true)?;
        write_user_value(context.arg(1), nanos_to_timespec(nanos))?;
        Ok(0)
    }

    fn syscall_nanosleep(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let requested = read_user_value::<MirageTimespec>(context.arg(0))?;
        if context.arg(1) != 0 {
            let _ = user_out_ptr::<MirageTimespec>(context.arg(1))?;
        }
        let duration_ns = timespec_to_nanos(requested)?;
        if duration_ns == 0 {
            return Ok(0);
        }

        let wake_deadline = KERNEL_TIME.now().as_nanos().saturating_add(duration_ns);
        self.timers
            .add_sleep(context.caller, context.thread, wake_deadline)
            .map_err(map_timer_error)?;
        if let Some(thread) = context.thread {
            if let Err(error) = self.block_thread(thread) {
                self.timers.release_thread(thread);
                return Err(error);
            }
        } else {
            let process_index = self.locate_process(context.caller)?;
            self.block_process_at_index(context.caller, process_index);
        }

        if context.arg(1) != 0 {
            write_user_value(
                context.arg(1),
                MirageTimespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                },
            )?;
        }

        Ok(0)
    }

    fn syscall_timer_create(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.ensure_process_exists(context.caller)?;
        let timer_id_out = context.arg(2);
        let _ = user_out_ptr::<u64>(timer_id_out)?;
        let id = self
            .timers
            .create_timer(context.caller)
            .map_err(map_timer_error)?;
        write_user_value(timer_id_out, id)?;
        Ok(0)
    }

    fn syscall_timer_settime(&mut self, context: SyscallContext) -> KernelResult<u64> {
        const TIMER_ABSTIME: u64 = 1;

        let timer_id = context.arg(0);
        if timer_id==0{return Err(KernelError::InvalidArgument);}
        let flags = context.arg(1);
        if flags & !TIMER_ABSTIME != 0 {
            return Err(KernelError::InvalidArgument);
        }

        let requested = read_user_value::<MirageItimerspec>(context.arg(2))?;
        let old_value_out = context.arg(3);
        if old_value_out != 0 {
            let _ = user_out_ptr::<MirageItimerspec>(old_value_out)?;
        }
        let value_ns = timespec_to_nanos(requested.it_value)?;
        let interval_ns = timespec_to_nanos(requested.it_interval)?;
        let now_ns = KERNEL_TIME.now().as_nanos();
        let deadline = if value_ns == 0 {
            None
        } else if flags & TIMER_ABSTIME != 0 {
            Some(value_ns)
        } else {
            Some(now_ns.saturating_add(value_ns))
        };

        let previous = self
            .timers
            .set_timer(context.caller, timer_id, deadline, interval_ns)
            .map_err(map_timer_error)?;

        if old_value_out != 0 {
            write_user_value(old_value_out, timer_to_itimerspec(previous, now_ns))?;
        }

        Ok(0)
    }

    fn syscall_timer_gettime(&mut self, context: SyscallContext) -> KernelResult<u64> {
        if context.arg(0)==0{return Err(KernelError::InvalidArgument);}
        let _ = user_out_ptr::<MirageItimerspec>(context.arg(1))?;
        let timer = self
            .timers
            .timer(context.caller, context.arg(0))
            .map_err(map_timer_error)?;
        write_user_value(
            context.arg(1),
            timer_to_itimerspec(timer, KERNEL_TIME.now().as_nanos()),
        )?;
        Ok(0)
    }

    fn syscall_timer_delete(&mut self, context: SyscallContext) -> KernelResult<u64> {
        if context.arg(0)==0{return Err(KernelError::InvalidArgument);}
        self.timers
            .delete_timer(context.caller, context.arg(0))
            .map_err(map_timer_error)?;
        Ok(0)
    }

    fn syscall_dup(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.duplicate_fd(
            context.caller,
            context.arg(0) as usize,
            0,
            DescriptorFlags::EMPTY,
        )
    }

    fn syscall_dup2(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.duplicate_fd_to(
            context.caller,
            context.arg(0) as usize,
            context.arg(1) as usize,
            DescriptorFlags::EMPTY,
            false,
        )
    }

    fn syscall_dup3(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let flags = context.arg(2);
        if flags & !O_CLOEXEC_RAW != 0 || context.arg(0) == context.arg(1) {
            return Err(KernelError::InvalidArgument);
        }
        let descriptor_flags = if flags & O_CLOEXEC_RAW != 0 {
            DescriptorFlags::CLOSE_ON_EXEC
        } else {
            DescriptorFlags::EMPTY
        };
        self.duplicate_fd_to(
            context.caller,
            context.arg(0) as usize,
            context.arg(1) as usize,
            descriptor_flags,
            true,
        )
    }

    fn syscall_fcntl(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let fd = context.arg(0) as usize;
        match context.arg(1) {
            F_DUPFD => self.duplicate_fd(
                context.caller,
                fd,
                context.arg(2) as usize,
                DescriptorFlags::EMPTY,
            ),
            F_DUPFD_CLOEXEC => self.duplicate_fd(
                context.caller,
                fd,
                context.arg(2) as usize,
                DescriptorFlags::CLOSE_ON_EXEC,
            ),
            F_GETFD => Ok(self
                .process_files(context.caller)?
                .get(fd)
                .map_err(map_process_file_table_error)?
                .flags()
                .bits() as u64),
            F_SETFD => {
                let flags = if context.arg(2) & FD_CLOEXEC != 0 {
                    DescriptorFlags::CLOSE_ON_EXEC
                } else {
                    DescriptorFlags::EMPTY
                };
                self.process_files_mut(context.caller)?
                    .get_mut(fd)
                    .map_err(map_process_file_table_error)?
                    .set_flags(flags);
                Ok(0)
            }
            F_GETFL => {
                let description = self.fd_description(context.caller, fd)?;
                Ok(self.open_files.status_flags(description).map_err(map_file_table_error)? as u64)
            }
            F_SETFL => {
                let description=self.fd_description(context.caller,fd)?;
                let raw=context.arg(2);
                // Only mutable O_APPEND and O_NONBLOCK; tolerate immutable F_GETFL bits.
                if raw & !(0o400000|0o200000|0o4000|0o2000|3) != 0 {return Err(KernelError::InvalidArgument);}
                self.open_files.set_status_flags(description,raw as u32).map_err(map_file_table_error)?;
                Ok(0)
            }
            _ => Err(KernelError::InvalidArgument),
        }
    }

    fn syscall_ioctl(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let fd = context.arg(0) as usize;
        let request = context.arg(1);
        let arg = context.arg(2);
        let object = self.fd_object(context.caller, fd)?;
        if matches!(object,DescriptorObject::Device(h) if h.is_pseudo()){
            if request==FIONREAD && matches!(object,DescriptorObject::Device(h) if h.is_null()){write_user_value(arg,0i32)?;return Ok(0);}
            return Err(KernelError::InvalidArgument);
        }
        match request {
            // Console descriptor identity, independent of framebuffer presence.
            0x6d01 => if matches!(object, DescriptorObject::Console(_)) { Ok(0) } else { Err(KernelError::InvalidArgument) },
            // Native fixed-layout termios, not Linux's kernel struct.
            0x5401 | 0x5402 | 0x5403 | 0x5404 => {
                if !matches!(object, DescriptorObject::Console(_)) { return Err(KernelError::InvalidArgument); }
                let owner=self.terminal_owner.ok_or(KernelError::InvalidArgument)?;
                let terminal=self.process_table[self.locate_process(owner)?].ok_or(KernelError::UnknownProcess)?;
                let caller=self.process_table[self.locate_process(context.caller)?].ok_or(KernelError::UnknownProcess)?;
                if terminal.session != caller.session { return Err(KernelError::InvalidArgument); }
                if request==0x5401 {write_user_value(arg,self.terminal_line.settings)?;}
                else {
                    if context.caller!=owner && !self.terminal_can_read(context.caller) {self.background_terminal_signal(context,22)?;}
                    let settings=read_user_value::<tty_line::Termios>(arg)?;
                    if !settings.supported(){return Err(KernelError::InvalidArgument);}
                    if request==0x5404 {
                        self.terminal_line.flush();
                        let mut byte=[0u8;1];
                        for _ in 0..256 {if input::read_terminal_input(&mut byte)==0{break;}}
                    }
                    if !self.terminal_line.configure(settings){return Err(KernelError::InvalidArgument);}
                }
                Ok(0)
            }
            // TIOCGPGRP/TIOCSPGRP: same-session foreground process group.
            0x540f | 0x5410 => {
                if !matches!(object, DescriptorObject::Console(_)) { return Err(KernelError::InvalidArgument); }
                let owner = self.terminal_owner.ok_or(KernelError::InvalidArgument)?;
                let active = self.terminal_foreground.unwrap_or(owner);
                let caller = self.process_table[self.locate_process(context.caller)?].ok_or(KernelError::UnknownProcess)?;
                let foreground = self.process_table[self.locate_process(active)?].ok_or(KernelError::UnknownProcess)?;
                let terminal_owner = self.process_table[self.locate_process(owner)?].ok_or(KernelError::UnknownProcess)?;
                if caller.session != terminal_owner.session { return Err(KernelError::InvalidArgument); }
                if request == 0x540f {
                    write_user_value(arg, self.terminal_job_group.unwrap_or(foreground.process_group).raw() as i32)?;
                } else {
                    if context.caller != owner && context.caller != active && self.terminal_controller != Some(context.caller) { return Err(KernelError::InvalidArgument); }
                    let pgid = read_user_value::<i32>(arg)?;
                    if pgid <= 0 { return Err(KernelError::InvalidArgument); }
                    let target = self.process_table.iter().flatten().find(|p| p.session == caller.session &&
                        p.process_group.raw() == pgid as u64 && p.state != ProcessState::Zombie &&
                        (p.pid == caller.pid || p.parent == Some(caller.pid) || p.pid == owner))
                        .map(|p| p.pid).ok_or(KernelError::UnknownProcess)?;
                    self.terminal_controller = if context.caller == owner { None } else { Some(context.caller) };
                    self.terminal_job_group = Some(ProcessGroupId::new(pgid as u64));
                    self.terminal_foreground = if target == owner { None } else { Some(target) };
                }
                Ok(0)
            }
            #[cfg(feature = "hw-framebuffer")]
            0x5413 => {
                if !matches!(object, DescriptorObject::Console(_)) { return Err(KernelError::InvalidArgument); }
                let size = crate::arch::x86_64::framebuffer_console::terminal_geometry().ok_or(KernelError::InvalidArgument)?;
                write_user_value(arg, size)?;
                Ok(0)
            }
            FIONREAD => {
                let out = user_out_ptr::<u32>(arg)?;
                let available = match object {
                    DescriptorObject::Regular(file) => {
                        let stat = self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?;
                        stat.size.saturating_sub(file.cursor()).min(u32::MAX as u64) as u32
                    }
                    DescriptorObject::Pipe(endpoint) => self
                        .pipes
                        .get(endpoint.id().raw())
                        .and_then(|entry| *entry)
                        .map(|pipe| pipe.len as u32)
                        .ok_or(KernelError::InvalidArgument)?,
                    DescriptorObject::EventFd(id) => self
                        .eventfds
                        .get(id.raw())
                        .and_then(|entry| *entry)
                        .map(|eventfd| if eventfd.counter > 0 { 8 } else { 0 })
                        .ok_or(KernelError::InvalidArgument)?,
                    DescriptorObject::Device(_)
                    | DescriptorObject::Socket(_)
                    | DescriptorObject::Console(_) => 0,
                };
                unsafe { out.write(available) };
                Ok(0)
            }
            BLKSSZGET => match object {
                DescriptorObject::Device(handle) => {
                    let out = user_out_ptr::<u32>(arg)?;
                    let value = self
                        .devices
                        .sector_size(handle.id())
                        .map_err(KernelError::DeviceFault)? as u32;
                    unsafe { out.write(value) };
                    Ok(0)
                }
                _ => Err(KernelError::InvalidArgument),
            },
            BLKGETSIZE64 => match object {
                DescriptorObject::Device(handle) => {
                    let out = user_out_ptr::<u64>(arg)?;
                    let size = self
                        .devices
                        .sector_size(handle.id())
                        .and_then(|sector_size| {
                            self.devices
                                .sector_count(handle.id())
                                .map(|sectors| sectors.saturating_mul(sector_size as u64))
                        })
                        .map_err(KernelError::DeviceFault)?;
                    unsafe { out.write(size) };
                    Ok(0)
                }
                _ => Err(KernelError::InvalidArgument),
            },
            MIRAGE_IOCTL_DEVICE_INFO => match object {
                DescriptorObject::Device(handle) => {
                    let out = user_out_ptr::<MirageDeviceDescriptor>(arg)?;
                    let descriptor = self
                        .device_info(handle.id())
                        .ok_or(KernelError::DeviceNotFound)?;
                    unsafe { out.write(MirageDeviceDescriptor::from_descriptor(descriptor)) };
                    Ok(0)
                }
                _ => Err(KernelError::InvalidArgument),
            },
            _ => Err(KernelError::InvalidArgument),
        }
    }

    fn syscall_pipe2(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let out = user_slice_mut_typed::<i32>(context.arg(0), 2)?;
        let flags = context.arg(1);
        if flags & !PIPE2_SUPPORTED_FLAGS != 0 {
            return Err(KernelError::InvalidArgument);
        }
        let pipe_id = self.allocate_pipe()?;
        let descriptor_flags = descriptor_flags_from_raw(flags);
        let read_description = self
            .open_files
            .insert_object(DescriptorObject::Pipe(PipeEndpoint::new(
                pipe_id,
                PipeDirection::Read,
            )))
            .map_err(map_file_table_error)?;
        let write_description =
            match self
                .open_files
                .insert_object(DescriptorObject::Pipe(PipeEndpoint::new(
                    pipe_id,
                    PipeDirection::Write,
                ))) {
                Ok(description) => description,
                Err(error) => {
                    let _ = self.close_open_description(read_description);
                    self.pipes[pipe_id.raw()] = None;
                    return Err(map_file_table_error(error));
                }
            };
        self.open_files.set_status_flags(read_description,flags as u32).map_err(map_file_table_error)?;
        self.open_files.set_status_flags(write_description,flags as u32).map_err(map_file_table_error)?;
        let read_fd = match self
            .process_files_mut(context.caller)?
            .open(read_description, descriptor_flags)
        {
            Ok(fd) => fd,
            Err(error) => {
                let _ = self.close_open_description(read_description);
                let _ = self.close_open_description(write_description);
                self.pipes[pipe_id.raw()] = None;
                return Err(map_process_file_table_error(error));
            }
        };
        let write_fd = match self
            .process_files_mut(context.caller)?
            .open(write_description, descriptor_flags)
        {
            Ok(fd) => fd,
            Err(error) => {
                let closed_read = self
                    .process_files_mut(context.caller)
                    .ok()
                    .and_then(|files| files.close(read_fd).ok());
                if let Some(descriptor) = closed_read {
                    let _ = self.close_open_description(descriptor.description());
                }
                let _ = self.close_open_description(write_description);
                self.pipes[pipe_id.raw()] = None;
                return Err(map_process_file_table_error(error));
            }
        };
        out[0] = read_fd as i32;
        out[1] = write_fd as i32;
        Ok(0)
    }

    fn syscall_poll(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let fds = user_slice_mut_typed::<MiragePollFd>(context.arg(0), context.arg(1) as usize)?;
        let timeout_ms = context.arg(2) as i32;
        self.poll_descriptors(context.caller, context.thread, fds, timeout_ms)
    }

    fn syscall_pselect(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let fds = user_slice_mut_typed::<MiragePollFd>(context.arg(0), context.arg(1) as usize)?;
        let timeout_ms = if context.arg(2) == 0 {
            -1
        } else {
            let timeout = read_user_value::<MirageTimespec>(context.arg(2))?;
            let nanos = timespec_to_nanos(timeout)?;
            let millis = (nanos / 1_000_000).min(i32::MAX as u128) as i32;
            millis
        };
        self.poll_descriptors(context.caller, context.thread, fds, timeout_ms)
    }

    fn syscall_eventfd(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let initial = context.arg(0) as u32 as u64;
        let flags = context.arg(1);
        if flags & !EVENTFD_SUPPORTED_FLAGS != 0 || flags & O_DIRECT_RAW != 0 {
            return Err(KernelError::InvalidArgument);
        }
        let id = self.allocate_eventfd(initial, flags & EFD_SEMAPHORE != 0)?;
        let description = match self.open_files.insert_object(DescriptorObject::EventFd(id)) {
            Ok(description) => description,
            Err(error) => {
                self.eventfds[id.raw()] = None;
                return Err(map_file_table_error(error));
            }
        };
        self.open_files.set_status_flags(description,flags as u32).map_err(map_file_table_error)?;
        match self
            .process_files_mut(context.caller)?
            .open(description, descriptor_flags_from_raw(flags))
        {
            Ok(fd) => Ok(fd as u64),
            Err(error) => {
                let _ = self.close_open_description(description);
                self.eventfds[id.raw()] = None;
                Err(map_process_file_table_error(error))
            }
        }
    }

    fn syscall_socket(&mut self, context: SyscallContext) -> KernelResult<u64> {
        if context.arg(0)==1{
            return match (context.arg(3),context.arg(4),context.arg(5)){
                (0,0,0)=>self.local_socket(context),
                (1,_,0)=>self.local_socketpair(context),
                _=>Err(KernelError::InvalidArgument),
            };
        }
        let domain = i32::try_from(context.arg(0)).map_err(|_| KernelError::InvalidArgument)?;
        let socket_type =
            i32::try_from(context.arg(1)).map_err(|_| KernelError::InvalidArgument)?;
        let protocol = i32::try_from(context.arg(2)).map_err(|_| KernelError::InvalidArgument)?;
        if domain < 0 || socket_type < 0 {
            return Err(KernelError::InvalidArgument);
        }

        let handle = self.allocate_socket_handle()?;
        let description = match self
            .open_files
            .insert_object(DescriptorObject::Socket(handle))
        {
            Ok(description) => description,
            Err(error) => return Err(map_file_table_error(error)),
        };
        let fd = match self
            .process_files_mut(context.caller)?
            .open(description, DescriptorFlags::EMPTY)
        {
            Ok(fd) => fd,
            Err(error) => {
                let _ = self.close_open_description(description);
                return Err(map_process_file_table_error(error));
            }
        };

        let request = NetworkSocketRequest {
            header: self.network_request_header(
                NetworkOpcode::Socket,
                context.caller,
                socket_type as u32,
            ),
            socket_handle: handle.raw(),
            domain,
            socket_type,
            protocol,
            reserved: 0,
        };
        if let Err(error) = self.send_network_request(context.caller, &request) {
            if let Ok(descriptor) = self
                .process_files_mut(context.caller)
                .and_then(|files| files.close(fd).map_err(map_process_file_table_error))
            {
                let _ = self.close_open_description(descriptor.description());
            }
            return Err(error);
        }

        Ok(fd as u64)
    }

    fn syscall_bind(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let handle = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(handle){return self.local_bind(context,handle);}
        let addr_ptr = context.arg(1);
        let addr_len = u32::try_from(context.arg(2)).map_err(|_| KernelError::InvalidArgument)?;
        validate_user_range(addr_ptr, addr_len as usize)?;
        let request = NetworkSockaddrRequest {
            header: self.network_request_header(NetworkOpcode::Bind, context.caller, 0),
            socket_handle: handle.raw(),
            addr_ptr,
            addr_len,
            value: 0,
            result_addr_len_ptr: 0,
            accepted_socket_handle: 0,
        };
        self.send_network_request(context.caller, &request)?;
        Ok(0)
    }

    fn syscall_listen(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let handle = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(handle){return self.local_listen(context,handle);}
        let backlog = i32::try_from(context.arg(1)).map_err(|_| KernelError::InvalidArgument)?;
        if backlog < 0 {
            return Err(KernelError::InvalidArgument);
        }
        let request = NetworkSockaddrRequest {
            header: self.network_request_header(NetworkOpcode::Listen, context.caller, 0),
            socket_handle: handle.raw(),
            addr_ptr: 0,
            addr_len: 0,
            value: backlog,
            result_addr_len_ptr: 0,
            accepted_socket_handle: 0,
        };
        self.send_network_request(context.caller, &request)?;
        Ok(0)
    }

    fn syscall_accept(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let listener = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(listener){return self.local_accept(context,listener);}
        let addr_ptr = context.arg(1);
        let addr_len_ptr = context.arg(2);
        if addr_ptr != 0 {
            if addr_len_ptr == 0 {
                return Err(KernelError::InvalidPointer);
            }
            let addr_len = read_user_value::<u32>(addr_len_ptr)?;
            validate_user_range(addr_ptr, addr_len as usize)?;
        } else if addr_len_ptr != 0 {
            let _ = read_user_value::<u32>(addr_len_ptr)?;
        }
        let accepted = self.allocate_socket_handle()?;
        let description = self
            .open_files
            .insert_object(DescriptorObject::Socket(accepted))
            .map_err(map_file_table_error)?;
        let fd = match self
            .process_files_mut(context.caller)?
            .open(description, DescriptorFlags::EMPTY)
        {
            Ok(fd) => fd,
            Err(error) => {
                let _ = self.close_open_description(description);
                return Err(map_process_file_table_error(error));
            }
        };
        let request = NetworkSockaddrRequest {
            header: self.network_request_header(NetworkOpcode::Accept, context.caller, 0),
            socket_handle: listener.raw(),
            addr_ptr,
            addr_len: 0,
            value: 0,
            result_addr_len_ptr: addr_len_ptr,
            accepted_socket_handle: accepted.raw(),
        };
        if let Err(error) = self.send_network_request(context.caller, &request) {
            if let Ok(descriptor) = self
                .process_files_mut(context.caller)
                .and_then(|files| files.close(fd).map_err(map_process_file_table_error))
            {
                let _ = self.close_open_description(descriptor.description());
            }
            return Err(error);
        }

        Ok(fd as u64)
    }

    fn syscall_connect(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let handle = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(handle){return self.local_connect(context,handle);}
        let addr_ptr = context.arg(1);
        let addr_len = u32::try_from(context.arg(2)).map_err(|_| KernelError::InvalidArgument)?;
        validate_user_range(addr_ptr, addr_len as usize)?;
        let request = NetworkSockaddrRequest {
            header: self.network_request_header(NetworkOpcode::Connect, context.caller, 0),
            socket_handle: handle.raw(),
            addr_ptr,
            addr_len,
            value: 0,
            result_addr_len_ptr: 0,
            accepted_socket_handle: 0,
        };
        self.send_network_request(context.caller, &request)?;
        Ok(0)
    }

    fn syscall_sendmsg(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let handle = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(handle){return self.local_sendmsg(context,handle);}
        let message_ptr = context.arg(1);
        validate_user_range(message_ptr, 1)?;
        let request = NetworkSendmsgRequest {
            header: self.network_request_header(NetworkOpcode::Sendmsg, context.caller, 0),
            socket_handle: handle.raw(),
            message_ptr,
            flags: context.arg(2),
            reserved: 0,
        };
        self.send_network_request(context.caller, &request)?;
        Ok(0)
    }

    fn syscall_recvmsg(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let handle = self.socket_handle_for_fd(context.caller, context.arg(0) as usize)?;
        if local_socket::is_local(handle){return self.local_recvmsg(context,handle);}
        let message_ptr = context.arg(1);
        validate_user_range(message_ptr, 1)?;
        let request = NetworkRecvmsgRequest {
            header: self.network_request_header(NetworkOpcode::Recvmsg, context.caller, 0),
            socket_handle: handle.raw(),
            message_ptr,
            flags: context.arg(2),
            reserved: 0,
        };
        self.send_network_request(context.caller, &request)?;
        Ok(0)
    }

    fn syscall_clone(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let entry_point = context.arg(0);
        let priority = decode_priority(context.arg(1))?;
        let flags = context.arg(2);
        let request = if flags == 0 && context.arg(3) == 0 && context.arg(4) == 0 {
            CloneTaskRequest::legacy_thread(context.caller, context.thread, entry_point, priority)
        } else {
            let tls_base = if context.arg(3) == 0 {
                None
            } else {
                Some(context.arg(3))
            };
            let child_stack = if context.arg(4) == 0 {
                None
            } else {
                Some(context.arg(4))
            };
            CloneTaskRequest::new(
                context.caller,
                context.thread,
                entry_point,
                priority,
                child_stack,
                tls_base,
                flags,
            )
        };
        self.clone_thread(request).map(|thread| thread.raw())
    }

    fn syscall_futex(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let uaddr = context.arg(0);
        let operation = context.arg(1);
        let value = context.arg(2) as i32;
        let timeout_ptr = context.arg(3);
        let command = operation & FUTEX_CMD_MASK;
        let key = self.futex_key(context.caller, uaddr)?;

        match command {
            FUTEX_WAIT => {
                let thread = context.thread.ok_or(KernelError::UnknownThread)?;
                let observed = read_user_value::<i32>(uaddr)?;
                if observed != value {
                    return Err(KernelError::MessageQueueEmpty);
                }
                let deadline = if timeout_ptr == 0 {
                    None
                } else {
                    let requested = read_user_value::<MirageTimespec>(timeout_ptr)?;
                    let duration_ns = timespec_to_nanos(requested)?;
                    Some(KERNEL_TIME.now().as_nanos().saturating_add(duration_ns))
                };
                self.futexes
                    .enqueue(key, thread, deadline)
                    .map_err(|_| KernelError::AllocationFailed)?;
                self.block_thread(thread)?;
                Ok(0)
            }
            FUTEX_WAKE => {
                let limit = if value < 0 { 0 } else { value as usize };
                let mut woken_threads = [None; MAX_THREADS];
                let count = self.futexes.wake(key, limit, &mut woken_threads);
                self.wake_futex_threads(&woken_threads, count, 0)?;
                Ok(count as u64)
            }
            _ => Err(KernelError::InvalidArgument),
        }
    }

    fn syscall_set_thread_area(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        let base = context.arg(0);
        validate_tls_base(base)?;
        self.set_thread_fs_base(thread, base)
    }

    fn syscall_arch_prctl(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let thread = context.thread.ok_or(KernelError::UnknownThread)?;
        match context.arg(0) {
            ARCH_SET_FS => {
                let base = context.arg(1);
                validate_tls_base(base)?;
                self.set_thread_fs_base(thread, base)
            }
            ARCH_SET_GS => {
                let base = context.arg(1);
                validate_tls_base(base)?;
                self.set_thread_gs_base(thread, base)
            }
            ARCH_GET_FS => {
                let base = self.thread_fs_base(thread)?;
                write_user_value::<u64>(context.arg(1), base)?;
                Ok(0)
            }
            ARCH_GET_GS => {
                let base = self.thread_gs_base(thread)?;
                write_user_value::<u64>(context.arg(1), base)?;
                Ok(0)
            }
            _ => Err(KernelError::InvalidArgument),
        }
    }

    fn syscall_spawn(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let raw = copy_user_path_with_len(context.arg(0), context.arg(1) as usize)?;
        let resolved = self.resolve_path_str(context.caller,AT_FDCWD as u64,raw.as_str())?;
        #[cfg(not(test))]
        if context.caller.raw() == 1 && resolved.as_str() == crate::kernel::boot_runtime::BOOTRT_MOUNTED_DISPATCHER {
            let image = self.boot_runtime_image.as_ref().and_then(|fs| fs.file_bytes(resolved.as_str()))
                .ok_or(KernelError::Filesystem(VfsError::NotFound))?;
            return match self.spawn_boot_dispatcher(context.caller, image) {
                Ok(pid) => {
                    self.boot_dispatcher_pid = Some(pid);
                    crate::kprintln!("[pid1] dispatcher admitted pid={}", pid.raw());
                    Ok(pid.raw())
                }
                Err(error) => {
                    crate::kprintln!("[pid1] dispatcher spawn failed: {:?}", error);
                    Err(error)
                }
            };
        }
        let path = resolved.as_path()?;
        let stat = match self.root_fs.stat(path) {
            Ok(stat) => stat,
            #[cfg(test)]
            Err(VfsError::NotFound) if is_test_spawn_path(resolved.as_str()) => {
                return self
                    .spawn_test_loaded_task(context.caller, resolved.as_str())
                    .map(|pid| pid.raw());
            }
            Err(error) => return Err(KernelError::Filesystem(error)),
        };
        if stat.kind != InodeKind::RegularFile {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }

        let argv = exec_vector_metadata_with_count(
            context.arg(2),
            context.arg(3) as usize,
            MAX_EXEC_ARGS,
        )?;
        let envp = exec_vector_metadata_with_count(
            context.arg(4),
            context.arg(5) as usize,
            MAX_EXEC_ENVS,
        )?;
        // Only the boot dispatcher may designate GNU Bash as the system
        // console. Ordinary Bash invocations must not acquire the tty.
        let bash_console = self.boot_dispatcher_pid == Some(context.caller)
            && matches!(resolved.as_str(), "/bin/bash" | "/usr/bin/bash");
        let terminal = resolved.as_str() == "/usr/bin/terminator-rs" || bash_console;
        if terminal {
            self.security.authorize_service_control(context.caller)
                .map_err(KernelError::SecurityViolation)?;
            if self.terminal_owner.is_some() { return Err(KernelError::InvalidArgument); }
        }
        let foreground = self.terminal_owner == Some(context.caller);
        if foreground && self.terminal_foreground.is_some() { return Err(KernelError::InvalidArgument); }
        let child = self.spawn_loaded_task(
            context.caller, &resolved, stat, argv, envp, ProcessPriority::Normal,
            self.current_credentials(context.caller)?,
        )?;
        if foreground {
            self.terminal_job_group = None;
            self.terminal_controller = None;
            self.terminal_foreground = Some(child);
        }
        if self.boot_dispatcher_pid == Some(context.caller)
            && resolved.as_str() == "/usr/bin/m1-terminal" {
            self.boot_m1_pid = Some(child);
        }
        if terminal {
            let index = self.locate_process(child)?;
            let mut files = self.process_table[index].as_ref().ok_or(KernelError::UnknownProcess)?.files;
            // A dispatcher should not pass an unrelated file as stdin.
            if files.get(0).is_ok() {
                let _ = self.exit_process(child, ExitStatus::exited(1));
                return Err(KernelError::InvalidArgument);
            }
            if let Err(error) = self.ensure_console_descriptor(&mut files, 0, ConsoleDescriptor::Stdin) {
                self.exit_process(child, ExitStatus::exited(1));
                return Err(error);
            }
            self.process_table[index].as_mut().ok_or(KernelError::UnknownProcess)?.files = files;
            if bash_console {
                self.establish_bash_console_session(child)?;
                // Bash's current no-Readline build needs the kernel to echo,
                // edit and deliver complete lines. Preserve the legacy raw
                // discipline for Terminator's userspace line editor.
                let mut settings = tty_line::Termios::raw();
                settings.iflag = tty_line::ICRNL;
                settings.lflag = tty_line::ICANON | tty_line::ECHO | tty_line::ISIG;
                self.terminal_line = tty_line::TerminalLine::new();
                debug_assert!(settings.supported());
                let _ = self.terminal_line.configure(settings);
            }
            self.terminal_owner = Some(child);
        }
        Ok(child.raw())
    }

    // Narrow boot-runtime executable source, authorized as a child of PID1.
    // Construct the actual address space and user frame before MTSS admission.
    #[cfg(not(test))]
    fn spawn_boot_dispatcher(&mut self, parent: ProcessId, image: &[u8]) -> KernelResult<ProcessId> {
        use crate::kernel::userspace::{elf_loader, memory as user_memory};
        let parsed = elf_loader::parse_elf64(image).map_err(KernelError::Loader)?;
        elf_loader::validate_elf64(image).map_err(KernelError::Loader)?;
        let credentials = self.current_credentials(parent)?;
        self.ensure_process_exists(parent)?;
        self.authorize_task_creation(parent, credentials)?;
        let pid = self.allocate_pid();
        let root = memory::create_user_address_space(pid).ok_or(KernelError::AllocationFailed)?;
        let result = (|| {
            self.map_pid1_elf_image(pid, root, image, parsed)?;
            let stack = user_memory::allocate_user_stack_for(pid, mirage_mtss::AddressSpaceId::new(root), 0x20_000)
                .map_err(|_| KernelError::Loader(elf_loader::LoadError::StackBuildFailed))?;
            let sp = self.build_pid1_initial_stack(root, stack, b"spider-rsd\0").map_err(KernelError::Loader)?;
            self.preflight_pid1_user_entry(root, parsed.entry.0, sp)?;
            self.create_process_task_with_pid(pid, parsed.entry.0, ProcessPriority::Normal,
                Some(parent), credentials, Some(CpuContext::new(parsed.entry.0, sp, PrivilegeMode::User)), root)
        })();
        if result.is_err() { memory::destroy_user_address_space(root); }
        result
    }

    #[cfg(test)]
    fn spawn_test_loaded_task(&mut self, parent: ProcessId, path: &str) -> KernelResult<ProcessId> {
        let _ = path;
        let credentials = self.current_credentials(parent)?;
        let child = self.spawn_task(SpawnTaskRequest {
            parent: Some(parent),
            entry_point: 0x400078,
            priority: ProcessPriority::Normal,
            credentials,
        })?;
        let index = self.locate_process(child)?;
        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.address_space_root = child.raw();
        }
        let thread = self
            .first_thread_for_process(child)
            .ok_or(KernelError::UnknownThread)?;
        let thread_index = self.locate_thread(thread)?;
        if let Some(tcb) = self.thread_table[thread_index].as_mut() {
            tcb.replace_exec_image(0x400078, 0x0000_7fff_ffff_ffc0);
        }
        Ok(child)
    }

    fn syscall_send_ipc(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let receiver = ProcessId::new(context.arg(0));
        let data_ptr = context.arg(1) as *const u8;
        let data_len = context.arg(2) as usize;
        let security_class = decode_security_class(context.arg(3))?;
        if data_len > 0 && data_ptr.is_null() {
            return Err(KernelError::InvalidPointer);
        }

        let data = if data_len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(data_ptr, data_len) }
        };
        let payload = MessagePayload::from_slice(security_class, data);
        self.send_message(context.caller, receiver, payload)?;
        Ok(payload.length as u64)
    }

    fn syscall_receive_ipc(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_ipc_receive(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let out = context.arg(0) as *mut Message;
        if out.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let message = self.receive_message(context.caller)?;
        unsafe { out.write(message) };
        Ok(message.payload.length as u64)
    }

    fn syscall_register_service(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let service = decode_registry_service_id(context.arg(0))?;
        let owner = if context.arg(1) == 0 {
            context.caller
        } else {
            ProcessId::new(context.arg(1))
        };
        self.register_service(context.caller, service, owner)?;
        Ok(0)
    }

    fn syscall_send_service_ipc(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let service = decode_registry_service_id(context.arg(0))?;
        let data_ptr = context.arg(1) as *const u8;
        let data_len = context.arg(2) as usize;
        let security_class = decode_security_class(context.arg(3))?;
        if data_len > 0 && data_ptr.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let data = if data_len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(data_ptr, data_len) }
        };
        let payload = MessagePayload::from_slice(security_class, data);
        self.send_service_message(context.caller, service, payload)?;
        Ok(payload.length as u64)
    }

    fn syscall_claim_device(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let service = decode_registry_service_id(context.arg(0))?;
        let device = DeviceId::new(context.arg(1) as u16);
        self.claim_service_device(context.caller, service, device)?;
        Ok(0)
    }

    fn syscall_release_device(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let service = decode_registry_service_id(context.arg(0))?;
        let device = DeviceId::new(context.arg(1) as u16);
        self.release_service_device(context.caller, service, device)?;
        Ok(0)
    }

    fn syscall_receive_or_block_ipc(&mut self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_ipc_receive(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let out = context.arg(0) as *mut Message;
        if out.is_null() {
            return Err(KernelError::InvalidPointer);
        }

        if let Some(message) = self.receive_or_block(context.caller)? {
            unsafe { out.write(message) };
            Ok(1)
        } else {
            Ok(0)
        }
    }

    fn syscall_enumerate_devices(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_device_enumeration(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let out = context.arg(0) as *mut MirageDeviceDescriptor;
        let capacity = context.arg(1) as usize;
        if capacity > 0 && out.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let out_slice = if capacity == 0 {
            &mut []
        } else {
            unsafe { core::slice::from_raw_parts_mut(out, capacity) }
        };

        let mut descriptors = [EMPTY_DEVICE_DESCRIPTOR; MAX_DEVICES];
        let count = self.enumerate_devices(&mut descriptors[..min(capacity, MAX_DEVICES)]);
        let mut idx = 0usize;
        while idx < count {
            out_slice[idx] = MirageDeviceDescriptor::from_descriptor(descriptors[idx]);
            idx += 1;
        }
        Ok(count as u64)
    }

    fn syscall_device_info(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_device_enumeration(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let id = DeviceId::new(context.arg(0) as u16);
        let out = context.arg(1) as *mut MirageDeviceDescriptor;
        if out.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let descriptor = self.device_info(id).ok_or(KernelError::DeviceNotFound)?;
        unsafe { out.write(MirageDeviceDescriptor::from_descriptor(descriptor)) };
        Ok(1)
    }

    fn syscall_device_read(&self, context: SyscallContext) -> KernelResult<u64> {
        let id = DeviceId::new(context.arg(0) as u16);
        let buffer = context.arg(1) as *mut u8;
        let len = context.arg(2) as usize;
        if len > 0 && buffer.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let buffer = if len == 0 {
            &mut []
        } else {
            unsafe { core::slice::from_raw_parts_mut(buffer, len) }
        };
        self.device_read(context.caller, id, buffer)
            .map(|read| read as u64)
    }

    fn syscall_device_write(&self, context: SyscallContext) -> KernelResult<u64> {
        let id = DeviceId::new(context.arg(0) as u16);
        let data = context.arg(1) as *const u8;
        let len = context.arg(2) as usize;
        if len > 0 && data.is_null() {
            return Err(KernelError::InvalidPointer);
        }
        let data = if len == 0 {
            &[]
        } else {
            unsafe { core::slice::from_raw_parts(data, len) }
        };
        self.device_write(context.caller, id, data)
            .map(|written| written as u64)
    }

    fn syscall_user_map(&self, context: SyscallContext) -> KernelResult<u64> {
        if !matches!(context.arg(1), 1 | 3) || context.arg(2)>1 ||
            (3..6).any(|i|context.arg(i)!=0) { return Err(KernelError::InvalidArgument); }
        let protection = MemoryProtection::from_bits(context.arg(1) as u32);
        self.security.authorize_memory_mapping(context.caller, protection)
            .map_err(KernelError::SecurityViolation)?;
        let root = self.process_table[self.locate_process(context.caller)?]
            .as_ref().ok_or(KernelError::UnknownProcess)?.address_space_root;
        let mapped=if context.arg(2)==1{
            memory::map_user_shared(context.caller,root,context.arg(0) as usize,protection)
        }else{memory::map_user_anonymous(context.caller,root,context.arg(0) as usize,protection)};
        mapped.ok_or(KernelError::AllocationFailed)
    }

    fn syscall_user_unmap(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security.authorize_memory_service(context.caller).map_err(KernelError::SecurityViolation)?;
        let root = self.process_table[self.locate_process(context.caller)?]
            .as_ref().ok_or(KernelError::UnknownProcess)?.address_space_root;
        if memory::unmap_user_anonymous(context.caller, root, context.arg(0), context.arg(1) as usize) {
            Ok(0)
        } else { Err(KernelError::InvalidArgument) }
    }

    fn syscall_mmap(&self, context: SyscallContext) -> KernelResult<u64> {
        let length = context.arg(0) as usize;
        let protection = MemoryProtection::from_bits(context.arg(1) as u32);
        self.security
            .authorize_memory_mapping(context.caller, protection)
            .map_err(KernelError::SecurityViolation)?;
        memory::mmap_for(context.caller, length, protection)
            .map(|region| region.as_ptr() as u64)
            .ok_or(KernelError::AllocationFailed)
    }

    fn syscall_munmap(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_memory_service(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let ptr = NonNull::new(context.arg(0) as *mut u8).ok_or(KernelError::InvalidPointer)?;
        let length = context.arg(1) as usize;
        if memory::munmap_ptr_for(context.caller, ptr, length) {
            Ok(0)
        } else {
            Err(KernelError::InvalidArgument)
        }
    }

    fn syscall_malloc(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_memory_service(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        memory::malloc_for(context.caller, context.arg(0) as usize)
            .map(|ptr| ptr.as_ptr() as u64)
            .ok_or(KernelError::AllocationFailed)
    }

    fn syscall_free(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_memory_service(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let ptr = NonNull::new(context.arg(0) as *mut u8).ok_or(KernelError::InvalidPointer)?;
        if memory::free_for(context.caller, ptr) {
            Ok(0)
        } else {
            Err(KernelError::InvalidArgument)
        }
    }

    fn syscall_realloc(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_memory_service(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let ptr = NonNull::new(context.arg(0) as *mut u8);
        memory::realloc_for(context.caller, ptr, context.arg(1) as usize)
            .map(|ptr| ptr.as_ptr() as u64)
            .ok_or(KernelError::AllocationFailed)
    }

    fn syscall_malloc_aligned(&self, context: SyscallContext) -> KernelResult<u64> {
        self.security
            .authorize_memory_service(context.caller)
            .map_err(KernelError::SecurityViolation)?;
        let alignment = context.arg(1) as usize;
        if alignment == 0 || !alignment.is_power_of_two() {
            return Err(KernelError::InvalidArgument);
        }

        memory::malloc_aligned_for(context.caller, context.arg(0) as usize, alignment)
            .map(|ptr| ptr.as_ptr() as u64)
            .ok_or(KernelError::AllocationFailed)
    }

    fn syscall_openat(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let path = path_buf.as_path()?;
        let raw_flags = open_flags_from_libc(context.arg(2) as u32);
        let descriptor_flags = DescriptorFlags::from_open_flags(raw_flags);
        let credentials = self.fs_credentials_for(context.caller)?;
        let description = if fs::null::matches(path.as_str()) || fs::zero::matches(path.as_str()) || fs::rng::matches(path.as_str()) {
            let flags=context.arg(2) as u32;
            if flags & 0o200000 != 0 {return Err(KernelError::Filesystem(VfsError::NotDirectory));}
            if flags & 0o300 == 0o300 {return Err(KernelError::Filesystem(VfsError::AlreadyExists));}
            let mode=match flags&3 {
                0=>fs::FileMode::ReadOnly,1=>fs::FileMode::WriteOnly,2=>fs::FileMode::ReadWrite,
                _=>return Err(KernelError::InvalidArgument),
            };
            let handle=if fs::rng::matches(path.as_str()){
                if mode.can_write() || flags & fs::O_TRUNC != 0 {return Err(KernelError::Filesystem(VfsError::PermissionDenied));}
                fs::DeviceHandle::rng()
            }else if fs::zero::matches(path.as_str()){fs::DeviceHandle::zero(mode)}else{fs::DeviceHandle::null(mode)};
            self.open_files.insert_object(DescriptorObject::Device(handle))
                .map_err(map_file_table_error)?
        } else if fs::console::matches(path.as_str()) {
            let flags=context.arg(2) as u32;
            if flags & fs::O_DIRECTORY != 0 {return Err(KernelError::Filesystem(VfsError::NotDirectory));}
            if flags & (fs::O_CREAT|fs::O_EXCL) == (fs::O_CREAT|fs::O_EXCL) {return Err(KernelError::Filesystem(VfsError::AlreadyExists));}
            // Opening the console never acquires a controlling terminal or
            // bypasses the foreground/session checks in read and ioctl.
            let console=match flags&3 {
                0=>ConsoleDescriptor::Stdin,1=>ConsoleDescriptor::Stdout,2=>ConsoleDescriptor::ReadWrite,
                _=>return Err(KernelError::InvalidArgument),
            };
            self.open_files.insert_object(DescriptorObject::Console(console)).map_err(map_file_table_error)?
        } else {
            let mask = self.process_files(context.caller)?.umask().bits() as u32;
            let mode = permissions_from_libc_mode(context.arg(3) as u32 & !mask,credentials.uid,credentials.gid);
            let file = self.root_fs.open_with_mode(path,raw_flags.without_descriptor_flags(),mode,credentials)
                .map_err(KernelError::Filesystem)?;
            let inserted = if let Some(node) = fs::procfs::Node::from_inode(file.inode()).filter(|n| !n.is_dir()) {
                let snapshot = fs::procfs::snapshot(self, node).map_err(KernelError::Filesystem)?;
                self.open_files.insert_proc_snapshot(file, snapshot)
            } else { self.open_files.insert(file) };
            match inserted {
                Ok(id)=>id,
                Err(error)=>{let _=self.root_fs.close(file);return Err(map_file_table_error(error));}
            }
        };
        self.open_files.set_status_flags(description,context.arg(2) as u32).map_err(map_file_table_error)?;
        match self
            .process_files_mut(context.caller)?
            .open(description, descriptor_flags)
        {
            Ok(fd) => Ok(fd as u64),
            Err(error) => {
                self.close_open_description(description)?;
                Err(map_process_file_table_error(error))
            }
        }
    }

    fn syscall_close(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let descriptor = self
            .process_files_mut(context.caller)?
            .close(context.arg(0) as usize)
            .map_err(map_process_file_table_error)?;
        self.close_open_description(descriptor.description())?;
        Ok(0)
    }

    fn syscall_read(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        if let DescriptorObject::Device(handle)=self.open_files.get_object(description).map_err(map_file_table_error)? {
            if let Some(mode)=handle.pseudo_mode(){
                if !mode.can_read(){return Err(KernelError::Filesystem(VfsError::InvalidHandle));}
                
                if context.arg(2)>isize::MAX as u64{return Err(KernelError::InvalidArgument);}
                if handle.is_rng(){
                    let count=(context.arg(2) as usize).min(crate::arch::x86_64::rng::MAX_READ);
                    let buffer=user_slice_mut(context.arg(1),count)?;
                    return fs::rng::read(buffer).map(|n|n as u64).map_err(KernelError::Filesystem);
                }
                if handle.is_zero(){
                    let buffer=user_slice_mut(context.arg(1),context.arg(2) as usize)?;
                    return Ok(fs::zero::read(buffer) as u64);
                }
                validate_user_access(context.arg(1),context.arg(2) as usize,true)?;
                return Ok(0);
            }
        }
        let buffer = user_slice_mut(context.arg(1), context.arg(2) as usize)?;
        if let Some(snapshot) = self.open_files.proc_snapshot(description) {
            let offset = self.open_files.get(description).map_err(map_file_table_error)?.cursor();
            let count = snapshot.read(offset, buffer);
            self.open_files.get_mut(description).map_err(map_file_table_error)?.advance(count);
            return Ok(count as u64);
        }
        match self
            .open_files
            .get_object(description)
            .map_err(map_file_table_error)?
        {
            DescriptorObject::Regular(_) => {
                let file = self
                    .open_files
                    .get_mut(description)
                    .map_err(map_file_table_error)?;
                self.root_fs
                    .read(file, buffer)
                    .map(|read| read as u64)
                    .map_err(KernelError::Filesystem)
            }
            DescriptorObject::Pipe(endpoint) => {
                if endpoint.direction() != PipeDirection::Read {
                    return Err(KernelError::InvalidArgument);
                }
                let pipe = self
                    .pipes
                    .get_mut(endpoint.id().raw())
                    .and_then(Option::as_mut)
                    .ok_or(KernelError::InvalidArgument)?;
                if !buffer.is_empty() && pipe.len == 0 && pipe.writers != 0 {
                    return Err(KernelError::MessageQueueEmpty);
                }
                Ok(pipe.read(buffer) as u64)
            }
            DescriptorObject::EventFd(id) => {
                if buffer.len() < 8 {
                    return Err(KernelError::InvalidArgument);
                }
                let eventfd = self
                    .eventfds
                    .get_mut(id.raw())
                    .and_then(Option::as_mut)
                    .ok_or(KernelError::InvalidArgument)?;
                if eventfd.counter == 0 {
                    return Err(KernelError::MessageQueueEmpty);
                }
                let value = if eventfd.semaphore {
                    eventfd.counter -= 1;
                    1
                } else {
                    let value = eventfd.counter;
                    eventfd.counter = 0;
                    value
                };
                buffer[..8].copy_from_slice(&value.to_ne_bytes());
                Ok(8)
            }
            DescriptorObject::Device(handle) => self
                .device_read(context.caller, handle.id(), buffer)
                .map(|read| read as u64).map_err(|e|match e{KernelError::DeviceFault(DriverError::Busy)=>KernelError::MessageQueueEmpty,other=>other}),
            DescriptorObject::Console(ConsoleDescriptor::Stdin | ConsoleDescriptor::ReadWrite)
                if self.terminal_can_read(context.caller) =>
            {
                if buffer.is_empty() {return Ok(0);}
                // Argument 3 selects waitable POSIX input; the original raw
                // Terminator polling API continues to return zero on no input.
                let waitable=context.arg(3)==1;
                if self.terminal_line.canonical() {
                    while !self.terminal_line.ready() {
                        let mut byte=[0u8;1];
                        if input::read_terminal_input(&mut byte)==0 {break;}
                        match self.terminal_line.push(byte[0]) {
                            tty_line::InputAction::Echo(c)=>self.echo_terminal(&[c]),
                            tty_line::InputAction::Erase(n)=>{for _ in 0..n{self.echo_terminal(b"\x08 \x08");}},
                            tty_line::InputAction::Signal(sig)=>{self.signal_terminal_group(context.caller,sig);return Err(KernelError::Interrupted);},
                            tty_line::InputAction::None=>{}
                        }
                    }
                    if let Some(n)=self.terminal_line.read(buffer){return Ok(n as u64);}
                } else {
                    let now=KERNEL_TIME.now().as_nanos();
                    let nonblock=self.open_files.status_flags(description).map_err(map_file_table_error)? as u64 & O_NONBLOCK_RAW!=0;
                    while !self.terminal_line.raw_full(){
                        let mut byte=[0u8;1];
                        if input::read_terminal_input(&mut byte)==0{break;}
                        match self.terminal_line.raw_push(byte[0],now){
                            tty_line::InputAction::Echo(c)=>self.echo_terminal(&[c]),
                            tty_line::InputAction::Signal(sig)=>{self.signal_terminal_group(context.caller,sig);return Err(KernelError::Interrupted);},
                            _=>{}
                        }
                    }
                    if let Some(n)=self.terminal_line.raw_read(buffer,now,nonblock,!waitable){return Ok(n as u64);}
                }
                if waitable || self.open_files.status_flags(description).map_err(map_file_table_error)? as u64 & O_NONBLOCK_RAW !=0 {Err(KernelError::MessageQueueEmpty)} else {Ok(0)}
            }
            DescriptorObject::Console(ConsoleDescriptor::Stdin | ConsoleDescriptor::ReadWrite)=>self.background_terminal_signal(context,21),
            DescriptorObject::Socket(h) if local_socket::is_local(h)=>self.local_read(h,buffer),
            DescriptorObject::Socket(_) | DescriptorObject::Console(_) => {
                Err(KernelError::InvalidArgument)
            }
        }
    }

    fn syscall_write(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        if let DescriptorObject::Device(handle)=self.open_files.get_object(description).map_err(map_file_table_error)? {
            if let Some(mode)=handle.pseudo_mode(){
                if !mode.can_write(){return Err(KernelError::Filesystem(VfsError::InvalidHandle));}
                
                if context.arg(2)>isize::MAX as u64{return Err(KernelError::InvalidArgument);}
                validate_user_access(context.arg(1),context.arg(2) as usize,false)?;
                return Ok(context.arg(2));
            }
        }
        let data = user_slice(context.arg(1), context.arg(2) as usize)?;
        match self
            .open_files
            .get_object(description)
            .map_err(map_file_table_error)?
        {
            DescriptorObject::Regular(_) => {
                let file = self
                    .open_files
                    .get_mut(description)
                    .map_err(map_file_table_error)?;
                self.root_fs
                    .write(file, data)
                    .map(|written| written as u64)
                    .map_err(KernelError::Filesystem)
            }
            DescriptorObject::Pipe(endpoint) => {
                if endpoint.direction() != PipeDirection::Write {
                    return Err(KernelError::InvalidArgument);
                }
                let pipe = self
                    .pipes
                    .get_mut(endpoint.id().raw())
                    .and_then(Option::as_mut)
                    .ok_or(KernelError::InvalidArgument)?;
                if data.is_empty(){return Ok(0);}
                if pipe.readers == 0 {
                    let _=self.queue_signal(context.caller,13);
                    return Err(KernelError::BrokenPipe);
                }
                if !data.is_empty() && (pipe.len == PIPE_BUFFER_BYTES ||
                    (data.len() <= PIPE_BUFFER_BYTES && data.len() > PIPE_BUFFER_BYTES - pipe.len)) {
                    return Err(KernelError::MessageQueueEmpty);
                }
                Ok(pipe.write(data) as u64)
            }
            DescriptorObject::EventFd(id) => {
                if data.len() < 8 {
                    return Err(KernelError::InvalidArgument);
                }
                let value = u64::from_ne_bytes([
                    data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                ]);
                if value == u64::MAX {
                    return Err(KernelError::InvalidArgument);
                }
                let eventfd = self
                    .eventfds
                    .get_mut(id.raw())
                    .and_then(Option::as_mut)
                    .ok_or(KernelError::InvalidArgument)?;
                let next=eventfd.counter.checked_add(value).filter(|n|*n!=u64::MAX).ok_or(KernelError::MessageQueueEmpty)?;
                eventfd.counter=next;
                Ok(8)
            }
            DescriptorObject::Device(handle) => self
                .device_write(context.caller, handle.id(), data)
                .map(|written| written as u64).map_err(|e|match e{KernelError::DeviceFault(DriverError::Busy)=>KernelError::MessageQueueEmpty,other=>other}),
            DescriptorObject::Console(ConsoleDescriptor::Stdin) => Err(KernelError::InvalidArgument),
            DescriptorObject::Console(console) => {
                if !data.is_empty() && self.terminal_line.settings.lflag & tty_line::TOSTOP!=0 &&
                    self.terminal_owner!=Some(context.caller) && !self.terminal_can_read(context.caller) {
                    self.background_terminal_signal(context,22)?;
                }
                if (self.terminal_owner == Some(context.caller) || self.terminal_can_read(context.caller)) && !data.is_empty() {
                    #[cfg(feature = "hw-framebuffer")]
                    crate::arch::x86_64::framebuffer_console::write_terminal(data);
                    // Keep serial as a usable terminal; form-feed clears it with ANSI.
                    let mut start = 0;
                    for (i, &byte) in data.iter().enumerate() {
                        if byte == 0x0c {
                            if let Ok(text) = core::str::from_utf8(&data[start..i]) {
                                x86_64::uart16550::early_print(format_args!("{}", text));
                            }
                            x86_64::uart16550::early_print(format_args!("\x1b[2J\x1b[H"));
                            start = i + 1;
                        }
                    }
                    if let Ok(text) = core::str::from_utf8(&data[start..]) {
                        x86_64::uart16550::early_print(format_args!("{}", text));
                    }
                } else {
                    self.write_console_descriptor(console, data);
                }
                // Milestones reflect actual output from the authorized boot
                // processes, not the existence of an ELF or a queued task.
                use crate::kernel::kso::{kso_transition, KsoBootNode, KsoState};
                if self.boot_dispatcher_pid == Some(context.caller)
                    && data == b"SYSTEM DISPATCHER [ONLINE]\n" {
                    kso_transition(KsoBootNode::SystemDispatcher, KsoState::Online, "running");
                }
                if self.boot_m1_pid == Some(context.caller)
                    && data == crate::supervisor::pid1::M1_TERMINAL_OUTPUT.as_bytes() {
                    kso_transition(KsoBootNode::M1Terminal, KsoState::Online, "running");
                    kso_transition(KsoBootNode::Userspace, KsoState::Online, "running");
                }
                Ok(data.len() as u64)
            }
            DescriptorObject::Socket(h) if local_socket::is_local(h)=>self.local_write(context,h,data),
            DescriptorObject::Socket(_) => Err(KernelError::InvalidArgument),
        }
    }

    fn syscall_pread64(&self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        if let DescriptorObject::Device(handle)=self.open_files.get_object(description).map_err(map_file_table_error)? {
            if let Some(mode)=handle.pseudo_mode(){
                if !mode.can_read(){return Err(KernelError::Filesystem(VfsError::InvalidHandle));}
                if context.arg(3)>i64::MAX as u64{return Err(KernelError::InvalidArgument);}
                if context.arg(2)>isize::MAX as u64{return Err(KernelError::InvalidArgument);}
                if handle.is_rng(){return Err(KernelError::Filesystem(VfsError::Unsupported));}
                if handle.is_zero(){
                    let buffer=user_slice_mut(context.arg(1),context.arg(2) as usize)?;
                    return Ok(fs::zero::read(buffer) as u64);
                }
                validate_user_access(context.arg(1),context.arg(2) as usize,true)?;
                return Ok(0);
            }
        }
        let buffer = user_slice_mut(context.arg(1), context.arg(2) as usize)?;
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        if let Some(snapshot) = self.open_files.proc_snapshot(description) {
            if context.arg(3) > i64::MAX as u64 { return Err(KernelError::InvalidArgument); }
            return Ok(snapshot.read(context.arg(3), buffer) as u64);
        }
        self.root_fs
            .pread(&file, buffer, context.arg(3))
            .map(|read| read as u64)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_pwrite64(&self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        if let DescriptorObject::Device(handle)=self.open_files.get_object(description).map_err(map_file_table_error)? {
            if let Some(mode)=handle.pseudo_mode(){
                if !mode.can_write(){return Err(KernelError::Filesystem(VfsError::InvalidHandle));}
                if context.arg(3)>i64::MAX as u64{return Err(KernelError::InvalidArgument);}
                if context.arg(2)>isize::MAX as u64{return Err(KernelError::InvalidArgument);}
                validate_user_access(context.arg(1),context.arg(2) as usize,false)?;
                return Ok(context.arg(2));
            }
        }
        let data = user_slice(context.arg(1), context.arg(2) as usize)?;
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        self.root_fs
            .pwrite(&file, data, context.arg(3))
            .map(|written| written as u64)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_lseek(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let fd = context.arg(0) as usize;
        let offset = context.arg(1) as i64;
        let whence = context.arg(2);
        let description = self.fd_description(context.caller, fd)?;
        if matches!(self.open_files.get_object(description).map_err(map_file_table_error)?,DescriptorObject::Device(h) if h.is_rng()){return Err(KernelError::Filesystem(VfsError::Unsupported));}
        if matches!(self.open_files.get_object(description).map_err(map_file_table_error)?,DescriptorObject::Device(h) if h.is_pseudo()){
            return if matches!(whence,SEEK_SET|SEEK_CUR|SEEK_END){Ok(0)}else{Err(KernelError::InvalidArgument)};
        }
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        let current = file.cursor() as i64;
        let end = if let Some(snapshot) = self.open_files.proc_snapshot(description) { snapshot.len() as i64 } else {
            self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?.size as i64
        };
        let base = match whence {
            SEEK_SET => 0,
            SEEK_CUR => current,
            SEEK_END => end,
            _ => return Err(KernelError::InvalidArgument),
        };
        let new_offset = base
            .checked_add(offset)
            .ok_or(KernelError::InvalidArgument)?;
        if new_offset < 0 {
            return Err(KernelError::InvalidArgument);
        }
        self.open_files
            .get_mut(description)
            .map_err(map_file_table_error)?
            .seek(new_offset as u64);
        Ok(new_offset as u64)
    }

    fn syscall_statx(&self, context: SyscallContext) -> KernelResult<u64> {
        self.syscall_newfstatat(context)
    }

    fn statvfs_info(&self, context: SyscallContext) -> KernelResult<MirageStatvfsTyped> {
        // All currently mounted paths refer to the single root filesystem.
        // Validate the requested path or descriptor before reporting usage.
        self.ensure_process_exists(context.caller)?;
        if context.arg(1) == 0 {
            let description = self.fd_description(context.caller, context.arg(0) as usize)?;
            let object=self.open_files.get_object(description).map_err(map_file_table_error)?;
            if !matches!(object, DescriptorObject::Device(h) if h.is_pseudo()) && !matches!(object,DescriptorObject::Console(_)) {
                let file = self.open_files.get(description).map_err(map_file_table_error)?;
                self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?;
                if fs::procfs::Node::from_inode(file.inode()).is_some() { return Ok(fs::procfs::statvfs()); }
            }
        } else {
            let path = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
            if fs::procfs::contains(path.as_path()?.as_str()) {
                fs::procfs::lookup(path.as_path()?).map_err(KernelError::Filesystem)?;
                return Ok(fs::procfs::statvfs());
            }
            if !fs::is_builtin_device(path.as_path()?.as_str()) {
                self.root_fs.stat(path.as_path()?).map_err(KernelError::Filesystem)?;
            }
        }
        if let RootFileSystem::Qfs(fs)=&self.root_fs {
            let (blocks,free,files,free_files)=fs.usage().ok_or(KernelError::Filesystem(VfsError::Unsupported))?;
            let sb=fs.super_block();
            let usage=MirageStatvfs {
                bsize: u64::from(sb.block_size), frsize: u64::from(sb.block_size), blocks,
                bfree:free,bavail:free,files,ffree:free_files,favail:free_files,
                fsid:sb.device,flag:if sb.read_only{1}else{0},namemax:fs::QFS_NAME_BYTES as u64,
            };
            let mut basetype=[0u8;16];basetype[..3].copy_from_slice(b"qfs");
            return Ok(MirageStatvfsTyped{usage,fs_type:0x514653,basetype});
        }
        let RootFileSystem::Ext4(fs) = &self.root_fs else {
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        };
        let sb = &fs.superblock;
        let size = sb.block_size().map_err(|_| KernelError::Filesystem(VfsError::InvalidSuperblock))? as u64;
        let free = sb.free_blocks_count;
        let info = MirageStatvfs {
            bsize: size, frsize: size, blocks: sb.blocks_count, bfree: free,
            bavail: free.saturating_sub(sb.reserved_blocks_count),
            files: sb.inodes_count as u64, ffree: sb.free_inodes_count as u64,
            favail: sb.free_inodes_count as u64,
            fsid: self.root_fs.super_block().device,
            flag: if fs.is_read_only() { 1 } else { 0 },
            namemax: 32, // native VFS component limit, not ext4's disk limit
        };
        let mut basetype = [0u8; 16];
        basetype[..4].copy_from_slice(b"ext4");
        Ok(MirageStatvfsTyped { usage: info, fs_type: 0xef53, basetype })
    }

    fn syscall_statvfs(&self, context: SyscallContext) -> KernelResult<u64> {
        let info = self.statvfs_info(context)?;
        write_user_value(context.arg(2), info.usage)?;
        Ok(0)
    }

    fn syscall_statvfs_typed(&self, context: SyscallContext) -> KernelResult<u64> {
        let info = self.statvfs_info(context)?;
        write_user_value(context.arg(2), info)?;
        Ok(0)
    }

    fn syscall_newfstatat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_ptr = context.arg(1);
        let out = user_out_ptr::<CStat>(context.arg(2))?;
        let stat = if path_ptr == 0 {
            let description = self.fd_description(context.caller, context.arg(0) as usize)?;
            let object=self.open_files.get_object(description).map_err(map_file_table_error)?;
            if matches!(object,DescriptorObject::Device(h) if h.is_rng()){
                fs::rng::stat()
            }else if matches!(object,DescriptorObject::Device(h) if h.is_zero()){
                fs::zero::stat()
            }else if matches!(object,DescriptorObject::Device(h) if h.is_null()){
                fs::null::stat()
            }else if matches!(object,DescriptorObject::Console(_)){
                fs::console::stat()
            }else if let DescriptorObject::Pipe(endpoint)=object{
                // Both ends and all duplicates of an anonymous pipe share
                // an inode identity. Never interpret a pipe as a VFS file.
                let id=endpoint.id().raw();
                self.pipes.get(id).and_then(Option::as_ref)
                    .ok_or(KernelError::Filesystem(VfsError::InvalidHandle))?;
                let credentials=self.fs_credentials_for(context.caller)?;
                CStat{
                    st_dev:0, st_ino:0x8000_0000_0000_0000u64 | id as u64,
                    st_mode:0o010600, st_nlink:1,
                    st_uid:credentials.uid as _, st_gid:credentials.gid as _,
                    st_rdev:0, st_size:0, st_blksize:PIPE_BUFFER_BYTES as _,
                    st_blocks:0, st_atime:0, st_atime_nsec:0,
                    st_mtime:0, st_mtime_nsec:0, st_ctime:0, st_ctime_nsec:0,
                }
            }else{
                let file=self.open_files.get(description).map_err(map_file_table_error)?;
                if let Some(node) = fs::procfs::Node::from_inode(file.inode()) { fs::procfs::c_stat(node) }
                else { match &self.root_fs {
                    RootFileSystem::Qfs(fs) => fs.c_fstat(&file).map_err(KernelError::Filesystem)?,
                    RootFileSystem::Ext4(fs) => CStat::from_kernel(fs.fstat(&file).map_err(KernelError::Filesystem)?),
                } }
            }
        } else {
            let path_buf = self.resolve_user_path(context.caller, context.arg(0), path_ptr)?;
            let path=path_buf.as_path()?;
            if fs::null::matches(path.as_str()){fs::null::stat()}
            else if fs::zero::matches(path.as_str()){fs::zero::stat()}
            else if fs::rng::matches(path.as_str()){fs::rng::stat()}
            else if fs::console::matches(path.as_str()){fs::console::stat()}
            else if fs::procfs::contains(path.as_str()) { fs::procfs::c_stat(fs::procfs::Node::lookup(path.as_str()).map_err(KernelError::Filesystem)?) }
            else { match &self.root_fs {
                RootFileSystem::Qfs(fs) => fs.c_stat(path).map_err(KernelError::Filesystem)?,
                RootFileSystem::Ext4(fs) => CStat::from_kernel(fs.stat(path).map_err(KernelError::Filesystem)?),
            }}
        };
        unsafe { out.write(stat) };
        Ok(0)
    }

    fn syscall_utimensat(&self,context:SyscallContext)->KernelResult<u64>{
        use fs::qfs_format::{QfsTimeChange,QfsTimestamp};
        const NOFOLLOW:u64=0x100;
        let flags=context.arg(3);
        if flags&!NOFOLLOW!=0||(context.arg(1)==0&&flags!=0){return Err(KernelError::InvalidArgument);}
        let mut changes=[QfsTimeChange::Now;2];
        if context.arg(2)!=0{
            let values=user_slice_typed::<MirageTimespec>(context.arg(2),2)?;
            for i in 0..2{
                changes[i]=match values[i].tv_nsec{
                    1073741823=>QfsTimeChange::Now,
                    1073741822=>QfsTimeChange::Omit,
                    n if (0..1_000_000_000).contains(&n)=>QfsTimeChange::Exact(QfsTimestamp{sec:values[i].tv_sec,nsec:n as u32}),
                    _=>return Err(KernelError::InvalidArgument),
                };
            }
        }
        let credentials=self.fs_credentials_for(context.caller)?;
        let path_buf;
        let (path,inode)=if context.arg(1)==0{
            let desc=self.fd_description(context.caller,context.arg(0) as usize)?;
            let file=self.open_files.get(desc).map_err(map_file_table_error)?;
            (None,Some(file.inode()))
        }else{
            path_buf=self.resolve_user_path(context.caller,context.arg(0),context.arg(1))?;
            (Some(path_buf.as_path()?),None)
        };
        if path.is_some_and(|p| fs::is_builtin_device(p.as_str())){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        if path.is_some_and(|p| fs::procfs::contains(p.as_str())) || inode.is_some_and(|id| fs::procfs::Node::from_inode(id).is_some()) {
            return Err(KernelError::Filesystem(VfsError::ReadOnly));
        }
        match &self.root_fs{
            RootFileSystem::Qfs(qfs)=>qfs.set_times(path,inode,changes,flags&NOFOLLOW!=0,credentials).map(|_|0).map_err(KernelError::Filesystem),
            RootFileSystem::Ext4(_)=>Err(KernelError::Filesystem(VfsError::ReadOnly)),
        }
    }
    fn syscall_getdents64(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let entries = user_slice_mut_typed::<CDirEntry>(context.arg(1), context.arg(2) as usize)?;
        let fd = context.arg(0) as usize;
        let description = self.fd_description(context.caller, fd)?;
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        let mut cursor = file.cursor() as usize;
        let virtual_dev=file.path()=="/dev";
        let mut written = 0usize;
        while written < entries.len() {
            if virtual_dev&&cursor<6 {
                entries[written]=match cursor{0=>fs::null::dirent(),1=>fs::console::dirent(),2=>fs::zero::dirent(),n=>fs::rng::dirent(n-3)};
                cursor+=1;written+=1;continue;
            }
            let mut kernel_entry = [DirEntry::empty(); 1];
            let count = self
                .root_fs
                .readdir_inode(file.inode(), cursor-if virtual_dev{6}else{0}, &mut kernel_entry)
                .map_err(KernelError::Filesystem)?;
            if count == 0 {break;}
            cursor += count;
            if virtual_dev&&(matches!(kernel_entry[0].name(),"null"|"console"|"zero")||fs::rng::matches_name(kernel_entry[0].name())){continue;}
            entries[written] = CDirEntry::from_kernel(&kernel_entry[0], cursor);
            written += 1;
        }
        self.open_files
            .get_mut(description)
            .map_err(map_file_table_error)?
            .seek(cursor as u64);
        Ok(written as u64)
    }

    fn syscall_umask(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let mask = fs::Permissions::new((context.arg(0) & 0o777) as u16, 0, 0);
        Ok(self.process_files_mut(context.caller)?.set_umask(mask).bits() as u64)
    }

    fn syscall_mkdirat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let path = path_buf.as_path()?;
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::AlreadyExists));}
        let requested = context.arg(2) as u32;
        let umask = self.process_files(context.caller)?.umask().bits() as u32;
        let credentials = self.fs_credentials_for(context.caller)?;
        let mode = permissions_from_libc_mode(requested & !umask, credentials.uid, credentials.gid);
        self.root_fs
            .mkdir(path, mode, credentials)
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_unlinkat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let path = path_buf.as_path()?;
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        let flags = context.arg(2);
        let result = if (flags & AT_REMOVEDIR) != 0 {
            self.root_fs
                .rmdir(path, self.fs_credentials_for(context.caller)?)
        } else {
            self.root_fs
                .unlink(path, self.fs_credentials_for(context.caller)?)
        };
        result.map(|_| 0).map_err(KernelError::Filesystem)
    }

    fn syscall_renameat2(&self, context: SyscallContext) -> KernelResult<u64> {
        let old_path_buf =
            self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let new_path_buf =
            self.resolve_user_path(context.caller, context.arg(2), context.arg(3))?;
        if fs::is_builtin_device(old_path_buf.as_path()?.as_str())||fs::is_builtin_device(new_path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        let flags = context.arg(4);
        if flags & !RENAME_NOREPLACE != 0 {
            return Err(KernelError::InvalidArgument);
        }
        if flags & RENAME_NOREPLACE != 0 && self.root_fs.stat(new_path_buf.as_path()?).is_ok() {
            return Err(KernelError::Filesystem(VfsError::AlreadyExists));
        }
        self.root_fs
            .rename(
                old_path_buf.as_path()?,
                new_path_buf.as_path()?,
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_ftruncate(&self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        self.root_fs
            .ftruncate(
                &file,
                context.arg(1),
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_fsync(&self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        let file = self
            .open_files
            .get(description)
            .map_err(map_file_table_error)?;
        self.root_fs
            .fsync(&file)
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_mount(&self, context: SyscallContext) -> KernelResult<u64> {
        if self.process_files(context.caller)?.root().as_str()!="/" {
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        if context.arg(0) != 0 {
            let _source = user_cstr(context.arg(0))?;
        }
        let target = self.user_path(context.arg(1))?;
        let filesystem_type = if context.arg(2) == 0 {
            DEFAULT_ROOT_FILESYSTEM
        } else {
            user_cstr(context.arg(2))?
        };
        if !target.is_root() || !is_supported_root_filesystem(filesystem_type) {
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        Ok(0)
    }

    /// Development chroot: QFS directory roots only, effective UID zero.
    /// Reset cwd atomically with the root, rather than retaining an outside
    /// cwd. This is a filesystem view, not a capability or namespace sandbox.
    fn syscall_chroot(&mut self,context:SyscallContext)->KernelResult<u64>{
        if self.process_credentials(context.caller)?.euid!=0 {
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if !matches!(&self.root_fs,RootFileSystem::Qfs(_)) {
            return Err(KernelError::Filesystem(VfsError::Unsupported));
        }
        let path=self.resolve_user_path(context.caller,AT_FDCWD as u64,context.arg(0))?;
        let stat=self.root_fs.stat(path.as_path()?).map_err(KernelError::Filesystem)?;
        if stat.kind!=InodeKind::Directory {
            return Err(KernelError::Filesystem(VfsError::NotDirectory));
        }
        let new_root=ProcessPath::from_path(path.as_path()?);
        let files=self.process_files_mut(context.caller)?;
        files.set_root(new_root,stat.inode);
        files.set_cwd(new_root);
        Ok(0)
    }

    // A pathname snapshot cannot follow arbitrary directory renames yet.
    // Fail closed if a root is removed, renamed, or replaced instead of
    // silently resolving a new directory at the old root pathname.
    fn checked_process_root(&self,pid:ProcessId)->KernelResult<ProcessPath>{
        let files=self.process_files(pid)?;
        let root=files.root();
        if root.as_str()!="/" {
            let metadata=self.root_fs.stat(Path::new(root.as_str()).map_err(map_path_error)?)
                .map_err(KernelError::Filesystem)?;
            if metadata.kind!=InodeKind::Directory || metadata.inode!=files.root_inode(){
                return Err(KernelError::Filesystem(VfsError::NotFound));
            }
        }
        Ok(root)
    }

    fn checked_directory_fd_path(&self,pid:ProcessId,fd:usize,root:&str)->KernelResult<KernelPathBuf>{
        let description=self.fd_description(pid,fd)?;
        let file=self.open_files.get(description).map_err(map_file_table_error)?;
        let stat=self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?;
        if stat.kind!=InodeKind::Directory{return Err(KernelError::Filesystem(VfsError::NotDirectory));}
        if !path_within_root(file.path(),root){
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        // Fd paths are snapshots. Never use a replaced path as a dirfd.
        let path=KernelPathBuf::from_str(file.path())?;
        if root!="/" && self.root_fs.stat(path.as_path()?).map_err(KernelError::Filesystem)?.inode!=stat.inode {
            return Err(KernelError::Filesystem(VfsError::NotFound));
        }
        Ok(path)
    }

    fn syscall_chdir(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, AT_FDCWD as u64, context.arg(0))?;
        let stat = self
            .root_fs
            .stat(path_buf.as_path()?)
            .map_err(KernelError::Filesystem)?;
        if stat.kind != crate::kernel::fs::inode::InodeKind::Directory {
            return Err(KernelError::Filesystem(VfsError::NotDirectory));
        }
        self.process_files_mut(context.caller)?
            .set_cwd(ProcessPath::from_path(path_buf.as_path()?));
        Ok(0)
    }

    fn syscall_fchdir(&mut self, context: SyscallContext) -> KernelResult<u64> {
        let root=self.checked_process_root(context.caller)?;
        let path=self.checked_directory_fd_path(context.caller,context.arg(0) as usize,root.as_str())?;
        self.process_files_mut(context.caller)?.set_cwd(ProcessPath::from_path(path.as_path()?));
        Ok(0)
    }

    fn syscall_getcwd(&self, context: SyscallContext) -> KernelResult<u64> {
        let root=self.checked_process_root(context.caller)?;
        let cwd=self.process_files(context.caller)?.cwd();
        let root=root.as_str();
        let cwd=cwd.as_str();
        if !path_within_root(cwd,root){
            return Err(KernelError::Filesystem(VfsError::NotFound));
        }
        let visible=if root=="/" {cwd} else if cwd==root {"/"} else {&cwd[root.len()..]};
        let raw=visible.as_bytes();
        let buffer=user_slice_mut(context.arg(0),context.arg(1) as usize)?;
        if buffer.len()<raw.len()+1{return Err(KernelError::InvalidArgument);}
        buffer[..raw.len()].copy_from_slice(raw);
        buffer[raw.len()]=0;
        Ok(context.arg(0))
    }

    fn syscall_faccessat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let mode = context.arg(2) as u32;
        if mode
            & !(crate::kernel::fs::stdlib::R_OK
                | crate::kernel::fs::stdlib::W_OK
                | crate::kernel::fs::stdlib::X_OK)
            != 0
        {
            return Err(KernelError::InvalidArgument);
        }
        if fs::procfs::contains(path_buf.as_path()?.as_str()) {
            let node = fs::procfs::Node::lookup(path_buf.as_path()?.as_str()).map_err(KernelError::Filesystem)?;
            if mode & fs::W_OK != 0 { return Err(KernelError::Filesystem(VfsError::ReadOnly)); }
            if mode & fs::X_OK != 0 && !node.is_dir() { return Err(KernelError::Filesystem(VfsError::PermissionDenied)); }
            return Ok(0);
        }
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){
            if fs::rng::matches(path_buf.as_path()?.as_str()) && mode & fs::W_OK != 0 {return Err(KernelError::Filesystem(VfsError::PermissionDenied));}
            return if mode & fs::X_OK != 0 {Err(KernelError::Filesystem(VfsError::PermissionDenied))}else{Ok(0)};
        }
        let stat = self
            .root_fs
            .stat(path_buf.as_path()?)
            .map_err(KernelError::Filesystem)?;
        if mode == crate::kernel::fs::stdlib::F_OK {
            return Ok(0);
        }
        let permissions = crate::kernel::fs::Permissions::new(stat.mode, stat.uid, stat.gid);
        let credentials = self.fs_credentials_for(context.caller)?;
        let allowed = match (
            mode & crate::kernel::fs::stdlib::R_OK != 0,
            mode & crate::kernel::fs::stdlib::W_OK != 0,
            mode & crate::kernel::fs::stdlib::X_OK != 0,
        ) {
            (true, true, true) => {
                permissions.allows(credentials, AccessMode::ReadWrite)
                    && permissions.allows(credentials, AccessMode::Execute)
            }
            (true, true, false) => permissions.allows(credentials, AccessMode::ReadWrite),
            (true, false, false) => permissions.allows(credentials, AccessMode::Read),
            (false, true, false) => permissions.allows(credentials, AccessMode::Write),
            (false, false, true) => permissions.allows(credentials, AccessMode::Execute),
            (true, false, true) => {
                permissions.allows(credentials, AccessMode::Read)
                    && permissions.allows(credentials, AccessMode::Execute)
            }
            (false, true, true) => {
                permissions.allows(credentials, AccessMode::Write)
                    && permissions.allows(credentials, AccessMode::Execute)
            }
            _ => true,
        };
        if allowed {
            Ok(0)
        } else {
            Err(KernelError::Filesystem(VfsError::PermissionDenied))
        }
    }

    fn syscall_fchmodat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        self.root_fs
            .chmod(
                path_buf.as_path()?,
                context.arg(2) as u16,
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_fchmod(&self, context: SyscallContext) -> KernelResult<u64> {
        let description=self.fd_description(context.caller,context.arg(0) as usize)?;
        let object=self.open_files.get_object(description).map_err(map_file_table_error)?;
        let file=match object {
            DescriptorObject::Regular(file)=>file,
            DescriptorObject::Device(h) if h.is_pseudo()=>return Err(KernelError::Filesystem(VfsError::ReadOnly)),
            DescriptorObject::Console(_)=>return Err(KernelError::Filesystem(VfsError::ReadOnly)),
            _=>return Err(KernelError::Filesystem(VfsError::Unsupported)),
        };
        self.root_fs.fchmod(&file,context.arg(1) as u16,self.fs_credentials_for(context.caller)?)
            .map(|_|0).map_err(KernelError::Filesystem)
    }

    fn syscall_fchown(&self, context: SyscallContext) -> KernelResult<u64> {
        let description = self.fd_description(context.caller, context.arg(0) as usize)?;
        let object = self.open_files.get_object(description).map_err(map_file_table_error)?;
        let file = match object {
            DescriptorObject::Regular(file) => file,
            DescriptorObject::Device(h) if h.is_pseudo() => return Err(KernelError::Filesystem(VfsError::ReadOnly)),
            DescriptorObject::Console(_) => return Err(KernelError::Filesystem(VfsError::ReadOnly)),
            _ => return Err(KernelError::Filesystem(VfsError::Unsupported)),
        };
        let uid = context.arg(1);
        let gid = context.arg(2);
        // POSIX (uid_t)-1 / (gid_t)-1 retain the corresponding existing ID.
        if (uid > u16::MAX as u64 && uid != u32::MAX as u64)
            || (gid > u16::MAX as u64 && gid != u32::MAX as u64) {
            return Err(KernelError::InvalidArgument);
        }
        let stat = self.root_fs.fstat(&file).map_err(KernelError::Filesystem)?;
        let uid = if uid == u32::MAX as u64 { stat.uid } else { uid as u16 };
        let gid = if gid == u32::MAX as u64 { stat.gid } else { gid as u16 };
        self.root_fs.fchown(&file, uid, gid, self.fs_credentials_for(context.caller)?)
            .map(|_| 0).map_err(KernelError::Filesystem)
    }

    fn syscall_fchownat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        self.root_fs
            .chown(
                path_buf.as_path()?,
                context.arg(2) as u16,
                context.arg(3) as u16,
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_symlinkat(&self, context: SyscallContext) -> KernelResult<u64> {
        let target = self.user_path_str(context.arg(0))?;
        Path::new_unchecked_rooted(target).map_err(map_path_error)?;
        let link_path_buf =
            self.resolve_user_path(context.caller, context.arg(1), context.arg(2))?;
        if fs::is_builtin_device(link_path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::AlreadyExists));}
        self.root_fs
            .symlink(
                target,
                link_path_buf.as_path()?,
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_readlinkat(&self, context: SyscallContext) -> KernelResult<u64> {
        let path_buf = self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        if fs::is_builtin_device(path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::InvalidArgument));}
        let buffer = user_slice_mut(context.arg(2), context.arg(3) as usize)?;
        self.root_fs
            .readlink(path_buf.as_path()?, buffer)
            .map(|n| n as u64)
            .map_err(KernelError::Filesystem)
    }

    fn syscall_linkat(&self, context: SyscallContext) -> KernelResult<u64> {
        let old_path_buf =
            self.resolve_user_path(context.caller, context.arg(0), context.arg(1))?;
        let new_path_buf =
            self.resolve_user_path(context.caller, context.arg(2), context.arg(3))?;
        if fs::is_builtin_device(old_path_buf.as_path()?.as_str())||fs::is_builtin_device(new_path_buf.as_path()?.as_str()){return Err(KernelError::Filesystem(VfsError::ReadOnly));}
        let flags = context.arg(4);
        if flags & !AT_SYMLINK_FOLLOW != 0 {
            return Err(KernelError::InvalidArgument);
        }
        self.root_fs
            .link(
                old_path_buf.as_path()?,
                new_path_buf.as_path()?,
                self.fs_credentials_for(context.caller)?,
            )
            .map(|_| 0)
            .map_err(KernelError::Filesystem)
    }

    fn resolve_user_path(
        &self,
        pid: ProcessId,
        dirfd: u64,
        path_ptr: u64,
    ) -> KernelResult<KernelPathBuf> {
        let raw = self.user_path_str(path_ptr)?;
        self.resolve_path_str(pid, dirfd, raw)
    }

    fn resolve_path_str(
        &self,
        pid: ProcessId,
        dirfd: u64,
        raw: &str,
    ) -> KernelResult<KernelPathBuf> {
        Path::new_unchecked_rooted(raw).map_err(map_path_error)?;
        let root=self.checked_process_root(pid)?;
        let root_str=root.as_str();
        let mut resolved=if raw.starts_with('/') {
            KernelPathBuf::from_str(root_str)?
        } else if dirfd as i32==AT_FDCWD {
            KernelPathBuf::from_str(self.process_files(pid)?.cwd().as_str())?
        } else {
            self.checked_directory_fd_path(pid,dirfd as usize,root_str)?
        };
        if !path_within_root(resolved.as_str(),root_str){
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        for component in raw.split('/') {
            // Walk only inside the selected root. Absolute or relative
            // aliases with arbitrarily many ".." cannot ascend past it.
            if component==".." && resolved.as_str()==root_str {continue;}
            resolved.push_component(component)?;
        }
        if !path_within_root(resolved.as_str(),root_str){
            return Err(KernelError::Filesystem(VfsError::PermissionDenied));
        }
        if raw.ends_with('/') && fs::procfs::Node::lookup(resolved.as_path()?.as_str()).is_ok_and(|node| !node.is_dir()) {
            return Err(KernelError::Filesystem(VfsError::NotDirectory));
        }
        if fs::is_builtin_device(resolved.as_path()?.as_str())&&raw.ends_with('/') {
            return Err(KernelError::Filesystem(VfsError::NotDirectory));
        }
        Ok(resolved)
    }

    fn user_path(&self, path_ptr: u64) -> KernelResult<Path<'_>> {
        let raw = self.user_path_str(path_ptr)?;
        Path::new(raw).map_err(map_path_error)
    }

    fn user_path_str(&self, path_ptr: u64) -> KernelResult<&'_ str> {
        let bytes = user_cstr(path_ptr)?;
        core::str::from_utf8(bytes).map_err(|_| KernelError::InvalidArgument)
    }

    fn replace_process_image(
        &mut self,
        pid: ProcessId,
        current_thread: Option<ThreadId>,
        entry_point: u64,
        stack_pointer: u64,
        address_space_root: u64,
    ) -> KernelResult<()> {
        let index = self.locate_process(pid)?;
        let retained_affinity=current_thread.or_else(||self.first_thread_for_process(pid))
            .and_then(|t|self.mtss_scheduler.thread_affinity(Self::mtss_thread_id(t)).ok());
        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.set_exec_image(entry_point, address_space_root);
            pcb.thread_count = 0;
        }

        if self
            .mtss_scheduler
            .terminate_task(Self::mtss_task_id(pid))
            .is_ok()
        {
            let _ = self.mtss_scheduler.reap_task(Self::mtss_task_id(pid));
        }
        let mut kept_thread = current_thread;
        if kept_thread.is_none() {
            let mut idx = 0usize;
            while idx < Self::THREAD_CAPACITY {
                if let Some(thread) = self.thread_table[idx] {
                    if thread.process == pid {
                        kept_thread = Some(thread.id);
                        break;
                    }
                }
                idx += 1;
            }
        }

        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(thread) = self.thread_table[idx] {
                if thread.process == pid && Some(thread.id) != kept_thread {
                    self.thread_table[idx] = None;
                }
            }
            idx += 1;
        }

        let thread_id = if let Some(thread_id) = kept_thread {
            let thread_index = self.locate_thread(thread_id)?;
            let priority = self.process_table[index]
                .as_ref()
                .ok_or(KernelError::UnknownProcess)?
                .priority;
            if let Some(tcb) = self.thread_table[thread_index].as_mut() {
                tcb.replace_exec_image(entry_point, stack_pointer);
                tcb.priority = priority;
            }
            thread_id
        } else {
            self.create_thread(
                pid,
                entry_point,
                self.process_table[index]
                    .as_ref()
                    .ok_or(KernelError::UnknownProcess)?
                    .priority,
            )?
        };

        if let Some(pcb) = self.process_table[index].as_mut() {
            pcb.thread_count = 1;
        }
        let pcb = self.process_table[index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?;
        let priority = pcb.priority;
        let parent = pcb.parent;
        self.mtss_create_task(pid, parent, address_space_root, priority)?;
        self.mtss_create_thread(pid, thread_id, priority)?;
        if let Some(mask)=retained_affinity {self.mtss_scheduler.set_thread_affinity(Self::mtss_thread_id(thread_id),mask).map_err(map_mtss_error)?;}
        self.mtss_enqueue_thread(thread_id)?;
        self.set_process_ready_via_mtss(pid, index)
    }

    fn wait_for_child(
        &mut self,
        parent: ProcessId,
        current_thread: Option<ThreadId>,
        selector: i64,
        status_ptr: u64,
        options: u64,
    ) -> KernelResult<u64> {
        self.wait_for_child_usage(parent,current_thread,selector,status_ptr,options,0)
    }

    // LP64 struct rusage contains two timeval pairs and fourteen longs.
    // Only user CPU time is currently measured (including reaped descendants),
    // consistently with times(). Unmetered fields use the POSIX zero fallback.
    fn child_rusage(user_ns:u128)->[i64;18] {
        let mut usage=[0i64;18];
        usage[0]=(user_ns/1_000_000_000).min(i64::MAX as u128) as i64;
        usage[1]=((user_ns%1_000_000_000)/1000) as i64;
        usage
    }

    fn wait_for_child_usage(
        &mut self,
        parent: ProcessId,
        current_thread: Option<ThreadId>,
        selector: i64,
        status_ptr: u64,
        options: u64,
        usage_ptr: u64,
    ) -> KernelResult<u64> {
        const WNOHANG: u64 = 1;
        const WUNTRACED: u64 = 2;
        const WCONTINUED: u64 = 8;
        if options & !(WNOHANG|WUNTRACED|WCONTINUED) != 0 {return Err(KernelError::InvalidArgument);}
        let parent_index = self.locate_process(parent)?;
        let parent_pgid = self.process_table[parent_index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?
            .process_group;
        let wait_selector = decode_child_wait_selector(selector, parent_pgid);
        if usage_ptr != 0 {
            if usage_ptr & 7 != 0 {return Err(KernelError::InvalidPointer);}
            validate_user_access(usage_ptr,core::mem::size_of::<[i64;18]>(),true)?;
        }
        let mut saw_child = false;
        let mut idx = 0usize;
        while idx < MAX_PROC {
            if let Some(pcb) = self.process_table[idx] {
                if pcb.parent == Some(parent) && wait_selector.matches(pcb.pid, pcb.process_group) {
                    saw_child = true;
                    if pcb.state == ProcessState::Zombie {
                        let status = pcb.exit_status.unwrap_or(ExitStatus::exited(0));
                        if status_ptr != 0 {
                            write_user_value::<i32>(status_ptr, status.raw())?;
                        }
                        if usage_ptr != 0 {
                            write_user_value(usage_ptr,Self::child_rusage(
                                pcb.user_time_ns.saturating_add(pcb.waited_user_time_ns)))?;
                        }
                        let pid = pcb.pid;
                        if let Some(p)=self.process_table[parent_index].as_mut(){
                            p.waited_user_time_ns=p.waited_user_time_ns.saturating_add(pcb.user_time_ns).saturating_add(pcb.waited_user_time_ns);
                        }
                        self.clear_child_wait(parent, current_thread);
                        self.reap_process_at(idx);
                        return Ok(pid.raw());
                    }
                    let report = if options & WUNTRACED != 0 && pcb.stop_report.is_some() {
                        Some(((pcb.stop_report.unwrap() as i32)<<8)|0x7f)
                    } else if options & WCONTINUED != 0 && pcb.continue_report {Some(0xffff)}
                    else {None};
                    if let Some(status)=report {
                        if status_ptr!=0 {write_user_value(status_ptr,status)?;}
                        if usage_ptr!=0 {
                            write_user_value(usage_ptr,Self::child_rusage(
                                pcb.user_time_ns.saturating_add(pcb.waited_user_time_ns)))?;
                        }
                        if let Some(child)=self.process_table[idx].as_mut() {
                            if status==0xffff {child.continue_report=false;} else {child.stop_report=None;}
                        }
                        self.clear_child_wait(parent,current_thread);
                        return Ok(pcb.pid.raw());
                    }
                }
            }
            idx += 1;
        }
        if saw_child && (options & WNOHANG) != 0 {
            Ok(0)
        } else if saw_child {
            // Validate the destination before parking. Revalidate when a
            // retry actually collects the child report.
            if status_ptr!=0{let _=user_out_ptr::<i32>(status_ptr)?;}
            self.record_child_wait(parent, parent_index, current_thread, wait_selector)?;
            Err(KernelError::MessageQueueEmpty)
        } else {
            Err(KernelError::UnknownProcess)
        }
    }

    fn record_child_wait(
        &mut self,
        parent: ProcessId,
        parent_index: usize,
        current_thread: Option<ThreadId>,
        selector: ChildWaitSelector,
    ) -> KernelResult<()> {
        if let Some(thread) = current_thread {
            let thread_index=self.locate_thread(thread)?;
            if self.thread_table[thread_index].is_none_or(|t|t.process!=parent){
                return Err(KernelError::UnknownThread);
            }
            self.block_thread(thread)?;
            if let Some(tcb)=self.thread_table[thread_index].as_mut(){tcb.wait_for_child(selector);}
        } else {
            self.block_process_at_index(parent,parent_index);
        }
        if let Some(pcb)=self.process_table[parent_index].as_mut(){pcb.wait_for_child(selector);}
        Ok(())
    }

    fn clear_child_wait(&mut self, parent: ProcessId, current_thread: Option<ThreadId>) {
        if let Ok(parent_index) = self.locate_process(parent) {
            if let Some(pcb) = self.process_table[parent_index].as_mut() {
                pcb.clear_child_wait();
            }
        }
        if let Some(thread) = current_thread {
            if let Ok(thread_index) = self.locate_thread(thread) {
                if let Some(tcb) = self.thread_table[thread_index].as_mut() {
                    tcb.clear_child_wait();
                }
            }
            // Another sibling may still own a different wait selector.
            let remaining=self.thread_table.iter().flatten().find_map(|t|if t.process==parent{t.child_wait}else{None});
            if let (Some(selector),Ok(i))=(remaining,self.locate_process(parent)){
                if let Some(p)=self.process_table[i].as_mut(){p.wait_for_child(selector);}
            }
        } else {
            self.clear_child_wait_threads(parent);
        }
    }

    fn clear_child_wait_threads(&mut self, parent: ProcessId) {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(thread) = self.thread_table[idx].as_mut() {
                if thread.process == parent {
                    thread.clear_child_wait();
                }
            }
            idx += 1;
        }
    }

    fn wake_parent_child_waiters(&mut self, child: ProcessId) -> KernelResult<()> {
        let child_index = self.locate_process(child)?;
        let Some(child_pcb) = self.process_table[child_index] else {
            return Err(KernelError::UnknownProcess);
        };
        let Some(parent) = child_pcb.parent else {
            return Ok(());
        };
        let parent_index = self.locate_process(parent)?;
        // Thread-specific waits must not wake siblings blocked on I/O,
        // timers or unrelated child selectors.
        let mut has_thread_wait=false;
        for i in 0..Self::THREAD_CAPACITY{
            let Some(t)=self.thread_table[i].as_ref() else{continue;};
            if t.process!=parent{continue;}
            let Some(selector)=t.child_wait else{continue;};
            has_thread_wait=true;
            if !selector.matches(child,child_pcb.process_group){continue;}
            let tid=t.id;
            self.thread_table[i].as_mut().unwrap().clear_child_wait();
            self.write_thread_syscall_result(tid,encode_syscall_error(KernelError::MessageQueueEmpty));
            self.wake_thread(tid)?;
        }
        if has_thread_wait{
            let remaining=self.thread_table.iter().flatten().find_map(|t|if t.process==parent{t.child_wait}else{None});
            if let Some(p)=self.process_table[parent_index].as_mut(){
                p.clear_child_wait();
                if let Some(selector)=remaining{p.wait_for_child(selector);}
            }
            return Ok(());
        }
        // Legacy process-only wait callers retain their old wake contract.
        let should_wake = self.process_table[parent_index]
            .as_ref()
            .and_then(|pcb| pcb.child_wait)
            .map(|selector| selector.matches(child, child_pcb.process_group))
            .unwrap_or(false);
        if !should_wake {
            return Ok(());
        }
        if let Some(parent_pcb) = self.process_table[parent_index].as_mut() {
            parent_pcb.clear_child_wait();
        }
        self.clear_child_wait_threads(parent);
        if self.process_table[parent_index]
            .as_ref()
            .map(|pcb| pcb.state == ProcessState::Blocked)
            .unwrap_or(false)
        {
            self.set_process_ready_via_mtss(parent, parent_index)?;
        }
        self.make_threads_ready(parent)
    }

    fn reap_process_at(&mut self, index: usize) {
        if let Some(pcb) = self.process_table[index] {
            self.security.revoke_task(pcb.pid);
            self.process_table[index] = None;
            self.timers.release_process(pcb.pid);
        }
    }

    fn queue_signal_to_parent(&mut self, child: ProcessId, signal: u8) -> KernelResult<()> {
        let child_index = self.locate_process(child)?;
        if let Some(parent) = self.process_table[child_index]
            .as_ref()
            .and_then(|pcb| pcb.parent)
        {
            self.queue_signal(parent, signal)?;
        }
        Ok(())
    }

    // SA_NOCLDSTOP suppresses SIGCHLD on stop/continue, not wait reports
    // or the exit notification.
    fn notify_parent_job_change(&mut self, child: ProcessId) -> KernelResult<()> {
        let i = self.locate_process(child)?;
        if let Some(parent) = self.process_table[i].as_ref().and_then(|p| p.parent) {
            let j = self.locate_process(parent)?;
            let p = self.process_table[j].as_ref().ok_or(KernelError::UnknownProcess)?;
            if p.signal_actions[SIGCHLD as usize].flags & crate::kernel::process::SA_NOCLDSTOP == 0 {
                self.queue_signal(parent, SIGCHLD)?;
            }
        }
        Ok(())
    }

    fn group_orphaned(&self,session:SessionId,group:ProcessGroupId)->bool {
        !self.process_table.iter().flatten().any(|p|{
            if p.session!=session || p.process_group!=group || p.state==ProcessState::Zombie{return false;}
            p.parent.and_then(|id|self.locate_process(id).ok()).and_then(|i|self.process_table[i])
                .is_some_and(|parent|parent.state!=ProcessState::Zombie && parent.session==session && parent.process_group!=group)
        })
    }
    fn nonorphan_groups(&self)->[Option<(SessionId,ProcessGroupId)>;MAX_PROC] {
        let mut out=[None;MAX_PROC];let mut n=0;
        for p in self.process_table.iter().flatten(){
            let key=(p.session,p.process_group);
            if p.state!=ProcessState::Zombie && !out[..n].contains(&Some(key)) && !self.group_orphaned(key.0,key.1){out[n]=Some(key);n+=1;}
        }
        out
    }
    fn notify_new_orphans(&mut self,before:&[Option<(SessionId,ProcessGroupId)>;MAX_PROC]){
        for (session,group) in before.iter().flatten().copied(){
            if !self.group_orphaned(session,group) || !self.process_table.iter().flatten().any(|p|p.session==session&&p.process_group==group&&p.job_stopped){continue;}
            for sig in [1,18]{
                for i in 0..MAX_PROC {
                    if let Some(p)=self.process_table[i]{
                        if p.session==session&&p.process_group==group&&p.state!=ProcessState::Zombie{let _=self.queue_signal(p.pid,sig);}
                    }
                }
            }
        }
    }

    fn stop_job(&mut self, pid: ProcessId, signal:u8) -> KernelResult<()> {
        let index=self.locate_process(pid)?;
        let pcb=self.process_table[index].ok_or(KernelError::UnknownProcess)?;
        if pcb.job_stopped || pcb.state==ProcessState::Zombie {return Ok(());}
        for i in 0..Self::THREAD_CAPACITY {
            if let Some(t)=self.thread_table[i] {
                if t.process==pid && matches!(t.state,ThreadState::Ready|ThreadState::Running) {
                    self.block_thread(t.id)?;
                    if let Some(t)=self.thread_table[i].as_mut(){t.job_resume_ready=true;}
                }
            }
        }
        self.set_process_blocked_via_mtss(pid,index)?;
        if let Some(p)=self.process_table[index].as_mut() {
            p.job_stopped=true;p.stop_report=Some(signal);p.continue_report=false;
        }
        if self.pending_mtss_decision.is_some_and(|d|d.process==pid){self.pending_mtss_decision=None;}
        let _=self.wake_parent_child_waiters(pid);
        let _=self.notify_parent_job_change(pid);
        Ok(())
    }

    fn continue_job(&mut self,pid:ProcessId)->KernelResult<()> {
        let index=self.locate_process(pid)?;
        let p=self.process_table[index].as_mut().ok_or(KernelError::UnknownProcess)?;
        if !p.job_stopped{return Ok(());}
        p.job_stopped=false;p.continue_report=true;p.stop_report=None;
        // Restore only threads runnable when stopped or subsequently woken.
        for i in 0..Self::THREAD_CAPACITY {
            if let Some(t)=self.thread_table[i] {
                if t.process==pid && t.job_resume_ready {
                    self.wake_thread(t.id)?;
                    if let Some(t)=self.thread_table[i].as_mut(){t.job_resume_ready=false;}
                }
            }
        }
        let _=self.wake_parent_child_waiters(pid);
        let _=self.notify_parent_job_change(pid);
        Ok(())
    }

    fn queue_signal(&mut self, pid: ProcessId, signal: u8) -> KernelResult<()> {
        if signal==0 || signal as usize>crate::kernel::process::MAX_SIGNAL_NUMBER{return Err(KernelError::InvalidArgument);}
        let index = self.locate_process(pid)?;
        let pcb=self.process_table[index].ok_or(KernelError::UnknownProcess)?;
        if pcb.state==ProcessState::Zombie{return Err(KernelError::UnknownProcess);}
        if signal==18 {
            if let Some(p)=self.process_table[index].as_mut(){p.pending_signals.discard(&[19,20,21,22]);}
            self.continue_job(pid)?;
            if pcb.signal_actions[18].handler<=1{return Ok(());}
        } else if matches!(signal,19..=22) {
            if let Some(p)=self.process_table[index].as_mut(){p.pending_signals.discard(&[18]);}
            if signal==19{return self.stop_job(pid,signal);}
        }
        if signal==SIGKILL {
            self.exit_process(pid,ExitStatus::signaled(signal));return Ok(());
        }
        if pcb.signal_actions[signal as usize].handler==1 || (pcb.signal_actions[signal as usize].handler==0 && matches!(signal,SIGCHLD|18|23|28)){return Ok(());}
        if matches!(signal,20..=22) && pcb.signal_actions[signal as usize].handler==0 && self.group_orphaned(pcb.session,pcb.process_group){return Ok(());}
        // Default stop of an entirely blocked process need not first awaken
        // its unrelated futex, child-wait, or timer operation.
        if matches!(signal,20..=22) && pcb.signal_actions[signal as usize].handler==0 &&
            pcb.state==ProcessState::Blocked && !pcb.job_stopped &&
            self.thread_table.iter().flatten().any(|t|t.process==pid && !t.signal_mask.contains(signal)) {
            return self.stop_job(pid,signal);
        }
        self.process_table[index].as_mut().ok_or(KernelError::UnknownProcess)?
            .queue_signal(signal).map_err(|_| KernelError::InvalidArgument)?;
        // Make one eligible suspend waiter runnable. The pending signal
        // stays process-owned until a checkpoint consumes it. If a sibling
        // consumes it first, the waiter reblocks rather than returning early.
        let waiter=self.thread_table.iter().flatten().find(|t|
            t.process==pid && t.state==ThreadState::Blocked && t.suspend_mask.is_some()
            && t.signal_depth<t.signal_frames.len() && !t.signal_mask.contains(signal)).map(|t|t.id);
        if let Some(tid)=waiter{self.wake_thread(tid)?;}
        if !pcb.job_stopped && !(pcb.signal_actions[signal as usize].handler==0 && matches!(signal,SIGCHLD|18|23|28)) {
            for i in 0..Self::THREAD_CAPACITY {
                if let Some(t)=self.thread_table[i] {
                    #[cfg(feature="qfs-mtss-workers")]
                    if t.process==pid && t.storage_wait.is_some() && !t.signal_mask.contains(signal) {
                        if let Some(tcb)=self.thread_table[i].as_mut(){tcb.storage_wait=None;}
                        self.storage_wait_slots.remove(i);
                        self.write_thread_syscall_result(t.id,encode_syscall_error(KernelError::Interrupted));
                        self.wake_thread(t.id)?;
                    }
                    if t.process==pid && t.child_wait.is_some() && !t.signal_mask.contains(signal){
                        if let Some(tcb)=self.thread_table[i].as_mut(){tcb.clear_child_wait();}
                        if let Some(p)=self.process_table[index].as_mut(){p.clear_child_wait();}
                        self.write_thread_syscall_result(t.id,encode_syscall_error(KernelError::Interrupted));
                        self.wake_thread(t.id)?;
                    }
                    if t.process==pid && t.io_wait.is_some() && (signal==SIGKILL||!t.signal_mask.contains(signal)) {
                        if let Some(tcb)=self.thread_table[i].as_mut(){tcb.io_wait=None;}
                        self.io_wait_slots.remove(i);
                        self.write_thread_syscall_result(t.id,encode_syscall_error(KernelError::Interrupted));
                        self.wake_thread(t.id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn send_signal(&mut self, caller: ProcessId, selector: i64, signal: u8) -> KernelResult<u64> {
        let from = self.process_table[self.locate_process(caller)?].ok_or(KernelError::UnknownProcess)?;
        let mut found = false;
        let mut permitted = false;
        let mut delivered = false;
        for idx in 0..MAX_PROC {
            let Some(pcb) = self.process_table[idx] else { continue; };
            let matches = match selector {
                n if n > 0 => pcb.pid.raw() == n as u64,
                0 => pcb.process_group == from.process_group,
                -1 => pcb.pid.raw() != 1 && pcb.pid != caller,
                n => pcb.process_group.raw() == n.unsigned_abs(),
            };
            if !matches || pcb.state == ProcessState::Zombie { continue; }
            found = true;
            if pcb.pid != caller && (pcb.pid.raw() == 1 || pcb.session != from.session ||
                (from.credentials.euid != pcb.credentials.uid && from.credentials.euid != pcb.credentials.euid)) { continue; }
            permitted = true;
            if signal == 0 || self.queue_signal(pcb.pid, signal).is_ok() { delivered = true; }
        }
        if delivered { Ok(0) }
        else if permitted { Err(KernelError::MessageQueueFull) }
        else if found { Err(KernelError::SecurityViolation(IsolationError::PolicyViolation)) }
        else { Err(KernelError::UnknownProcess) }
    }

    fn deliver_signal_checkpoint(&mut self, pid: ProcessId, thread: ThreadId) -> KernelResult<()> {
        let thread_index = self.locate_thread(thread)?;
        let tcb = self.thread_table[thread_index].ok_or(KernelError::UnknownThread)?;
        let process_index = self.locate_process(pid)?;
        // Defer catchable signals only at the bounded nesting limit.
        let mask = if tcb.signal_depth==tcb.signal_frames.len() { SignalMask::from_bits(u64::MAX) } else { tcb.signal_mask };
        // When suspended, discard ignored signals and continue checking
        // the queue before returning to userspace. An ignored signal must
        // not complete sigsuspend, even if another signal is pending.
        let (signal,pcb,action)=loop {
            let Some(signal)=self.process_table[process_index].as_mut()
                .ok_or(KernelError::UnknownProcess)?.take_deliverable_signal(mask) else {
                    if tcb.suspend_mask.is_some() && tcb.state!=ThreadState::Blocked{self.block_thread(thread)?;}
                    return Ok(());
                };
            let pcb=self.process_table[process_index].ok_or(KernelError::UnknownProcess)?;
            let action=pcb.signal_actions[signal as usize];
            if signal==SIGKILL{
                self.exit_process(pid,ExitStatus::signaled(signal));return Ok(());
            }
            let ignored=action.handler==1 || (action.handler==0 && matches!(signal,SIGCHLD|18|23|28))
                || (action.handler==0 && matches!(signal,20..=22) && self.group_orphaned(pcb.session,pcb.process_group));
            if ignored{
                if tcb.suspend_mask.is_some(){continue;}
                return Ok(());
            }
            if action.handler==0 && matches!(signal,19..=22){return self.stop_job(pid,signal);}
            break (signal,pcb,action);
        };
        if action.handler == 0 {
            self.exit_process(pid, ExitStatus::signaled(signal)); return Ok(());
        }
        let restorer = pcb.signal_restorers[signal as usize];
        let root = pcb.address_space_root;
        // Preserve the SysV red zone and enter a one-argument handler with
        // RSP % 16 == 8. Restorer returns through a privileged saved context.
        let on_alt=tcb.on_signal_altstack(tcb.context.rsp);
        let use_alt=action.flags&0x08000000!=0 && tcb.signal_alt_size!=0;
        let top=if use_alt&&!on_alt{tcb.signal_alt_base.saturating_add(tcb.signal_alt_size)}else{tcb.context.rsp};
        let Some(sp) = top.checked_sub(136).map(|s| (s & !15).saturating_sub(8)) else {
            self.exit_process(pid, ExitStatus::signaled(11)); return Ok(());
        };
        if !memory::find_user_mapping_protection(root, action.handler, 1).is_some_and(|p| p.execute)
            || !memory::find_user_mapping_protection(root, restorer, 1).is_some_and(|p| p.execute)
            || ((use_alt||on_alt) && sp<tcb.signal_alt_base)
            || !memory::find_user_mapping_protection(root,sp,8).is_some_and(|p|p.write)
            || !memory::copy_to_user(root, sp, &restorer.to_le_bytes()) {
            self.exit_process(pid, ExitStatus::signaled(11)); return Ok(());
        }
        if action.flags&0x80000000!=0 {if let Some(p)=self.process_table[process_index].as_mut(){p.signal_actions[signal as usize]=SignalAction::DEFAULT;p.signal_restorers[signal as usize]=0;}}
        if let Some(tcb) = self.thread_table[thread_index].as_mut() {
            let restore_mask=tcb.suspend_mask.take().unwrap_or(tcb.signal_mask);
            tcb.signal_frames[tcb.signal_depth]=Some((tcb.context,restore_mask,signal));
            tcb.signal_depth+=1;
            let mut mask = SignalMask::from_bits(tcb.signal_mask.bits() | action.mask.bits());
            if action.flags&0x40000000==0{mask.insert(signal);} mask.remove(SIGKILL);mask.remove(19);
            tcb.signal_mask = mask;
            tcb.context.rsp = sp;
            tcb.context.clear_trap();
            tcb.deliver_signal(signal, action.handler);
        }
        if tcb.suspend_mask.is_some() && tcb.state==ThreadState::Blocked{self.wake_thread(thread)?;}
        Ok(())
    }

    fn process_credentials(
        &self,
        pid: ProcessId,
    ) -> KernelResult<&crate::kernel::process::ProcessCredentials> {
        let index = self.locate_process(pid)?;
        Ok(&self.process_table[index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?
            .credentials)
    }

    fn process_credentials_mut(
        &mut self,
        pid: ProcessId,
    ) -> KernelResult<&mut crate::kernel::process::ProcessCredentials> {
        let index = self.locate_process(pid)?;
        Ok(&mut self.process_table[index]
            .as_mut()
            .ok_or(KernelError::UnknownProcess)?
            .credentials)
    }

    fn fs_credentials_for(&self, pid: ProcessId) -> KernelResult<FsCredentials> {
        let credentials = self.process_credentials(pid)?;
        Ok(FsCredentials::user_with_groups(
            credentials.euid,
            credentials.egid,
            credentials.supplementary_groups(),
            credentials.supplementary_group_count(),
        ))
    }

    fn process_files(
        &self,
        pid: ProcessId,
    ) -> KernelResult<&crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>> {
        let index = self.locate_process(pid)?;
        Ok(&self.process_table[index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?
            .files)
    }

    fn process_files_mut(
        &mut self,
        pid: ProcessId,
    ) -> KernelResult<&mut crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>> {
        let index = self.locate_process(pid)?;
        Ok(&mut self.process_table[index]
            .as_mut()
            .ok_or(KernelError::UnknownProcess)?
            .files)
    }

    fn duplicate_fd(
        &mut self,
        pid: ProcessId,
        old_fd: usize,
        min_fd: usize,
        flags: DescriptorFlags,
    ) -> KernelResult<u64> {
        let description = self.fd_description(pid, old_fd)?;
        self.open_files
            .increment_ref_count(description)
            .map_err(map_file_table_error)?;
        match self
            .process_files_mut(pid)?
            .open_at_or_above(description, flags, min_fd)
        {
            Ok(fd) => Ok(fd as u64),
            Err(error) => {
                let _ = self.close_open_description(description);
                Err(map_process_file_table_error(error))
            }
        }
    }

    fn duplicate_fd_to(
        &mut self,
        pid: ProcessId,
        old_fd: usize,
        new_fd: usize,
        flags: DescriptorFlags,
        reject_same: bool,
    ) -> KernelResult<u64> {
        let description = self.fd_description(pid, old_fd)?;
        if old_fd == new_fd {
            if reject_same {
                return Err(KernelError::InvalidArgument);
            }
            return Ok(new_fd as u64);
        }
        self.open_files
            .increment_ref_count(description)
            .map_err(map_file_table_error)?;
        let replaced = match self
            .process_files_mut(pid)?
            .duplicate_to(new_fd, description, flags)
        {
            Ok(previous) => previous,
            Err(error) => {
                let _ = self.close_open_description(description);
                return Err(map_process_file_table_error(error));
            }
        };
        if let Some(previous) = replaced {
            self.close_open_description(previous.description())?;
        }
        Ok(new_fd as u64)
    }

    fn fd_description(&self, pid: ProcessId, fd: usize) -> KernelResult<FileDescriptionId> {
        self.process_files(pid)?
            .get(fd)
            .map(|descriptor| descriptor.description())
            .map_err(map_process_file_table_error)
    }

    pub fn terminal_active(&self) -> bool { self.terminal_owner.is_some() }

    fn pump_terminal_input(&mut self,now:u128) {
        let raw_owner = input::grab_owner();
        if raw_owner != 0 {
            if self.terminal_can_read(ProcessId::new(raw_owner)) {
                // Do not consume input as terminal bytes, but keep hardware
                // reports flowing between foreground game ticks.
                input::poll_hardware();
                return;
            }
            input::release_owner(raw_owner);
        }
        let Some(pid)=self.terminal_foreground.or(self.terminal_owner) else{return;};
        // Never steal input from the original raw Terminator polling mode.
        if self.terminal_line.settings.lflag & (tty_line::ISIG|tty_line::ICANON)==0 &&
            !self.thread_table.iter().flatten().any(|t| t.io_wait.is_some() && self.terminal_can_read(t.process) &&
                t.io_wait.is_some_and(|w|!w.write && matches!(self.fd_object(t.process,w.fd),Ok(DescriptorObject::Console(ConsoleDescriptor::Stdin | ConsoleDescriptor::ReadWrite))))) {return;}
        for _ in 0..256 {
            if self.terminal_line.canonical() && self.terminal_line.ready(){break;}
            if !self.terminal_line.canonical() && self.terminal_line.raw_full(){break;}
            let mut b=[0;1];if input::read_terminal_input(&mut b)==0{break;}
            let action=if self.terminal_line.canonical(){self.terminal_line.push(b[0])}else{self.terminal_line.raw_push(b[0],now)};
            match action {
                tty_line::InputAction::Echo(c)=>self.echo_terminal(&[c]),
                tty_line::InputAction::Erase(n)=>{for _ in 0..n{self.echo_terminal(b"\x08 \x08");}},
                tty_line::InputAction::Signal(s)=>{self.signal_terminal_group(pid,s);break;},
                _=>{}
            }
        }
    }

    // Signal the caller's group only if it belongs to the terminal session.
    fn background_terminal_signal(&mut self,ctx:SyscallContext,sig:u8)->KernelResult<u64>{
        let owner=self.terminal_owner.ok_or(KernelError::InvalidArgument)?;
        let terminal=self.process_table[self.locate_process(owner)?].ok_or(KernelError::UnknownProcess)?;
        let caller=self.process_table[self.locate_process(ctx.caller)?].ok_or(KernelError::UnknownProcess)?;
        if caller.session!=terminal.session{return Err(KernelError::Filesystem(VfsError::Io));}
        let blocked=ctx.thread.and_then(|id|self.locate_thread(id).ok()).and_then(|i|self.thread_table[i]).is_some_and(|t|t.signal_mask.contains(sig));
        if blocked || caller.signal_actions[sig as usize].handler==1 {
            // SIGTTOU may be blocked/ignored by the shell when reclaiming tty.
            return if sig==22{Ok(0)}else{Err(KernelError::Filesystem(VfsError::Io))};
        }
        if self.group_orphaned(caller.session,caller.process_group){return Err(KernelError::Filesystem(VfsError::Io));}
        for i in 0..MAX_PROC {
            if let Some(p)=self.process_table[i] {
                if p.session==caller.session && p.process_group==caller.process_group && p.state!=ProcessState::Zombie {
                    let _=self.queue_signal(p.pid,sig);
                }
            }
        }
        Err(KernelError::Interrupted)
    }

    fn echo_terminal(&self, bytes:&[u8]) {
        #[cfg(feature="hw-framebuffer")]
        crate::arch::x86_64::framebuffer_console::write_terminal(bytes);
        if let Ok(text)=core::str::from_utf8(bytes){x86_64::uart16550::early_print(format_args!("{}",text));}
    }

    fn signal_terminal_group(&mut self, caller:ProcessId, signal:u8) {
        // Only reached through authorized foreground input. Kernel-generated
        // terminal signals target the foreground job, not the reader alone.
        if let Some(group)=self.terminal_job_group {
            for i in 0..MAX_PROC {
                if let Some(p)=self.process_table[i] {
                    if p.process_group==group && p.state!=ProcessState::Zombie {
                        let _=self.queue_signal(p.pid,signal);
                    }
                }
            }
        } else {let _=self.queue_signal(caller,signal);}
    }

    fn ensure_process_console_descriptors(
        &mut self,
        files: &mut crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>,
    ) -> KernelResult<()> {
        self.ensure_console_descriptor(files, 1, ConsoleDescriptor::Stdout)?;
        self.ensure_console_descriptor(files, 2, ConsoleDescriptor::Stderr)
    }

    fn ensure_console_descriptor(
        &mut self,
        files: &mut crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>,
        fd: usize,
        console: ConsoleDescriptor,
    ) -> KernelResult<()> {
        if files.get(fd).is_ok() {
            return Ok(());
        }
        let description = self
            .open_files
            .insert_object(DescriptorObject::Console(console))
            .map_err(map_file_table_error)?;
        match files.duplicate_to(fd, description, DescriptorFlags::EMPTY) {
            Ok(None) => Ok(()),
            Ok(Some(previous)) => {
                let _ = self.close_open_description(previous.description());
                Ok(())
            }
            Err(error) => {
                let _ = self.close_open_description(description);
                Err(map_process_file_table_error(error))
            }
        }
    }

    fn write_console_descriptor(&self, _console: ConsoleDescriptor, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut start = 0usize;
        let mut idx = 0usize;
        while idx < data.len() {
            if data[idx].is_ascii() {
                idx += 1;
                continue;
            }
            if start < idx {
                if let Ok(text) = core::str::from_utf8(&data[start..idx]) {
                    crate::arch::x86_64::early_console::write_fmt(format_args!("{}", text));
                }
            }
            crate::arch::x86_64::early_console::write_fmt(format_args!("�"));
            idx += 1;
            start = idx;
        }
        if start < data.len() {
            if let Ok(text) = core::str::from_utf8(&data[start..]) {
                crate::arch::x86_64::early_console::write_fmt(format_args!("{}", text));
            }
        }
    }

    fn inherit_process_file_table(
        &mut self,
        parent: ProcessId,
    ) -> KernelResult<crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>> {
        let inherited = *self.process_files(parent)?;
        let mut retained = 0usize;
        let descriptors = inherited.descriptors();
        while retained < MAX_OPEN_FILES {
            if let Some(descriptor) = descriptors[retained] {
                if let Err(error) = self
                    .open_files
                    .increment_ref_count(descriptor.description())
                {
                    self.release_inherited_prefix(&inherited, retained);
                    return Err(map_file_table_error(error));
                }
            }
            retained += 1;
        }
        Ok(inherited)
    }

    fn release_inherited_prefix(
        &mut self,
        table: &crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>,
        count: usize,
    ) {
        let mut idx = 0usize;
        while idx < count {
            if let Some(descriptor) = table.descriptors()[idx] {
                let _ = self.close_open_description(descriptor.description());
            }
            idx += 1;
        }
    }

    fn release_process_file_table(
        &mut self,
        table: &mut crate::kernel::process::ProcessFileTable<MAX_OPEN_FILES>,
    ) {
        let closed = table.clear();
        self.release_description_ids(&closed);
    }

    fn release_description_ids(
        &mut self,
        descriptions: &[Option<FileDescriptionId>; MAX_OPEN_FILES],
    ) {
        for description in descriptions.iter().flatten() {
            let _ = self.close_open_description(*description);
        }
    }

    fn close_open_description(&mut self, description: FileDescriptionId) -> KernelResult<()> {
        if let Some(object) = self
            .open_files
            .close(description)
            .map_err(map_file_table_error)?
        {
            match object {
                DescriptorObject::Regular(file) => {
                    self.root_fs.close(file).map_err(KernelError::Filesystem)?;
                }
                DescriptorObject::Pipe(endpoint) => self.release_pipe_endpoint(endpoint),
                DescriptorObject::EventFd(id) => self.release_eventfd(id),
                DescriptorObject::Socket(h) if local_socket::is_local(h)=>self.local_close(h)?,
                DescriptorObject::Device(_)
                | DescriptorObject::Socket(_)
                | DescriptorObject::Console(_) => {}
            }
        }
        Ok(())
    }

    fn fd_object(&self, pid: ProcessId, fd: usize) -> KernelResult<DescriptorObject> {
        let description = self.fd_description(pid, fd)?;
        self.open_files
            .get_object(description)
            .map_err(map_file_table_error)
    }

    fn socket_handle_for_fd(&self, pid: ProcessId, fd: usize) -> KernelResult<SocketHandle> {
        match self.fd_object(pid, fd)? {
            DescriptorObject::Socket(handle) => Ok(handle),
            _ => Err(KernelError::Filesystem(VfsError::InvalidHandle)),
        }
    }

    fn allocate_socket_handle(&mut self) -> KernelResult<SocketHandle> {
        let raw = self.next_socket_handle;
        if raw == 0 || raw >= 1u64<<63 {
            return Err(KernelError::FileTableFull);
        }
        self.next_socket_handle = self
            .next_socket_handle
            .checked_add(1)
            .ok_or(KernelError::FileTableFull)?;
        Ok(SocketHandle::new(raw))
    }

    fn network_request_header(
        &mut self,
        opcode: NetworkOpcode,
        client: ProcessId,
        flags: u32,
    ) -> NetworkRequestHeader {
        NetworkRequestHeader::new(opcode, client, self.next_message_sequence(), flags)
    }

    fn send_network_request<T: NetworkIpcRequest>(
        &mut self,
        sender: ProcessId,
        request: &T,
    ) -> KernelResult<()> {
        let receiver = self
            .service_registry
            .owner(RegistryServiceId::Networkd)
            .ok_or(KernelError::UnknownProcess)?;
        self.ensure_process_exists(receiver)?;
        self.security
            .authorize_ipc(
                sender,
                receiver,
                RegistryServiceId::Networkd.security_class(),
            )
            .map_err(KernelError::SecurityViolation)?;
        let payload = MessagePayload::from_slice(
            RegistryServiceId::Networkd.security_class(),
            request.as_bytes(),
        );
        self.send_message(sender, receiver, payload)
    }

    fn allocate_pipe(&mut self) -> KernelResult<PipeId> {
        let mut idx = 0usize;
        while idx < MAX_KERNEL_PIPES {
            if self.pipes[idx].is_none() {
                self.pipes[idx] = Some(PipeObject::new());
                return Ok(PipeId::new(idx));
            }
            idx += 1;
        }
        Err(KernelError::FileTableFull)
    }

    fn release_pipe_endpoint(&mut self, endpoint: PipeEndpoint) {
        if let Some(pipe) = self
            .pipes
            .get_mut(endpoint.id().raw())
            .and_then(Option::as_mut)
        {
            match endpoint.direction() {
                PipeDirection::Read => pipe.readers = pipe.readers.saturating_sub(1),
                PipeDirection::Write => pipe.writers = pipe.writers.saturating_sub(1),
            }
            if pipe.readers == 0 && pipe.writers == 0 {
                self.pipes[endpoint.id().raw()] = None;
            }
        }
    }

    fn allocate_eventfd(&mut self, counter: u64, semaphore: bool) -> KernelResult<EventFdId> {
        let mut idx = 0usize;
        while idx < MAX_KERNEL_EVENTFDS {
            if self.eventfds[idx].is_none() {
                self.eventfds[idx] = Some(EventFdObject::new(counter, semaphore));
                return Ok(EventFdId::new(idx));
            }
            idx += 1;
        }
        Err(KernelError::FileTableFull)
    }

    fn release_eventfd(&mut self, id: EventFdId) {
        if id.raw() < MAX_KERNEL_EVENTFDS {
            self.eventfds[id.raw()] = None;
        }
    }

    fn descriptor_readiness(&self, object: DescriptorObject, events: i16) -> i16 {
        let mut revents = 0i16;
        match object {
            DescriptorObject::Regular(_) => {
                if events & (POLLIN | POLLPRI) != 0 {
                    revents |= events & (POLLIN | POLLPRI);
                }
                if events & POLLOUT != 0 {
                    revents |= POLLOUT;
                }
            }
            DescriptorObject::Pipe(endpoint) => {
                match self.pipes.get(endpoint.id().raw()).and_then(|entry| *entry) {
                    Some(pipe) => match endpoint.direction() {
                        PipeDirection::Read => {
                            if events & (POLLIN | POLLPRI) != 0 && pipe.is_readable() {
                                revents |= events & (POLLIN | POLLPRI);
                            }
                            if pipe.writers == 0 {
                                revents |= POLLHUP;
                            }
                        }
                        PipeDirection::Write => {
                            if events & POLLOUT != 0 && pipe.is_writable() {
                                revents |= POLLOUT;
                            }
                            if pipe.readers == 0 {
                                revents |= POLLERR;
                            }
                        }
                    },
                    None => revents |= POLLNVAL,
                }
            }
            DescriptorObject::EventFd(id) => {
                match self.eventfds.get(id.raw()).and_then(|entry| *entry) {
                    Some(eventfd) => {
                        if events & (POLLIN | POLLPRI) != 0 && eventfd.is_readable() {
                            revents |= events & (POLLIN | POLLPRI);
                        }
                        if events & POLLOUT != 0 && eventfd.is_writable() {
                            revents |= POLLOUT;
                        }
                    }
                    None => revents |= POLLNVAL,
                }
            }
            DescriptorObject::Console(ConsoleDescriptor::Stdin | ConsoleDescriptor::ReadWrite) => {
                if matches!(object,DescriptorObject::Console(ConsoleDescriptor::ReadWrite)){revents|=events&POLLOUT;}
                if self.terminal_line.canonical() && self.terminal_line.ready() ||
                   !self.terminal_line.canonical() && self.terminal_line.raw_ready(1,KERNEL_TIME.now().as_nanos()) {
                    revents|=events&(POLLIN|POLLPRI);
                }
            }
            DescriptorObject::Console(_) => {revents|=events&POLLOUT;}
            DescriptorObject::Device(h) if h.is_rng() => {
                let f=crate::arch::x86_64::rng::features();
                if f.rdrand||f.rdseed {revents|=events&POLLIN;}else{revents|=POLLERR;}
            }
            DescriptorObject::Device(h) if h.is_pseudo() => {revents|=events&(POLLIN|POLLOUT);}
            // No device/socket readiness contract yet. Do not report readiness
            // just because an asynchronous service handle exists.
            DescriptorObject::Socket(h) if local_socket::is_local(h)=>{revents|=self.local_poll(h,events);}
            DescriptorObject::Device(_) | DescriptorObject::Socket(_) => {revents|=POLLERR;}
        }
        revents
    }

    fn poll_descriptors(
        &mut self,
        pid: ProcessId,
        thread: Option<ThreadId>,
        fds: &mut [MiragePollFd],
        timeout_ms: i32,
    ) -> KernelResult<u64> {
        let mut ready = 0u64;
        let mut idx = 0usize;
        while idx < fds.len() {
            fds[idx].revents = 0;
            if fds[idx].fd >= 0 {
                match self.fd_object(pid, fds[idx].fd as usize) {
                    Ok(object) => {
                        fds[idx].revents = self.descriptor_readiness(object, fds[idx].events)
                    }
                    Err(_) => fds[idx].revents = POLLNVAL,
                }
                if fds[idx].revents != 0 {
                    ready += 1;
                }
            }
            idx += 1;
        }
        if ready == 0 && timeout_ms != 0 {
            if timeout_ms > 0 {
                let wake_deadline = KERNEL_TIME
                    .now()
                    .as_nanos()
                    .saturating_add((timeout_ms as u128).saturating_mul(1_000_000));
                self.timers
                    .add_sleep(pid, thread, wake_deadline)
                    .map_err(map_timer_error)?;
            }
            if let Some(thread) = thread {
                if let Err(error) = self.block_thread(thread) {
                    self.timers.release_thread(thread);
                    return Err(error);
                }
            } else {
                let process_index = self.locate_process(pid)?;
                self.block_process_at_index(pid, process_index);
            }
        }
        Ok(ready)
    }

    // Admit only bounded positional reads. Sequential reads share an
    // open-description cursor and must retain the original BSP ordering.
    // Requests are completed at the joined-batch boundary, before dispatch.
    #[cfg(feature="qfs-mtss-workers")]
    fn defer_storage_read(&mut self,ctx:SyscallContext)->KernelResult<bool> {
        if !matches!(&self.root_fs,RootFileSystem::Qfs(_)) ||
            ctx.arg(2)==0 || ctx.arg(2)>64*1024 {return Ok(false);}
        let Some(thread)=ctx.thread else{return Ok(false);};
        let id=self.fd_description(ctx.caller,ctx.arg(0) as usize)?;
        // Virtual snapshots are not disk-backed and cannot enter QFS workers.
        if self.open_files.proc_snapshot(id).is_some(){return Ok(false);}
        if !matches!(self.open_files.get_object(id).map_err(map_file_table_error)?,DescriptorObject::Regular(_)){
            return Ok(false);
        }
        let index=self.locate_thread(thread)?;
        let t=self.thread_table[index].as_ref().ok_or(KernelError::UnknownThread)?;
        if t.storage_wait.is_some(){return Err(KernelError::InvalidArgument);}
        let p=self.process_table[self.locate_process(ctx.caller)?].as_ref().ok_or(KernelError::UnknownProcess)?;
        if p.pending_signals.any_unmasked(t.signal_mask,|s|{
            let h=p.signal_actions[s as usize].handler;
            h!=1 && !(h==0 && matches!(s,SIGCHLD|18|23|28))
        }) {return Err(KernelError::Interrupted);}
        validate_user_access(ctx.arg(1),ctx.arg(2) as usize,true)?;
        let wait=crate::kernel::thread::StorageWait{
            root:p.address_space_root,fd:ctx.arg(0) as usize,description:id.raw(),
            generation:self.open_files.generation(id).map_err(map_file_table_error)?,
            address:ctx.arg(1),bytes:ctx.arg(2) as usize,offset:ctx.arg(3),
        };
        if let Err(error)=self.block_thread(thread){
            let _=self.wake_thread(thread);
            return Err(error);
        }
        if let Some(t)=self.thread_table[index].as_mut(){t.storage_wait=Some(wait);self.storage_wait_slots.insert(index);}
        #[cfg(feature="qfs-verbose-trace")]
        crate::kprintln!("[QFS-MTSS] storage wait tid={} bytes={}",thread.raw(),wait.bytes);
        Ok(true)
    }

    #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
    fn service_storage_waiters(&mut self) {
        use crate::arch::x86_64::paging;
        while let Some(index)=self.storage_wait_slots.pop_first(){
            let Some(t)=self.thread_table[index].as_ref() else{continue;};
            let Some(wait)=t.storage_wait else{continue;};
            let (tid,pid,state)=(t.id,t.process,t.state);
            if let Some(t)=self.thread_table[index].as_mut(){t.storage_wait=None;}
            if state!=ThreadState::Blocked{continue;}
            let Some(p)=self.locate_process(pid).ok().and_then(|i|self.process_table[i]) else{continue;};
            if p.state==ProcessState::Zombie{continue;}
            let valid=self.fd_description(pid,wait.fd).ok().is_some_and(|id|
                id.raw()==wait.description && self.open_files.generation(id).ok()==Some(wait.generation));
            let outcome=if p.address_space_root!=wait.root {
                Err(KernelError::InvalidPointer)
            } else if !valid {
                Err(KernelError::Filesystem(VfsError::InvalidHandle))
            } else if paging::switch_address_space(wait.root).is_none() {
                Err(KernelError::InvalidPointer)
            } else {
                // Revalidate user pages through the ordinary syscall path.
                // AP workers use only kernel bounce buffers, never this CR3.
                self.syscall_pread64(SyscallContext::new(pid,Some(tid),
                    [wait.fd as u64,wait.address,wait.bytes as u64,wait.offset,0,0]))
            };
            let _=paging::switch_address_space(0);
            self.write_thread_syscall_result(tid,outcome.unwrap_or_else(encode_syscall_error));
            let _=self.wake_thread(tid);
            #[cfg(feature="qfs-verbose-trace")]
            crate::kprintln!("[QFS-MTSS] storage wake tid={} result={:?}",tid.raw(),outcome);
            #[cfg(not(feature="qfs-verbose-trace"))]
            if outcome.is_ok() {
                use core::sync::atomic::{AtomicBool,Ordering};
                static REPORTED:AtomicBool=AtomicBool::new(false);
                if !REPORTED.swap(true,Ordering::Relaxed){
                    crate::kprintln!("[QFS-MTSS] first storage wait completed and thread woken");
                }
            }
        }
    }

    // Wait records are owned by TCBs. A blocked syscall returns EAGAIN only
    // after readiness changes, at which point libc revalidates the user buffer.
    fn register_io_wait(&mut self,ctx:SyscallContext,write:bool)->KernelResult<()> {
        if ctx.arg(3)!=1{return Ok(());} // legacy raw API
        let Some(thread)=ctx.thread else{return Ok(());};
        let id=self.fd_description(ctx.caller,ctx.arg(0) as usize)?;
        if self.open_files.status_flags(id).map_err(map_file_table_error)? as u64 & O_NONBLOCK_RAW!=0{return Ok(());}
        let object=self.open_files.get_object(id).map_err(map_file_table_error)?;
        if !matches!(object,DescriptorObject::Pipe(_)|DescriptorObject::EventFd(_)|DescriptorObject::Device(_)|DescriptorObject::Console(ConsoleDescriptor::Stdin | ConsoleDescriptor::ReadWrite)) && !matches!(object,DescriptorObject::Socket(h) if local_socket::is_local(h)){return Ok(());}
        let i=self.locate_thread(thread)?;
        let t=self.thread_table[i].ok_or(KernelError::UnknownThread)?;
        let p=self.process_table[self.locate_process(ctx.caller)?].ok_or(KernelError::UnknownProcess)?;
        if p.pending_signals.any_unmasked(t.signal_mask,|s|{
            let h=p.signal_actions[s as usize].handler;
            h!=1 && !(h==0 && matches!(s,SIGCHLD|18|23|28))
        }) {return Err(KernelError::Interrupted);}
        let event_increment=if write && matches!(object,DescriptorObject::EventFd(_)){let data=user_slice(ctx.arg(1),8)?;u64::from_ne_bytes(data.try_into().map_err(|_|KernelError::InvalidArgument)?)}else{0};
        let generation=self.open_files.generation(id).map_err(map_file_table_error)?;
        self.block_thread(thread)?;
        if let Some(t)=self.thread_table[i].as_mut(){t.io_wait=Some(crate::kernel::thread::IoWait{fd:ctx.arg(0) as usize,write,bytes:ctx.arg(2) as usize,description:id.raw(),generation,event_increment});self.io_wait_slots.insert(i);}
        Ok(())
    }

    fn service_io_waiters(&mut self,console_tick:bool) {
        let mut pending=self.io_wait_slots;
        while let Some(i)=pending.pop_first(){
            // Recheck the authoritative TCB and its current description.
            let Some(t)=self.thread_table[i].as_ref() else{self.io_wait_slots.remove(i);continue;};
            let Some(wait)=t.io_wait else{self.io_wait_slots.remove(i);continue;};
            let (tid,pid,state)=(t.id,t.process,t.state);
            let (fd,write,n)=(wait.fd,wait.write,wait.bytes);
            if self.locate_process(pid).ok().and_then(|i|self.process_table[i]).is_some_and(|p|p.job_stopped){continue;}
            let valid=self.fd_description(pid,fd).ok().is_some_and(|id|id.raw()==wait.description && self.open_files.generation(id).ok()==Some(wait.generation));
            let ready=if !valid || state!=ThreadState::Blocked {true} else {
                match self.fd_object(pid,fd){
                    Ok(DescriptorObject::Pipe(e))=>self.pipes.get(e.id().raw()).and_then(|p|*p).map(|p|{
                        if write {p.readers==0 || (PIPE_BUFFER_BYTES-p.len)>=core::cmp::min(n,PIPE_BUFFER_BYTES) || (n>PIPE_BUFFER_BYTES && p.len<PIPE_BUFFER_BYTES)}
                        else {p.is_readable()}
                    }).unwrap_or(true),
                    Ok(DescriptorObject::Socket(h)) if local_socket::is_local(h)=>self.local_poll(h,if write{POLLOUT}else{POLLIN})!=0,
                    Ok(DescriptorObject::EventFd(e))=>self.eventfds.get(e.raw()).and_then(|p|*p).map(|p|if write{p.counter.checked_add(wait.event_increment).is_some_and(|v|v!=u64::MAX)}else{p.is_readable()}).unwrap_or(true),
                    // Input is buffered on the tick; no runnable console
                    // waiter until data, EOF, timeout or foreground change.
                    Ok(DescriptorObject::Console(_))=>!self.terminal_can_read(pid) || (console_tick && if self.terminal_line.canonical(){self.terminal_line.ready()}else{self.terminal_line.raw_ready(n,KERNEL_TIME.now().as_nanos())}),
                    Ok(DescriptorObject::Device(_))=>console_tick, // explicit Busy; bounded retry on tick
                    _=>true,
                }
            };
            if ready {
                if let Some(tcb)=self.thread_table[i].as_mut(){tcb.io_wait=None;}
                self.io_wait_slots.remove(i);
                if !valid{self.write_thread_syscall_result(tid,encode_syscall_error(KernelError::Filesystem(VfsError::InvalidHandle)));}
                if self.wake_thread(tid).is_err(){if let Some(tcb)=self.thread_table[i].as_mut(){tcb.io_wait=Some(wait);self.io_wait_slots.insert(i);}}
            }
        }
    }

    // IRQ producer publishes only an epoch; scheduler drains input and wakes
    // waiters outside interrupt context, without borrowing the kernel in IRQ.
    pub fn service_terminal_irq(&mut self){
        let epoch=input::terminal_input_epoch();
        if epoch!=self.terminal_input_epoch {
            self.terminal_input_epoch=epoch;
            self.pump_terminal_input(KERNEL_TIME.now().as_nanos());
            self.service_io_waiters(true);
        }
    }

    /// Dispatch a real MTSS selection without advancing the hardware clock.
    /// Only the BSP is supported during early cooperative bring-up.
    pub fn dispatch_cooperative(&mut self) -> bool {
        if self.runtime_restart_requested{return false;}
        if !self.mtss_initialized || !self.core_states[0].online {
            return false;
        }
        #[cfg(feature = "qfs-writeback")]
        if let RootFileSystem::Qfs(fs) = &self.root_fs {
            fs.service_deferred(KERNEL_TIME.now().as_nanos());
        }
        #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
        { self.run_batch() }
        #[cfg(not(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test))))]
        {
            self.service_io_waiters(false);
            let Some(next) = self.kernel_schedule_next() else { return false; };
            self.pending_mtss_decision = Some(next);
            self.run_core(0);
            true
        }
    }

    pub fn tick(&mut self) { self.tick_elapsed(1); }

    /// Coalesce elapsed reference IRQs without replaying a dispatch for each
    /// missed epoch. Absolute deadlines still expire against monotonic time.
    pub fn tick_elapsed(&mut self,elapsed:u64) {
        if self.runtime_restart_requested || elapsed==0{return;}
        #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
        if self.mtss_initialized{
            self.mtss_ticks=self.mtss_ticks.saturating_add(elapsed);
            self.mtss_scheduler.advance_wall_ticks(elapsed);
        }
        #[cfg(not(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test))))]
        self.kernel_on_timer_tick();
        device::system_timer().advance_ticks(elapsed);
        let timestamp = KERNEL_TIME.advance_ticks(elapsed);
        let now_ns = timestamp.as_nanos();
        #[cfg(feature = "qfs-writeback")]
        if let RootFileSystem::Qfs(fs) = &self.root_fs { fs.service_deferred(now_ns); }
        self.wake_expired_timeouts(now_ns);
        self.wake_expired_futexes(now_ns);
        self.pump_terminal_input(now_ns);
        #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
        audio::tick(now_ns);
        self.service_io_waiters(true);
        // The BSP owns selection, completion and all VM edits; APs execute
        // independent user slices simultaneously between batch barriers.
        #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
        {self.run_batch();}
        #[cfg(not(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test))))]
        {
            let mut core_index = 0usize;
            while core_index < cpu::MAX_CORES {
                if self.core_states[core_index].online { self.run_core(core_index); }
                core_index += 1;
            }
        }
    }

    fn wake_expired_timeouts(&mut self, now_ns: u128) {
        while let Some(expired) = self.timers.expire_sleep(now_ns) {
            if let Some(thread) = expired.thread {
                // Sleep and timed poll belong to one TCB, not all siblings.
                let _ = self.wake_thread(thread);
            } else {
                let _ = self.wake_process_for_timeout(expired.process);
            }
        }

        while let Some(expired) = self.timers.expire_timer(now_ns) {
            if expired.id==0 {let _=self.queue_signal(expired.owner,14);}
            else {let _ = self.wake_process_for_timeout(expired.owner);}
        }
    }

    fn wake_expired_futexes(&mut self, now_ns: u128) {
        if !self.futexes.diagnostic_deadlines().1.is_some_and(|deadline|deadline<=now_ns){return;}
        let mut expired_threads = [None; MAX_THREADS];
        let count = self.futexes.expire(now_ns, &mut expired_threads);
        let _ = self.wake_futex_threads(
            &expired_threads,
            count,
            encode_syscall_error(KernelError::TimedOut),
        );
    }

    fn wake_process_for_timeout(&mut self, pid: ProcessId) -> KernelResult<()> {
        let index = self.locate_process(pid)?;
        let mut wake_threads = false;
        if let Some(pcb) = self.process_table[index].as_ref() {
            if pcb.state == ProcessState::Blocked {
                self.set_process_ready_via_mtss(pid, index)?;
                wake_threads = true;
            }
        }
        if wake_threads {
            self.make_threads_ready(pid)?;
        }
        Ok(())
    }

    fn run_core(&mut self, core_index: usize) {
        self.service_terminal_irq();
        self.service_io_waiters(false);
        if let Some(scheduled) = self.kernel_schedule_next() {
            #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
            let core_index = x86_64::next_dispatch_cpu();
            let thread_index = match self.locate_thread(scheduled.thread) {
                Ok(idx) => idx,
                Err(_) => {
                    self.core_states[core_index].idle_cycle();
                    return;
                }
            };

            let process_index = match self.locate_process(scheduled.process) {
                Ok(idx) => idx,
                Err(_) => {
                    self.thread_table[thread_index] = None;
                    self.core_states[core_index].idle_cycle();
                    return;
                }
            };

            if let Err(reason) = self.security.enforce_isolation(scheduled.process) {
                self.handle_isolation_fault(scheduled.process, reason);
                return;
            }

            let _ = self.deliver_signal_checkpoint(scheduled.process, scheduled.thread);
            if self.locate_thread(scheduled.thread).ok().and_then(|i|self.thread_table[i]).is_none_or(|t|t.state==ThreadState::Blocked) || self.process_table[process_index].is_some_and(|p|p.job_stopped) {
                self.core_states[core_index].idle_cycle();
                return;
            }

            let address_space_root = self.process_table[process_index]
                .as_ref()
                .map(|pcb| pcb.address_space_root)
                .unwrap_or(0);
            if address_space_root == 0 {
                self.handle_isolation_fault(scheduled.process, IsolationError::PolicyViolation);
                return;
            }

            let kernel_stack_top = x86_64::kernel_stack_top(core_index);
            self.core_states[core_index].set_kernel_stack_top(kernel_stack_top);
            self.core_states[core_index].start_thread(scheduled.thread);

            let mut terminated = false;
            let mut run_outcome = ThreadRunOutcome::TimeSliceComplete;
            let mut elapsed_ns=0;
            if let Some(entry) = self.thread_table.get_mut(thread_index) {
                if let Some(thread) = entry.as_mut() {
                    if thread.state == ThreadState::Terminated {
                        *entry = None;
                        terminated = true;
                    } else {
                        let start=x86_64::user_execution_ns(core_index);
                        run_outcome = x86_64::run_thread_slice_with_fpu(ThreadSliceRunContext {
                            core_index,
                            thread: scheduled.thread,
                            process: scheduled.process,
                            address_space_root,
                            kernel_stack_top,
                            context: &mut thread.context,
                        }, &mut thread.fpu);
                        elapsed_ns=x86_64::user_execution_ns(core_index).saturating_sub(start) as u128;
                        if run_outcome != ThreadRunOutcome::UserEntryInvalid {
                            thread.mark_running();
                            thread.accumulate_cpu_time(1);
                        }
                    }
                }
            }

            if terminated {
                self.update_process_thread_count(scheduled.process, false);
                self.core_states[core_index].finish_cycle();
                return;
            }

            if run_outcome!=ThreadRunOutcome::UserEntryInvalid{
                if let Some(p)=self.process_table[process_index].as_mut(){p.user_time_ns=p.user_time_ns.saturating_add(elapsed_ns);}
            }
            self.finish_core_slice(core_index, scheduled, thread_index, process_index, run_outcome, false);
        } else {
            self.core_states[core_index].idle_cycle();
        }
    }

    fn finish_core_slice(&mut self, core_index:usize, scheduled:KernelThreadScheduleRecord,
        thread_index:usize, process_index:usize, run_outcome:ThreadRunOutcome, batch:bool) {
        if run_outcome == ThreadRunOutcome::UserEntryInvalid {
            crate::kprintln!("[dispatch] user entry rejected pid={} thread={} cpu={}", scheduled.process.raw(), scheduled.thread.raw(), core_index);
            if let Some(t) = self.thread_table[thread_index].as_ref() {
                let c = &t.context;
                crate::kprintln!("[dispatch] rip={:#x} rsp={:#x} fsbase={:#x} gsbase={:#x} cs={:#x} ss={:#x} vector={} error={:#x}",
                    c.rip,c.rsp,c.fs_base,c.gs_base,c.cs,c.ss,c.trap_vector,c.error_code);
            }
            if scheduled.process.raw() == 1 {
                crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::Pid1,
                    crate::kernel::kso::KsoState::Failed, "user entry rejected");
            }
            self.handle_isolation_fault(scheduled.process, IsolationError::PolicyViolation);
            self.core_states[core_index].finish_cycle();
            return;
        }

        self.set_process_running_via_mtss(scheduled.process, process_index)
            .unwrap_or_else(|_| {
                self.handle_isolation_fault(scheduled.process, IsolationError::PolicyViolation)
            });
        if let Some(pcb) = self.process_table[process_index].as_mut() {
            pcb.cpu_time = pcb.cpu_time.saturating_add(1);
        }

        match run_outcome {
            ThreadRunOutcome::Syscall(trap) => {
                if scheduled.process.raw() == 1 && !self.pid1_syscall_seen {
                    self.pid1_syscall_seen = true;
                    crate::kprintln!("[pid1] first ring3 syscall number={}", trap.number);
                    crate::kernel::kso::kso_transition(crate::kernel::kso::KsoBootNode::Pid1,
                        crate::kernel::kso::KsoState::Online, "running");
                }
                let context =
                    SyscallContext::new(scheduled.process, Some(trap.thread), trap.args);
                #[cfg(feature = "qfs-verbose-trace")]
                let trace = matches!(SyscallNumber::from_raw(trap.number),
                    Some(SyscallNumber::OpenAt | SyscallNumber::Close |
                        SyscallNumber::Read | SyscallNumber::Write |
                        SyscallNumber::Pread64 | SyscallNumber::Pwrite64 |
                        SyscallNumber::Lseek | SyscallNumber::NewFstatAt |
                        SyscallNumber::Getdents64 | SyscallNumber::Ftruncate |
                        SyscallNumber::Fsync | SyscallNumber::UnlinkAt |
                        SyscallNumber::Clone | SyscallNumber::Futex |
                        SyscallNumber::ThreadExit | SyscallNumber::Wait4 |
                        SyscallNumber::Execve | SyscallNumber::Exit));
                #[cfg(feature = "qfs-verbose-trace")]
                if trace {
                    crate::kprintln!("[QFS-SMP] enter cpu={} pid={} tid={} nr={} a0={:#x} a1={:#x} a2={:#x}",
                        core_index, scheduled.process.raw(), trap.thread.raw(), trap.number,
                        context.arg(0), context.arg(1), context.arg(2));
                }
                #[cfg(feature="qfs-mtss-workers")]
                let deferred=if batch && trap.number==SyscallNumber::Pread64.raw(){
                    self.defer_storage_read(context)
                }else{Ok(false)};
                #[cfg(not(feature="qfs-mtss-workers"))]
                let deferred:KernelResult<bool>=Ok(false);
                let _service_timer=x86_64::SyscallServiceTimer::start();
                let mut outcome=match deferred {
                    Ok(true)=>{
                        self.core_states[core_index].finish_cycle();
                        return;
                    }
                    Ok(false)=>self.handle_syscall(trap.number,context),
                    Err(error)=>Err(error),
                };
                #[cfg(feature = "qfs-verbose-trace")]
                if trace {
                    crate::kprintln!("[QFS-SMP] exit cpu={} pid={} tid={} nr={} result={:?}",
                        core_index, scheduled.process.raw(), trap.thread.raw(), trap.number, outcome);
                }
                if matches!(outcome,Err(KernelError::MessageQueueEmpty)) && matches!(SyscallNumber::from_raw(trap.number),Some(SyscallNumber::Read|SyscallNumber::Write)) {
                    if let Err(e)=self.register_io_wait(SyscallContext::new(scheduled.process,Some(trap.thread),trap.args),trap.number==SyscallNumber::Write.raw()){outcome=Err(e);}
                }
                let replaced_context = outcome.is_ok() && matches!(SyscallNumber::from_raw(trap.number), Some(SyscallNumber::Execve | SyscallNumber::RtSigreturn | SyscallNumber::Siglongjmp));
                let exec_replaced = outcome.is_ok() && trap.number == SyscallNumber::Execve.raw();
                let result = outcome.unwrap_or_else(encode_syscall_error);
                if self.process_table[process_index].is_some_and(|p|p.job_stopped) && !replaced_context {self.write_thread_syscall_result(trap.thread,result);}
                if !self.syscall_trap_target_can_resume(scheduled.process, trap.thread) {
                    self.core_states[core_index].finish_cycle();
                    if !batch {
                        if let Some(next) = self.kernel_schedule_next() {
                            self.pending_mtss_decision = Some(next);
                        } else {
                            self.core_states[core_index].idle_cycle();
                        }
                    }
                    return;
                }
                if exec_replaced {
                    // exec rebuilt and enqueued the MTSS task; the old
                    // running scheduler record must not be yielded again.
                    self.core_states[core_index].finish_cycle();
                    if !batch { self.pending_mtss_decision = self.kernel_schedule_next(); }
                    return;
                }
                if !replaced_context { self.write_thread_syscall_result(trap.thread, result); }
                let _ = self.deliver_signal_checkpoint(scheduled.process, trap.thread);
                if !self.syscall_trap_target_can_resume(scheduled.process, trap.thread) {
                    self.core_states[core_index].finish_cycle();
                    if !batch {
                        if let Some(next) = self.kernel_schedule_next() {
                            self.pending_mtss_decision = Some(next);
                        } else {
                            self.core_states[core_index].idle_cycle();
                        }
                    }
                    return;
                }
            }
            ThreadRunOutcome::TimerPreempted | ThreadRunOutcome::TimeSliceComplete => {}
            ThreadRunOutcome::UserEntryInvalid => {
                self.handle_isolation_fault(scheduled.process, IsolationError::PolicyViolation);
            }
        }

        let mut requeue_thread = false;
        if let Some(entry) = self.thread_table.get_mut(thread_index) {
            if let Some(thread) = entry.as_mut() {
                if thread.state == ThreadState::Running {
                    thread.mark_ready();
                }
                requeue_thread = thread.state == ThreadState::Ready;
            }
        }

        let process_has_runnable_threads = self.has_runnable_thread(scheduled.process);
        if let Some(pcb) = self.process_table[process_index].as_ref() {
            if pcb.state == ProcessState::Running {
                if process_has_runnable_threads {
                    let _ = self.set_process_ready_via_mtss(scheduled.process, process_index);
                } else {
                    let _ = self.set_process_blocked_via_mtss(scheduled.process, process_index);
                }
            }
        }

        self.core_states[core_index].finish_cycle();

        if requeue_thread {
            if batch {
                // No new decision may occupy current while other completed
                // reservations still await lifecycle/syscall processing.
                let _ = self.mtss_scheduler.requeue_current();
                return;
            }
            match self.kernel_yield_current(scheduled) {
                Ok(Some(next)) => {
                    // MTSS has already selected the next runnable thread. The
                    // single-slice core loop defers dispatching that exact MTSS
                    // decision until the next scheduler tick, where
                    // `kernel_schedule_next` will expose only MTSS-selected
                    // threads to the architecture backend.
                    self.pending_mtss_decision = Some(next);
                }
                Ok(None) => {}
                Err(_) => {
                    self.core_states[core_index].idle_cycle();
                }
            }
        }
    }

    #[cfg(all(feature="hw-smp-mtss",target_os="none",not(feature="emergency-boot"),not(test)))]
    fn run_batch(&mut self)->bool {
        use x86_64::paging;
        self.service_terminal_irq();
        self.service_io_waiters(false);
        let available=x86_64::executor_mask();
        // Hardware admission, not workload occupancy, determines online CPUs.
        for core in 0..cpu::MAX_CORES {
            self.core_states[core].online = available.contains(core);
        }
        #[cfg(feature="hw-smp-next")]
        self.mtss_scheduler.set_executor_set(available);
        if self.pending_mtss_decision.is_none() && self.mtss_scheduler.runnable_count()==0{return false;}
        let admission_start=KERNEL_TIME.now().as_nanos();
        let first=x86_64::next_dispatch_cpu();
        let mut selected:[Option<(KernelThreadScheduleRecord,u64)>;cpu::MAX_CORES]=[None;cpu::MAX_CORES];
        // Stage only metadata. No AP is permitted to execute yet; signal
        // delivery and security checks may change other process lifetimes.
        // First reserve every executor's own queue. Only then steal surplus
        // runnable work into otherwise empty executor slots.
        let passes=if cfg!(feature="hw-smp-next"){2}else{1};
        for pass in 0..passes {
        for core in available.iter_from(first) {
            if self.pending_mtss_decision.is_none() && self.mtss_scheduler.runnable_count()==0{break;}
            if selected[core].is_some() {continue;}
            // Keep the CPU online for affinity/topology, but do not join an
            // AP that is independently executing a filesystem transaction.
            #[cfg(all(feature="qfs-async-writeback",target_os="none",not(feature="emergency-boot"),not(test)))]
            if x86_64::qfs_background_busy(core){continue;}
            #[cfg(feature="hw-smp-next")]
            let next=self.pending_mtss_decision.take().or_else(||{
                let result=if pass==0{self.mtss_scheduler.pick_local_on(core)}else{self.mtss_scheduler.pick_next_on(core)};
                result.ok().flatten().and_then(|d|self.schedule_record_from_mtss(d))
            });
            #[cfg(not(feature="hw-smp-next"))]
            let next=self.kernel_schedule_next();
            let Some(scheduled)=next else{
                #[cfg(feature="hw-smp-next")]
                if let Some(tid)=self.mtss_scheduler.current(){let _=self.mtss_scheduler.exit_thread(tid);continue;}
                continue;
            };
            let tid=Self::mtss_thread_id(scheduled.thread);
            if !self.mtss_scheduler.thread_affinity(tid).is_ok_and(|set|set.contains(core)){
                let _=self.mtss_scheduler.requeue_current();continue;
            }
            let Ok(pi)=self.locate_process(scheduled.process) else{
                let _=self.mtss_scheduler.exit_thread(tid);continue;
            };
            if self.locate_thread(scheduled.thread).is_err(){
                let _=self.mtss_scheduler.exit_thread(tid);continue;
            }
            if let Err(reason)=self.security.enforce_isolation(scheduled.process){
                self.handle_isolation_fault(scheduled.process,reason);continue;
            }
            let _=self.deliver_signal_checkpoint(scheduled.process,scheduled.thread);
            let Some(p)=self.process_table[pi] else{let _=self.mtss_scheduler.exit_thread(tid);continue;};
            if p.pid!=scheduled.process || p.state==ProcessState::Zombie
                || self.locate_thread(scheduled.thread).is_err(){let _=self.mtss_scheduler.exit_thread(tid);continue;}
            if p.job_stopped || self.locate_thread(scheduled.thread).ok().and_then(|i|self.thread_table[i]).is_some_and(|t|t.state==ThreadState::Blocked){let _=self.mtss_scheduler.block_thread(tid);continue;}
            let root=p.address_space_root;
            if root==0 {self.handle_isolation_fault(scheduled.process,IsolationError::PolicyViolation);continue;}
            // The next backend permits distinct threads on the same root:
            // all executors are joined before any syscall or VM mutation.
            // The original tested backend retains the single-root restriction.
            #[cfg(not(feature="hw-smp-next"))]
            if selected.iter().flatten().any(|(s,r)|s.process==scheduled.process || *r==root){
                let _=self.mtss_scheduler.requeue_current();continue;
            }
            if self.mtss_scheduler.reserve_current_on(core,tid).is_err(){
                let _=self.mtss_scheduler.requeue_current();continue;
            }
            selected[core]=Some((scheduled,root));
        }
        }
        // Revalidate after all signal delivery and copy complete register
        // images into owned architecture mailboxes. No TCB borrow crosses CPUs.
        let mut mask=mirage_mtss::mtss::CpuSet::EMPTY;
        for core in available.iter() {
            let Some((s,root))=selected[core] else{continue;};
            let tid=Self::mtss_thread_id(s.thread);
            let pi=self.locate_process(s.process).ok();
            let ti=self.locate_thread(s.thread).ok();
            let valid=pi.and_then(|i|self.process_table[i]).is_some_and(|p|!p.job_stopped && p.state!=ProcessState::Zombie && p.address_space_root==root)
                && ti.and_then(|i|self.thread_table[i].as_ref()).is_some_and(|t|t.process==s.process && matches!(t.state,ThreadState::Ready|ThreadState::Running))
                && self.mtss_scheduler.reserved_on(core)==Some(tid);
            if !valid {
                if self.mtss_scheduler.resume_reserved_on(core,tid).is_ok(){
                    if let (Some(ti),Some(pi))=(ti,pi){
                        let runnable=self.thread_table[ti].as_ref().is_some_and(|t|matches!(t.state,ThreadState::Ready|ThreadState::Running))
                            && self.process_table[pi].is_some_and(|p|!p.job_stopped && p.state!=ProcessState::Zombie);
                        if runnable{let _=self.mtss_scheduler.requeue_current();}
                        else{let _=self.mtss_scheduler.block_thread(tid);}
                    }else{let _=self.mtss_scheduler.exit_thread(tid);}
                }
                selected[core]=None;continue;
            }
            let t=self.thread_table[ti.unwrap()].as_ref().unwrap();
            let p=self.process_table[pi.unwrap()].as_ref().unwrap();
            let identity=x86_64::DispatchIdentity{parent:p.parent.map(|v|v.raw()).unwrap_or(0),group:p.process_group.raw(),uid:p.credentials.uid,euid:p.credentials.euid,gid:p.credentials.gid};
            x86_64::stage_dispatch(core,s.thread,s.process,root,t.context,t.fpu,identity);
            self.core_states[core].set_kernel_stack_top(x86_64::kernel_stack_top(core));
            self.core_states[core].start_thread(s.thread);
            mask.insert(core);
        }
        if mask.is_empty() {return false;}
        #[cfg(feature="hw-smp-next")]
        {
            use core::sync::atomic::{AtomicBool,Ordering};
            static SHARED_REPORTED:AtomicBool=AtomicBool::new(false);
            static STEAL_REPORTED:AtomicBool=AtomicBool::new(false);
            let shared=!SHARED_REPORTED.load(Ordering::Relaxed) && mask.iter().any(|a|selected[a].is_some_and(|(_,root)|
                mask.iter().any(|b|b>a && selected[b].is_some_and(|(_,other)|root==other))));
            if shared && !SHARED_REPORTED.swap(true,Ordering::Relaxed){
                crate::kprintln!("[MTSS-SMP] shared-root batch admitted mask={:#x}",mask);
            }
            let steals=self.mtss_scheduler.work_steals();
            if steals!=0 && !STEAL_REPORTED.swap(true,Ordering::Relaxed){
                crate::kprintln!("[MTSS-SMP] work stealing observed count={}",steals);
            }
        }
        // All running address spaces are quiescent when this call returns.
        // No syscalls, unmap/free, signal writes or process state changes
        // occur between publication and joining all the selected executors.
        // Adaptive continuation budget, not a change to the hardware IRQ frequency.
        // Never retain the executor when a runnable competitor is waiting.
        let no_competitors=self.mtss_scheduler.runnable_count()==0 && self.pending_mtss_decision.is_none();
        let (sleep_count,timer_count,_)=self.timers.diagnostic_deadlines();
        let (futex_count,_)=self.futexes.diagnostic_deadlines();
        let quanta=if cfg!(feature="hw-mtss-local-window") && no_competitors {
            if sleep_count!=0 || timer_count!=0 || futex_count!=0 {1}
            else if self.mtss_batch_compute_streak>=3 && mask.count()>1 {8}
            else if self.mtss_batch_compute_streak!=0 {4}
            else {2}
        }else{1};
        self.mtss_batch_window_limit=quanta;
        let execution_start=KERNEL_TIME.now().as_nanos();
        self.mtss_batch_admission_ns=self.mtss_batch_admission_ns.saturating_add(
            execution_start.saturating_sub(admission_start).min(u64::MAX as u128) as u64);
        x86_64::execute_dispatch_batch(mask,quanta);
        let completion_start=KERNEL_TIME.now().as_nanos();
        self.mtss_batch_execution_ns=self.mtss_batch_execution_ns.saturating_add(
            completion_start.saturating_sub(execution_start).min(u64::MAX as u128) as u64);
        let mut outcomes:[Option<ThreadRunOutcome>;cpu::MAX_CORES]=[None;cpu::MAX_CORES];
        let mut charged_quanta=[1u64;cpu::MAX_CORES];
        // First save ALL completed hardware images before any syscall may
        // signal, exec, reap or otherwise modify another selected process.
        for core in mask.iter() {
            let (s,_)=selected[core].unwrap();
            let (context,fpu,outcome,elapsed_ns,quanta)=x86_64::collect_dispatch(core);
            charged_quanta[core]=quanta;
            if outcome!=ThreadRunOutcome::UserEntryInvalid{
                if let Ok(i)=self.locate_process(s.process){if let Some(p)=self.process_table[i].as_mut(){p.user_time_ns=p.user_time_ns.saturating_add(elapsed_ns);}}
            }
            if let Ok(i)=self.locate_thread(s.thread) {
                if let Some(t)=self.thread_table[i].as_mut(){
                    t.context=context;t.fpu=fpu;
                    if outcome!=ThreadRunOutcome::UserEntryInvalid{t.mark_running();t.accumulate_cpu_time(quanta);}
                }
            }
            outcomes[core]=Some(outcome);
        }
        // Only the BSP services syscalls. Restore the matching user CR3
        // before a handler that dereferences that process's virtual pointers.
        let compute_only=mask.iter().all(|core|outcomes[core]==Some(ThreadRunOutcome::TimerPreempted));
        self.mtss_batch_compute_streak=if compute_only && no_competitors {
            self.mtss_batch_compute_streak.saturating_add(1)
        }else{0};
        for core in mask.iter() {
            let Some(outcome)=outcomes[core] else{continue;};
            let (s,root)=selected[core].unwrap();
            let tid=Self::mtss_thread_id(s.thread);
            let (Ok(ti),Ok(pi))=(self.locate_thread(s.thread),self.locate_process(s.process)) else{
                self.core_states[core].finish_cycle();continue;
            };
            if self.mtss_scheduler.resume_reserved_on(core,tid).is_err(){
                self.core_states[core].finish_cycle();continue;
            }
            if !self.process_table[pi].is_some_and(|p|!p.job_stopped && p.state!=ProcessState::Zombie && p.address_space_root==root){
                if self.process_table[pi].is_some_and(|p|!p.job_stopped && p.state!=ProcessState::Zombie){
                    if let Some(t)=self.thread_table[ti].as_mut(){t.mark_ready();}
                    let _=self.mtss_scheduler.requeue_current();
                }else{let _=self.mtss_scheduler.block_thread(tid);}
                self.core_states[core].finish_cycle();continue;
            }
            if outcome!=ThreadRunOutcome::UserEntryInvalid{for _ in 0..charged_quanta[core]{let _=self.mtss_scheduler.charge_current_slice();}}
            let outcome=if paging::switch_address_space(root).is_some(){outcome}else{ThreadRunOutcome::UserEntryInvalid};
            self.finish_core_slice(core,s,ti,pi,outcome,true);
            // Requeue or block/exit must release the single completion slot
            // before the next physical completion may be attached.
            if self.mtss_scheduler.current()==Some(tid){
                let state=self.locate_thread(s.thread).ok().and_then(|i|self.thread_table[i].as_ref()).map(|t|t.state);
                match state{
                    Some(ThreadState::Ready|ThreadState::Running)=>{let _=self.mtss_scheduler.requeue_current();}
                    Some(ThreadState::Blocked)=>{let _=self.mtss_scheduler.block_thread(tid);}
                    _=>{let _=self.mtss_scheduler.exit_thread(tid);}
                }
            }
            let _=paging::switch_address_space(0);
        }
        #[cfg(feature="qfs-mtss-workers")]
        self.service_storage_waiters();
        #[cfg(feature="nvme-msix")]
        x86_64::nvme::report_completion_irq();
        self.mtss_batch_completion_ns=self.mtss_batch_completion_ns.saturating_add(
            KERNEL_TIME.now().as_nanos().saturating_sub(completion_start).min(u64::MAX as u128) as u64);
        true
    }

    fn syscall_trap_target_can_resume(&self, pid: ProcessId, thread: ThreadId) -> bool {
        let process_index = match self.locate_process(pid) {
            Ok(index) => index,
            Err(_) => return false,
        };
        if self.process_table[process_index]
            .as_ref()
            .map(|pcb| pcb.state == ProcessState::Zombie || pcb.job_stopped)
            .unwrap_or(true)
        {
            return false;
        }
        let thread_index = match self.locate_thread(thread) {
            Ok(index) => index,
            Err(_) => return false,
        };
        self.thread_table[thread_index]
            .as_ref()
            .map(|tcb| tcb.process == pid && tcb.state != ThreadState::Terminated)
            .unwrap_or(false)
    }

    fn futex_owner_for_process(&self, pid: ProcessId) -> u64 {
        if let Ok(process_index) = self.locate_process(pid) {
            if let Some(pcb) = self.process_table[process_index].as_ref() {
                if pcb.address_space_root != 0 {
                    return pcb.address_space_root;
                }
            }
        }
        pid.raw()
    }

    fn futex_key(&self, pid: ProcessId, user_address: u64) -> KernelResult<FutexKey> {
        let _ = user_out_ptr::<i32>(user_address)?;
        let process_index = self.locate_process(pid)?;
        let owner = self.process_table[process_index]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?
            .address_space_root;
        let owner = if owner == 0 { pid.raw() } else { owner };
        Ok(FutexKey::new(owner, user_address))
    }

    fn set_thread_fs_base(&mut self, thread: ThreadId, base: u64) -> KernelResult<u64> {
        let index = self.locate_thread(thread)?;
        let tcb = self.thread_table[index]
            .as_mut()
            .ok_or(KernelError::UnknownThread)?;
        tcb.set_fs_base(base);
        Ok(0)
    }

    fn set_thread_gs_base(&mut self, thread: ThreadId, base: u64) -> KernelResult<u64> {
        let index = self.locate_thread(thread)?;
        let tcb = self.thread_table[index]
            .as_mut()
            .ok_or(KernelError::UnknownThread)?;
        tcb.set_gs_base(base);
        Ok(0)
    }

    fn thread_fs_base(&self, thread: ThreadId) -> KernelResult<u64> {
        let index = self.locate_thread(thread)?;
        self.thread_table[index]
            .map(|tcb| tcb.fs_base)
            .ok_or(KernelError::UnknownThread)
    }

    fn thread_gs_base(&self, thread: ThreadId) -> KernelResult<u64> {
        let index = self.locate_thread(thread)?;
        self.thread_table[index]
            .map(|tcb| tcb.gs_base)
            .ok_or(KernelError::UnknownThread)
    }

    fn block_thread(&mut self, thread: ThreadId) -> KernelResult<()> {
        let index = self.locate_thread(thread)?;
        let process = self.thread_table[index]
            .as_ref()
            .ok_or(KernelError::UnknownThread)?
            .process;
        if let Some(tcb) = self.thread_table[index].as_mut() {
            tcb.block();
        }
        match self
            .mtss_scheduler
            .block_thread(Self::mtss_thread_id(thread))
        {
            Ok(()) | Err(MtssError::InvalidThread) => {}
            Err(err) => return Err(map_mtss_error(err)),
        }
        if !self.has_runnable_thread(process) {
            if let Ok(process_index) = self.locate_process(process) {
                if let Some(pcb) = self.process_table[process_index].as_ref() {
                    if pcb.state != ProcessState::Zombie {
                        let _ = self.set_process_blocked_via_mtss(process, process_index);
                    }
                }
            }
        }
        Ok(())
    }

    fn wake_thread(&mut self, thread: ThreadId) -> KernelResult<()> {
        let index = self.locate_thread(thread)?;
        let owner=self.thread_table[index].ok_or(KernelError::UnknownThread)?.process;
        if self.process_table[self.locate_process(owner)?].is_some_and(|p| p.job_stopped) {
            if let Some(t)=self.thread_table[index].as_mut(){t.job_resume_ready=true;}
            return Ok(());
        }
        let mut process = None;
        if let Some(tcb) = self.thread_table[index].as_mut() {
            if tcb.state == ThreadState::Blocked {
                tcb.mark_ready();
                process = Some(tcb.process);
            }
        }
        if let Some(process) = process {
            match self
                .mtss_scheduler
                .wake_thread(Self::mtss_thread_id(thread))
            {
                Ok(()) | Err(MtssError::InvalidThread) => {}
                Err(err) => return Err(map_mtss_error(err)),
            }
            if let Ok(process_index) = self.locate_process(process) {
                if let Some(pcb) = self.process_table[process_index].as_ref() {
                    if pcb.state == ProcessState::Blocked {
                        self.set_process_ready_via_mtss(process, process_index)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn has_runnable_thread(&self, pid: ProcessId) -> bool {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(thread) = self.thread_table[idx] {
                if thread.process == pid
                    && (thread.state == ThreadState::Ready || thread.state == ThreadState::Running)
                {
                    return true;
                }
            }
            idx += 1;
        }
        false
    }

    fn wake_futex_threads(
        &mut self,
        threads: &[Option<ThreadId>],
        count: usize,
        result: u64,
    ) -> KernelResult<()> {
        let mut idx = 0usize;
        while idx < count && idx < threads.len() {
            if let Some(thread) = threads[idx] {
                self.write_thread_syscall_result(thread, result);
                self.wake_thread(thread)?;
            }
            idx += 1;
        }
        Ok(())
    }

    fn block_process_at_index(&mut self, pid: ProcessId, index: usize) {
        let _ = self.set_process_blocked_via_mtss(pid, index);
        self.block_threads_for_process(pid);
    }

    fn block_threads_for_process(&mut self, pid: ProcessId) {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(entry) = self.thread_table.get_mut(idx) {
                if let Some(thread) = entry.as_mut() {
                    if thread.process == pid {
                        thread.block();
                    }
                }
            }
            idx += 1;
        }
    }

    fn make_threads_ready(&mut self, pid: ProcessId) -> KernelResult<()> {
        if self.process_table[self.locate_process(pid)?].is_some_and(|p| p.job_stopped) {
            for t in self.thread_table.iter_mut().flatten(){if t.process==pid && t.state==ThreadState::Blocked{t.job_resume_ready=true;}}
            return Ok(());
        }
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(entry) = self.thread_table.get_mut(idx) {
                if let Some(thread) = entry.as_mut() {
                    if thread.process == pid && thread.state == ThreadState::Blocked {
                        thread.mark_ready();
                        if self
                            .mtss_scheduler
                            .wake_thread(Self::mtss_thread_id(thread.id))
                            .is_err()
                        {
                            thread.block();
                            self.rollback_ready_threads(pid, idx);
                            return Err(KernelError::SchedulerFull);
                        }
                    }
                }
            }
            idx += 1;
        }
        Ok(())
    }

    fn rollback_ready_threads(&mut self, pid: ProcessId, before_index: usize) {
        let mut idx = 0usize;
        while idx < before_index {
            if let Some(entry) = self.thread_table.get_mut(idx) {
                if let Some(thread) = entry.as_mut() {
                    if thread.process == pid && thread.state == ThreadState::Ready {
                        thread.block();
                        let _ = self
                            .mtss_scheduler
                            .block_thread(Self::mtss_thread_id(thread.id));
                    }
                }
            }
            idx += 1;
        }
    }

    fn remove_threads_for_process(&mut self, pid: ProcessId) {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(thread) = self.thread_table[idx] {
                if thread.process == pid {
                    let _ = self
                        .mtss_scheduler
                        .exit_thread(Self::mtss_thread_id(thread.id));
                    self.futexes.remove_thread(thread.id);
                    self.remove_thread_from_cores(thread.id);
                    self.thread_table[idx] = None;
                }
            }
            idx += 1;
        }
    }

    fn remove_thread_from_cores(&mut self, thread: ThreadId) {
        let mut idx = 0usize;
        while idx < cpu::MAX_CORES {
            self.core_states[idx].evict(thread);
            idx += 1;
        }
    }

    fn create_thread(
        &mut self,
        pid: ProcessId,
        entry_point: u64,
        priority: ProcessPriority,
    ) -> KernelResult<ThreadId> {
        let slot = self
            .find_free_thread_slot()
            .ok_or(KernelError::ThreadTableFull)?;
        let id = self.allocate_thread_id();
        let stack_pointer = self.allocate_stack_pointer(slot, id);
        let tcb = ThreadControlBlock::new(id, pid, entry_point, priority, stack_pointer);
        self.thread_table[slot] = Some(tcb);
        self.update_process_thread_count(pid, true);
        Ok(id)
    }

    fn rollback_thread_creation(&mut self, thread: ThreadId) {
        if let Ok(index) = self.locate_thread(thread) {
            if let Some(tcb) = self.thread_table[index] {
                let mtss_thread = Self::mtss_thread_id(thread);
                if self.mtss_scheduler.exit_thread(mtss_thread).is_ok() {
                    let _ = self.mtss_scheduler.reap_thread(mtss_thread);
                }
                self.futexes.remove_thread(thread);
                self.thread_table[index] = None;
                self.update_process_thread_count(tcb.process, false);
            }
        }
    }

    fn write_thread_syscall_result(&mut self, thread: ThreadId, result: u64) {
        if let Ok(index) = self.locate_thread(thread) {
            if let Some(tcb) = self.thread_table[index].as_mut() {
                tcb.write_syscall_result(result);
            }
        }
    }

    fn allocate_stack_pointer(&self, slot: usize, thread: ThreadId) -> u64 {
        const USER_STACK_BASE: u64 = 0x0000_7000_0000_0000;
        const USER_STACK_SIZE: u64 = 0x20_000;
        let stack_slot = (slot as u64).saturating_add(thread.raw());
        USER_STACK_BASE.saturating_add(stack_slot.saturating_mul(USER_STACK_SIZE))
    }

    fn update_process_thread_count(&mut self, pid: ProcessId, increment: bool) {
        if let Ok(index) = self.locate_process(pid) {
            if let Some(pcb) = self.process_table[index].as_mut() {
                if increment {
                    pcb.increment_thread_count();
                } else {
                    pcb.decrement_thread_count();
                }
            }
        }
    }

    fn ensure_process_exists(&self, pid: ProcessId) -> KernelResult<()> {
        self.locate_process(pid).map(|_| ())
    }

    fn handle_isolation_fault(&mut self, pid: ProcessId, _reason: IsolationError) {
        self.terminate_process(pid);
    }

    fn find_free_slot(&self) -> Option<usize> {
        let mut idx = 0;
        while idx < MAX_PROC {
            if self.process_table[idx].is_none() {
                return Some(idx);
            }
            idx += 1;
        }
        None
    }

    fn find_free_thread_slot(&self) -> Option<usize> {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if self.thread_table[idx].is_none() {
                return Some(idx);
            }
            idx += 1;
        }
        None
    }

    fn locate_process(&self, pid: ProcessId) -> KernelResult<usize> {
        let mut idx = 0;
        while idx < MAX_PROC {
            if let Some(pcb) = &self.process_table[idx] {
                if pcb.pid == pid {
                    return Ok(idx);
                }
            }
            idx += 1;
        }
        Err(KernelError::UnknownProcess)
    }

    fn locate_thread(&self, thread: ThreadId) -> KernelResult<usize> {
        let mut idx = 0usize;
        while idx < Self::THREAD_CAPACITY {
            if let Some(tcb) = &self.thread_table[idx] {
                if tcb.id == thread {
                    return Ok(idx);
                }
            }
            idx += 1;
        }
        Err(KernelError::UnknownThread)
    }

    fn allocate_pid(&mut self) -> ProcessId {
        let pid = ProcessId::new(self.next_pid);
        self.next_pid += 1;
        pid
    }

    fn allocate_thread_id(&mut self) -> ThreadId {
        let id = ThreadId::new(self.next_thread);
        self.next_thread += 1;
        id
    }

    fn next_message_sequence(&mut self) -> u64 {
        let seq = self.message_sequence;
        self.message_sequence = self.message_sequence.wrapping_add(1);
        seq
    }

    pub fn enumerate_devices(&self, out: &mut [DeviceDescriptor]) -> usize {
        self.devices.enumerate(out)
    }

    pub fn device_info(&self, id: DeviceId) -> Option<DeviceDescriptor> {
        self.devices.descriptor(id)
    }

    pub fn device_read(
        &self,
        pid: ProcessId,
        id: DeviceId,
        buffer: &mut [u8],
    ) -> KernelResult<usize> {
        let descriptor = self
            .devices
            .descriptor(id)
            .ok_or(KernelError::DeviceNotFound)?;

        self.security
            .authorize_device_access(
                pid,
                CapabilityObject::PciDevice(descriptor.id.raw() as u64),
                CapabilityRight::Read,
                descriptor.security,
            )
            .map_err(KernelError::SecurityViolation)?;
        if !self.service_registry.claimed_by(pid, id) {
            return Err(KernelError::SecurityViolation(
                IsolationError::PolicyViolation,
            ));
        }

        self.devices
            .read(id, buffer)
            .map_err(KernelError::DeviceFault)
    }

    pub fn device_write(&self, pid: ProcessId, id: DeviceId, data: &[u8]) -> KernelResult<usize> {
        let descriptor = self
            .devices
            .descriptor(id)
            .ok_or(KernelError::DeviceNotFound)?;

        self.security
            .authorize_device_access(
                pid,
                CapabilityObject::PciDevice(descriptor.id.raw() as u64),
                CapabilityRight::Write,
                descriptor.security,
            )
            .map_err(KernelError::SecurityViolation)?;
        if !self.service_registry.claimed_by(pid, id) {
            return Err(KernelError::SecurityViolation(
                IsolationError::PolicyViolation,
            ));
        }

        self.devices
            .write(id, data)
            .map_err(KernelError::DeviceFault)
    }
}

fn exec_vector_metadata(ptr: u64, max_entries: usize) -> KernelResult<ExecVectorMetadata> {
    if ptr == 0 {
        return Ok(ExecVectorMetadata::empty());
    }

    for count in 0..=max_entries {
        let address = ptr.checked_add((count * 8) as u64).ok_or(KernelError::InvalidPointer)?;
        if read_user_value::<u64>(address)? == 0 {
            return Ok(ExecVectorMetadata::new(ptr, count, false));
        }
    }

    Ok(ExecVectorMetadata::new(ptr, max_entries, true))
}

fn signed_exec_manifest_for_path(
    path: &str,
) -> (Option<ExecServiceDaemon>, Option<ExecSignatureMetadata>) {
    match path {
        "/bin/displayd" | "/sbin/displayd" | "/displayd" => (
            Some(ExecServiceDaemon::Display),
            Some(ExecSignatureMetadata::new(
                "mirage-service-root",
                0x444953504c415944,
            )),
        ),
        "/bin/networkd" | "/sbin/networkd" | "/networkd" => (
            Some(ExecServiceDaemon::Network),
            Some(ExecSignatureMetadata::new(
                "mirage-service-root",
                0x4e4554574f524b44,
            )),
        ),
        "/bin/inputd" | "/sbin/inputd" | "/inputd" => (
            Some(ExecServiceDaemon::Input),
            Some(ExecSignatureMetadata::new(
                "mirage-service-root",
                0x494e50555444414d,
            )),
        ),
        "/bin/l2-driverd" | "/sbin/l2-driverd" | "/l2-driverd" => (
            Some(ExecServiceDaemon::L2Driver),
            Some(ExecSignatureMetadata::new(
                "mirage-driver-root",
                0x4c32445249564552,
            )),
        ),
        _ => (None, None),
    }
}

fn map_file_table_error(error: FileTableError) -> KernelError {
    match error {
        FileTableError::Full => KernelError::FileTableFull,
        FileTableError::InvalidDescriptor => KernelError::Filesystem(VfsError::InvalidHandle),
    }
}

fn map_process_file_table_error(error: ProcessFileTableError) -> KernelError {
    match error {
        ProcessFileTableError::Full => KernelError::FileTableFull,
        ProcessFileTableError::InvalidDescriptor => {
            KernelError::Filesystem(VfsError::InvalidHandle)
        }
    }
}

fn map_path_error(error: PathError) -> KernelError {
    KernelError::Filesystem(VfsError::InvalidPath(error))
}

fn map_service_registry_error(error: ServiceRegistryError) -> KernelError {
    match error {
        ServiceRegistryError::Full => KernelError::ProcessTableFull,
        ServiceRegistryError::AlreadyRegistered
        | ServiceRegistryError::DeviceAlreadyClaimed
        | ServiceRegistryError::DeviceClassMismatch
        | ServiceRegistryError::NotOwner => KernelError::InvalidArgument,
        ServiceRegistryError::NotRegistered => KernelError::UnknownProcess,
        ServiceRegistryError::DeviceNotClaimed => KernelError::DeviceNotFound,
    }
}

fn decode_registry_service_id(raw: u64) -> KernelResult<RegistryServiceId> {
    RegistryServiceId::from_raw(raw).ok_or(KernelError::InvalidArgument)
}

fn validate_tls_base(base: u64) -> KernelResult<()> {
    if base < USER_CANONICAL_LIMIT {
        Ok(())
    } else {
        Err(KernelError::InvalidArgument)
    }
}

fn active_user_root() -> u64 {
    x86_64::paging::current_address_space_root()
}

fn validate_user_range(ptr: u64, len: usize) -> KernelResult<()> {
    validate_user_access(ptr, len, false)
}

fn validate_user_access(ptr: u64, len: usize, write: bool) -> KernelResult<()> {
    if len == 0 {
        return Ok(());
    }
    if ptr == 0 {
        return Err(KernelError::InvalidPointer);
    }
    ptr.checked_add(len as u64)
        .filter(|end| *end >= ptr && *end <= USER_CANONICAL_LIMIT)
        .ok_or(KernelError::InvalidPointer)?;
    if !x86_64::paging::installed() || active_user_root() == 0 {
        return Ok(());
    }
    if !memory::validate_user_range(active_user_root(), ptr, len, write) {
        return Err(KernelError::InvalidPointer);
    }
    Ok(())
}

fn user_translated_ptr(ptr: u64, len: usize, write: bool) -> KernelResult<NonNull<u8>> {
    validate_user_access(ptr, len, write)?;
    if len == 0 {
        return Ok(NonNull::dangling());
    }
    if !x86_64::paging::installed() || active_user_root() == 0 {
        return NonNull::new(ptr as *mut u8).ok_or(KernelError::InvalidPointer);
    }
    memory::active_translated_slice(active_user_root(), ptr, len, write)
        .ok_or(KernelError::InvalidPointer)
}

fn user_slice(ptr: u64, len: usize) -> KernelResult<&'static [u8]> {
    let translated = user_translated_ptr(ptr, len, false)?;
    if len == 0 {
        Ok(&[])
    } else {
        Ok(unsafe { core::slice::from_raw_parts(translated.as_ptr(), len) })
    }
}

fn user_slice_mut(ptr: u64, len: usize) -> KernelResult<&'static mut [u8]> {
    let translated = user_translated_ptr(ptr, len, true)?;
    if len == 0 {
        Ok(&mut [])
    } else {
        Ok(unsafe { core::slice::from_raw_parts_mut(translated.as_ptr(), len) })
    }
}

fn user_slice_typed<T>(ptr: u64, count: usize) -> KernelResult<&'static [T]> {
    let byte_len = count
        .checked_mul(core::mem::size_of::<T>())
        .ok_or(KernelError::InvalidPointer)?;
    if count == 0 {
        return Ok(&[]);
    }
    if !(ptr as *const T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    let translated = user_translated_ptr(ptr, byte_len, false)?;
    if !(translated.as_ptr() as *const T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    Ok(unsafe { core::slice::from_raw_parts(translated.as_ptr() as *const T, count) })
}

fn user_slice_mut_typed<T>(ptr: u64, count: usize) -> KernelResult<&'static mut [T]> {
    let byte_len = count
        .checked_mul(core::mem::size_of::<T>())
        .ok_or(KernelError::InvalidPointer)?;
    if count == 0 {
        return Ok(&mut []);
    }
    if !(ptr as *mut T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    let translated = user_translated_ptr(ptr, byte_len, true)?;
    if !(translated.as_ptr() as *mut T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    Ok(unsafe { core::slice::from_raw_parts_mut(translated.as_ptr() as *mut T, count) })
}

fn user_out_ptr<T>(ptr: u64) -> KernelResult<*mut T> {
    if !(ptr as *mut T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    let translated = user_translated_ptr(ptr, core::mem::size_of::<T>(), true)?;
    if !(translated.as_ptr() as *mut T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    Ok(translated.as_ptr() as *mut T)
}

fn read_user_value<T: Copy>(ptr: u64) -> KernelResult<T> {
    if !(ptr as *const T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    let mut value = core::mem::MaybeUninit::<T>::uninit();
    let out = unsafe {
        core::slice::from_raw_parts_mut(value.as_mut_ptr() as *mut u8, core::mem::size_of::<T>())
    };
    if !x86_64::paging::installed() || active_user_root() == 0 {
        unsafe { core::ptr::copy_nonoverlapping(ptr as *const u8, out.as_mut_ptr(), out.len()) };
    } else if !memory::copy_from_user(active_user_root(), ptr, out) {
        return Err(KernelError::InvalidPointer);
    }
    Ok(unsafe { value.assume_init() })
}

fn write_user_value<T: Copy>(ptr: u64, value: T) -> KernelResult<()> {
    if !(ptr as *const T).is_aligned() {
        return Err(KernelError::InvalidPointer);
    }
    let input = unsafe {
        core::slice::from_raw_parts((&value as *const T) as *const u8, core::mem::size_of::<T>())
    };
    if !x86_64::paging::installed() || active_user_root() == 0 {
        unsafe { core::ptr::copy_nonoverlapping(input.as_ptr(), ptr as *mut u8, input.len()) };
    } else if !memory::copy_to_user(active_user_root(), ptr, input) {
        return Err(KernelError::InvalidPointer);
    }
    Ok(())
}

fn timespec_to_nanos(timespec: MirageTimespec) -> KernelResult<u128> {
    if timespec.tv_sec < 0 || timespec.tv_nsec < 0 || timespec.tv_nsec >= 1_000_000_000 {
        return Err(KernelError::InvalidArgument);
    }
    let seconds = timespec.tv_sec as u128;
    let nanos = timespec.tv_nsec as u128;
    seconds
        .checked_mul(1_000_000_000)
        .and_then(|value| value.checked_add(nanos))
        .ok_or(KernelError::InvalidArgument)
}

fn nanos_to_timespec(nanos: u128) -> MirageTimespec {
    MirageTimespec {
        tv_sec: (nanos / 1_000_000_000) as i64,
        tv_nsec: (nanos % 1_000_000_000) as i64,
    }
}

fn descriptor_flags_from_raw(flags: u64) -> DescriptorFlags {
    if flags & (O_CLOEXEC_RAW | EFD_CLOEXEC) != 0 {
        DescriptorFlags::CLOSE_ON_EXEC
    } else {
        DescriptorFlags::EMPTY
    }
}

fn timer_to_itimerspec(
    timer: crate::kernel::timer::ProcessTimer,
    now_ns: u128,
) -> MirageItimerspec {
    let remaining = if timer.armed {
        timer.wake_deadline_ns.saturating_sub(now_ns)
    } else {
        0
    };
    MirageItimerspec {
        it_interval: nanos_to_timespec(timer.interval_ns),
        it_value: nanos_to_timespec(remaining),
    }
}

fn map_timer_error(error: TimerError) -> KernelError {
    match error {
        TimerError::Full => KernelError::AllocationFailed,
        TimerError::InvalidTimer => KernelError::InvalidArgument,
    }
}

#[cfg(test)]
fn is_test_spawn_path(path: &str) -> bool {
    matches!(path, "/spider-rt/sbin/spider-rsd" | "/usr/bin/m1-terminal")
}

fn copy_user_path_with_len(ptr: u64, len: usize) -> KernelResult<KernelPathBuf> {
    if len == 0 || len > MAX_PATH_BYTES {
        return Err(KernelError::Filesystem(VfsError::InvalidPath(
            PathError::TooLong,
        )));
    }
    validate_user_range(ptr, len)?;
    let mut bytes = [0u8; MAX_PATH_BYTES];
    if !x86_64::paging::installed() || active_user_root() == 0 {
        unsafe { core::ptr::copy_nonoverlapping(ptr as *const u8, bytes.as_mut_ptr(), len) };
    } else if !memory::copy_from_user(active_user_root(), ptr, &mut bytes[..len]) {
        return Err(KernelError::InvalidPointer);
    }
    if bytes[..len].contains(&0) {
        return Err(KernelError::Filesystem(VfsError::InvalidPath(
            PathError::InvalidByte,
        )));
    }
    let raw = core::str::from_utf8(&bytes[..len])
        .map_err(|_| KernelError::Filesystem(VfsError::InvalidPath(PathError::InvalidByte)))?;
    KernelPathBuf::from_str(raw)
}

fn exec_vector_metadata_with_count(
    base: u64,
    count: usize,
    max: usize,
) -> KernelResult<ExecVectorMetadata> {
    if count > max {
        return Err(KernelError::InvalidArgument);
    }
    if count == 0 {
        return Ok(ExecVectorMetadata::empty());
    }
    let bytes = count
        .checked_mul(core::mem::size_of::<u64>())
        .ok_or(KernelError::InvalidArgument)?;
    validate_user_range(base, bytes)?;
    Ok(ExecVectorMetadata::new(base, count, false))
}

fn user_cstr(ptr: u64) -> KernelResult<&'static [u8]> {
    validate_user_range(ptr, 1)?;
    let mut len = 0usize;
    while len <= MAX_PATH_BYTES {
        let mut byte = [0u8; 1];
        if !x86_64::paging::installed() || active_user_root() == 0 {
            byte[0] = unsafe { ((ptr + len as u64) as *const u8).read() };
        } else if !memory::copy_from_user(active_user_root(), ptr + len as u64, &mut byte) {
            return Err(KernelError::InvalidPointer);
        }
        if byte[0] == 0 {
            return user_slice(ptr, len);
        }
        len += 1;
    }
    Err(KernelError::Filesystem(VfsError::InvalidPath(
        PathError::TooLong,
    )))
}

fn encode_syscall_error(error: KernelError) -> u64 {
    MIRAGE_SYSCALL_ERROR_BIT | syscall_error_code(error).raw()
}

fn syscall_error_code(error: KernelError) -> SyscallErrorCode {
    match error {
        KernelError::ProcessTableFull => SyscallErrorCode::ProcessTableFull,
        KernelError::SchedulerFull => SyscallErrorCode::SchedulerFull,
        KernelError::UnknownProcess => SyscallErrorCode::NoSuchProcess,
        KernelError::UnknownThread => SyscallErrorCode::NoSuchThread,
        KernelError::ThreadTableFull => SyscallErrorCode::ThreadTableFull,
        KernelError::MessageQueueFull => SyscallErrorCode::QueueFull,
        KernelError::MessageQueueEmpty => SyscallErrorCode::QueueEmpty,
        KernelError::SecurityViolation(reason) => isolation_syscall_error_code(reason),
        KernelError::IsolationFault(reason) => isolation_syscall_error_code(reason),
        KernelError::DeviceNotFound => SyscallErrorCode::NoSuchDevice,
        KernelError::DeviceFault(_) => SyscallErrorCode::DeviceFault,
        KernelError::InvalidSyscall => SyscallErrorCode::InvalidSyscall,
        KernelError::InvalidArgument => SyscallErrorCode::InvalidArgument,
        KernelError::InvalidPointer => SyscallErrorCode::BadAddress,
        KernelError::AllocationFailed => SyscallErrorCode::OutOfMemory,
        KernelError::FileTableFull => SyscallErrorCode::OutOfMemory,
        KernelError::Filesystem(error) => vfs_syscall_error_code(error),
        KernelError::TimedOut => SyscallErrorCode::TimedOut,
        KernelError::BrokenPipe => SyscallErrorCode::BrokenPipe,
        KernelError::Interrupted => SyscallErrorCode::Interrupted,
        KernelError::Loader(_) => SyscallErrorCode::InvalidArgument,
    }
}

fn vfs_syscall_error_code(error: VfsError) -> SyscallErrorCode {
    syscall_error_code_from_vfs(error)
}

fn isolation_syscall_error_code(reason: IsolationError) -> SyscallErrorCode {
    match reason {
        IsolationError::UnknownTask => SyscallErrorCode::NoSuchProcess,
        IsolationError::PolicyViolation | IsolationError::CapabilityMissing => {
            SyscallErrorCode::PermissionDenied
        }
        IsolationError::CapabilityTableFull => SyscallErrorCode::OutOfMemory,
    }
}

fn decode_priority(raw: u64) -> KernelResult<ProcessPriority> {
    match raw {
        0 => Ok(ProcessPriority::Critical),
        1 => Ok(ProcessPriority::High),
        2 => Ok(ProcessPriority::Normal),
        3 => Ok(ProcessPriority::Low),
        _ => Err(KernelError::InvalidArgument),
    }
}

fn decode_credentials(raw: u64) -> KernelResult<Credentials> {
    match raw {
        0 => Ok(Credentials::user()),
        1 => Ok(Credentials::system()),
        _ => Err(KernelError::InvalidArgument),
    }
}

fn decode_security_class(raw: u64) -> KernelResult<SecurityClass> {
    match raw {
        0 => Ok(SecurityClass::Public),
        1 => Ok(SecurityClass::Internal),
        2 => Ok(SecurityClass::Confidential),
        3 => Ok(SecurityClass::System),
        _ => Err(KernelError::InvalidArgument),
    }
}

#[cfg(all(test, not(feature = "qfs-std")))]
mod tests {
    use super::*;
    use crate::kernel::memory::{PROT_EXECUTE, PROT_READ, PROT_WRITE};
    use crate::libc;
    use crate::subkernel::{CapabilitySet, IsolationLevel, SecurityLabel};

    #[test]
    fn boot_device_registry_has_headroom_for_real_and_core_drivers() {
        // Architecture bring-up can discover serial, PS/2, USB-HID, ACPI EC,
        // Limine module block media, and AHCI SATA/ATAPI drivers before the
        // core logical devices are registered during BootInfoApplied.
        const WORST_CASE_EARLY_REAL_DRIVERS: usize = 7;
        const CORE_LOGICAL_DRIVERS: usize = 8;
        assert!(MAX_DEVICES >= WORST_CASE_EARLY_REAL_DRIVERS + CORE_LOGICAL_DRIVERS);
    }

    #[test]
    fn boot_info_applied_device_error_fatality_is_explicit() {
        assert!(DriverError::RegistryFull.is_fatal_during_boot_info_applied());
        assert!(DriverError::BufferTooSmall.is_fatal_during_boot_info_applied());
        assert!(!DriverError::Busy.is_fatal_during_boot_info_applied());
        assert!(!DriverError::Unsupported.is_fatal_during_boot_info_applied());
        assert!(!DriverError::NotFound.is_fatal_during_boot_info_applied());
    }

    #[test]
    fn clock_getres_reports_positive_monotonic_resolution() {
        let mut kernel = boot_kernel();
        let owner = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let mut result = MirageTimespec { tv_sec: 0, tv_nsec: 0 };
        let call = |args| SyscallContext::new(owner, None, args);
        assert_eq!(kernel.handle_syscall(SyscallNumber::ClockGetres.raw(),
            call([1, &mut result as *mut MirageTimespec as u64, 0, 0, 0, 0])).unwrap(), 0);
        assert_eq!(result.tv_sec, 0);
        assert!(result.tv_nsec > 0 && result.tv_nsec < 1_000_000_000);
        assert_eq!(kernel.handle_syscall(SyscallNumber::ClockGetres.raw(),
            call([1, 0, 0, 0, 0, 0])).unwrap(), 0);
        assert!(matches!(kernel.handle_syscall(SyscallNumber::ClockGetres.raw(),
            call([99, 0, 0, 0, 0, 0])), Err(KernelError::InvalidArgument)));
    }

    fn boot_kernel() -> Kernel<16, 4> {
        let mut kernel = Kernel::<16, 4>::new();
        kernel.bootstrap();
        kernel
    }

    fn process_state(kernel: &Kernel<16, 4>, pid: ProcessId) -> ProcessState {
        let index = kernel.locate_process(pid).unwrap();
        kernel.process_table[index].unwrap().state
    }

    fn first_thread(kernel: &Kernel<16, 4>, pid: ProcessId) -> ThreadId {
        let mut idx = 0usize;
        while idx < Kernel::<16, 4>::THREAD_CAPACITY {
            if let Some(thread) = kernel.thread_table[idx] {
                if thread.process == pid {
                    return thread.id;
                }
            }
            idx += 1;
        }
        panic!("process has no thread")
    }

    fn process_threads_blocked(kernel: &Kernel<16, 4>, pid: ProcessId) -> bool {
        let mut saw_thread = false;
        let mut idx = 0usize;
        while idx < Kernel::<16, 4>::THREAD_CAPACITY {
            if let Some(thread) = kernel.thread_table[idx] {
                if thread.process == pid {
                    saw_thread = true;
                    if thread.state != ThreadState::Blocked {
                        return false;
                    }
                }
            }
            idx += 1;
        }
        saw_thread
    }

    fn elf_image(entry: u64, ph_flags: u32) -> [u8; 128] {
        let mut bytes = [0u8; 128];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[6] = 1;
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
        bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
        bytes[24..32].copy_from_slice(&entry.to_le_bytes());
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
        let ph = 64usize;
        bytes[ph..ph + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes[ph + 4..ph + 8].copy_from_slice(&ph_flags.to_le_bytes());
        bytes[ph + 8..ph + 16].copy_from_slice(&120u64.to_le_bytes());
        bytes[ph + 16..ph + 24].copy_from_slice(&0x400078u64.to_le_bytes());
        bytes[ph + 32..ph + 40].copy_from_slice(&1u64.to_le_bytes());
        bytes[ph + 40..ph + 48].copy_from_slice(&1u64.to_le_bytes());
        bytes[ph + 48..ph + 56].copy_from_slice(&8u64.to_le_bytes());
        bytes[120] = 0xc3;
        bytes
    }

    fn use_in_memory_qfs(kernel: &mut Kernel<16, 4>) {
        kernel.root_fs = RootFileSystem::Qfs(QfsRoot::Inline(QfsFileSystem::new(false)));
    }

    const fn mtss_report(
        core_ready: bool,
        scheduler_ready: bool,
        timer_ready: bool,
        preemption_ready: bool,
        idle_ready: bool,
        api_ready: bool,
    ) -> MtssInitReport {
        MtssInitReport {
            core_ready,
            scheduler_ready,
            timer_ready,
            preemption_ready,
            idle_ready,
            api_ready,
        }
    }

    #[test]
    fn mtss_readiness_offline_blocks_all_task_paths() {
        let report = mtss_report(false, false, false, false, false, false);

        assert_eq!(report.readiness(), MtssReadiness::Offline);
        assert!(!report.core_ready());
        assert!(!report.scheduler_ready());
        assert!(!report.can_create_tasks());
        assert!(!report.can_mark_runnable());
        assert!(!report.can_cooperative_schedule());
        assert!(!report.preemption_ready());
        assert!(!report.is_fully_online());
        assert!(!report.pid1_handoff_allowed(false));
        assert_eq!(
            report.pid1_handoff_blocker(false),
            Some("MTSS core not ready")
        );
    }

    #[test]
    fn mtss_readiness_core_ready_still_blocks_scheduler_paths() {
        let report = mtss_report(true, false, false, false, false, true);

        assert_eq!(report.readiness(), MtssReadiness::CoreReady);
        assert!(report.core_ready());
        assert!(!report.scheduler_ready());
        assert!(report.can_create_tasks());
        assert!(!report.can_mark_runnable());
        assert!(!report.can_cooperative_schedule());
        assert!(!report.is_fully_online());
        assert_eq!(
            report.pid1_handoff_blocker(false),
            Some("MTSS scheduler not ready")
        );
    }

    #[test]
    fn mtss_readiness_scheduler_without_idle_or_api_is_failed() {
        let no_idle = mtss_report(true, true, false, false, false, true);
        let no_api = mtss_report(true, true, false, false, true, false);

        assert_eq!(
            no_idle.readiness(),
            MtssReadiness::Failed {
                reason: "idle task unavailable"
            }
        );
        assert!(!no_idle.can_mark_runnable());
        assert!(!no_idle.can_cooperative_schedule());
        assert_eq!(
            no_idle.pid1_handoff_blocker(false),
            Some("idle task unavailable")
        );

        assert_eq!(
            no_api.readiness(),
            MtssReadiness::Failed {
                reason: "MTSS API unavailable"
            }
        );
        assert!(!no_api.can_create_tasks());
        assert!(!no_api.can_mark_runnable());
        assert_eq!(
            no_api.pid1_handoff_blocker(false),
            Some("MTSS task API unavailable")
        );
    }

    #[test]
    fn mtss_cooperative_schedule_does_not_require_timer_or_preemption() {
        let report = mtss_report(true, true, false, false, true, true);

        assert_eq!(
            report.readiness(),
            MtssReadiness::Degraded {
                reason: "timer backend pending"
            }
        );
        assert!(report.can_create_tasks());
        assert!(report.can_mark_runnable());
        assert!(report.can_cooperative_schedule());
        assert!(!report.preemption_ready());
        assert!(!report.is_fully_online());
        assert!(report.pid1_handoff_allowed(false));
        assert_eq!(report.pid1_handoff_blocker(false), None);
        assert!(!report.pid1_handoff_allowed(true));
        assert_eq!(
            report.pid1_handoff_blocker(true),
            Some("policy requires timer/preemption before userspace")
        );
    }

    #[test]
    fn mtss_full_online_requires_timer_and_preemption() {
        let missing_preemption = mtss_report(true, true, true, false, true, true);
        let online = mtss_report(true, true, true, true, true, true);

        assert_eq!(
            missing_preemption.readiness(),
            MtssReadiness::Degraded {
                reason: "preemption backend pending"
            }
        );
        assert!(missing_preemption.can_cooperative_schedule());
        assert!(!missing_preemption.preemption_ready());
        assert!(!missing_preemption.is_fully_online());
        assert!(!missing_preemption.required_components_ready());

        assert_eq!(online.readiness(), MtssReadiness::Online);
        assert!(online.preemption_ready());
        assert!(online.is_fully_online());
        assert!(online.required_components_ready());
        assert!(online.pid1_handoff_allowed(true));
    }

    #[test]
    fn hardware_readiness_requires_real_timer_and_preemption_coverage() {
        let mut status = MtssHardwareStatus {
            initialized: false, reference_irqs: 0, scheduler_ticks: 0,
            user_preemptions: 0, online_cpus: 6, preempted_cpus: 0,
        };
        assert_eq!(status.state(), "offline");
        status.initialized = true;
        status.reference_irqs = 1;
        assert!(!status.timer_ready());
        status.scheduler_ticks = 1;
        assert!(status.timer_ready());
        assert!(!status.preemption_ready());
        status.user_preemptions = 10;
        assert!(!status.preemption_ready());
        status.preempted_cpus = 1;
        assert!(status.preemption_ready());
        assert!(!status.all_executors_observed());
        status.preempted_cpus = 6;
        assert!(status.all_executors_observed());
    }

    #[test]
    fn kernel_mtss_init_allows_pid1_handoff_when_preemption_not_required() {
        let mut kernel = boot_kernel();
        let report = kernel.kernel_mtss_init().unwrap();

        assert!(report.core_ready());
        assert!(report.scheduler_ready());
        assert!(report.can_create_tasks());
        assert!(report.can_mark_runnable());
        assert!(report.can_cooperative_schedule());
        assert!(!report.preemption_ready());
        assert!(!report.is_fully_online());
        assert!(report.pid1_handoff_allowed(false));
        assert_eq!(report.pid1_handoff_blocker(false), None);
        assert!(!report.pid1_handoff_allowed(true));
    }

    fn create_root_file(
        kernel: &mut Kernel<16, 4>,
        name: &str,
        mode: crate::kernel::fs::Permissions,
        data: &[u8],
    ) {
        match &kernel.root_fs {
            RootFileSystem::Qfs(fs) => {
                fs.create_test_file(fs.root_inode(), name, mode, data, FsCredentials::kernel())
                    .unwrap();
            }
            RootFileSystem::Ext4(_) => panic!("tests expect qfs root filesystem"),
        }
    }

    fn clear_process_address_space(kernel: &mut Kernel<16, 4>, pid: ProcessId) {
        let index = kernel.locate_process(pid).unwrap();
        let old = kernel.process_table[index].unwrap().address_space_root;
        if old != 0 {
            memory::destroy_user_address_space(old);
            kernel.process_table[index]
                .as_mut()
                .unwrap()
                .address_space_root = 0;
        }
    }

    fn load_exec_for_path(
        kernel: &mut Kernel<16, 4>,
        pid: ProcessId,
        raw: &str,
    ) -> KernelResult<crate::kernel::process::ExecImageMetadata> {
        let resolved = KernelPathBuf::from_str(raw)?;
        let path = resolved.as_path()?;
        let stat = kernel.root_fs.stat(path).map_err(KernelError::Filesystem)?;
        kernel.load_exec_image(
            pid,
            &resolved,
            stat,
            ExecVectorMetadata::empty(),
            ExecVectorMetadata::empty(),
        )
    }

    #[test]
    fn load_exec_image_rejects_invalid_elf() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        use_in_memory_qfs(&mut kernel);
        clear_process_address_space(&mut kernel, pid);
        create_root_file(
            &mut kernel,
            "bad-elf",
            crate::kernel::fs::Permissions::executable(),
            b"not-elf",
        );

        assert!(matches!(
            load_exec_for_path(&mut kernel, pid, "/bad-elf"),
            Err(KernelError::InvalidArgument)
        ));
    }

    #[test]
    fn load_exec_image_rejects_non_executable_path_and_unmapped_entry() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        use_in_memory_qfs(&mut kernel);
        clear_process_address_space(&mut kernel, pid);
        let valid = elf_image(0x400078, 0x5);
        create_root_file(
            &mut kernel,
            "not-exec",
            crate::kernel::fs::Permissions::read_write(),
            &valid,
        );
        let unmapped = elf_image(0x400078, 0x4);
        create_root_file(
            &mut kernel,
            "unmapped-entry",
            crate::kernel::fs::Permissions::executable(),
            &unmapped,
        );

        assert!(matches!(
            load_exec_for_path(&mut kernel, pid, "/not-exec"),
            Err(KernelError::Filesystem(VfsError::PermissionDenied))
        ));
        assert!(matches!(
            load_exec_for_path(&mut kernel, pid, "/unmapped-entry"),
            Err(_)
        ));
    }

    #[test]
    fn exec_task_success_preserves_pid_and_closes_cloexec_descriptors() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        use_in_memory_qfs(&mut kernel);
        clear_process_address_space(&mut kernel, pid);
        let thread = first_thread(&kernel, pid);
        let image_bytes = elf_image(0x400078, 0x5);
        create_root_file(
            &mut kernel,
            "exec-ok",
            crate::kernel::fs::Permissions::executable(),
            &image_bytes,
        );
        create_root_file(
            &mut kernel,
            "keep",
            crate::kernel::fs::Permissions::read_write(),
            b"keep",
        );
        create_root_file(
            &mut kernel,
            "drop",
            crate::kernel::fs::Permissions::read_write(),
            b"drop",
        );

        let keep_file = kernel
            .root_fs
            .open(
                Path::new("/keep").unwrap(),
                crate::kernel::fs::OpenFlags::RDONLY,
                kernel.fs_credentials_for(pid).unwrap(),
            )
            .unwrap();
        let drop_file = kernel
            .root_fs
            .open(
                Path::new("/drop").unwrap(),
                crate::kernel::fs::OpenFlags::RDONLY,
                kernel.fs_credentials_for(pid).unwrap(),
            )
            .unwrap();
        let keep_desc = kernel.open_files.insert(keep_file).unwrap();
        let drop_desc = kernel.open_files.insert(drop_file).unwrap();
        let keep_fd = kernel
            .process_files_mut(pid)
            .unwrap()
            .open(keep_desc, DescriptorFlags::EMPTY)
            .unwrap();
        let drop_fd = kernel
            .process_files_mut(pid)
            .unwrap()
            .open(drop_desc, DescriptorFlags::CLOSE_ON_EXEC)
            .unwrap();

        let resolved = KernelPathBuf::from_str("/exec-ok").unwrap();
        let stat = kernel.root_fs.stat(resolved.as_path().unwrap()).unwrap();
        let image = crate::kernel::process::ExecImageMetadata::new(
            stat.inode.raw(),
            stat.size,
            stat.mode,
            0x400078,
            0x70000000,
            0,
            None,
            None,
        );
        let request = ExecRequest::new(
            pid,
            ProcessPath::from_path(resolved.as_path().unwrap()),
            ExecVectorMetadata::empty(),
            ExecVectorMetadata::empty(),
            Credentials::system(),
            image,
        );

        kernel.exec_task(request, Some(thread)).unwrap();

        assert_eq!(
            kernel.process_table[kernel.locate_process(pid).unwrap()]
                .unwrap()
                .pid,
            pid
        );
        assert!(kernel.process_files_mut(pid).unwrap().get(keep_fd).is_ok());
        assert!(kernel.process_files_mut(pid).unwrap().get(drop_fd).is_err());
        assert_eq!(
            kernel.thread_table[kernel.locate_thread(thread).unwrap()]
                .unwrap()
                .context
                .rip,
            0x400078
        );
    }

    #[test]
    fn pipe_fstat_survives_dup2_and_close() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let mut fds = [-1i32; 2];
        kernel.handle_syscall(SyscallNumber::Pipe2.raw(),
            SyscallContext::new(pid,None,[fds.as_mut_ptr() as u64,0,0,0,0,0])).unwrap();
        let mut input = core::mem::MaybeUninit::<CStat>::uninit();
        let mut output = core::mem::MaybeUninit::<CStat>::uninit();
        kernel.handle_syscall(SyscallNumber::NewFstatAt.raw(),
            SyscallContext::new(pid,None,[fds[0] as u64,0,input.as_mut_ptr() as u64,0,0,0])).unwrap();
        kernel.handle_syscall(SyscallNumber::Dup2.raw(),
            SyscallContext::new(pid,None,[fds[1] as u64,1,0,0,0,0])).unwrap();
        kernel.handle_syscall(SyscallNumber::Close.raw(),
            SyscallContext::new(pid,None,[fds[1] as u64,0,0,0,0,0])).unwrap();
        kernel.handle_syscall(SyscallNumber::NewFstatAt.raw(),
            SyscallContext::new(pid,None,[1,0,output.as_mut_ptr() as u64,0,0,0])).unwrap();
        let (input,output) = unsafe { (input.assume_init(),output.assume_init()) };
        assert_eq!(input.st_mode & 0o170000,0o010000);
        assert_eq!(output.st_mode & 0o170000,0o010000);
        assert_eq!(input.st_ino,output.st_ino);
        let data=b"pipe metadata";
        assert_eq!(kernel.handle_syscall(SyscallNumber::Write.raw(),
            SyscallContext::new(pid,None,[1,data.as_ptr() as u64,data.len() as u64,0,0,0])).unwrap(),data.len() as u64);
        let mut received=[0u8;13];
        assert_eq!(kernel.handle_syscall(SyscallNumber::Read.raw(),
            SyscallContext::new(pid,None,[fds[0] as u64,received.as_mut_ptr() as u64,received.len() as u64,0,0,0])).unwrap(),data.len() as u64);
        assert_eq!(&received,data);
    }

    #[test]
    fn syscall_write_stdout_console_descriptor_accepts_bytes() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let bytes = b"stdout-console-test\n";

        assert_eq!(
            kernel
                .handle_syscall(
                    SyscallNumber::Write.raw(),
                    SyscallContext::new(
                        pid,
                        None,
                        [1, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0]
                    ),
                )
                .unwrap(),
            bytes.len() as u64
        );
    }

    #[test]
    fn syscall_write_stderr_console_descriptor_accepts_bytes() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let bytes = b"stderr-console-test\n";

        assert_eq!(
            kernel
                .handle_syscall(
                    SyscallNumber::Write.raw(),
                    SyscallContext::new(
                        pid,
                        None,
                        [2, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0]
                    ),
                )
                .unwrap(),
            bytes.len() as u64
        );
    }

    #[test]
    fn uname_and_hostname_use_kernel_identity() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let mut info = MirageUtsname {
            sysname: [0; UTS_LEN], nodename: [0; UTS_LEN],
            release: [0; UTS_LEN], version: [0; UTS_LEN], machine: [0; UTS_LEN],
        };
        let name = b"mirage-test";
        let set = SyscallContext::new(pid, None, [name.as_ptr() as u64, name.len() as u64, 0, 0, 0, 0]);
        kernel.handle_syscall(SyscallNumber::Sethostname.raw(), set).unwrap();
        let get = SyscallContext::new(pid, None, [&mut info as *mut MirageUtsname as u64, 0, 0, 0, 0, 0]);
        kernel.handle_syscall(SyscallNumber::Uname.raw(), get).unwrap();
        assert_eq!(info.sysname, uts_field("Mirage"));
        assert_eq!(info.machine, uts_field("x86_64"));
        assert_eq!(info.release, uts_field(env!("CARGO_PKG_VERSION")));
        assert_eq!(info.nodename, uts_field("mirage-test"));
        let too_long = SyscallContext::new(pid, None, [name.as_ptr() as u64, UTS_LEN as u64, 0, 0, 0, 0]);
        assert!(kernel.handle_syscall(SyscallNumber::Sethostname.raw(), too_long).is_err());
        assert_eq!(kernel.hostname, uts_field("mirage-test"));
    }

    #[test]
    fn umask_is_process_scoped_and_masks_permission_bits() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let ctx = |mask| SyscallContext::new(pid, None, [mask, 0, 0, 0, 0, 0]);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Umask.raw(), ctx(0o170077)).unwrap(), 0o022);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Umask.raw(), ctx(0o027)).unwrap(), 0o077);
        let inherited = kernel.inherit_process_file_table(pid).unwrap();
        assert_eq!(inherited.umask().bits(), 0o027);
        kernel.release_inherited_prefix(&inherited, MAX_OPEN_FILES);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Umask.raw(), ctx(0o022)).unwrap(), 0o027);
        let bad = kernel.handle_syscall(SyscallNumber::Fchown.raw(),
            SyscallContext::new(pid, None, [99, 0, 0, 0, 0, 0])).unwrap_err();
        assert_eq!(syscall_error_code(bad), SyscallErrorCode::BadFileDescriptor);
    }

    #[test]
    fn syscall_write_invalid_fd_returns_bad_file_descriptor() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let bytes = b"invalid-fd";

        let error = kernel
            .handle_syscall(
                SyscallNumber::Write.raw(),
                SyscallContext::new(
                    pid,
                    None,
                    [99, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0],
                ),
            )
            .unwrap_err();

        assert_eq!(
            syscall_error_code(error),
            SyscallErrorCode::BadFileDescriptor
        );
    }

    #[test]
    fn syscall_write_zero_length_console_write_returns_zero() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();

        assert_eq!(
            kernel
                .handle_syscall(
                    SyscallNumber::Write.raw(),
                    SyscallContext::new(pid, None, [1, 0, 0, 0, 0, 0]),
                )
                .unwrap(),
            0
        );
    }

    #[test]
    fn procfs_syscall_snapshots_and_restart_teardown() {
        let mut kernel=boot_kernel();
        use_in_memory_qfs(&mut kernel);
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let paths: [&[u8];14]=[
            b"/proc/meminfo\0", b"/proc/uptime\0", b"/proc/cpuinfo\0",
            b"/proc/interrupts\0", b"/proc/mtss\0", b"/proc/qfs\0",
            b"/proc/kernel/restart\0", b"/proc/rng\0", b"/proc/amd_pstate\0", b"/proc/cpufreq\0",
            b"/proc/acpi\0", b"/proc/acpi_namespace\0", b"/proc/cpuidle\0", b"/proc/graphics\0",
        ];
        for path in paths {
            let open=[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDONLY as u64,0,0,0];
            let fd=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(pid,None,open)).unwrap();
            let description=kernel.fd_description(pid,fd as usize).unwrap();
            assert!(kernel.open_files.proc_snapshot(description).is_some());
            let mut bytes=[0u8;4];
            let read=[fd,bytes.as_mut_ptr() as u64,bytes.len() as u64,0,0,0];
            let n=kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,read)).unwrap();
            assert!(n>0);
            let first=bytes;
            let again=[fd,bytes.as_mut_ptr() as u64,bytes.len() as u64,0,0,0];
            let n2=kernel.handle_syscall(SyscallNumber::Pread64.raw(),SyscallContext::new(pid,None,again)).unwrap();
            assert_eq!(n,n2);
            assert_eq!(bytes,first);
            assert_eq!(kernel.open_files.get(description).unwrap().cursor(),n);
            kernel.handle_syscall(SyscallNumber::Close.raw(),SyscallContext::new(pid,None,[fd,0,0,0,0,0])).unwrap();
            assert!(kernel.open_files.proc_snapshot(description).is_none());
        }
        let path=b"/proc/kernel/restart\0";
        let args=[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_WRONLY as u64,0,0,0];
        assert!(matches!(kernel.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(pid,None,args)),Err(KernelError::Filesystem(VfsError::ReadOnly))));
        let fd=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(pid,None,[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDONLY as u64,0,0,0])).unwrap();
        let description=kernel.fd_description(pid,fd as usize).unwrap();
        kernel.reset_runtime_state().unwrap();
        assert!(kernel.open_files.proc_snapshot(description).is_none());
    }

    #[test]
    fn rng_device_and_syscall_access_contract() {
        let mut k=boot_kernel();
        let pid=k.spawn_initial_process(Credentials::system()).unwrap();
        let ctx=|args|SyscallContext::new(pid,None,args);
        for path in [b"/dev/rng\0".as_slice(), b"/dev/urandom\0".as_slice(), b"/dev/random\0".as_slice()]{
            let open=[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDONLY as u64,0,0,0];
            let fd=k.handle_syscall(SyscallNumber::OpenAt.raw(),ctx(open)).unwrap();
            let mut st=core::mem::MaybeUninit::<CStat>::uninit();
            k.handle_syscall(SyscallNumber::NewFstatAt.raw(),ctx([fd,0,st.as_mut_ptr() as u64,0,0,0])).unwrap();
            let st=unsafe{st.assume_init()};
            assert_eq!(st.st_ino,fs::rng::stat().st_ino);
            assert_eq!(st.st_mode,0o20444);
            assert_eq!(k.handle_syscall(SyscallNumber::Read.raw(),ctx([fd,0,0,0,0,0])).unwrap(),0);
            assert!(matches!(k.handle_syscall(SyscallNumber::Read.raw(),ctx([fd,0,1,0,0,0])),Err(KernelError::InvalidPointer)));
            assert!(matches!(k.handle_syscall(SyscallNumber::Write.raw(),ctx([fd,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::InvalidHandle))));
            k.handle_syscall(SyscallNumber::Close.raw(),ctx([fd,0,0,0,0,0])).unwrap();
            let mut wo=open;wo[2]=fs::O_WRONLY as u64;
            assert!(matches!(k.handle_syscall(SyscallNumber::OpenAt.raw(),ctx(wo)),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        }
        assert_eq!(k.handle_syscall(SyscallNumber::GetRandom.raw(),ctx([0;6])).unwrap(),0);
        assert!(matches!(k.handle_syscall(SyscallNumber::GetRandom.raw(),ctx([0,1,0,0,0,0])),Err(KernelError::InvalidPointer)));
        assert!(matches!(k.handle_syscall(SyscallNumber::GetRandom.raw(),ctx([0,0,99,0,0,0])),Err(KernelError::InvalidArgument)));
    }

    #[test]
    fn pstate_policy_requires_root_and_valid_mode() {
        let mut k=boot_kernel();
        let pid=k.spawn_initial_process(Credentials::system()).unwrap();
        let ctx=|args|SyscallContext::new(pid,None,args);
        k.process_credentials_mut(pid).unwrap().euid=1000;
        assert!(matches!(k.handle_syscall(SyscallNumber::AmdPstatePolicy.raw(),ctx([1,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        k.process_credentials_mut(pid).unwrap().euid=0;
        assert!(matches!(k.handle_syscall(SyscallNumber::AmdPstatePolicy.raw(),ctx([4,0,0,0,0,0])),Err(KernelError::InvalidArgument)));
        assert!(matches!(k.handle_syscall(SyscallNumber::AmdPstatePolicy.raw(),ctx([1,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::Unsupported))));
    }

    #[test]
    fn graphics_control_requires_root_and_supported_backend() {
        let mut k=boot_kernel();
        let pid=k.spawn_initial_process(Credentials::system()).unwrap();
        let ctx=|args|SyscallContext::new(pid,None,args);
        k.process_credentials_mut(pid).unwrap().euid=1000;
        assert!(matches!(k.handle_syscall(SyscallNumber::GraphicsControl.raw(),ctx([1,4096,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        k.process_credentials_mut(pid).unwrap().euid=0;
        assert!(matches!(k.handle_syscall(SyscallNumber::GraphicsControl.raw(),ctx([12,0,0,0,0,0])),Err(KernelError::InvalidArgument)));
        assert!(matches!(k.handle_syscall(SyscallNumber::GraphicsControl.raw(),ctx([1,4096,1,0,0,0])),Err(KernelError::Filesystem(VfsError::Unsupported))));
    }

    #[test]
    fn cpuidle_policy_requires_root_and_valid_operation() {
        let mut k=boot_kernel();
        let pid=k.spawn_initial_process(Credentials::system()).unwrap();
        let ctx=|args|SyscallContext::new(pid,None,args);
        k.process_credentials_mut(pid).unwrap().euid=1000;
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuIdlePolicy.raw(),ctx([1,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        k.process_credentials_mut(pid).unwrap().euid=0;
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuIdlePolicy.raw(),ctx([3,0,0,0,0,0])),Err(KernelError::InvalidArgument)));
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuIdlePolicy.raw(),ctx([1,1,0,0,0,0])),Err(KernelError::InvalidArgument)));
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuIdlePolicy.raw(),ctx([1,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::Unsupported))));
    }

    #[test]
    fn cpufreq_control_requires_root_and_valid_operation() {
        let mut k=boot_kernel();
        let pid=k.spawn_initial_process(Credentials::system()).unwrap();
        let ctx=|args|SyscallContext::new(pid,None,args);
        k.process_credentials_mut(pid).unwrap().euid=1000;
        for op in [4,5]{
            assert!(matches!(k.handle_syscall(SyscallNumber::CpuFreqControl.raw(),ctx([op,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        }
        k.process_credentials_mut(pid).unwrap().euid=0;
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuFreqControl.raw(),ctx([6,0,0,0,0,0])),Err(KernelError::InvalidArgument)));
        assert!(matches!(k.handle_syscall(SyscallNumber::CpuFreqControl.raw(),ctx([4,1,0,0,0,0])),Err(KernelError::InvalidArgument)));
        for op in [4,5]{
            assert!(matches!(k.handle_syscall(SyscallNumber::CpuFreqControl.raw(),ctx([op,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::Unsupported))));
        }
    }

    #[test]
    fn local_socketpair_transfers_bytes_and_reclaims_slots(){
        let mut kernel=boot_kernel();
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let mut fds=[-1i32;2];
        for _ in 0..40{
            assert_eq!(kernel.handle_syscall(SyscallNumber::Socket.raw(),SyscallContext::new(pid,None,
                [1,1|O_NONBLOCK_RAW,0,1,fds.as_mut_ptr() as u64,0])).unwrap(),0);
            let mut data=[0u8;3];
            assert!(matches!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,
                [fds[1] as u64,data.as_mut_ptr() as u64,3,0,0,0])),Err(KernelError::MessageQueueEmpty)));
            assert_eq!(kernel.handle_syscall(SyscallNumber::Write.raw(),SyscallContext::new(pid,None,
                [fds[0] as u64,b"ipc".as_ptr() as u64,3,0,0,0])).unwrap(),3);
            assert_eq!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,
                [fds[1] as u64,data.as_mut_ptr() as u64,3,0,0,0])).unwrap(),3);
            assert_eq!(&data,b"ipc");
            assert_eq!(kernel.handle_syscall(SyscallNumber::Close.raw(),SyscallContext::new(pid,None,
                [fds[0] as u64,0,0,0,0,0])).unwrap(),0);
            assert_eq!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,
                [fds[1] as u64,data.as_mut_ptr() as u64,3,0,0,0])).unwrap(),0);
            assert_eq!(kernel.handle_syscall(SyscallNumber::Close.raw(),SyscallContext::new(pid,None,
                [fds[1] as u64,0,0,0,0,0])).unwrap(),0);
        }
    }

    #[test]
    fn runtime_restart_rejects_unprivileged_and_missing_runtime(){
        let mut kernel=boot_kernel();
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let args=[0x4d49524147455253,0,0,0,0,0];
        kernel.process_credentials_mut(pid).unwrap().euid=1000;
        assert!(matches!(kernel.handle_syscall(SyscallNumber::KernelRestart.raw(),
            SyscallContext::new(pid,None,args)),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        kernel.process_credentials_mut(pid).unwrap().euid=0;
        assert!(matches!(kernel.handle_syscall(SyscallNumber::KernelRestart.raw(),
            SyscallContext::new(pid,None,[0;6])),Err(KernelError::InvalidArgument)));
        assert!(kernel.handle_syscall(SyscallNumber::KernelRestart.raw(),
            SyscallContext::new(pid,None,args)).is_err());
        assert!(!kernel.runtime_restart_pending());
        assert!(kernel.locate_process(pid).is_ok());
    }

    #[test]
    fn runtime_restart_teardown_preserves_qfs_and_releases_descriptors(){
        let mut kernel=boot_kernel();
        use_in_memory_qfs(&mut kernel);
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        create_root_file(&mut kernel,"restart-proof",crate::kernel::fs::Permissions::read_write(),b"persistent");
        let path=b"/restart-proof\0";
        let fd=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),
            SyscallContext::new(pid,None,[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDWR as u64,0,0,0])).unwrap();
        let description=kernel.fd_description(pid,fd as usize).unwrap();
        let next_thread=kernel.next_thread;
        kernel.reset_runtime_state().unwrap();
        assert!(kernel.process_table.iter().all(Option::is_none));
        assert!(kernel.thread_table.iter().all(Option::is_none));
        assert!(kernel.open_files.ref_count(description).is_err());
        assert_eq!(kernel.next_thread,next_thread);
        assert_eq!(kernel.next_pid,1);
        assert_eq!(kernel.root_fs.stat(Path::new("/restart-proof").unwrap()).unwrap().size,10);
        assert!(!kernel.mtss_initialized);
        kernel.reserve_boot_pid1().unwrap();
        kernel.kernel_mtss_init().unwrap();
        assert!(kernel.mtss_initialized);
        assert_eq!(kernel.next_pid,2);
    }

    #[test]
    fn dev_zero_native_descriptor_semantics() {
        let mut kernel=boot_kernel();
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let path=b"/dev/zero\0";
        let fd=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),
            SyscallContext::new(pid,None,[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDWR as u64,0,0,0])).unwrap();
        let mut bytes=[0xa5u8;8193];
        let args=[fd,bytes.as_mut_ptr() as u64,bytes.len() as u64,0,0,0];
        assert_eq!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,args)).unwrap(),bytes.len() as u64);
        assert!(bytes.iter().all(|&b|b==0));
        bytes.fill(0x5a);
        let mut positional=args;positional[3]=4096;
        assert_eq!(kernel.handle_syscall(SyscallNumber::Pread64.raw(),SyscallContext::new(pid,None,positional)).unwrap(),bytes.len() as u64);
        assert!(bytes.iter().all(|&b|b==0));
        bytes.fill(0x5a);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Write.raw(),SyscallContext::new(pid,None,args)).unwrap(),bytes.len() as u64);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Pwrite64.raw(),SyscallContext::new(pid,None,positional)).unwrap(),bytes.len() as u64);
        assert!(bytes.iter().all(|&b|b==0x5a));
        assert_eq!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,[fd,0,0,0,0,0])).unwrap(),0);
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,[fd,0,1,0,0,0])),Err(KernelError::InvalidPointer)));
        assert_eq!(kernel.handle_syscall(SyscallNumber::Lseek.raw(),SyscallContext::new(pid,None,[fd,123,SEEK_SET,0,0,0])).unwrap(),0);
        let mut stat=core::mem::MaybeUninit::<CStat>::uninit();
        kernel.handle_syscall(SyscallNumber::NewFstatAt.raw(),SyscallContext::new(pid,None,[fd,0,stat.as_mut_ptr() as u64,0,0,0])).unwrap();
        let stat=unsafe{stat.assume_init()};
        assert_eq!(stat.st_mode,0o20666);
        assert_eq!(stat.st_rdev,0x105);
        assert_eq!(kernel.descriptor_readiness(kernel.fd_object(pid,fd as usize).unwrap(),POLLIN|POLLOUT),POLLIN|POLLOUT);
        let ro=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(pid,None,[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_RDONLY as u64,0,0,0])).unwrap();
        let wo=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(pid,None,[AT_FDCWD as u64,path.as_ptr() as u64,fs::O_WRONLY as u64,0,0,0])).unwrap();
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Write.raw(),SyscallContext::new(pid,None,[ro,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::InvalidHandle))));
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Read.raw(),SyscallContext::new(pid,None,[wo,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::InvalidHandle))));
        for desc in [fd,ro,wo]{
            kernel.handle_syscall(SyscallNumber::Close.raw(),SyscallContext::new(pid,None,[desc,0,0,0,0,0])).unwrap();
        }
    }

    #[test]
    fn wait4_null_status_reaps_zombie_child() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        kernel.exit_process(child, ExitStatus::exited(7)).unwrap();

        let waited = kernel
            .handle_syscall(
                SyscallNumber::Wait4.raw(),
                SyscallContext::new(parent, None, [child.raw(), 0, 0, 0, 0, 0]),
            )
            .unwrap();

        assert_eq!(waited, child.raw());
        assert!(matches!(
            kernel.locate_process(child),
            Err(KernelError::UnknownProcess)
        ));
    }

    #[test]
    fn wait4_writes_valid_status_pointer() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let mut status = 0i32;

        kernel.exit_process(child, ExitStatus::exited(42)).unwrap();
        let waited = kernel
            .wait_for_child(
                parent,
                None,
                child.raw() as i64,
                &mut status as *mut i32 as u64,
                0,
            )
            .unwrap();

        assert_eq!(waited, child.raw());
        assert_eq!(status, ExitStatus::exited(42).raw());
    }

    #[test]
    fn wait4_reports_accounted_child_usage_and_does_not_reap_on_bad_pointer() {
        let mut kernel=boot_kernel();
        let parent=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child=kernel.spawn_child_process(parent,0,ProcessPriority::Normal,Credentials::system()).unwrap();
        let ci=kernel.locate_process(child).unwrap();
        kernel.process_table[ci].as_mut().unwrap().user_time_ns=1_234_567_890;
        kernel.process_table[ci].as_mut().unwrap().waited_user_time_ns=10_000_000;
        kernel.exit_process(child,ExitStatus::exited(42)).unwrap();
        let bad=SyscallContext::new(parent,None,[child.raw(),0,0,1,0,0]);
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Wait4.raw(),bad),
            Err(KernelError::InvalidPointer)));
        assert_eq!(process_state(&kernel,child),ProcessState::Zombie);
        let mut usage=[-1i64;18];
        let mut status=-1i32;
        let call=SyscallContext::new(parent,None,[child.raw(),&mut status as *mut i32 as u64,
            0,usage.as_mut_ptr() as u64,0,0]);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Wait4.raw(),call).unwrap(),child.raw());
        assert_eq!(status,ExitStatus::exited(42).raw());
        assert_eq!(usage[0],1);
        assert_eq!(usage[1],244_567);
        assert!(usage[2..].iter().all(|&v|v==0));
    }

    #[test]
    fn wait4_rejects_invalid_status_pointer() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        kernel.exit_process(child, ExitStatus::exited(1)).unwrap();
        let error = kernel
            .handle_syscall(
                SyscallNumber::Wait4.raw(),
                SyscallContext::new(parent, None, [child.raw(), 1, 0, 0, 0, 0]),
            )
            .unwrap_err();

        assert!(matches!(error, KernelError::InvalidPointer));
        assert_eq!(syscall_error_code(error), SyscallErrorCode::BadAddress);
        assert_eq!(process_state(&kernel, child), ProcessState::Zombie);
    }

    #[test]
    fn default_sigchld_preserves_wait_registers_and_exit_status() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let thread = first_thread(&kernel, parent);
        let mut status = -1i32;
        let args = [child.raw(), &mut status as *mut i32 as u64, 1, 0, 0, 0];
        let index = kernel.locate_thread(thread).unwrap();
        kernel.thread_table[index].as_mut().unwrap().context.stage_syscall_trap(
            SyscallNumber::Wait4.raw(), args);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Wait4.raw(),
            SyscallContext::new(parent, Some(thread), args)).unwrap(), 0);
        kernel.exit_process(child, ExitStatus::exited(7)).unwrap();
        kernel.deliver_signal_checkpoint(parent, thread).unwrap();
        let context = &kernel.thread_table[index].as_ref().unwrap().context;
        assert_eq!(context.syscall_args(), args);
        assert_eq!(context.syscall_number(), SyscallNumber::Wait4.raw());
        assert_eq!(kernel.thread_table[index].as_ref().unwrap().active_signal, None);
        assert_eq!(process_state(&kernel, child), ProcessState::Zombie);
        assert_eq!(kernel.handle_syscall(SyscallNumber::Wait4.raw(),
            SyscallContext::new(parent, Some(thread), args)).unwrap(), child.raw());
        assert_eq!(status, ExitStatus::exited(7).raw());
        assert!(matches!(kernel.locate_process(child), Err(KernelError::UnknownProcess)));
    }

    #[test]
    fn wait4_rejects_non_child_pid() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let grandchild = kernel
            .spawn_child_process(child, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        kernel
            .exit_process(grandchild, ExitStatus::exited(0))
            .unwrap();

        assert!(matches!(
            kernel.wait_for_child(parent, None, grandchild.raw() as i64, 0, 0),
            Err(KernelError::UnknownProcess)
        ));
    }

    #[test]
    fn wait4_reports_no_children() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();

        assert!(matches!(
            kernel.wait_for_child(parent, None, -1, 0, 0),
            Err(KernelError::UnknownProcess)
        ));
    }

    #[test]
    fn wait4_blocks_parent_until_child_exits() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let thread = first_thread(&kernel, parent);

        assert!(matches!(
            kernel.wait_for_child(parent, Some(thread), child.raw() as i64, 0, 0),
            Err(KernelError::MessageQueueEmpty)
        ));

        assert_eq!(process_state(&kernel, parent), ProcessState::Blocked);
        assert!(process_threads_blocked(&kernel, parent));
        assert_eq!(
            kernel.process_table[kernel.locate_process(parent).unwrap()]
                .unwrap()
                .child_wait,
            Some(ChildWaitSelector::Pid(child))
        );
    }

    #[test]
    fn child_exit_wakes_matching_waiter_without_reaping_zombie() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let thread = first_thread(&kernel, parent);

        assert!(matches!(
            kernel.wait_for_child(parent, Some(thread), child.raw() as i64, 0, 0),
            Err(KernelError::MessageQueueEmpty)
        ));
        kernel.exit_process(child, ExitStatus::exited(9)).unwrap();

        assert_eq!(process_state(&kernel, parent), ProcessState::Ready);
        assert_eq!(process_state(&kernel, child), ProcessState::Zombie);
        assert_eq!(
            kernel.process_table[kernel.locate_process(parent).unwrap()]
                .unwrap()
                .child_wait,
            None
        );
    }

    #[test]
    fn wait_any_reaps_first_zombie_child() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let other = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        kernel.exit_process(child, ExitStatus::exited(3)).unwrap();

        assert_eq!(
            kernel.wait_for_child(parent, None, -1, 0, 0).unwrap(),
            child.raw()
        );
        assert!(matches!(
            kernel.locate_process(child),
            Err(KernelError::UnknownProcess)
        ));
        assert!(kernel.locate_process(other).is_ok());
    }

    #[test]
    fn wait_pid_ignores_other_zombie_children() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let first = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let second = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        kernel.exit_process(first, ExitStatus::exited(1)).unwrap();
        kernel.exit_process(second, ExitStatus::exited(2)).unwrap();

        assert_eq!(
            kernel
                .wait_for_child(parent, None, second.raw() as i64, 0, 0)
                .unwrap(),
            second.raw()
        );
        assert_eq!(process_state(&kernel, first), ProcessState::Zombie);
    }

    #[test]
    fn wait_nohang_returns_zero_without_blocking() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let thread = first_thread(&kernel, parent);

        assert_eq!(
            kernel
                .wait_for_child(parent, Some(thread), child.raw() as i64, 0, 1)
                .unwrap(),
            0
        );
        assert_eq!(process_state(&kernel, parent), ProcessState::Ready);
        assert_eq!(
            kernel.process_table[kernel.locate_process(parent).unwrap()]
                .unwrap()
                .child_wait,
            None
        );
    }

    #[test]
    fn syscall_exit_marks_zombie_releases_resources_and_wakes_waiter() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        let parent_thread = first_thread(&kernel, parent);
        let child_thread = first_thread(&kernel, child);
        let fd = kernel
            .handle_syscall(
                SyscallNumber::Eventfd.raw(),
                SyscallContext::new(child, Some(child_thread), [0, 0, 0, 0, 0, 0]),
            )
            .unwrap() as usize;
        let description = kernel.fd_description(child, fd).unwrap();
        kernel
            .grant_task_capability(
                child,
                CapabilityObject::ServiceControl,
                CapabilityRights::service_control(),
            )
            .unwrap();

        assert!(matches!(
            kernel.wait_for_child(parent, Some(parent_thread), child.raw() as i64, 0, 0),
            Err(KernelError::MessageQueueEmpty)
        ));

        kernel
            .handle_syscall(
                SyscallNumber::Exit.raw(),
                SyscallContext::new(child, Some(child_thread), [23, 0, 0, 0, 0, 0]),
            )
            .unwrap();

        assert_eq!(process_state(&kernel, child), ProcessState::Zombie);
        assert_eq!(process_state(&kernel, parent), ProcessState::Ready);
        assert!(matches!(
            kernel.locate_thread(child_thread),
            Err(KernelError::UnknownThread)
        ));
        assert!(matches!(
            kernel.open_files.ref_count(description),
            Err(FileTableError::InvalidDescriptor)
        ));
        assert!(matches!(
            kernel.check_service_control_capability(child),
            Err(KernelError::SecurityViolation(
                IsolationError::UnknownTask | IsolationError::CapabilityMissing
            ))
        ));
        assert_eq!(
            kernel.process_table[kernel.locate_process(parent).unwrap()]
                .unwrap()
                .child_wait,
            None
        );
    }

    #[test]
    fn syscall_trap_exit_does_not_resume_or_requeue_exited_thread() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        let child_thread = first_thread(&kernel, child);

        let scheduled_parent = kernel.kernel_schedule_next().unwrap();
        assert_eq!(scheduled_parent.process, parent);
        let scheduled_child = kernel
            .kernel_yield_current(scheduled_parent)
            .unwrap()
            .unwrap();
        assert_eq!(scheduled_child.process, child);
        kernel.pending_mtss_decision = Some(scheduled_child);

        let child_index = kernel.locate_thread(child_thread).unwrap();
        kernel.thread_table[child_index]
            .as_mut()
            .unwrap()
            .prepare_syscall(SyscallNumber::Exit.raw(), [17, 0, 0, 0, 0, 0]);

        kernel.run_core(0);

        assert_eq!(process_state(&kernel, child), ProcessState::Zombie);
        assert!(matches!(
            kernel.locate_thread(child_thread),
            Err(KernelError::UnknownThread)
        ));
        assert!(kernel
            .pending_mtss_decision
            .map(|record| record.thread != child_thread && record.process != child)
            .unwrap_or(true));
        if let Some(record) = kernel.kernel_schedule_next() {
            assert_ne!(record.thread, child_thread);
            assert_ne!(record.process, child);
        }
    }

    #[test]
    fn kernel_yield_current_returns_and_defers_mtss_selected_thread() {
        let mut kernel = boot_kernel();
        let first = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let second = kernel
            .spawn_child_process(first, 0, ProcessPriority::Normal, Credentials::system())
            .unwrap();

        let scheduled = kernel.kernel_schedule_next().unwrap();
        assert_eq!(scheduled.process, first);

        let next = kernel.kernel_yield_current(scheduled).unwrap().unwrap();
        assert_eq!(next.process, second);

        kernel.pending_mtss_decision = Some(next);
        assert_eq!(kernel.kernel_schedule_next().unwrap().process, second);
    }

    #[test]
    fn supervisor_starts_l2_before_device_daemons() {
        let mut kernel = boot_kernel();
        let supervisor = crate::supervisor::Supervisor::new();

        let report = supervisor.bootstrap_services(&mut kernel);

        assert!(report.all_running());
        let l2 = report
            .pid(crate::supervisor::ServiceId::L2Subkernel)
            .unwrap();
        assert_eq!(l2.raw(), 1);
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Storaged),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Usbd),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Nvmed),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Ahcid),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Displayd),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::AmdgpuDisplayd),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Networkd),
            Some(crate::supervisor::StartupState::Running)
        );
        assert_eq!(
            report.state(crate::supervisor::ServiceId::Inputd),
            Some(crate::supervisor::StartupState::Running)
        );

        let mut idx = 0usize;
        let mut child_count = 0usize;
        while idx < Kernel::<16, 4>::THREAD_CAPACITY {
            if idx < kernel.process_table.len() {
                if let Some(pcb) = kernel.process_table[idx] {
                    if pcb.pid != l2 {
                        assert_eq!(pcb.parent, Some(l2));
                        child_count += 1;
                    }
                }
            }
            idx += 1;
        }
        assert_eq!(child_count, 8);
    }

    #[test]
    fn receive_or_block_returns_queued_message_without_blocking() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let payload = MessagePayload::from_slice(SecurityClass::Public, b"ping");

        kernel.send_message(pid, pid, payload).unwrap();

        let message = kernel.receive_or_block(pid).unwrap().unwrap();
        assert_eq!(message.sender, pid);
        assert_eq!(message.receiver, pid);
        assert_eq!(&message.payload.data[..message.payload.length], b"ping");
        assert_eq!(process_state(&kernel, pid), ProcessState::Ready);
    }

    #[test]
    fn receive_or_block_atomically_blocks_empty_receiver() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();

        let message = kernel.receive_or_block(pid).unwrap();

        assert!(message.is_none());
        assert_eq!(process_state(&kernel, pid), ProcessState::Blocked);
        assert!(process_threads_blocked(&kernel, pid));
    }

    #[test]
    fn libc_receive_uses_blocking_receive_syscall() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread = first_thread(&kernel, pid);
        let mut out = Message::new(
            ProcessId::new(0),
            ProcessId::new(0),
            0,
            MessagePayload::empty(SecurityClass::Public),
        );

        let received =
            libc::receive_ipc_or_block(&mut kernel, pid, Some(thread), &mut out).unwrap();

        assert_eq!(received, None);
        assert_eq!(process_state(&kernel, pid), ProcessState::Blocked);
        assert!(process_threads_blocked(&kernel, pid));
    }

    #[test]
    fn security_errors_preserve_isolation_reason() {
        let mut kernel = boot_kernel();
        let init = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let user = kernel
            .spawn_child_process(init, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        let mut buffer = [0u8; 8];

        assert!(matches!(
            kernel.device_read(user, DeviceId::new(1), &mut buffer),
            Err(KernelError::SecurityViolation(
                IsolationError::CapabilityMissing
            ))
        ));

        assert!(matches!(
            kernel.send_message(
                user,
                ProcessId::new(999),
                MessagePayload::empty(SecurityClass::Public)
            ),
            Err(KernelError::SecurityViolation(IsolationError::UnknownTask))
        ));
    }

    #[test]
    fn service_registry_routes_ipc_and_gates_raw_device_access() {
        let mut kernel = boot_kernel();
        let l2 = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let displayd = kernel
            .spawn_child_process(
                l2,
                0,
                ProcessPriority::High,
                Credentials::new(
                    SecurityLabel::internal(),
                    CapabilitySet::ipc_io(),
                    IsolationLevel::Process,
                ),
            )
            .unwrap();
        let user = kernel
            .spawn_child_process(l2, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();

        kernel
            .register_service(l2, RegistryServiceId::Displayd, displayd)
            .unwrap();

        let payload = MessagePayload::from_slice(SecurityClass::Public, b"draw");
        kernel
            .send_service_message(user, RegistryServiceId::Displayd, payload)
            .unwrap();

        let message = kernel.receive_message(displayd).unwrap();
        assert_eq!(message.sender, user);
        assert_eq!(message.receiver, displayd);
        assert_eq!(&message.payload.data[..message.payload.length], b"draw");

        let mut buffer = [0u8; 64];
        assert!(matches!(
            kernel.device_read(displayd, DeviceId::new(5), &mut buffer),
            Err(KernelError::SecurityViolation(
                IsolationError::PolicyViolation
            ))
        ));

        kernel
            .claim_service_device(displayd, RegistryServiceId::Displayd, DeviceId::new(5))
            .unwrap();
        assert!(kernel
            .device_read(displayd, DeviceId::new(5), &mut buffer)
            .is_ok());
    }

    #[test]
    fn kernel_exit_reports_without_registry_policy_cleanup() {
        let mut kernel = boot_kernel();
        let l2 = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let networkd = kernel
            .spawn_child_process(
                l2,
                0,
                ProcessPriority::High,
                Credentials::new(
                    SecurityLabel::internal(),
                    CapabilitySet::ipc_io(),
                    IsolationLevel::Process,
                ),
            )
            .unwrap();

        kernel
            .register_service(l2, RegistryServiceId::Networkd, networkd)
            .unwrap();
        kernel
            .claim_service_device(networkd, RegistryServiceId::Networkd, DeviceId::new(6))
            .unwrap();

        let exit = kernel
            .exit_process(networkd, ExitStatus::exited(0))
            .unwrap();

        assert_eq!(exit.pid, networkd);
        assert_eq!(exit.status.raw(), ExitStatus::exited(0).raw());
        assert_eq!(
            kernel.service_owner(RegistryServiceId::Networkd),
            Some(networkd)
        );
        assert!(matches!(
            kernel.device_write(networkd, DeviceId::new(6), b"ping"),
            Err(KernelError::SecurityViolation(IsolationError::UnknownTask))
        ));
    }

    #[test]
    fn syscall_error_encoding_maps_structured_security_reasons() {
        assert_eq!(
            encode_syscall_error(KernelError::SecurityViolation(
                IsolationError::CapabilityMissing
            )),
            MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::PermissionDenied.raw()
        );
        assert_eq!(
            encode_syscall_error(KernelError::SecurityViolation(IsolationError::UnknownTask)),
            MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::NoSuchProcess.raw()
        );
        assert_eq!(
            encode_syscall_error(KernelError::MessageQueueFull),
            MIRAGE_SYSCALL_ERROR_BIT | SyscallErrorCode::QueueFull.raw()
        );
    }

    #[test]
    fn single_thread_exit_reclaims_mtss_slot_and_notifies_joiner() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let main = first_thread(&kernel, pid);
        for _ in 0..270 {
            let worker = kernel.clone_thread(CloneTaskRequest::legacy_thread(
                pid, Some(main), 0, ProcessPriority::Normal)).unwrap();
            let mut completed = 0u32;
            let ctx = SyscallContext::new(pid, Some(worker),
                [0, &mut completed as *mut u32 as u64, 0, 0, 0, 0]);
            assert_eq!(kernel.handle_syscall(SyscallNumber::Gettid.raw(), ctx).unwrap(), worker.raw());
            kernel.handle_syscall(SyscallNumber::ThreadExit.raw(), ctx).unwrap();
            assert_eq!(completed, 1);
            assert!(kernel.locate_thread(worker).is_err());
            assert!(kernel.locate_thread(main).is_ok());
            assert_eq!(kernel.process_table[kernel.locate_process(pid).unwrap()].unwrap().thread_count, 1);
            assert_ne!(process_state(&kernel, pid), ProcessState::Zombie);
        }
    }

    #[test]
    fn nanosleep_blocks_until_kernel_time_deadline() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread = first_thread(&kernel, pid);
        let req = MirageTimespec {
            tv_sec: 0,
            tv_nsec: 1,
        };

        kernel
            .handle_syscall(
                SyscallNumber::Nanosleep.raw(),
                SyscallContext::new(
                    pid,
                    Some(thread),
                    [&req as *const MirageTimespec as u64, 0, 0, 0, 0, 0],
                ),
            )
            .unwrap();

        assert_eq!(process_state(&kernel, pid), ProcessState::Blocked);
        assert!(process_threads_blocked(&kernel, pid));

        kernel.tick();

        assert_eq!(process_state(&kernel, pid), ProcessState::Ready);
        assert_eq!(
            kernel.thread_table[kernel.locate_thread(thread).unwrap()]
                .unwrap()
                .state,
            ThreadState::Ready
        );
    }

    #[test]
    fn tls_syscalls_record_fs_and_gs_bases() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread = first_thread(&kernel, pid);
        let mut out = 0u64;

        kernel
            .handle_syscall(
                SyscallNumber::SetThreadArea.raw(),
                SyscallContext::new(pid, Some(thread), [0x7000, 0, 0, 0, 0, 0]),
            )
            .unwrap();
        assert_eq!(kernel.thread_context(thread).unwrap().fs_base, 0x7000);

        kernel
            .handle_syscall(
                SyscallNumber::ArchPrctl.raw(),
                SyscallContext::new(pid, Some(thread), [ARCH_SET_FS, 0x8000, 0, 0, 0, 0]),
            )
            .unwrap();
        kernel
            .handle_syscall(
                SyscallNumber::ArchPrctl.raw(),
                SyscallContext::new(
                    pid,
                    Some(thread),
                    [ARCH_GET_FS, &mut out as *mut u64 as u64, 0, 0, 0, 0],
                ),
            )
            .unwrap();
        assert_eq!(out, 0x8000);

        kernel
            .handle_syscall(
                SyscallNumber::ArchPrctl.raw(),
                SyscallContext::new(pid, Some(thread), [ARCH_SET_GS, 0x9000, 0, 0, 0, 0]),
            )
            .unwrap();
        kernel
            .handle_syscall(
                SyscallNumber::ArchPrctl.raw(),
                SyscallContext::new(
                    pid,
                    Some(thread),
                    [ARCH_GET_GS, &mut out as *mut u64 as u64, 0, 0, 0, 0],
                ),
            )
            .unwrap();
        assert_eq!(out, 0x9000);
    }

    #[cfg(feature="qfs-mtss-workers")]
    #[test]
    fn storage_wait_admission_and_signal_cancellation() {
        let mut kernel=boot_kernel();
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread=first_thread(&kernel,pid);
        use_in_memory_qfs(&mut kernel);
        create_root_file(&mut kernel,"storage-wait",crate::kernel::fs::Permissions::read_write(),b"data");
        let path=b"/storage-wait\0";
        let fd=kernel.handle_syscall(SyscallNumber::OpenAt.raw(),
            SyscallContext::new(pid,Some(thread),[AT_FDCWD as u64,path.as_ptr() as u64,0,0,0,0])).unwrap();
        let mut data=[0u8;4];
        assert!(kernel.defer_storage_read(SyscallContext::new(pid,Some(thread),
            [fd,data.as_mut_ptr() as u64,4,0,0,0])).unwrap());
        let index=kernel.locate_thread(thread).unwrap();
        assert_eq!(kernel.thread_table[index].as_ref().unwrap().state,ThreadState::Blocked);
        assert_eq!(kernel.thread_table[index].as_ref().unwrap().storage_wait.unwrap().bytes,4);
        kernel.queue_signal(pid,10).unwrap();
        let t=kernel.thread_table[index].as_ref().unwrap();
        assert!(t.storage_wait.is_none());
        assert_eq!(t.state,ThreadState::Ready);
        assert_eq!(t.context.rax,encode_syscall_error(KernelError::Interrupted));
    }

    #[test]
    fn futex_wait_blocks_and_wake_requeues_thread() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread = first_thread(&kernel, pid);
        let word = 7i32;

        kernel
            .handle_syscall(
                SyscallNumber::Futex.raw(),
                SyscallContext::new(
                    pid,
                    Some(thread),
                    [&word as *const i32 as u64, FUTEX_WAIT, 7, 0, 0, 0],
                ),
            )
            .unwrap();
        assert_eq!(process_state(&kernel, pid), ProcessState::Blocked);
        assert_eq!(
            kernel.thread_table[kernel.locate_thread(thread).unwrap()]
                .unwrap()
                .state,
            ThreadState::Blocked
        );

        let woken = kernel
            .handle_syscall(
                SyscallNumber::Futex.raw(),
                SyscallContext::new(
                    pid,
                    None,
                    [&word as *const i32 as u64, FUTEX_WAKE, 1, 0, 0, 0],
                ),
            )
            .unwrap();

        assert_eq!(woken, 1);
        assert_eq!(process_state(&kernel, pid), ProcessState::Ready);
        assert_eq!(
            kernel.thread_table[kernel.locate_thread(thread).unwrap()]
                .unwrap()
                .state,
            ThreadState::Ready
        );
    }

    #[test]
    fn futex_wait_timeout_wakes_on_tick_with_timed_out_result() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let thread = first_thread(&kernel, pid);
        let word = 3i32;
        let timeout = MirageTimespec {
            tv_sec: 0,
            tv_nsec: 1,
        };

        kernel
            .handle_syscall(
                SyscallNumber::Futex.raw(),
                SyscallContext::new(
                    pid,
                    Some(thread),
                    [
                        &word as *const i32 as u64,
                        FUTEX_WAIT,
                        3,
                        &timeout as *const MirageTimespec as u64,
                        0,
                        0,
                    ],
                ),
            )
            .unwrap();

        kernel.tick();

        let context = kernel.thread_context(thread).unwrap();
        assert_eq!(process_state(&kernel, pid), ProcessState::Ready);
        assert_eq!(context.rax, encode_syscall_error(KernelError::TimedOut));
    }

    #[test]
    fn nanosleep_rejects_malformed_timespec() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let req = MirageTimespec {
            tv_sec: 0,
            tv_nsec: 1_000_000_000,
        };

        assert!(matches!(
            kernel.handle_syscall(
                SyscallNumber::Nanosleep.raw(),
                SyscallContext::new(
                    pid,
                    None,
                    [&req as *const MirageTimespec as u64, 0, 0, 0, 0, 0,],
                ),
            ),
            Err(KernelError::InvalidArgument)
        ));
        assert_eq!(process_state(&kernel, pid), ProcessState::Ready);
    }

    #[test]
    fn sigsuspend_blocks_and_unmasked_signal_wakes_waiter() {
        let mut kernel=boot_kernel();
        let pid=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let tid=kernel.first_thread_for_process(pid).unwrap();
        let ti=kernel.locate_thread(tid).unwrap();
        let pi=kernel.locate_process(pid).unwrap();
        let mut original=SignalMask::EMPTY;
        original.insert(10);
        kernel.thread_table[ti].as_mut().unwrap().signal_mask=original;
        let mut temporary=SignalMask::EMPTY;
        temporary.insert(12);
        temporary.insert(9);
        let ctx=SyscallContext::new(pid,Some(tid),[&temporary as *const SignalMask as u64,0,0,0,0,0]);
        assert!(matches!(kernel.handle_syscall(SyscallNumber::RtSigsuspend.raw(),ctx),Err(KernelError::Interrupted)));
        let t=kernel.thread_table[ti].unwrap();
        assert_eq!(t.suspend_mask,Some(original));
        assert!(t.signal_mask.contains(12));
        assert!(!t.signal_mask.contains(9));
        assert_eq!(t.state,ThreadState::Blocked);
        kernel.queue_signal(pid,12).unwrap();
        assert_eq!(kernel.thread_table[ti].unwrap().state,ThreadState::Blocked);
        kernel.queue_signal(pid,10).unwrap();
        assert_eq!(kernel.thread_table[ti].unwrap().state,ThreadState::Ready);
        // Simulate another eligible thread consuming that process signal.
        let mask=kernel.thread_table[ti].unwrap().signal_mask;
        assert_eq!(kernel.process_table[pi].as_mut().unwrap().take_deliverable_signal(mask),Some(10));
        kernel.deliver_signal_checkpoint(pid,tid).unwrap();
        assert_eq!(kernel.thread_table[ti].unwrap().state,ThreadState::Blocked);
        assert_eq!(kernel.thread_table[ti].unwrap().suspend_mask,Some(original));
    }

    #[test]
    fn times_reports_user_and_reaped_child_ticks() {
        let mut kernel=boot_kernel();
        let parent=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let child=kernel.spawn_child_process(parent,0,ProcessPriority::Normal,Credentials::user()).unwrap();
        let pi=kernel.locate_process(parent).unwrap();
        let ci=kernel.locate_process(child).unwrap();
        kernel.process_table[pi].as_mut().unwrap().user_time_ns=25_000_000;
        kernel.process_table[ci].as_mut().unwrap().user_time_ns=40_000_000;
        kernel.process_table[ci].as_mut().unwrap().waited_user_time_ns=10_000_000;
        let mut values=[-1i64;4];
        let call=SyscallContext::new(parent,None,[values.as_mut_ptr() as u64,0,0,0,0,0]);
        kernel.handle_syscall(SyscallNumber::Times.raw(),call).unwrap();
        assert_eq!(values,[2,0,0,0]);
        kernel.exit_process(child,ExitStatus::exited(23)).unwrap();
        assert_eq!(kernel.wait_for_child(parent,None,child.raw() as i64,0,0).unwrap(),child.raw());
        kernel.handle_syscall(SyscallNumber::Times.raw(),SyscallContext::new(parent,None,[values.as_mut_ptr() as u64,0,0,0,0,0])).unwrap();
        assert_eq!(values,[2,0,5,0]);
    }

    #[test]
    fn process_timers_are_owned_and_reject_bad_ids() {
        let mut kernel = boot_kernel();
        let owner = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let other = kernel
            .spawn_child_process(owner, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        let mut timer_id = 0u64;

        kernel
            .handle_syscall(
                SyscallNumber::TimerCreate.raw(),
                SyscallContext::new(
                    owner,
                    None,
                    [0, 0, &mut timer_id as *mut u64 as u64, 0, 0, 0],
                ),
            )
            .unwrap();
        assert_ne!(timer_id, 0);

        assert!(matches!(
            kernel.handle_syscall(
                SyscallNumber::TimerGettime.raw(),
                SyscallContext::new(
                    other,
                    None,
                    [
                        timer_id,
                        &mut MirageItimerspec {
                            it_interval: MirageTimespec {
                                tv_sec: 0,
                                tv_nsec: 0
                            },
                            it_value: MirageTimespec {
                                tv_sec: 0,
                                tv_nsec: 0
                            },
                        } as *mut MirageItimerspec as u64,
                        0,
                        0,
                        0,
                        0
                    ]
                ),
            ),
            Err(KernelError::InvalidArgument)
        ));
    }

    #[test]
    fn timer_settime_arms_gettime_and_delete() {
        let mut kernel = boot_kernel();
        let owner = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let mut timer_id = 0u64;
        let new_value = MirageItimerspec {
            it_interval: MirageTimespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: MirageTimespec {
                tv_sec: 0,
                tv_nsec: 1,
            },
        };
        let mut current = MirageItimerspec {
            it_interval: MirageTimespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
            it_value: MirageTimespec {
                tv_sec: 0,
                tv_nsec: 0,
            },
        };

        kernel
            .handle_syscall(
                SyscallNumber::TimerCreate.raw(),
                SyscallContext::new(
                    owner,
                    None,
                    [0, 0, &mut timer_id as *mut u64 as u64, 0, 0, 0],
                ),
            )
            .unwrap();
        kernel
            .handle_syscall(
                SyscallNumber::TimerSettime.raw(),
                SyscallContext::new(
                    owner,
                    None,
                    [
                        timer_id,
                        0,
                        &new_value as *const MirageItimerspec as u64,
                        0,
                        0,
                        0,
                    ],
                ),
            )
            .unwrap();
        kernel
            .handle_syscall(
                SyscallNumber::TimerGettime.raw(),
                SyscallContext::new(
                    owner,
                    None,
                    [
                        timer_id,
                        &mut current as *mut MirageItimerspec as u64,
                        0,
                        0,
                        0,
                        0,
                    ],
                ),
            )
            .unwrap();
        assert!(current.it_value.tv_sec > 0 || current.it_value.tv_nsec > 0);

        kernel
            .handle_syscall(
                SyscallNumber::TimerDelete.raw(),
                SyscallContext::new(owner, None, [timer_id, 0, 0, 0, 0, 0]),
            )
            .unwrap();
        assert!(matches!(
            kernel.handle_syscall(
                SyscallNumber::TimerDelete.raw(),
                SyscallContext::new(owner, None, [timer_id, 0, 0, 0, 0, 0]),
            ),
            Err(KernelError::InvalidArgument)
        ));
    }

    #[test]
    fn failed_process_clone_does_not_leak_inherited_descriptions() {
        let mut kernel=boot_kernel();
        let parent=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let index=kernel.locate_process(parent).unwrap();
        assert_eq!(kernel.process_table[index].unwrap().address_space_root,0);
        let description=kernel.fd_description(parent,1).unwrap();
        let baseline=kernel.open_files.ref_count(description).unwrap();
        // Non-thread CLONE_VM requires a real shared address space; the
        // host-test process has none. Every failed admission must unwind.
        for _ in 0..128 {
            let request=exec::CloneTaskRequest::new(parent,None,0x400000,ProcessPriority::Normal,None,None,exec::CLONE_VM);
            assert!(matches!(kernel.clone_thread(request),Err(KernelError::AllocationFailed)));
            assert_eq!(kernel.open_files.ref_count(description).unwrap(),baseline);
        }
    }

    #[test]
    fn chroot_confines_paths_cwd_dirfds_and_inherited_process_roots() {
        let mut kernel=boot_kernel();
        use_in_memory_qfs(&mut kernel);
        let root=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let cred=FsCredentials::kernel();
        for path in ["/jail","/jail/work","/jail-other"] {
            kernel.root_fs.mkdir(Path::new(path).unwrap(),fs::Permissions::new(0o755,0,0),cred).unwrap();
        }
        let open_dir=|k:&mut Kernel<16,4>,path:&[u8]| {
            k.handle_syscall(SyscallNumber::OpenAt.raw(),SyscallContext::new(root,None,
                [AT_FDCWD as u64,path.as_ptr() as u64,(fs::O_RDONLY|fs::O_DIRECTORY) as u64,0,0,0])).unwrap()
        };
        let outside=open_dir(&mut kernel,b"/jail-other\0");
        let inside=open_dir(&mut kernel,b"/jail/work\0");
        let mut cwd=[0u8;128];
        let getcwd=|k:&mut Kernel<16,4>,buf:&mut [u8]| {
            k.handle_syscall(SyscallNumber::Getcwd.raw(),SyscallContext::new(root,None,
                [buf.as_mut_ptr() as u64,buf.len() as u64,0,0,0,0])).unwrap()
        };
        let newroot=b"/jail\0";
        kernel.handle_syscall(SyscallNumber::Chroot.raw(),SyscallContext::new(root,None,
            [newroot.as_ptr() as u64,0,0,0,0,0])).unwrap();
        getcwd(&mut kernel,&mut cwd);
        assert_eq!(&cwd[..2],b"/\0");
        for input in ["/","/../../..","../../../","/work/../.."] {
            assert_eq!(kernel.resolve_path_str(root,AT_FDCWD as u64,input).unwrap().as_str(),"/jail");
        }
        assert_eq!(kernel.resolve_path_str(root,inside,"../../usr").unwrap().as_str(),"/jail/usr");
        assert!(matches!(kernel.resolve_path_str(root,outside,"."),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Fchdir.raw(),
            SyscallContext::new(root,None,[outside,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        kernel.handle_syscall(SyscallNumber::Fchdir.raw(),SyscallContext::new(root,None,[inside,0,0,0,0,0])).unwrap();
        getcwd(&mut kernel,&mut cwd);
        assert_eq!(&cwd[..6],b"/work\0");
        let child=kernel.spawn_child_process(root,0,ProcessPriority::Normal,Credentials::user()).unwrap();
        assert_eq!(kernel.resolve_path_str(child,AT_FDCWD as u64,"/").unwrap().as_str(),"/jail");
        let slash=b"/\0";
        assert!(matches!(kernel.handle_syscall(SyscallNumber::Chroot.raw(),SyscallContext::new(child,None,
            [slash.as_ptr() as u64,0,0,0,0,0])),Err(KernelError::Filesystem(VfsError::PermissionDenied))));
        // A trusted process can move a directory, but a stale jailed
        // root must then fail closed instead of following a replacement.
        kernel.root_fs.rename(Path::new("/jail").unwrap(),Path::new("/moved").unwrap(),cred).unwrap();
        kernel.root_fs.mkdir(Path::new("/jail").unwrap(),fs::Permissions::new(0o755,0,0),cred).unwrap();
        assert!(matches!(kernel.resolve_path_str(root,AT_FDCWD as u64,"/"),Err(KernelError::Filesystem(VfsError::NotFound))));
    }

    #[test]
    fn process_file_tables_share_inherited_open_descriptions() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let path = b"/fdshare\0";
        let fd = kernel
            .handle_syscall(
                SyscallNumber::OpenAt.raw(),
                SyscallContext::new(
                    parent,
                    None,
                    [
                        AT_FDCWD as u64,
                        path.as_ptr() as u64,
                        (crate::kernel::fs::O_RDWR
                            | crate::kernel::fs::O_CREAT
                            | crate::kernel::fs::O_CLOEXEC) as u64,
                        0,
                        0,
                        0,
                    ],
                ),
            )
            .unwrap() as usize;
        let description = kernel.fd_description(parent, fd).unwrap();
        assert_eq!(kernel.open_files.ref_count(description).unwrap(), 1);
        assert!(kernel
            .process_files(parent)
            .unwrap()
            .get(fd)
            .unwrap()
            .close_on_exec());

        let child = kernel
            .spawn_child_process(parent, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        assert_eq!(kernel.fd_description(child, fd).unwrap(), description);
        assert_eq!(kernel.open_files.ref_count(description).unwrap(), 2);

        kernel
            .handle_syscall(
                SyscallNumber::Close.raw(),
                SyscallContext::new(parent, None, [fd as u64, 0, 0, 0, 0, 0]),
            )
            .unwrap();
        assert_eq!(kernel.open_files.ref_count(description).unwrap(), 1);

        kernel.terminate_process(child);
        assert!(matches!(
            kernel.open_files.ref_count(description),
            Err(FileTableError::InvalidDescriptor)
        ));
    }

    #[test]
    fn syscall_spawn_spider_rsd_records_parent_and_runnable_mtss() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let path = b"/spider-rt/sbin/spider-rsd\0";
        let child = kernel
            .handle_syscall(
                SyscallNumber::Spawn.raw(),
                SyscallContext::new(
                    parent,
                    None,
                    [path.as_ptr() as u64, (path.len() - 1) as u64, 0, 0, 0, 0],
                ),
            )
            .unwrap();
        let child_pid = ProcessId::new(child);
        let child_index = kernel.locate_process(child_pid).unwrap();
        let child_pcb = kernel.process_table[child_index].unwrap();
        assert_eq!(child_pcb.parent, Some(parent));
        assert_eq!(child_pcb.state, ProcessState::Ready);
        assert!(child_pcb.address_space_root != 0);

        let mut saw_child = false;
        let mut attempts = 0;
        while attempts < 4 {
            if let Some(record) = kernel.kernel_schedule_next() {
                saw_child |= record.process == child_pid;
            }
            attempts += 1;
        }
        assert!(saw_child);
    }

    #[test]
    fn bash_console_session_authorizes_foreground_children_not_dispatcher() {
        let mut kernel=boot_kernel();
        let dispatcher=kernel.spawn_initial_process(Credentials::system()).unwrap();
        let shell=kernel.spawn_child_process(dispatcher,0,ProcessPriority::Normal,Credentials::system()).unwrap();
        kernel.establish_bash_console_session(shell).unwrap();
        kernel.terminal_owner=Some(shell);
        let child=kernel.spawn_child_process(shell,0,ProcessPriority::Normal,Credentials::system()).unwrap();
        let pcb=kernel.process_table[kernel.locate_process(child).unwrap()].unwrap();
        assert_eq!(pcb.session,SessionId::new(shell.raw()));
        assert_eq!(pcb.process_group,ProcessGroupId::new(shell.raw()));
        assert!(kernel.terminal_can_read(shell));
        assert!(kernel.terminal_can_read(child));
        assert!(!kernel.terminal_can_read(dispatcher));

        // The no-job-control shell's child can change console settings.
        // stdout is already a console descriptor in this test harness.
        let mut mode=tty_line::Termios::raw();
        mode.lflag=tty_line::ICANON|tty_line::ECHO;
        mode.iflag=tty_line::ICRNL;
        let args=[1,0x5402,&mode as *const _ as u64,0,0,0];
        assert_eq!(kernel.syscall_ioctl(SyscallContext::new(child,None,args)).unwrap(),0);
        assert_eq!(kernel.terminal_line.settings,mode);
        assert!(kernel.syscall_ioctl(SyscallContext::new(dispatcher,None,args)).is_err());

        // A separate job in the same session is not automatically foreground.
        let i=kernel.locate_process(child).unwrap();
        kernel.process_table[i].as_mut().unwrap().set_process_group(ProcessGroupId::new(child.raw()));
        assert!(!kernel.terminal_can_read(child));
    }

    #[test]
    fn syscall_spawn_resolves_m1_terminal_via_root_vfs() {
        let mut kernel = boot_kernel();
        let parent = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let path = b"/usr/bin/m1-terminal\0";
        let child = kernel
            .handle_syscall(
                SyscallNumber::Spawn.raw(),
                SyscallContext::new(
                    parent,
                    None,
                    [path.as_ptr() as u64, (path.len() - 1) as u64, 0, 0, 0, 0],
                ),
            )
            .unwrap();
        assert_eq!(
            kernel.process_table[kernel.locate_process(ProcessId::new(child)).unwrap()]
                .unwrap()
                .parent,
            Some(parent)
        );
    }

    #[test]
    fn memory_syscalls_are_process_owned() {
        let mut kernel = boot_kernel();
        let owner = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let other = kernel
            .spawn_child_process(owner, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        let ptr = libc::malloc(&mut kernel, owner, None, 64).unwrap();

        assert!(matches!(
            libc::free(&mut kernel, other, None, ptr),
            Err(KernelError::InvalidArgument)
        ));
        assert!(libc::free(&mut kernel, owner, None, ptr).is_ok());
    }

    #[test]
    fn mmap_rejects_writable_executable_mapping() {
        let mut kernel = boot_kernel();
        let pid = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let protection = MemoryProtection::from_bits(PROT_READ | PROT_WRITE | PROT_EXECUTE);

        assert!(matches!(
            libc::mmap(&mut kernel, pid, None, 4096, protection),
            Err(KernelError::SecurityViolation(_))
        ));
    }

    #[test]
    fn mmap_rejects_executable_mapping_for_unprivileged_process() {
        let mut kernel = boot_kernel();
        let init = kernel.spawn_initial_process(Credentials::system()).unwrap();
        let user = kernel
            .spawn_child_process(init, 0, ProcessPriority::Normal, Credentials::user())
            .unwrap();
        let protection = MemoryProtection::from_bits(PROT_READ | PROT_EXECUTE);

        assert!(matches!(
            libc::mmap(&mut kernel, user, None, 4096, protection),
            Err(KernelError::SecurityViolation(_))
        ));
    }
}

fn decode_child_wait_selector(selector: i64, parent_pgid: ProcessGroupId) -> ChildWaitSelector {
    if selector == -1 {
        ChildWaitSelector::Any
    } else if selector == 0 {
        ChildWaitSelector::ProcessGroup(parent_pgid)
    } else if selector > 0 {
        ChildWaitSelector::Pid(ProcessId::new(selector as u64))
    } else {
        ChildWaitSelector::ProcessGroup(ProcessGroupId::new((-selector) as u64))
    }
}

fn push_user_u64(
    kernel_base: *mut u8,
    user_base: u64,
    sp: &mut u64,
    value: u64,
) -> Result<(), crate::kernel::userspace::LoadError> {
    *sp = sp
        .checked_sub(core::mem::size_of::<u64>() as u64)
        .ok_or(crate::kernel::userspace::LoadError::StackBuildFailed)?;
    let offset = sp
        .checked_sub(user_base)
        .ok_or(crate::kernel::userspace::LoadError::StackBuildFailed)? as usize;
    unsafe {
        core::ptr::copy_nonoverlapping(
            value.to_le_bytes().as_ptr(),
            kernel_base.add(offset),
            core::mem::size_of::<u64>(),
        );
    }
    Ok(())
}

fn map_mtss_error(error: MtssError) -> KernelError {
    match error {
        MtssError::RunQueueFull => KernelError::SchedulerFull,
        MtssError::EmptyRunQueue => KernelError::UnknownThread,
        MtssError::InvalidTask => KernelError::UnknownProcess,
        MtssError::InvalidThread => KernelError::UnknownThread,
        MtssError::TaskTableFull => KernelError::ProcessTableFull,
        MtssError::ThreadTableFull => KernelError::ThreadTableFull,
        MtssError::InvalidTaskTransition { .. }
        | MtssError::InvalidThreadTransition { .. }
        | MtssError::InvalidProcessTransition { .. }
        | MtssError::AlreadyCurrent => KernelError::InvalidArgument,
        MtssError::ProcessRecordFull => KernelError::ProcessTableFull,
        MtssError::BackendUnavailable => KernelError::DeviceFault(DriverError::Unsupported),
        MtssError::CapabilityDenied => {
            KernelError::SecurityViolation(IsolationError::CapabilityMissing)
        }
    }
}

fn map_core_mtss_error(error: CoreMtssError) -> KernelError {
    match error {
        CoreMtssError::TaskTableFull => KernelError::ProcessTableFull,
        CoreMtssError::ThreadTableFull => KernelError::ThreadTableFull,
        CoreMtssError::ReadyQueueFull => KernelError::SchedulerFull,
        CoreMtssError::InvalidAddressSpace
        | CoreMtssError::InvalidEntry
        | CoreMtssError::InvalidStack => KernelError::InvalidArgument,
        CoreMtssError::UnknownTask => KernelError::UnknownProcess,
        CoreMtssError::UnknownThread | CoreMtssError::ReadyQueueEmpty => KernelError::UnknownThread,
    }
}

#[cfg(test)]
mod wait_slot_tests{
    use super::*;
    #[test]
    fn wait_index_coalesces_and_reuses_slots(){
        let mut slots=WaitSlots::new();
        slots.insert(0);slots.insert(0);slots.insert(MAX_THREADS-1);
        assert_eq!(slots.count(),2);
        let mut snapshot=slots;
        assert_eq!(snapshot.pop_first(),Some(0));
        assert_eq!(snapshot.pop_first(),Some(MAX_THREADS-1));
        assert_eq!(snapshot.pop_first(),None);
        assert_eq!(slots.count(),2);
        slots.remove(0);slots.insert(0);
        assert_eq!(slots.pop_first(),Some(0));
        assert_eq!(slots.pop_first(),Some(MAX_THREADS-1));
    }
}
