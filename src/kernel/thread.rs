//! Thread management primitives used by the Mirage kernel scheduler.

use crate::kernel::process::{ChildWaitSelector, ProcessId, ProcessPriority, SignalMask};
use crate::kernel::syscall::SYSCALL_MAX_ARGS;

pub const THREADS_PER_PROCESS: usize = 4;
// Bare-metal capacity; retain compact host fixtures unless explicitly testing scale.
#[cfg(any(target_os = "none", feature = "mtss-large"))]
pub const MAX_THREADS: usize = 4096;
#[cfg(not(any(target_os = "none", feature = "mtss-large")))]
pub const MAX_THREADS: usize = 256;

pub const USER_RFLAGS: u64 = 0x202;
pub const KERNEL_RFLAGS: u64 = 0x202;
pub const KERNEL_CODE_SELECTOR: u64 = 0x08;
pub const KERNEL_DATA_SELECTOR: u64 = 0x10;
pub const USER_CODE_SELECTOR: u64 = 0x1b;
pub const USER_DATA_SELECTOR: u64 = 0x23;
pub const SYSCALL_TRAP_VECTOR: u64 = 0x80;
pub const SYSCALL_RETURN_MARKER: u64 = 0x5c_ca11_u64;
pub const TIMER_INTERRUPT_VECTOR: u64 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId(u64);

impl ThreadId {
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn raw(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Ready,
    Running,
    Blocked,
    Terminated,
}

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivilegeMode {
    Kernel = 0,
    User = 3,
}

/// Internal assembly/Rust stack-frame contract for saved x86_64 thread state.
///
/// `src/arch/x86_64/entry.S` stores trap frames in this exact `repr(C)` field
/// order so syscall argument extraction and scheduler restores continue to use
/// one canonical ABI. Bump the arch-side ABI version before changing this
/// layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuContext {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
    pub fs: u64,
    pub gs: u64,
    pub fs_base: u64,
    pub gs_base: u64,
    pub trap_vector: u64,
    pub error_code: u64,
    pub privilege_mode: PrivilegeMode,
}

pub const CPU_CONTEXT_SIZE: usize = core::mem::size_of::<CpuContext>();
pub const CPU_CONTEXT_RAX_OFFSET: usize = core::mem::offset_of!(CpuContext, rax);
pub const CPU_CONTEXT_RBX_OFFSET: usize = core::mem::offset_of!(CpuContext, rbx);
pub const CPU_CONTEXT_RCX_OFFSET: usize = core::mem::offset_of!(CpuContext, rcx);
pub const CPU_CONTEXT_RDX_OFFSET: usize = core::mem::offset_of!(CpuContext, rdx);
pub const CPU_CONTEXT_RSI_OFFSET: usize = core::mem::offset_of!(CpuContext, rsi);
pub const CPU_CONTEXT_RDI_OFFSET: usize = core::mem::offset_of!(CpuContext, rdi);
pub const CPU_CONTEXT_RBP_OFFSET: usize = core::mem::offset_of!(CpuContext, rbp);
pub const CPU_CONTEXT_R8_OFFSET: usize = core::mem::offset_of!(CpuContext, r8);
pub const CPU_CONTEXT_R9_OFFSET: usize = core::mem::offset_of!(CpuContext, r9);
pub const CPU_CONTEXT_R10_OFFSET: usize = core::mem::offset_of!(CpuContext, r10);
pub const CPU_CONTEXT_R11_OFFSET: usize = core::mem::offset_of!(CpuContext, r11);
pub const CPU_CONTEXT_R12_OFFSET: usize = core::mem::offset_of!(CpuContext, r12);
pub const CPU_CONTEXT_R13_OFFSET: usize = core::mem::offset_of!(CpuContext, r13);
pub const CPU_CONTEXT_R14_OFFSET: usize = core::mem::offset_of!(CpuContext, r14);
pub const CPU_CONTEXT_R15_OFFSET: usize = core::mem::offset_of!(CpuContext, r15);
pub const CPU_CONTEXT_RIP_OFFSET: usize = core::mem::offset_of!(CpuContext, rip);
pub const CPU_CONTEXT_CS_OFFSET: usize = core::mem::offset_of!(CpuContext, cs);
pub const CPU_CONTEXT_RFLAGS_OFFSET: usize = core::mem::offset_of!(CpuContext, rflags);
pub const CPU_CONTEXT_RSP_OFFSET: usize = core::mem::offset_of!(CpuContext, rsp);
pub const CPU_CONTEXT_SS_OFFSET: usize = core::mem::offset_of!(CpuContext, ss);
pub const CPU_CONTEXT_FS_OFFSET: usize = core::mem::offset_of!(CpuContext, fs);
pub const CPU_CONTEXT_GS_OFFSET: usize = core::mem::offset_of!(CpuContext, gs);
pub const CPU_CONTEXT_FS_BASE_OFFSET: usize = core::mem::offset_of!(CpuContext, fs_base);
pub const CPU_CONTEXT_GS_BASE_OFFSET: usize = core::mem::offset_of!(CpuContext, gs_base);
pub const CPU_CONTEXT_TRAP_VECTOR_OFFSET: usize = core::mem::offset_of!(CpuContext, trap_vector);
pub const CPU_CONTEXT_ERROR_CODE_OFFSET: usize = core::mem::offset_of!(CpuContext, error_code);
pub const CPU_CONTEXT_PRIVILEGE_MODE_OFFSET: usize =
    core::mem::offset_of!(CpuContext, privilege_mode);

const _: () = {
    assert!(CPU_CONTEXT_SIZE == 216);
    assert!(CPU_CONTEXT_RAX_OFFSET == 0);
    assert!(CPU_CONTEXT_RIP_OFFSET == 120);
    assert!(CPU_CONTEXT_FS_BASE_OFFSET == 176);
    assert!(CPU_CONTEXT_TRAP_VECTOR_OFFSET == 192);
    assert!(CPU_CONTEXT_PRIVILEGE_MODE_OFFSET == 208);
};

impl CpuContext {
    pub const fn new(
        instruction_pointer: u64,
        stack_pointer: u64,
        privilege_mode: PrivilegeMode,
    ) -> Self {
        let (cs, ss, rflags) = match privilege_mode {
            PrivilegeMode::Kernel => (KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR, KERNEL_RFLAGS),
            PrivilegeMode::User => (USER_CODE_SELECTOR, USER_DATA_SELECTOR, USER_RFLAGS),
        };

        Self {
            rax: 0,
            rbx: 0,
            rcx: 0,
            rdx: 0,
            rsi: 0,
            rdi: 0,
            rbp: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            rip: instruction_pointer,
            cs,
            rflags,
            rsp: stack_pointer,
            ss,
            fs: 0,
            gs: 0,
            fs_base: 0,
            gs_base: 0,
            trap_vector: 0,
            error_code: 0,
            privilege_mode,
        }
    }

    pub fn canonical_user_entry_frame(
        instruction_pointer: u64,
        stack_pointer: u64,
    ) -> Option<Self> {
        if !is_canonical_user_address(instruction_pointer)
            || !is_canonical_user_address(stack_pointer)
        {
            return None;
        }
        let mut context = Self::new(instruction_pointer, stack_pointer, PrivilegeMode::User);
        context.sanitize_user_return_frame()?;
        Some(context)
    }

    pub fn sanitize_user_return_frame(&mut self) -> Option<()> {
        if self.privilege_mode != PrivilegeMode::User
            || !((self.cs==USER_CODE_SELECTOR && self.ss==USER_DATA_SELECTOR)
                || (self.cs==0x43 && self.ss==0x3b))
            || !is_canonical_user_address(self.rip)
            || !is_canonical_user_address(self.rsp)
        {
            return None;
        }
        // Normalize SYSRET aliases before subsequent full IRET handoffs.
        self.cs=USER_CODE_SELECTOR;self.ss=USER_DATA_SELECTOR;
        self.rflags = (self.rflags | 0x202) & !(1 << 8); // keep IF/reserved bit, clear TF
        self.trap_vector = 0;
        Some(())
    }

    pub const fn syscall_number(&self) -> u64 {
        self.rax
    }

    pub const fn syscall_args(&self) -> [u64; SYSCALL_MAX_ARGS] {
        [self.rdi, self.rsi, self.rdx, self.r10, self.r8, self.r9]
    }

    pub fn stage_syscall_trap(&mut self, number: u64, args: [u64; SYSCALL_MAX_ARGS]) {
        self.rax = number;
        self.rdi = args[0];
        self.rsi = args[1];
        self.rdx = args[2];
        self.r10 = args[3];
        self.r8 = args[4];
        self.r9 = args[5];
        self.trap_vector = SYSCALL_TRAP_VECTOR;
        self.error_code = 0;
    }

    pub fn clear_trap(&mut self) {
        self.trap_vector = 0;
        self.error_code = 0;
    }

    pub fn write_syscall_result(&mut self, result: u64) {
        self.rax = result;
        self.trap_vector = 0;
        self.error_code = SYSCALL_RETURN_MARKER;
    }
}

#[derive(Clone,Copy,Debug)]
pub struct IoWait {
    pub fd: usize,
    pub write: bool,
    pub bytes: usize,
    pub description: usize,
    pub generation: u64,
    pub event_increment: u64,
    pub started_ns: u128,
}

/// A scheduler-owned positional storage read, not a borrowed user slice.
/// All identity and address checks are repeated before completion.
#[cfg(feature="qfs-mtss-workers")]
#[derive(Clone,Copy,Debug)]
pub struct StorageWait {
    pub root:u64, pub fd:usize, pub description:usize, pub generation:u64,
    pub address:u64, pub bytes:usize, pub offset:u64,
}

/// Standard-format x87/SSE image; opt-in AVX adds the XSAVE header
/// and YMM upper halves. CPUID layout is validated before enabling AVX.
#[cfg(feature="hw-smp-avx")]
pub const FPU_BYTES:usize=832;
#[cfg(not(feature="hw-smp-avx"))]
pub const FPU_BYTES:usize=512;
#[repr(C)]
#[cfg_attr(feature="hw-smp-avx",repr(align(64)))]
#[cfg_attr(not(feature="hw-smp-avx"),repr(align(16)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FpuState(pub [u8; FPU_BYTES]);
impl FpuState {
    pub const fn new() -> Self {
        let mut image = [0; FPU_BYTES];
        image[0] = 0x7f; image[1] = 0x03; // x87 control word
        image[24] = 0x80; image[25] = 0x1f; // MXCSR
        Self(image)
    }
}
const _: () = assert!(core::mem::size_of::<FpuState>() == FPU_BYTES);
#[cfg(feature="hw-smp-avx")]
const _: () = assert!(core::mem::align_of::<FpuState>() == 64);

#[derive(Clone, Copy, Debug)]
pub struct ThreadControlBlock {
    pub id: ThreadId,
    pub process: ProcessId,
    pub priority: ProcessPriority,
    pub state: ThreadState,
    pub entry_point: u64,
    pub stack_pointer: u64,
    pub context: CpuContext,
    pub fpu: FpuState,
    pub cpu_time: u128,
    pub signal_mask: SignalMask,
    /// Original mask for a suspended thread; consumed by the first caught signal.
    pub suspend_mask: Option<SignalMask>,
    pub active_signal: Option<u8>,
    pub signal_frames: [Option<(CpuContext,SignalMask,u8)>;4],
    pub signal_depth: usize,
    pub signal_alt_base: u64,
    pub signal_alt_size: u64,
    pub thread_group: ProcessId,
    pub tls_base: u64,
    pub fs_base: u64,
    pub gs_base: u64,
    pub shares_address_space: bool,
    pub shares_descriptor_table: bool,
    pub child_wait: Option<ChildWaitSelector>,
    // Stable description identity, direction and lengths; no user pointers retained.
    pub io_wait: Option<IoWait>,
    /// Preserve a timed read's origin across libc's post-wakeup retry.
    pub tty_retry: Option<(usize, u64, u128)>,
    #[cfg(feature="qfs-mtss-workers")]
    pub storage_wait: Option<StorageWait>,
    pub job_resume_ready: bool,
}

impl ThreadControlBlock {
    pub fn new(
        id: ThreadId,
        process: ProcessId,
        entry_point: u64,
        priority: ProcessPriority,
        stack_pointer: u64,
    ) -> Self {
        Self {
            id,
            process,
            priority,
            state: ThreadState::Ready,
            entry_point,
            stack_pointer,
            context: CpuContext::canonical_user_entry_frame(entry_point, stack_pointer).unwrap_or(
                CpuContext::new(entry_point, stack_pointer, PrivilegeMode::User),
            ),
            fpu: FpuState::new(),
            cpu_time: 0,
            signal_mask: SignalMask::EMPTY,
            suspend_mask: None,
            active_signal: None,
            signal_frames:[None;4],signal_depth:0,signal_alt_base:0,signal_alt_size:0,
            thread_group: process,
            tls_base: 0,
            fs_base: 0,
            gs_base: 0,
            shares_address_space: false,
            shares_descriptor_table: false,
            child_wait: None,
            io_wait: None,
            tty_retry: None,
            #[cfg(feature="qfs-mtss-workers")]
            storage_wait: None,
            job_resume_ready:false,
        }
    }

    pub fn prepare_syscall(&mut self, number: u64, args: [u64; SYSCALL_MAX_ARGS]) {
        self.context.stage_syscall_trap(number, args);
    }

    pub fn write_syscall_result(&mut self, result: u64) {
        self.context.write_syscall_result(result);
    }

    pub fn mark_running(&mut self) {
        self.state = ThreadState::Running;
    }

    pub fn mark_ready(&mut self) {
        self.state = ThreadState::Ready;
    }

    pub fn block(&mut self) {
        self.state = ThreadState::Blocked;
    }

    pub fn wait_for_child(&mut self, selector: ChildWaitSelector) {
        self.child_wait = Some(selector);
    }

    pub fn clear_child_wait(&mut self) {
        self.child_wait = None;
    }

    pub fn terminate(&mut self) {
        self.state = ThreadState::Terminated;
    }

    pub fn replace_exec_image(&mut self, entry_point: u64, stack_pointer: u64) {
        self.entry_point = entry_point;
        self.stack_pointer = stack_pointer;
        self.fpu = FpuState::new();
        self.context =
            CpuContext::canonical_user_entry_frame(entry_point, stack_pointer).unwrap_or(
                CpuContext::new(entry_point, stack_pointer, PrivilegeMode::User),
            );
        self.tls_base = 0;
        self.fs_base = 0;
        self.gs_base = 0;
        self.state = ThreadState::Ready;
        self.active_signal = None;
        self.suspend_mask = None;
        self.signal_frames=[None;4];self.signal_depth=0;self.signal_alt_base=0;self.signal_alt_size=0;
        self.io_wait=None;
        self.tty_retry=None;
        #[cfg(feature="qfs-mtss-workers")]
        {self.storage_wait=None;}
        self.job_resume_ready=false;
    }

    pub fn configure_clone_semantics(
        &mut self,
        thread_group: ProcessId,
        tls_base: u64,
        shares_address_space: bool,
        shares_descriptor_table: bool,
    ) {
        self.thread_group = thread_group;
        self.set_fs_base(tls_base);
        self.shares_address_space = shares_address_space;
        self.shares_descriptor_table = shares_descriptor_table;
    }

    pub fn set_fs_base(&mut self, base: u64) {
        self.tls_base = base;
        self.fs_base = base;
        self.context.fs = base;
        self.context.fs_base = base;
    }

    pub fn set_gs_base(&mut self, base: u64) {
        self.gs_base = base;
        self.context.gs = base;
        self.context.gs_base = base;
    }

    pub fn set_signal_mask(&mut self, mask: SignalMask) -> SignalMask {
        let previous = self.signal_mask;
        self.signal_mask = mask;
        previous
    }

    pub fn deliver_signal(&mut self, signal: u8, handler: u64) {
        self.active_signal = Some(signal);
        self.context.rdi = signal as u64;
        if handler != 0 {
            self.context.rip = handler;
        }
    }

    pub fn finish_signal(&mut self) {
        self.active_signal=self.signal_depth.checked_sub(1).and_then(|i|self.signal_frames[i]).map(|f|f.2);
    }
    pub fn on_signal_altstack(&self,sp:u64)->bool {
        self.signal_alt_size!=0 && sp>=self.signal_alt_base && sp<self.signal_alt_base.saturating_add(self.signal_alt_size)
    }
    pub fn pop_signal_frame(&mut self)->Option<(CpuContext,SignalMask,u8)>{
        let i=self.signal_depth.checked_sub(1)?;
        let frame=self.signal_frames[i].take()?;
        self.signal_depth=i;self.finish_signal();Some(frame)
    }

    pub fn accumulate_cpu_time(&mut self, ticks: u64) {
        self.cpu_time = self.cpu_time.saturating_add(ticks as u128);
    }
}

const fn is_canonical_user_address(address: u64) -> bool {
    address < 0x0000_8000_0000_0000
}

#[cfg(test)]
#[test]
fn fpu_reset_image_has_default_controls() {
    let f = FpuState::new();
    assert_eq!(u16::from_le_bytes([f.0[0],f.0[1]]),0x037f);
    assert_eq!(u32::from_le_bytes(f.0[24..28].try_into().unwrap()),0x1f80);
    assert_eq!(f.0[4],0); // abridged x87 tag: all registers empty
}


#[cfg(test)]
#[test]
fn sysret_selector_aliases_normalize_but_mixed_pairs_are_rejected(){
    let mut context=CpuContext::new(0x400000,0x7ffff000,PrivilegeMode::User);
    context.cs=0x43;context.ss=0x3b;
    assert!(context.sanitize_user_return_frame().is_some());
    assert_eq!((context.cs,context.ss),(USER_CODE_SELECTOR,USER_DATA_SELECTOR));
    context.cs=0x43;
    assert!(context.sanitize_user_return_frame().is_none());
    context.ss=0x3b;context.rip=0xffff800000000000;
    assert!(context.sanitize_user_return_frame().is_none());
}
