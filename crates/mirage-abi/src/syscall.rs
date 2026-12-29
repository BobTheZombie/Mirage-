//! Stable syscall ABI shared by Mirage kernel entry and userspace wrappers.
//!
//! # Calling convention
//!
//! On x86_64, userspace places the syscall number in `rax` and up to six
//! integer/pointer arguments in `rdi`, `rsi`, `rdx`, `r10`, `r8`, and `r9`,
//! then executes `syscall`. The kernel returns an `isize`-sized value in
//! `rax`. Non-negative values are successful results. Negative values at the
//! userspace wrapper boundary are libc-style `-errno` values. Kernel trap
//! handlers may also use [`MIRAGE_SYSCALL_ERROR_BIT`] in an internal raw `u64`
//! return to distinguish encoded [`SyscallErrorCode`] values before wrappers
//! translate them.
//!
//! Syscall numbers are append-only ABI. Existing assignments must never be
//! reused for a different operation. Mirage intentionally keeps Linux-like
//! aliases for selected POSIX-facing calls (`openat`, `wait4`, `execve`) while
//! routing policy through Mirage supervisor/capability mechanisms.

pub const SYSCALL_MAX_ARGS: usize = 6;

/// Fixed descriptor slots per process in the current kernel configuration.
/// Shared with the C SDK's RLIMIT_NOFILE and getdtablesize implementations.
pub const MIRAGE_OPEN_MAX: usize = 64;

/// Base userspace VM page size for the x86_64 Mirage ABI.
pub const MIRAGE_PAGE_SIZE: usize = 4096;

/// Maximum number of non-null argv entries accepted by native execve.
pub const MIRAGE_MAX_EXEC_ARGS: usize = 64;

/// Maximum hostname bytes, not including the terminating NUL.
pub const MIRAGE_HOST_NAME_MAX: usize = 64;

/// High bit set on a trap return value means the low bits carry a
/// [`SyscallErrorCode`] instead of a successful result.
pub const MIRAGE_SYSCALL_ERROR_BIT: u64 = 1 << 63;

/// Stable syscall error numbers exposed in encoded trap results.
///
/// Libc-style wrappers translate these to negative errno values at the C ABI:
/// capability-missing and policy-denied security failures become `EACCES`,
/// unknown tasks/processes become `ESRCH`, and full IPC queues become
/// `ENOBUFS` so callers can distinguish back-pressure from invalid input.
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyscallErrorCode {
    ProcessTableFull = 1,
    SchedulerFull = 2,
    NoSuchProcess = 3,
    NoSuchThread = 4,
    ThreadTableFull = 5,
    QueueFull = 6,
    QueueEmpty = 7,
    PermissionDenied = 8,
    IsolationFault = 9,
    NoSuchDevice = 10,
    DeviceFault = 11,
    InvalidSyscall = 12,
    InvalidArgument = 13,
    BadAddress = 14,
    OutOfMemory = 15,
    FileNotFound = 16,
    BadFileDescriptor = 17,
    NotDirectory = 18,
    IsDirectory = 19,
    AlreadyExists = 20,
    ReadOnlyFilesystem = 21,
    NoSpace = 22,
    FilesystemBusy = 23,
    CrossDevice = 24,
    TooManyLinks = 25,
    UnsupportedFilesystem = 26,
    NameTooLong = 27,
    TimedOut = 28,
    BrokenPipe = 29,
    Interrupted = 30,
}

impl SyscallErrorCode {
    pub const fn raw(self) -> u64 {
        self as u64
    }

    pub const fn linux_errno(self) -> i32 {
        match self {
            Self::ProcessTableFull | Self::SchedulerFull | Self::ThreadTableFull => MIRAGE_EAGAIN,
            Self::NoSuchProcess | Self::NoSuchThread => MIRAGE_ESRCH,
            Self::QueueFull => MIRAGE_ENOBUFS,
            Self::QueueEmpty => MIRAGE_EAGAIN,
            Self::PermissionDenied | Self::IsolationFault => MIRAGE_EACCES,
            Self::NoSuchDevice => MIRAGE_ENODEV,
            Self::DeviceFault => MIRAGE_EIO,
            Self::InvalidSyscall => MIRAGE_ENOSYS,
            Self::InvalidArgument => MIRAGE_EINVAL,
            Self::BadAddress => MIRAGE_EFAULT,
            Self::OutOfMemory => MIRAGE_ENOMEM,
            Self::FileNotFound => MIRAGE_ENOENT,
            Self::BadFileDescriptor => MIRAGE_EBADF,
            Self::NotDirectory => MIRAGE_ENOTDIR,
            Self::IsDirectory => MIRAGE_EISDIR,
            Self::AlreadyExists => MIRAGE_EEXIST,
            Self::ReadOnlyFilesystem => MIRAGE_EROFS,
            Self::NoSpace => MIRAGE_ENOSPC,
            Self::FilesystemBusy => MIRAGE_EBUSY,
            Self::CrossDevice => MIRAGE_EXDEV,
            Self::TooManyLinks => MIRAGE_EMLINK,
            Self::UnsupportedFilesystem => MIRAGE_ENOTSUP,
            Self::NameTooLong => MIRAGE_ENAMETOOLONG,
            Self::TimedOut => MIRAGE_ETIMEDOUT,
            Self::BrokenPipe => MIRAGE_EPIPE,
            Self::Interrupted => MIRAGE_EINTR,
        }
    }
}

// Minimal errno values used by the exported C-facing libc shims.  They match
// the Linux errno assignments for the Unix-like errors Mirage currently emits.
pub const MIRAGE_EPERM: i32 = 1;
pub const MIRAGE_ENOENT: i32 = 2;
pub const MIRAGE_ESRCH: i32 = 3;
pub const MIRAGE_EINTR: i32 = 4;
pub const MIRAGE_EIO: i32 = 5;
pub const MIRAGE_EBADF: i32 = 9;
pub const MIRAGE_EAGAIN: i32 = 11;
pub const MIRAGE_ENOMEM: i32 = 12;
pub const MIRAGE_EACCES: i32 = 13;
pub const MIRAGE_EFAULT: i32 = 14;
pub const MIRAGE_EBUSY: i32 = 16;
pub const MIRAGE_EEXIST: i32 = 17;
pub const MIRAGE_EXDEV: i32 = 18;
pub const MIRAGE_ENODEV: i32 = 19;
pub const MIRAGE_ENOTDIR: i32 = 20;
pub const MIRAGE_EISDIR: i32 = 21;
pub const MIRAGE_EINVAL: i32 = 22;
pub const MIRAGE_ENOSPC: i32 = 28;
pub const MIRAGE_EROFS: i32 = 30;
pub const MIRAGE_EMLINK: i32 = 31;
pub const MIRAGE_EPIPE: i32 = 32;
pub const MIRAGE_ENAMETOOLONG: i32 = 36;
pub const MIRAGE_ENOSYS: i32 = 38;
pub const MIRAGE_ENOTSUP: i32 = 95;
pub const MIRAGE_ENOBUFS: i32 = 105;
pub const MIRAGE_ETIMEDOUT: i32 = 110;

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyscallNumber {
    GetPid = 0,
    Spawn = 1,
    SendIpc = 2,
    ReceiveIpc = 3,
    BlockForIpc = 4,
    EnumerateDevices = 5,
    DeviceRead = 6,
    DeviceWrite = 7,
    Mmap = 8,
    Munmap = 9,
    Malloc = 10,
    Free = 11,
    ReceiveOrBlockIpc = 12,
    Realloc = 13,
    MallocAligned = 14,
    DeviceInfo = 15,
    OpenAt = 16,
    Close = 17,
    Read = 18,
    Write = 19,
    Pread64 = 20,
    Pwrite64 = 21,
    Lseek = 22,
    Statx = 23,
    NewFstatAt = 24,
    Getdents64 = 25,
    MkdirAt = 26,
    UnlinkAt = 27,
    RenameAt2 = 28,
    Ftruncate = 29,
    Fsync = 30,
    Mount = 31,
    Chdir = 32,
    Fchdir = 33,
    Getcwd = 34,
    Faccessat = 35,
    Fchmodat = 36,
    Fchownat = 37,
    Symlinkat = 38,
    Readlinkat = 39,
    Linkat = 40,

    // Service registry and service-routed IPC syscalls (41-59).
    RegisterService = 41,
    SendServiceIpc = 42,
    ClaimDevice = 43,
    ReleaseDevice = 44,

    // Process lifecycle syscalls (100-119).
    Fork = 100,
    Execve = 101,
    Exit = 102,
    Wait4 = 103,
    GetPpid = 104,
    SetPgid = 105,
    Setsid = 106,
    GetPgid = 107,

    // Credential syscalls (120-139).
    GetUid = 120,
    GetEuid = 121,
    SetUid = 122,
    GetGid = 123,
    SetGid = 124,
    GetGroups = 125,
    SetGroups = 126,

    // Signal syscalls (140-159).
    RtSigaction = 140,
    RtSigprocmask = 141,
    Kill = 142,
    RtSigreturn = 143,
    Siglongjmp = 144,
    Sigaltstack = 145,
    Sigdepth = 146,

    // Time syscalls (160-179).
    ClockGettime = 160,
    Nanosleep = 161,
    TimerCreate = 162,
    TimerSettime = 163,
    TimerGettime = 164,
    TimerDelete = 165,

    // Descriptor syscalls (180-199).
    Dup = 180,
    Dup2 = 181,
    Dup3 = 182,
    Fcntl = 183,
    Ioctl = 184,

    // Pipe/event syscalls (200-219).
    Pipe2 = 200,
    Poll = 201,
    Pselect = 202,
    Eventfd = 203,

    // Networking syscalls (220-239).
    Socket = 220,
    Bind = 221,
    Listen = 222,
    Accept = 223,
    Connect = 224,
    Sendmsg = 225,
    Recvmsg = 226,

    // Thread/TLS syscalls (240-259).
    Clone = 240,
    Futex = 241,
    SetThreadArea = 242,
    ArchPrctl = 243,
    Yield = 244,
    // User virtual mappings; separate from legacy kernel memory-service ABI.
    UserMap = 260,
    UserUnmap = 261,
    Statvfs = 262,
    Umask = 263,
    Fchown = 264,
    StatvfsTyped = 265,
    Uname = 266,
    Sethostname = 267,
    Gettid = 268,
    ThreadExit = 269,
    Utimensat = 270,
    Sync = 271,
    SchedSetaffinity = 272,
    SchedGetaffinity = 273,
    SchedGetcpu = 274,
    Times = 275,
    Alarm = 276,
    RtSigsuspend = 277,
    Fchmod = 278,
    KernelRestart = 279,
    Chroot = 280,
    ClockGetres = 281,
    GetRandom = 282,
    AmdPstatePolicy = 283,
    CpuFreqControl = 284,
    CpuIdlePolicy = 285,
    GraphicsControl = 286,
    InputControl = 287,
    AudioControl = 288,
}

impl SyscallNumber {
    pub const fn raw(self) -> u64 {
        self as u64
    }

    pub const fn from_raw(raw: u64) -> Option<Self> {
        match raw {
            0 => Some(Self::GetPid),
            1 => Some(Self::Spawn),
            2 => Some(Self::SendIpc),
            3 => Some(Self::ReceiveIpc),
            4 => Some(Self::BlockForIpc),
            5 => Some(Self::EnumerateDevices),
            6 => Some(Self::DeviceRead),
            7 => Some(Self::DeviceWrite),
            8 => Some(Self::Mmap),
            9 => Some(Self::Munmap),
            10 => Some(Self::Malloc),
            11 => Some(Self::Free),
            12 => Some(Self::ReceiveOrBlockIpc),
            13 => Some(Self::Realloc),
            14 => Some(Self::MallocAligned),
            15 => Some(Self::DeviceInfo),
            16 => Some(Self::OpenAt),
            17 => Some(Self::Close),
            18 => Some(Self::Read),
            19 => Some(Self::Write),
            20 => Some(Self::Pread64),
            21 => Some(Self::Pwrite64),
            22 => Some(Self::Lseek),
            23 => Some(Self::Statx),
            24 => Some(Self::NewFstatAt),
            25 => Some(Self::Getdents64),
            26 => Some(Self::MkdirAt),
            27 => Some(Self::UnlinkAt),
            28 => Some(Self::RenameAt2),
            29 => Some(Self::Ftruncate),
            30 => Some(Self::Fsync),
            31 => Some(Self::Mount),
            32 => Some(Self::Chdir),
            33 => Some(Self::Fchdir),
            34 => Some(Self::Getcwd),
            35 => Some(Self::Faccessat),
            36 => Some(Self::Fchmodat),
            37 => Some(Self::Fchownat),
            38 => Some(Self::Symlinkat),
            39 => Some(Self::Readlinkat),
            40 => Some(Self::Linkat),
            41 => Some(Self::RegisterService),
            42 => Some(Self::SendServiceIpc),
            43 => Some(Self::ClaimDevice),
            44 => Some(Self::ReleaseDevice),
            100 => Some(Self::Fork),
            101 => Some(Self::Execve),
            102 => Some(Self::Exit),
            103 => Some(Self::Wait4),
            104 => Some(Self::GetPpid),
            105 => Some(Self::SetPgid),
            106 => Some(Self::Setsid),
            107 => Some(Self::GetPgid),
            120 => Some(Self::GetUid),
            121 => Some(Self::GetEuid),
            122 => Some(Self::SetUid),
            123 => Some(Self::GetGid),
            124 => Some(Self::SetGid),
            125 => Some(Self::GetGroups),
            126 => Some(Self::SetGroups),
            140 => Some(Self::RtSigaction),
            141 => Some(Self::RtSigprocmask),
            142 => Some(Self::Kill),
            143 => Some(Self::RtSigreturn),
            144 => Some(Self::Siglongjmp),
            145 => Some(Self::Sigaltstack),
            146 => Some(Self::Sigdepth),
            160 => Some(Self::ClockGettime),
            161 => Some(Self::Nanosleep),
            162 => Some(Self::TimerCreate),
            163 => Some(Self::TimerSettime),
            164 => Some(Self::TimerGettime),
            165 => Some(Self::TimerDelete),
            180 => Some(Self::Dup),
            181 => Some(Self::Dup2),
            182 => Some(Self::Dup3),
            183 => Some(Self::Fcntl),
            184 => Some(Self::Ioctl),
            200 => Some(Self::Pipe2),
            201 => Some(Self::Poll),
            202 => Some(Self::Pselect),
            203 => Some(Self::Eventfd),
            220 => Some(Self::Socket),
            221 => Some(Self::Bind),
            222 => Some(Self::Listen),
            223 => Some(Self::Accept),
            224 => Some(Self::Connect),
            225 => Some(Self::Sendmsg),
            226 => Some(Self::Recvmsg),
            240 => Some(Self::Clone),
            241 => Some(Self::Futex),
            242 => Some(Self::SetThreadArea),
            243 => Some(Self::ArchPrctl),
            244 => Some(Self::Yield),
            260 => Some(Self::UserMap),
            261 => Some(Self::UserUnmap),
            262 => Some(Self::Statvfs),
            263 => Some(Self::Umask),
            264 => Some(Self::Fchown),
            265 => Some(Self::StatvfsTyped),
            266 => Some(Self::Uname),
            267 => Some(Self::Sethostname),
            268 => Some(Self::Gettid),
            269 => Some(Self::ThreadExit),
            270 => Some(Self::Utimensat),
            271 => Some(Self::Sync),
            272 => Some(Self::SchedSetaffinity),
            273 => Some(Self::SchedGetaffinity),
            274 => Some(Self::SchedGetcpu),
            275 => Some(Self::Times),
            276 => Some(Self::Alarm),
            277 => Some(Self::RtSigsuspend),
            278 => Some(Self::Fchmod),
            279 => Some(Self::KernelRestart),
            280 => Some(Self::Chroot),
            281 => Some(Self::ClockGetres),
            282 => Some(Self::GetRandom),
            283 => Some(Self::AmdPstatePolicy),
            284 => Some(Self::CpuFreqControl),
            285 => Some(Self::CpuIdlePolicy),
            286 => Some(Self::GraphicsControl),
            287 => Some(Self::InputControl),
            288 => Some(Self::AudioControl),
            _ => None,
        }
    }
}

pub const MIRAGE_SYSCALL_GETPID: u64 = SyscallNumber::GetPid.raw();
pub const MIRAGE_SYSCALL_SPAWN: u64 = SyscallNumber::Spawn.raw();
pub const MIRAGE_SYSCALL_SEND_IPC: u64 = SyscallNumber::SendIpc.raw();
pub const MIRAGE_SYSCALL_RECEIVE_IPC: u64 = SyscallNumber::ReceiveIpc.raw();
pub const MIRAGE_SYSCALL_BLOCK_FOR_IPC: u64 = SyscallNumber::BlockForIpc.raw();
pub const MIRAGE_SYSCALL_ENUMERATE_DEVICES: u64 = SyscallNumber::EnumerateDevices.raw();
pub const MIRAGE_SYSCALL_DEVICE_READ: u64 = SyscallNumber::DeviceRead.raw();
pub const MIRAGE_SYSCALL_DEVICE_WRITE: u64 = SyscallNumber::DeviceWrite.raw();
pub const MIRAGE_SYSCALL_DEVICE_INFO: u64 = SyscallNumber::DeviceInfo.raw();
pub const MIRAGE_SYSCALL_OPENAT: u64 = SyscallNumber::OpenAt.raw();
pub const MIRAGE_SYSCALL_CLOSE: u64 = SyscallNumber::Close.raw();
pub const MIRAGE_SYSCALL_READ: u64 = SyscallNumber::Read.raw();
pub const MIRAGE_SYSCALL_WRITE: u64 = SyscallNumber::Write.raw();
pub const MIRAGE_SYSCALL_PREAD64: u64 = SyscallNumber::Pread64.raw();
pub const MIRAGE_SYSCALL_PWRITE64: u64 = SyscallNumber::Pwrite64.raw();
pub const MIRAGE_SYSCALL_LSEEK: u64 = SyscallNumber::Lseek.raw();
pub const MIRAGE_SYSCALL_STATX: u64 = SyscallNumber::Statx.raw();
pub const MIRAGE_SYSCALL_NEWFSTATAT: u64 = SyscallNumber::NewFstatAt.raw();
pub const MIRAGE_SYSCALL_GETDENTS64: u64 = SyscallNumber::Getdents64.raw();
pub const MIRAGE_SYSCALL_MKDIRAT: u64 = SyscallNumber::MkdirAt.raw();
pub const MIRAGE_SYSCALL_UNLINKAT: u64 = SyscallNumber::UnlinkAt.raw();
pub const MIRAGE_SYSCALL_RENAMEAT2: u64 = SyscallNumber::RenameAt2.raw();
pub const MIRAGE_SYSCALL_FTRUNCATE: u64 = SyscallNumber::Ftruncate.raw();
pub const MIRAGE_SYSCALL_FSYNC: u64 = SyscallNumber::Fsync.raw();
pub const MIRAGE_SYSCALL_SYNC: u64 = SyscallNumber::Sync.raw();
pub const MIRAGE_SYSCALL_KERNEL_RESTART: u64 = SyscallNumber::KernelRestart.raw();
pub const MIRAGE_SYSCALL_SCHED_SETAFFINITY: u64 = SyscallNumber::SchedSetaffinity.raw();
pub const MIRAGE_SYSCALL_SCHED_GETAFFINITY: u64 = SyscallNumber::SchedGetaffinity.raw();
pub const MIRAGE_SYSCALL_SCHED_GETCPU: u64 = SyscallNumber::SchedGetcpu.raw();
pub const MIRAGE_SYSCALL_TIMES: u64 = SyscallNumber::Times.raw();
pub const MIRAGE_SYSCALL_ALARM: u64 = SyscallNumber::Alarm.raw();
pub const MIRAGE_SYSCALL_RT_SIGSUSPEND: u64 = SyscallNumber::RtSigsuspend.raw();
pub const MIRAGE_SYSCALL_FCHMOD: u64 = SyscallNumber::Fchmod.raw();
pub const MIRAGE_SYSCALL_MOUNT: u64 = SyscallNumber::Mount.raw();
pub const MIRAGE_SYSCALL_CHDIR: u64 = SyscallNumber::Chdir.raw();
pub const MIRAGE_SYSCALL_CHROOT: u64 = SyscallNumber::Chroot.raw();
pub const MIRAGE_SYSCALL_FCHDIR: u64 = SyscallNumber::Fchdir.raw();
pub const MIRAGE_SYSCALL_GETCWD: u64 = SyscallNumber::Getcwd.raw();
pub const MIRAGE_SYSCALL_FACCESSAT: u64 = SyscallNumber::Faccessat.raw();
pub const MIRAGE_SYSCALL_FCHMODAT: u64 = SyscallNumber::Fchmodat.raw();
pub const MIRAGE_SYSCALL_FCHOWNAT: u64 = SyscallNumber::Fchownat.raw();
pub const MIRAGE_SYSCALL_SYMLINKAT: u64 = SyscallNumber::Symlinkat.raw();
pub const MIRAGE_SYSCALL_READLINKAT: u64 = SyscallNumber::Readlinkat.raw();
pub const MIRAGE_SYSCALL_LINKAT: u64 = SyscallNumber::Linkat.raw();
pub const MIRAGE_SYSCALL_REGISTER_SERVICE: u64 = SyscallNumber::RegisterService.raw();
pub const MIRAGE_SYSCALL_SEND_SERVICE_IPC: u64 = SyscallNumber::SendServiceIpc.raw();
pub const MIRAGE_SYSCALL_CLAIM_DEVICE: u64 = SyscallNumber::ClaimDevice.raw();
pub const MIRAGE_SYSCALL_RELEASE_DEVICE: u64 = SyscallNumber::ReleaseDevice.raw();

pub const MIRAGE_SYSCALL_FORK: u64 = SyscallNumber::Fork.raw();
pub const MIRAGE_SYSCALL_EXECVE: u64 = SyscallNumber::Execve.raw();
pub const MIRAGE_SYSCALL_EXIT: u64 = SyscallNumber::Exit.raw();
pub const MIRAGE_SYSCALL_WAIT4: u64 = SyscallNumber::Wait4.raw();
pub const MIRAGE_SYSCALL_GETPPID: u64 = SyscallNumber::GetPpid.raw();
pub const MIRAGE_SYSCALL_SETPGID: u64 = SyscallNumber::SetPgid.raw();
pub const MIRAGE_SYSCALL_SETSID: u64 = SyscallNumber::Setsid.raw();
pub const MIRAGE_SYSCALL_GETPGID: u64 = SyscallNumber::GetPgid.raw();
pub const MIRAGE_SYSCALL_GETUID: u64 = SyscallNumber::GetUid.raw();
pub const MIRAGE_SYSCALL_GETEUID: u64 = SyscallNumber::GetEuid.raw();
pub const MIRAGE_SYSCALL_SETUID: u64 = SyscallNumber::SetUid.raw();
pub const MIRAGE_SYSCALL_GETGID: u64 = SyscallNumber::GetGid.raw();
pub const MIRAGE_SYSCALL_SETGID: u64 = SyscallNumber::SetGid.raw();
pub const MIRAGE_SYSCALL_GETGROUPS: u64 = SyscallNumber::GetGroups.raw();
pub const MIRAGE_SYSCALL_SETGROUPS: u64 = SyscallNumber::SetGroups.raw();
pub const MIRAGE_SYSCALL_RT_SIGACTION: u64 = SyscallNumber::RtSigaction.raw();
pub const MIRAGE_SYSCALL_RT_SIGPROCMASK: u64 = SyscallNumber::RtSigprocmask.raw();
pub const MIRAGE_SYSCALL_KILL: u64 = SyscallNumber::Kill.raw();
pub const MIRAGE_SYSCALL_RT_SIGRETURN: u64 = SyscallNumber::RtSigreturn.raw();
pub const MIRAGE_SYSCALL_SIGLONGJMP: u64 = SyscallNumber::Siglongjmp.raw();
pub const MIRAGE_SYSCALL_SIGALTSTACK: u64 = SyscallNumber::Sigaltstack.raw();
pub const MIRAGE_SYSCALL_SIGDEPTH: u64 = SyscallNumber::Sigdepth.raw();
pub const MIRAGE_SYSCALL_CLOCK_GETRES: u64 = SyscallNumber::ClockGetres.raw();
pub const MIRAGE_SYSCALL_GET_RANDOM: u64 = SyscallNumber::GetRandom.raw();
pub const MIRAGE_SYSCALL_AMD_PSTATE_POLICY: u64 = SyscallNumber::AmdPstatePolicy.raw();
pub const MIRAGE_SYSCALL_CPUFREQ_CONTROL: u64 = SyscallNumber::CpuFreqControl.raw();
pub const MIRAGE_SYSCALL_CPUIDLE_POLICY: u64 = SyscallNumber::CpuIdlePolicy.raw();
pub const MIRAGE_SYSCALL_INPUT_CONTROL: u64 = SyscallNumber::InputControl.raw();
pub const MIRAGE_SYSCALL_AUDIO_CONTROL: u64 = SyscallNumber::AudioControl.raw();
pub const MIRAGE_SYSCALL_GRAPHICS_CONTROL: u64 = SyscallNumber::GraphicsControl.raw();
pub const MIRAGE_SYSCALL_CLOCK_GETTIME: u64 = SyscallNumber::ClockGettime.raw();
pub const MIRAGE_SYSCALL_NANOSLEEP: u64 = SyscallNumber::Nanosleep.raw();
pub const MIRAGE_SYSCALL_TIMER_CREATE: u64 = SyscallNumber::TimerCreate.raw();
pub const MIRAGE_SYSCALL_TIMER_SETTIME: u64 = SyscallNumber::TimerSettime.raw();
pub const MIRAGE_SYSCALL_TIMER_GETTIME: u64 = SyscallNumber::TimerGettime.raw();
pub const MIRAGE_SYSCALL_TIMER_DELETE: u64 = SyscallNumber::TimerDelete.raw();
pub const MIRAGE_SYSCALL_DUP: u64 = SyscallNumber::Dup.raw();
pub const MIRAGE_SYSCALL_DUP2: u64 = SyscallNumber::Dup2.raw();
pub const MIRAGE_SYSCALL_DUP3: u64 = SyscallNumber::Dup3.raw();
pub const MIRAGE_SYSCALL_FCNTL: u64 = SyscallNumber::Fcntl.raw();
pub const MIRAGE_SYSCALL_IOCTL: u64 = SyscallNumber::Ioctl.raw();
pub const MIRAGE_SYSCALL_PIPE2: u64 = SyscallNumber::Pipe2.raw();
pub const MIRAGE_SYSCALL_POLL: u64 = SyscallNumber::Poll.raw();
pub const MIRAGE_SYSCALL_PSELECT: u64 = SyscallNumber::Pselect.raw();
pub const MIRAGE_SYSCALL_EVENTFD: u64 = SyscallNumber::Eventfd.raw();
pub const MIRAGE_SYSCALL_SOCKET: u64 = SyscallNumber::Socket.raw();
pub const MIRAGE_SYSCALL_BIND: u64 = SyscallNumber::Bind.raw();
pub const MIRAGE_SYSCALL_LISTEN: u64 = SyscallNumber::Listen.raw();
pub const MIRAGE_SYSCALL_ACCEPT: u64 = SyscallNumber::Accept.raw();
pub const MIRAGE_SYSCALL_CONNECT: u64 = SyscallNumber::Connect.raw();
pub const MIRAGE_SYSCALL_SENDMSG: u64 = SyscallNumber::Sendmsg.raw();
pub const MIRAGE_SYSCALL_RECVMSG: u64 = SyscallNumber::Recvmsg.raw();
pub const MIRAGE_SYSCALL_CLONE: u64 = SyscallNumber::Clone.raw();
pub const MIRAGE_SYSCALL_FUTEX: u64 = SyscallNumber::Futex.raw();
pub const MIRAGE_SYSCALL_SET_THREAD_AREA: u64 = SyscallNumber::SetThreadArea.raw();
pub const MIRAGE_SYSCALL_ARCH_PRCTL: u64 = SyscallNumber::ArchPrctl.raw();
pub const MIRAGE_SYSCALL_YIELD: u64 = SyscallNumber::Yield.raw();
pub const MIRAGE_SYSCALL_USER_MAP: u64 = SyscallNumber::UserMap.raw();
pub const MIRAGE_SYSCALL_USER_UNMAP: u64 = SyscallNumber::UserUnmap.raw();
pub const MIRAGE_SYSCALL_STATVFS: u64 = SyscallNumber::Statvfs.raw();
pub const MIRAGE_SYSCALL_UMASK: u64 = SyscallNumber::Umask.raw();
pub const MIRAGE_SYSCALL_FCHOWN: u64 = SyscallNumber::Fchown.raw();
pub const MIRAGE_SYSCALL_UTIMENSAT: u64 = SyscallNumber::Utimensat.raw();
pub const MIRAGE_SYSCALL_STATVFS_TYPED: u64 = SyscallNumber::StatvfsTyped.raw();
pub const MIRAGE_SYSCALL_UNAME: u64 = SyscallNumber::Uname.raw();
pub const MIRAGE_SYSCALL_SETHOSTNAME: u64 = SyscallNumber::Sethostname.raw();
pub const MIRAGE_SYSCALL_GETTID: u64 = SyscallNumber::Gettid.raw();
pub const MIRAGE_SYSCALL_THREAD_EXIT: u64 = SyscallNumber::ThreadExit.raw();

// Userspace-friendly aliases. Keep these in the shared ABI crate so no_std
// runtime code does not duplicate the kernel's table.
pub const SYS_GETPID: usize = MIRAGE_SYSCALL_GETPID as usize;
pub const SYS_SPAWN: usize = MIRAGE_SYSCALL_SPAWN as usize;
pub const SYS_OPENAT: usize = MIRAGE_SYSCALL_OPENAT as usize;
pub const SYS_CLOSE: usize = MIRAGE_SYSCALL_CLOSE as usize;
pub const SYS_READ: usize = MIRAGE_SYSCALL_READ as usize;
pub const SYS_WRITE: usize = MIRAGE_SYSCALL_WRITE as usize;
pub const SYS_GETDENTS64: usize = MIRAGE_SYSCALL_GETDENTS64 as usize;
pub const SYS_EXECVE: usize = MIRAGE_SYSCALL_EXECVE as usize;
pub const SYS_EXIT: usize = MIRAGE_SYSCALL_EXIT as usize;
pub const SYS_WAIT4: usize = MIRAGE_SYSCALL_WAIT4 as usize;
pub const SYS_WAIT: usize = SYS_WAIT4;
pub const SYS_YIELD: usize = MIRAGE_SYSCALL_YIELD as usize;

// Compatibility aliases for the intentionally Linux-like POSIX-facing names.
pub const MIRAGE_SYSCALL_OPEN_AT: u64 = MIRAGE_SYSCALL_OPENAT;
pub const MIRAGE_SYSCALL_WAIT: u64 = MIRAGE_SYSCALL_WAIT4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_task_slots_are_retryable_not_memory_errors() {
        assert_eq!(SyscallErrorCode::ProcessTableFull.linux_errno(), MIRAGE_EAGAIN);
        assert_eq!(SyscallErrorCode::ThreadTableFull.linux_errno(), MIRAGE_EAGAIN);
        assert_eq!(SyscallErrorCode::SchedulerFull.linux_errno(), MIRAGE_EAGAIN);
        assert_eq!(SyscallErrorCode::OutOfMemory.linux_errno(), MIRAGE_ENOMEM);
    }

    #[test]
    fn userspace_aliases_match_kernel_abi_constants() {
        assert_eq!(SYS_GETPID as u64, MIRAGE_SYSCALL_GETPID);
        assert_eq!(SYS_SPAWN as u64, MIRAGE_SYSCALL_SPAWN);
        assert_eq!(SYS_OPENAT as u64, MIRAGE_SYSCALL_OPENAT);
        assert_eq!(SYS_CLOSE as u64, MIRAGE_SYSCALL_CLOSE);
        assert_eq!(SYS_READ as u64, MIRAGE_SYSCALL_READ);
        assert_eq!(SYS_WRITE as u64, MIRAGE_SYSCALL_WRITE);
        assert_eq!(SYS_GETDENTS64 as u64, MIRAGE_SYSCALL_GETDENTS64);
        assert_eq!(SYS_EXECVE as u64, MIRAGE_SYSCALL_EXECVE);
        assert_eq!(SYS_EXIT as u64, MIRAGE_SYSCALL_EXIT);
        assert_eq!(SYS_WAIT4 as u64, MIRAGE_SYSCALL_WAIT4);
        assert_eq!(SYS_WAIT, SYS_WAIT4);
        assert_eq!(SYS_YIELD as u64, MIRAGE_SYSCALL_YIELD);
    }

    #[test]
    fn compatibility_aliases_preserve_existing_numbers() {
        assert_eq!(MIRAGE_SYSCALL_OPEN_AT, 16);
        assert_eq!(MIRAGE_SYSCALL_OPENAT, 16);
        assert_eq!(MIRAGE_SYSCALL_EXECVE, 101);
        assert_eq!(MIRAGE_SYSCALL_WAIT, 103);
        assert_eq!(MIRAGE_SYSCALL_WAIT4, 103);
    }
}
