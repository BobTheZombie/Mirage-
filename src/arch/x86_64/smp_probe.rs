//! Opt-in hardware AP rendezvous and isolated preemptive kernel-worker scheduler.
//! MTSS runs CPU-private userspace queues. The BSP owns shared kernel state.
#[cfg(feature="hw-smp-next")]
pub(crate) mod user;
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use crate::kernel::cpu::MAX_CORES;
#[cfg(feature="hw-smp-mtss")]
use mirage_mtss::mtss::CpuSet;
use crate::boot::{self,MpInfo};
use super::{gdt,idt,msr};
use crate::kernel::mmio::{map_mmio,PhysAddr,MmioFlags};

const ITERATIONS:u64=10000;
const SPIN_LIMIT:usize=20_000_000;
#[no_mangle]
static __mirage_ap_probe_stacks:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static ACK:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
static DONE:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
static EXPECTED:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(u64::MAX)};MAX_CORES];
static START:AtomicBool=AtomicBool::new(false);
static CPU_NODES:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-smp-mtss")]
pub(super) fn executor_node(cpu:usize)->u32{CPU_NODES.get(cpu).map(|v|v.load(Ordering::Acquire) as u32).unwrap_or(0)}
static COUNTER:AtomicU64=AtomicU64::new(0);

core::arch::global_asm!(r#"
    .section .text
    .global __mirage_ap_probe_entry
    .type __mirage_ap_probe_entry,@function
__mirage_ap_probe_entry:
    cli
    cld

    /* CR0/CR4 are per-CPU. Limine APs may enter with OSFXSR clear.
       Enable x87/SSE2 before any compiler-generated Rust instructions. */
    mov rax, cr0
    and rax, -13
    or rax, 0x2
    mov cr0, rax
    mov rax, cr4
    or rax, 0x600
    mov cr4, rax

    mov rax,[rdi+24]
    lea rcx,[rip+__mirage_ap_probe_stacks]
    mov rsp,[rcx+rax*8]
    and rsp,-16
    xor ebp,ebp

    /* Initialize x87 and MXCSR without disturbing RDI or call alignment. */
    fninit
    sub rsp, 16
    mov dword ptr [rsp], 0x1f80
    ldmxcsr [rsp]
    add rsp, 16
    call __mirage_ap_probe_main
1:
    cli
    hlt
    jmp 1b
"#);
extern "C"{fn __mirage_ap_probe_entry();}
#[no_mangle]
extern "C" fn __mirage_ap_probe_main(info:*const MpInfo)->!{
    // Limine provides valid pointer and x86-64 kernel mappings.
    let cpu=unsafe{&*info}.extra_argument.load(Ordering::Acquire) as usize;
    if cpu==0||cpu>=MAX_CORES{park();}
    gdt::initialize_core(cpu);
    super::prepare_core_entry_state(cpu,gdt::kernel_stack_top(cpu));
    #[cfg(feature="hw-smp-next")]
    if !super::init_ap_xstate(){park();}
    idt::load_on_ap();
    let transport=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if transport==0 || (transport==X2APIC_TRANSPORT)!=local_x2apic(){park();}
    let lapic=if local_x2apic(){unsafe{msr::read(0x802) as u32}}else{unsafe{core::arch::x86_64::__cpuid(1)}.ebx>>24};
    if EXPECTED[cpu].load(Ordering::Acquire)!=lapic as u64{park();}
    ACK[cpu].store(true,Ordering::Release);
    while !START.load(Ordering::Acquire){core::hint::spin_loop();}
    for _ in 0..ITERATIONS{COUNTER.fetch_add(1,Ordering::AcqRel);}
    DONE[cpu].store(true,Ordering::Release);
    run_ap_workers(cpu)
}
fn park()->!{loop{unsafe{core::arch::asm!("cli","hlt",options(nomem,nostack));}}}
fn wait(flag:&AtomicBool)->bool{
    for _ in 0..SPIN_LIMIT{if flag.load(Ordering::Acquire){return true;}core::hint::spin_loop();}
    flag.load(Ordering::Acquire)
}
pub(super) fn run(){
    #[cfg(feature="hw-smp-next")]
    super::init_bsp_xstate();
    let Some(mp)=boot::mp_response() else{crate::kprintln!("[SMP-PROBE] Limine MP response unavailable");return;};
    if mp.cpus.is_null() || mp.cpu_count==0 || mp.cpu_count>4096{
        crate::kprintln!("[SMP-PROBE] unsupported MP response");return;
    }
    // Map the LAPIC once on the BSP, before releasing any AP or changing page tables concurrently.
    let x2 = mp.flags & 1 != 0;
    if x2 != local_x2apic() {
        crate::kprintln!("[SMP-PROBE] Limine and BSP APIC modes disagree");
        return;
    }
    if x2 {
        AP_WORKER_LAPIC.store(X2APIC_TRANSPORT,Ordering::Release);
    } else if let Some(phys)=xapic_physical() {
        if let Ok(region)=map_mmio(PhysAddr(phys),4096,MmioFlags::DEVICE){
            AP_WORKER_LAPIC.store(region.virt.0,Ordering::Release);
        }
    }
    if AP_WORKER_LAPIC.load(Ordering::Acquire)==0 {
        crate::kprintln!("[SMP-PROBE] local APIC unavailable");return;
    }
    crate::kprintln!("[MTSS-APIC] transport={} bsp_id={}",if x2{"x2APIC"}else{"xAPIC"},mp.bsp_lapic_id);
    #[cfg(feature="hw-numa")]
    CPU_NODES[0].store(super::numa::node_for_apic(mp.bsp_lapic_id) as u64,Ordering::Relaxed);
    let mut requested=0usize;
    for n in 0..mp.cpu_count as usize {
        if requested>=MAX_CORES-1{break;}
        let Some(info)=(unsafe{(*mp.cpus.add(n)).as_ref()}) else{continue;};
        if info.lapic_id==mp.bsp_lapic_id || (!x2 && info.lapic_id>=255) || info.goto_address.load(Ordering::Acquire)!=0{continue;}
        let slot=requested+1;
        EXPECTED[slot].store(info.lapic_id as u64,Ordering::Relaxed);
        #[cfg(feature="hw-numa")]
        CPU_NODES[slot].store(super::numa::node_for_apic(info.lapic_id) as u64,Ordering::Relaxed);
        #[cfg(not(feature="hw-smp-mtss"))]
        __mirage_ap_probe_stacks[slot].store(gdt::kernel_stack_top(slot),Ordering::Relaxed);
        #[cfg(feature="hw-smp-mtss")]
        {
            // Scheduler stack must not overlap the syscall/TSS RSP0 stack.
            let top=unsafe{core::ptr::addr_of_mut!(WORKER_STACKS[slot].0).cast::<u8>().add(WORKER_STACK_SIZE)} as u64;
            __mirage_ap_probe_stacks[slot].store(top,Ordering::Relaxed);
        }
        info.extra_argument.store(slot as u64,Ordering::Relaxed);
        info.goto_address.store(__mirage_ap_probe_entry as usize as u64,Ordering::Release);
        requested+=1;
    }
    let mut acked=0;
    for slot in 1..=requested{if wait(&ACK[slot]){acked+=1;}}
    START.store(true,Ordering::Release);
    for _ in 0..ITERATIONS{COUNTER.fetch_add(1,Ordering::AcqRel);}
    let mut completed=0;
    for slot in 1..=requested{if wait(&DONE[slot]){completed+=1;}}
    let count=COUNTER.load(Ordering::Acquire);
    let ok=requested>0 && requested==acked && acked==completed && count==(completed as u64+1)*ITERATIONS;
    crate::kprintln!("[SMP-PROBE] detected={} requested={} acknowledged={} completed={} increments={} result={} (AP rendezvous only; general MTSS AP dispatch disabled)",mp.cpu_count,requested,acked,completed,count,if ok{"PASS"}else{"PENDING/FAIL"});
    #[cfg(feature="hw-smp-mtss")]
    {
        let mut online=1;
        for cpu in 1..=requested {
            if wait(&DISPATCH_READY[cpu]) {online+=1;}
        }
        crate::kprintln!("[MTSS-SMP] executor CPUs={} requested={} capacity={} mask={:#x} ({})",
            online,requested+1,MAX_CORES,executor_mask(),
            if cfg!(feature="hw-smp-next"){"CPU-local user queues"}else{"parallel execution batches"});
        crate::kprintln!("[MTSS-TIMER] BSP PIT target_hz={} AP LAPIC target_hz={} (calibrated per CPU)",super::clock::MTSS_TIMER_HZ,super::clock::MTSS_TIMER_HZ);
        for cpu in 1..=requested {
            if DISPATCH_READY[cpu].load(Ordering::Acquire) {
                crate::kprintln!("[MTSS-TIMER] cpu={} lapic_reload={}",cpu,AP_WORKER_PERIOD[cpu].load(Ordering::Acquire));
            }
        }
        if online!=requested+1 {
            for cpu in 1..=requested {
                if !DISPATCH_READY[cpu].load(Ordering::Acquire) {
                    crate::kprintln!("[MTSS-SMP] offline cpu={} apic={} ack={} rendezvous={}",
                        cpu,EXPECTED[cpu].load(Ordering::Acquire),
                        ACK[cpu].load(Ordering::Acquire),DONE[cpu].load(Ordering::Acquire));
                }
            }
        }
        return;
    }
    #[cfg(not(feature="hw-smp-mtss"))]
    {
    let mut preempted=0;
    let mut ipis=0;
    for cpu in 1..=requested {
        if !DONE[cpu].load(Ordering::Acquire){continue;}
        let ran=wait_until(|| AP_WORKER_COUNT[cpu*2].load(Ordering::Acquire)>0
            && AP_WORKER_COUNT[cpu*2+1].load(Ordering::Acquire)>0
            && AP_WORKER_TICKS[cpu].load(Ordering::Acquire)>=2
            && AP_WORKER_SWITCHES[cpu].load(Ordering::Acquire)>=2);
        if ran {preempted+=1;}
        let ipi=ran && send_worker_ipi(EXPECTED[cpu].load(Ordering::Acquire) as u32)
            && wait_until(|| AP_WORKER_IPIS[cpu].load(Ordering::Acquire)>0);
        if ipi {ipis+=1;}
        crate::kprintln!("[SMP-WORKER] cpu={} apic={} period={} ticks={} switches={} work0={} work1={} ipi={} result={}",
            cpu,EXPECTED[cpu].load(Ordering::Acquire),AP_WORKER_PERIOD[cpu].load(Ordering::Acquire),
            AP_WORKER_TICKS[cpu].load(Ordering::Acquire),AP_WORKER_SWITCHES[cpu].load(Ordering::Acquire),
            AP_WORKER_COUNT[cpu*2].load(Ordering::Acquire),AP_WORKER_COUNT[cpu*2+1].load(Ordering::Acquire),
            AP_WORKER_IPIS[cpu].load(Ordering::Acquire),if ran&&ipi{"PASS"}else{"FAIL"});
    }
    // Both worker contexts continue to be scheduled, but halt between interrupts
    // instead of consuming host CPU after the bounded CPU-bound test.
    AP_WORKER_IDLE.store(1,Ordering::Release);
    crate::kprintln!("[SMP-WORKER] requested={} preempted={} ipi_verified={} result={} (isolated ring-0 workers; general MTSS AP dispatch disabled)",
        requested,preempted,ipis,if ok&&preempted==requested&&ipis==requested{"PASS"}else{"PENDING/FAIL"});
    }
}


// These vectors are installed only for the opt-in probe. They never use the
// legacy PIC EOI path or invoke Rust from the interrupt handler.
pub(super) const WORKER_TIMER_VECTOR:u8=0xe0;
pub(super) const WORKER_IPI_VECTOR:u8=0xe1;
const APIC_BASE_MSR:u32=0x1b;
// Sentinel distinct from any valid MMIO virtual address.
const X2APIC_TRANSPORT:u64=u64::MAX;
fn local_x2apic()->bool { (unsafe{msr::read(APIC_BASE_MSR)} & 0xc00) == 0xc00 }
const LAPIC_TIMER:usize=0x320;
const LAPIC_INITIAL:usize=0x380;
const LAPIC_CURRENT:usize=0x390;
const LAPIC_DIVIDE:usize=0x3e0;
const MASKED:u32=1<<16;
const WORKER_STACK_SIZE:usize=16384;

#[no_mangle]
static AP_WORKER_LAPIC:AtomicU64=AtomicU64::new(0);
#[no_mangle]
static AP_WORKER_RSP:[AtomicU64;MAX_CORES*2]=[const{AtomicU64::new(0)};MAX_CORES*2];
#[no_mangle]
static AP_WORKER_SLOT:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[no_mangle]
static AP_WORKER_COUNT:[AtomicU64;MAX_CORES*2]=[const{AtomicU64::new(0)};MAX_CORES*2];
#[no_mangle]
static AP_WORKER_TICKS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[no_mangle]
static AP_WORKER_IPIS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[no_mangle]
static AP_WORKER_SWITCHES:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[no_mangle]
static AP_WORKER_IDLE:AtomicU64=AtomicU64::new(0);
static AP_WORKER_PERIOD:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];

#[repr(align(16))]
struct WorkerStack([u8;WORKER_STACK_SIZE]);
static mut WORKER_STACKS:[WorkerStack;MAX_CORES]=[const{WorkerStack([0;WORKER_STACK_SIZE])};MAX_CORES];

extern "C"{
    fn __mirage_ap_worker(slot:usize)->!;
    pub(super) fn __mirage_ap_worker_timer();
    pub(super) fn __mirage_ap_worker_ipi();
}

fn xapic_physical()->Option<u64>{
    let base=unsafe{msr::read(APIC_BASE_MSR)};
    // Require already-enabled xAPIC mode. Never change the BSP's APIC mode.
    if base&(1<<11)==0 || base&(1<<10)!=0 {return None;}
    let physical=base&0x000f_ffff_ffff_f000;
    if physical==0 {None}else{Some(physical)}
}
fn lapic_read(base:u64,offset:usize)->u32{
    unsafe{
        if base==X2APIC_TRANSPORT {msr::read(0x800+(offset as u32>>4)) as u32}
        else {core::ptr::read_volatile((base as usize+offset) as *const u32)}
    }
}
fn lapic_write(base:u64,offset:usize,value:u32){
    unsafe{
        if base==X2APIC_TRANSPORT {msr::write(0x800+(offset as u32>>4),value as u64);}
        else {core::ptr::write_volatile((base as usize+offset) as *mut u32,value);}
    }
}
fn send_fixed_ipi(base:u64,apic:u32,vector:u8)->bool{
    if base==0{return false;}
    if base==X2APIC_TRANSPORT {
        // x2APIC ICR is one 64-bit MSR; no xAPIC delivery-status polling.
        core::sync::atomic::fence(Ordering::SeqCst);
        unsafe{msr::write(0x830,((apic as u64)<<32)|0x4000|vector as u64);}
        return true;
    }
    if apic>=255 || !wait_until(||lapic_read(base,0x300)&(1<<12)==0){return false;}
    lapic_write(base,0x310,apic<<24);
    lapic_write(base,0x300,0x4000|vector as u32);
    wait_until(||lapic_read(base,0x300)&(1<<12)==0)
}
fn wait_until(mut f:impl FnMut()->bool)->bool{
    for _ in 0..SPIN_LIMIT{
        if f(){return true;}
        core::hint::spin_loop();
    }
    f()
}
fn send_worker_ipi(apic:u32)->bool{
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    send_fixed_ipi(base,apic,WORKER_IPI_VECTOR)
}

// Measure against sixteen intervals of the already-programmed 1 kHz PIT.
// A longer calibration window reduces MMIO and IRQ-boundary jitter. Use
// the rational PIT rate rather than assuming a firmware timer frequency.
fn calibrate_period(base:u64)->Option<u32>{
    lapic_write(base,LAPIC_TIMER,MASKED|WORKER_TIMER_VECTOR as u32);
    lapic_write(base,LAPIC_DIVIDE,0b0011); // divide by 16
    const WINDOW:u64=16;
    let epoch=idt::timer_ticks();
    if !wait_until(||idt::timer_ticks()!=epoch){return None;}
    let start=idt::timer_ticks();
    lapic_write(base,LAPIC_INITIAL,u32::MAX);
    // Wait one reference tick at a time, retaining the bounded probe wait.
    for step in 1..=WINDOW {
        if !wait_until(||idt::timer_ticks().saturating_sub(start)>=step){
            lapic_write(base,LAPIC_INITIAL,0);return None;
        }
    }
    let remaining=lapic_read(base,LAPIC_CURRENT);
    let ticks=idt::timer_ticks().saturating_sub(start);
    lapic_write(base,LAPIC_INITIAL,0);
    let elapsed=(u32::MAX-remaining) as u64;
    if remaining==0 || ticks<WINDOW || elapsed<ticks*16 {return None;}
    let denominator=ticks*super::clock::PIT_DIVISOR*super::clock::MTSS_TIMER_HZ;
    let reload=(elapsed*super::clock::PIT_HZ+denominator/2)/denominator;
    u32::try_from(reload).ok().filter(|n|*n!=0)
}

#[cfg(not(feature="hw-smp-mtss"))]
fn run_ap_workers(cpu:usize)->!{
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if base==0 || (base==X2APIC_TRANSPORT)!=local_x2apic(){park();}
    // This changes only the AP's local registers; leave the BSP PIC/PIT alone.
    lapic_write(base,0x80,0);
    lapic_write(base,0x350,MASKED); // LINT0: no legacy PIC delivery on APs
    lapic_write(base,0x360,MASKED); // LINT1: isolated probe
    lapic_write(base,0x370,MASKED); // error LVT
    lapic_write(base,0xf0,0x100|super::apic::SPURIOUS_VECTOR as u32);
    let Some(period)=calibrate_period(base) else{park();};
    // The second worker has a private stack and a synthetic interrupt return
    // frame matching the 15 GPR pushes plus the five x86-64 IRETQ words.
    // First worker starts normally on the AP bootstrap stack.
    let top=unsafe{core::ptr::addr_of_mut!(WORKER_STACKS[cpu].0).cast::<u8>().add(WORKER_STACK_SIZE)} as u64;
    let mut frame=[0u64;20];
    frame[9]=(cpu*2+1) as u64; // RDI
    frame[15]=__mirage_ap_worker as usize as u64;
    frame[16]=gdt::KERNEL_CODE_SELECTOR as u64;
    frame[17]=0x202;
    frame[18]=top;
    frame[19]=gdt::KERNEL_DATA_SELECTOR as u64;
    let rsp=top-core::mem::size_of_val(&frame) as u64;
    unsafe{core::ptr::write(rsp as *mut [u64;20],frame);}
    AP_WORKER_RSP[cpu*2+1].store(rsp,Ordering::Release);
    AP_WORKER_PERIOD[cpu].store(period as u64,Ordering::Release);
    lapic_write(base,LAPIC_TIMER,(1<<17)|WORKER_TIMER_VECTOR as u32);
    lapic_write(base,LAPIC_INITIAL,period);
    // Interrupts remain disabled until the assembly worker is entered.
    unsafe{__mirage_ap_worker(cpu*2)}
}

// Restricted ring-0 workers have independent stacks and complete GPR frames.
// They use no SIMD, Rust, shared Kernel object, user address spaces, or locks.
// The ISR swaps saved RSPs and returns directly into the other context.
core::arch::global_asm!(r#"
    .section .text
    .global __mirage_ap_worker
    .type __mirage_ap_worker,@function
__mirage_ap_worker:
    sti
1:
    lea rax,[rip+AP_WORKER_IDLE]
    cmp qword ptr [rax],0
    jne 2f
    lea rax,[rip+AP_WORKER_COUNT]
    lock inc qword ptr [rax+rdi*8]
    jmp 1b
2:
    hlt
    jmp 2b

    .macro AP_SAVE
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    .endm
    .macro AP_RESTORE
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    iretq
    .endm

    .global __mirage_ap_worker_timer
    .type __mirage_ap_worker_timer,@function
__mirage_ap_worker_timer:
    AP_SAVE
    lea r8,[rip+AP_WORKER_TICKS]
    jmp 3f

    .global __mirage_ap_worker_ipi
    .type __mirage_ap_worker_ipi,@function
__mirage_ap_worker_ipi:
    AP_SAVE
    lea r8,[rip+AP_WORKER_IPIS]
3:
    mov rcx,gs:[24]
    lock inc qword ptr [r8+rcx*8]
    lea rdx,[rip+AP_WORKER_SLOT]
    mov rax,[rdx+rcx*8]
    lea rsi,[rcx*2+rax]
    xor rax,1
    lea rdi,[rcx*2+rax]
    lea rbx,[rip+AP_WORKER_RSP]
    mov [rbx+rsi*8],rsp
    mov rsi,[rbx+rdi*8]
    test rsi,rsi
    jz 4f
    mov [rdx+rcx*8],rax
    lea rbx,[rip+AP_WORKER_SWITCHES]
    lock inc qword ptr [rbx+rcx*8]
    mov rsp,rsi
4:
    mov rax,[rip+AP_WORKER_LAPIC]
    cmp rax,-1
    jne 91f
    mov ecx,0x80b
    xor eax,eax
    xor edx,edx
    wrmsr
    jmp 92f
91:
    mov dword ptr [rax+0xb0],0
92:
    AP_RESTORE
"#);

#[cfg(feature="hw-smp-mtss")]
use super::{ThreadSliceRunContext,ThreadRunOutcome,paging};
#[cfg(feature="hw-smp-mtss")]
use crate::kernel::{thread::{CpuContext,FpuState,ThreadId},process::ProcessId};

#[cfg(feature="hw-smp-mtss")]
static DISPATCH_READY:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
#[cfg(feature="hw-smp-mtss")]
static DISPATCH_CURSOR:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static DISPATCH_COUNTS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-smp-mtss")]
static PREEMPT_COUNTS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-smp-mtss")]
static LAST_EXECUTOR:[AtomicU64;crate::kernel::thread::MAX_THREADS]=[const{AtomicU64::new(0)};crate::kernel::thread::MAX_THREADS];
#[cfg(feature="hw-smp-mtss")]
static MIGRATIONS:AtomicU64=AtomicU64::new(0);

#[cfg(feature="hw-smp-mtss")]
pub(super) fn diagnostic_cpu_counts(cpu: usize) -> (u64, u64, Option<u64>) {
    let dispatch = DISPATCH_COUNTS[cpu].load(Ordering::Relaxed);
    let preempt = PREEMPT_COUNTS[cpu].load(Ordering::Relaxed);
    #[cfg(feature="hw-smp-next")]
    let local = Some(LOCAL_SYSCALLS[cpu].load(Ordering::Relaxed));
    #[cfg(not(feature="hw-smp-next"))]
    let local = None;
    (dispatch, preempt, local)
}
#[cfg(feature="hw-smp-mtss")]
pub(super) fn diagnostic_totals() -> (u64, u64) {
    (MIGRATIONS.load(Ordering::Relaxed), PEAK_ACTIVE.load(Ordering::Relaxed))
}

// Owned per-CPU mailboxes: no borrowed TCB or mutable Kernel crosses CPUs.
// Stage on BSP, publish independently, join before mutable kernel work.
#[cfg(feature="hw-smp-mtss")]
#[derive(Clone,Copy)]
struct DispatchWork { thread:u64, process:u64, root:u64, context:CpuContext, fpu:FpuState, identity:Option<super::DispatchIdentity>, elapsed_ns:u128,quanta:u64,preemptions:u64 }
#[cfg(feature="hw-smp-mtss")]
struct DispatchMailbox {
    state:AtomicU64,
    work:core::cell::UnsafeCell<core::mem::MaybeUninit<DispatchWork>>,
    result:core::cell::UnsafeCell<core::mem::MaybeUninit<ThreadRunOutcome>>,
}
#[cfg(feature="hw-smp-mtss")]
unsafe impl Sync for DispatchMailbox {}
#[cfg(feature="hw-smp-mtss")]
impl DispatchMailbox {
    const fn new()->Self {Self{state:AtomicU64::new(0),work:core::cell::UnsafeCell::new(core::mem::MaybeUninit::uninit()),result:core::cell::UnsafeCell::new(core::mem::MaybeUninit::uninit())}}
}
#[cfg(feature="hw-smp-mtss")]
static DISPATCH:[DispatchMailbox;MAX_CORES]=[const{DispatchMailbox::new()};MAX_CORES];

#[cfg(feature="hw-smp-mtss")]
pub(super) fn next_dispatch_cpu()->usize {
    for _ in 0..MAX_CORES {
        let n=(DISPATCH_CURSOR.fetch_add(1,Ordering::Relaxed) as usize)%MAX_CORES;
        if n==0 || DISPATCH_READY[n].load(Ordering::Acquire){return n;}
    }
    0
}


#[cfg(feature="hw-smp-mtss")]
static EXECUTOR_PARKED:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
#[cfg(feature="hw-smp-mtss")]
static ACTIVE_COUNT:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static WINDOW_QUANTA:AtomicU64=AtomicU64::new(1);
#[cfg(feature="hw-smp-mtss")]
static WINDOW_DRAIN:AtomicBool=AtomicBool::new(false);
#[cfg(feature="hw-smp-mtss")]
static LOCAL_CONTINUATIONS:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
pub(crate) fn local_continuations()->u64{LOCAL_CONTINUATIONS.load(Ordering::Relaxed)}
#[cfg(feature="hw-smp-mtss")]
static PEAK_ACTIVE:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static REPORTED_PEAK:AtomicU64=AtomicU64::new(0);

#[cfg(feature="hw-smp-mtss")]
pub(super) fn executor_mask()->CpuSet {
    let mut mask=CpuSet::BSP;
    for cpu in 1..MAX_CORES{if DISPATCH_READY[cpu].load(Ordering::Acquire){mask.insert(cpu);}}
    mask
}

#[cfg(feature="hw-smp-mtss")]
pub(super) fn stage_dispatch(cpu:usize,thread:ThreadId,process:ProcessId,root:u64,context:CpuContext,fpu:FpuState,identity:Option<super::DispatchIdentity>){
    assert!(cpu<MAX_CORES && executor_mask().contains(cpu));
    let slot=&DISPATCH[cpu];
    assert_eq!(slot.state.load(Ordering::Acquire),0);
    unsafe{(*slot.work.get()).write(DispatchWork{thread:thread.raw(),process:process.raw(),root,context,fpu,identity,elapsed_ns:0,quanta:0,preemptions:0});}
}

#[cfg(feature="hw-smp-mtss")]
fn execute_slot(cpu:usize){
    let slot=&DISPATCH[cpu];
    let mut work=unsafe{(*slot.work.get()).assume_init_read()};
    let outcome=execute_work(cpu,&mut work,WINDOW_QUANTA.load(Ordering::Acquire));
    unsafe{(*slot.work.get()).write(work);(*slot.result.get()).write(outcome);}
    slot.state.store(3,Ordering::Release);
}

#[cfg(feature="hw-smp-mtss")]
fn execute_work(cpu:usize,work:&mut DispatchWork,limit:u64)->ThreadRunOutcome {
    work.quanta+=1;
    let active=ACTIVE_COUNT.fetch_add(1,Ordering::AcqRel)+1;
    PEAK_ACTIVE.fetch_max(active,Ordering::AcqRel);
    // The LAPIC/PIT still bounds the execution quantum. A cheap IRQ
    // epoch check replaces an HPET MMIO read on every local syscall retry.
    let mut start_tick=super::timer_ticks();
    let user_before=super::user_execution_ns(cpu);
    #[cfg(feature="hw-mtss-clock")]
    let mut deadline=if cpu!=0{arm_ap_slice(cpu)}else{false};
    // Keep immutable identity queries on the same hardware executor.
    // Bound consecutive fast returns so the BSP can service signals, VM
    // edits and other tasks even if a user loop generates only syscalls.
    #[cfg(feature="hw-smp-next")]
    let mut local_returns=0u32;
    let outcome=loop {
        let outcome=super::run_local_thread_slice(ThreadSliceRunContext{
            core_index:cpu,thread:ThreadId::new(work.thread),process:ProcessId::new(work.process),
            address_space_root:work.root,kernel_stack_top:gdt::kernel_stack_top(cpu),
            context:&mut work.context,
        },&mut work.fpu);
        if outcome==ThreadRunOutcome::TimerPreempted{
            work.preemptions+=1;
            // With no queued competitors, retain this CPU's admitted
            // thread for another hardware quantum. No mutable kernel or
            // foreign user root is touched during the independent window.
            if work.quanta<limit&&!WINDOW_DRAIN.load(Ordering::Acquire){
                work.quanta+=1;
                LOCAL_CONTINUATIONS.fetch_add(1,Ordering::Relaxed);
                start_tick=super::timer_ticks();
                #[cfg(feature="hw-smp-next")]
                {local_returns=0;}
                #[cfg(feature="hw-mtss-clock")]
                if cpu!=0{stop_ap_slice(deadline);deadline=arm_ap_slice(cpu);}
                continue;
            }
        }
        #[cfg(feature="hw-smp-next")]
        if let ThreadRunOutcome::Syscall(trap)=outcome {
            use crate::kernel::syscall::SyscallNumber;
            let local=match SyscallNumber::from_raw(trap.number){
                Some(SyscallNumber::GetPid)=>Some(work.process),
                Some(SyscallNumber::Gettid)=>Some(work.thread),
                Some(SyscallNumber::SchedGetcpu)=>Some(cpu as u64),
                Some(number)=>work.identity.and_then(|id|id.query(number,trap.args[0],work.process)),
                None=>None,
            };
            if let Some(value)=local.filter(|_|work.process!=1){
                work.context.write_syscall_result(value);
                LOCAL_SYSCALLS[cpu].fetch_add(1,Ordering::Relaxed);
                local_returns+=1;
                if local_returns<32 && super::timer_ticks()==start_tick{
                    continue;
                }
                break ThreadRunOutcome::TimeSliceComplete;
            }
        }
        break outcome;
    };
    // An actual syscall/fault or expired window requests that all
    // other executors stop at their next timer/return boundary.
    if limit>1{WINDOW_DRAIN.store(true,Ordering::Release);}
    #[cfg(feature="hw-mtss-clock")]
    if cpu!=0{stop_ap_slice(deadline);}
    work.elapsed_ns=work.elapsed_ns.saturating_add(super::user_execution_ns(cpu).saturating_sub(user_before) as u128);
    ACTIVE_COUNT.fetch_sub(1,Ordering::AcqRel);
    // Return to the shared kernel root before acknowledging quiescence.
    assert!(paging::switch_address_space(0).is_some());
    outcome
}

#[cfg(feature="hw-smp-mtss")]
static WAKE_IPIS:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static WAKE_FALLBACKS:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static WAKE_SUPPRESSED:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static BATCHES:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
static SINGLETONS:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-mtss")]
pub(super) fn diagnostic_coordination()->(u64,u64,u64){
    (WAKE_SUPPRESSED.load(Ordering::Relaxed),BATCHES.load(Ordering::Relaxed),SINGLETONS.load(Ordering::Relaxed))
}
#[cfg(feature="hw-smp-mtss")]
pub(super) fn wake_executor(cpu:usize){
    // Mailbox publication precedes this exchange. The AP publishes PARKED
    // then rechecks its mailboxes before STI/HLT. SC operations close the
    // check-to-sleep race; the periodic timer remains a fallback.
    if !EXECUTOR_PARKED[cpu].swap(false,Ordering::SeqCst){
        WAKE_SUPPRESSED.fetch_add(1,Ordering::Relaxed);return;
    }
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if send_fixed_ipi(base,EXPECTED[cpu].load(Ordering::Acquire) as u32,0xe5){
        WAKE_IPIS.fetch_add(1,Ordering::Relaxed);
    }else{
        // Mailbox remains published; the periodic LAPIC tick is the fallback.
        WAKE_FALLBACKS.fetch_add(1,Ordering::Relaxed);
    }
}
#[cfg(feature="hw-smp-mtss")]
pub(super) fn diagnostic_wakes()->(u64,u64){
    (WAKE_IPIS.load(Ordering::Relaxed),WAKE_FALLBACKS.load(Ordering::Relaxed))
}
#[cfg(feature="hw-smp-mtss")]
pub(super) fn diagnostic_timer_reload(cpu:usize)->u64{
    AP_WORKER_PERIOD.get(cpu).map(|v|v.load(Ordering::Relaxed)).unwrap_or(0)
}
#[cfg(feature="hw-smp-mtss")]
pub(super) fn execute_dispatch_batch(mask:CpuSet,quanta:u64){
    assert!(!mask.is_empty() && mask.is_subset(executor_mask()));
    assert!(paging::switch_address_space(0).is_some());
    #[cfg(feature="hw-smp-next")]
    let tlb_ticket=begin_tlb_shootdown();
    WINDOW_DRAIN.store(false,Ordering::Relaxed);
    WINDOW_QUANTA.store(quanta.clamp(1,4),Ordering::Release);
    BATCHES.fetch_add(1,Ordering::Relaxed);
    if mask.count()==1{SINGLETONS.fetch_add(1,Ordering::Relaxed);}
    for cpu in 0..MAX_CORES {
        if mask.contains(cpu){
            assert_eq!(DISPATCH[cpu].state.load(Ordering::Acquire),0);
            DISPATCH[cpu].state.store(if cpu==0{2}else{1},Ordering::SeqCst);
        }
    }
    // Publish all mailboxes before sending the wake IPIs.
    for cpu in 1..MAX_CORES {if mask.contains(cpu){wake_executor(cpu);}}
    // No all-AP start rendezvous. A published executor can begin immediately.
    // The completion join is mandatory until VM and syscall ownership changes.
    if mask.contains(0){execute_slot(0);}
    for cpu in 0..MAX_CORES{if mask.contains(cpu){
        while DISPATCH[cpu].state.load(Ordering::Acquire)!=3{core::hint::spin_loop();}
    }}
    assert_eq!(ACTIVE_COUNT.load(Ordering::Acquire),0);
    #[cfg(feature="hw-smp-next")]
    finish_tlb_shootdown(tlb_ticket);
    #[cfg(feature="hw-smp-next")]
    for cpu in 0..MAX_CORES{
        if LOCAL_SYSCALLS[cpu].load(Ordering::Acquire)>0 && !LOCAL_SYSCALL_REPORTED[cpu].swap(true,Ordering::Relaxed){
            crate::kprintln!("[MTSS-SMP] cpu={} local identity/CPU syscall completed",cpu);
        }
    }
    let peak=PEAK_ACTIVE.load(Ordering::Acquire);
    if peak>REPORTED_PEAK.load(Ordering::Relaxed){
        REPORTED_PEAK.store(peak,Ordering::Relaxed);
        crate::kprintln!("[MTSS-SMP] batch_mask={:#x} selected_cpus={} overlapping_dispatch_windows={} (all executors joined)",mask,mask.count(),peak);
    }
}

#[cfg(feature="hw-smp-mtss")]
pub(super) fn collect_dispatch(cpu:usize)->(CpuContext,FpuState,ThreadRunOutcome,u128,u64){
    let slot=&DISPATCH[cpu];
    assert_eq!(slot.state.load(Ordering::Acquire),3);
    let work=unsafe{(*slot.work.get()).assume_init_read()};
    let outcome=unsafe{(*slot.result.get()).assume_init_read()};
    slot.state.store(0,Ordering::Release);
    account_dispatch(cpu,&work,outcome);
    (work.context,work.fpu,outcome,work.elapsed_ns,work.quanta)
}

#[cfg(feature="hw-smp-mtss")]
fn account_dispatch(cpu:usize,work:&DispatchWork,outcome:ThreadRunOutcome){
    if outcome!=ThreadRunOutcome::UserEntryInvalid{
        if DISPATCH_COUNTS[cpu].fetch_add(work.quanta,Ordering::Relaxed)==0{
            crate::kprintln!("[MTSS-SMP] cpu={} first real ring3 slice thread={} pid={} outcome={:?}",cpu,work.thread,work.process,outcome);
        }
        if work.preemptions!=0 && PREEMPT_COUNTS[cpu].fetch_add(work.preemptions,Ordering::Relaxed)==0{
            crate::kprintln!("[MTSS-SMP] cpu={} first hardware user timer preemption",cpu);
        }
        // Tagged telemetry (collisions replace old samples, never admit work).
        // Nine bits are required for the 1-based identity of executor 255.
        if work.thread<=u64::MAX>>9{
            let tag=(work.thread<<9)|(cpu as u64+1);
            let old=LAST_EXECUTOR[work.thread as usize%LAST_EXECUTOR.len()].swap(tag,Ordering::Relaxed);
            if old>>9==work.thread && old&511!=0 && old&511!=cpu as u64+1{
                let n=MIGRATIONS.fetch_add(1,Ordering::Relaxed)+1;
                // Counters remain live, but do not spam the interactive shell.
                if n==1{crate::kprintln!("[MTSS-SMP] migrations={} thread={} from={} to={}",n,work.thread,(old&511)-1,cpu);}
            }
        }
    }
}

#[cfg(feature="hw-smp-mtss")]
pub(super) fn dispatch_remote(run:ThreadSliceRunContext<'_>,fpu:&mut FpuState)->ThreadRunOutcome{
    let cpu=run.core_index;
    if cpu==0 || cpu>=MAX_CORES || !DISPATCH_READY[cpu].load(Ordering::Acquire){return ThreadRunOutcome::UserEntryInvalid;}
    stage_dispatch(cpu,run.thread,run.process,run.address_space_root,*run.context,*fpu,None);
    let mut mask=CpuSet::EMPTY;
    mask.insert(cpu);
    execute_dispatch_batch(mask,1);
    let (context,fx,outcome,_,_)=collect_dispatch(cpu);
    *run.context=context;*fpu=fx;
    if paging::switch_address_space(run.address_space_root).is_none(){return ThreadRunOutcome::UserEntryInvalid;}
    outcome
}

#[cfg(feature="nvme-msix")]
pub(super) fn nvme_irq_target()->Option<u32>{
    // Start with physical xAPIC MSI-X addressing (no interrupt remapper).
    if local_x2apic(){return None;}
    (1..MAX_CORES).rev().find_map(|cpu|{
        if !DISPATCH_READY[cpu].load(Ordering::Acquire){return None;}
        let apic=EXPECTED[cpu].load(Ordering::Acquire);
        (apic<255).then_some(apic as u32)
    })
}

// The MSI-X vector is shared. The owner of each outstanding batch publishes
// one waiter, indexed by its first exclusively claimed I/O queue. An ISR
// never takes a lane lock, dereferences a request, or waits for the ICR.
#[cfg(feature="nvme-msix")]
static NVME_WAITERS: [AtomicU64; super::nvme::MAX_IO_QUEUES] =
    [const { AtomicU64::new(u64::MAX) }; super::nvme::MAX_IO_QUEUES];

#[cfg(feature="nvme-msix")]
pub(super) fn wake_nvme_waiters() {
    let base = AP_WORKER_LAPIC.load(Ordering::Acquire);
    if base == 0 || base == X2APIC_TRANSPORT { return; }
    let local = lapic_read(base, 0x20) >> 24;
    for waiter in &NVME_WAITERS {
        let target = waiter.load(Ordering::SeqCst);
        if target >= 255 || target as u32 == local { continue; }
        // If another IPI is still in flight the local watchdog wakes this
        // owner. Never stall the completion ISR on a busy APIC.
        if lapic_read(base, 0x300) & (1 << 12) == 0 {
            lapic_write(base, 0x310, (target as u32) << 24);
            lapic_write(base, 0x300, 0x4000 | 0xe5);
        }
    }
}

#[cfg(feature="nvme-msix")]
pub(super) fn sleep_nvme(lane: usize, observed: u64) -> bool {
    let Some(cpu) = super::diagnostic_current_cpu() else { return false; };
    let base = AP_WORKER_LAPIC.load(Ordering::Acquire);
    if base == 0 || base == X2APIC_TRANSPORT { return false; }
    if cpu == 0 {
        // Do not open an IRQ-disabled critical section on the BSP. The
        // periodic PIT is the BSP's lost-interrupt watchdog.
        if !super::interrupts::are_enabled() || idt::timer_ticks() == 0 { return false; }
    } else if !DISPATCH_READY[cpu].load(Ordering::Acquire) {
        return false;
    }
    #[cfg(feature="hw-mtss-kthreads")]
    if super::KTHREAD_CONTEXT[cpu].load(Ordering::Acquire) != 0 { return false; }
    super::interrupts::without_interrupts(|| {
        let waiter = &NVME_WAITERS[lane];
        waiter.store((lapic_read(base, 0x20) >> 24) as u64, Ordering::SeqCst);
        // The ISR increments the epoch before scanning waiters. Either it
        // saw our publication, or we see the increment and skip the halt.
        if super::nvme::completion_epoch() == observed {
            super::nvme::HALT_WAITS.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature="hw-mtss-clock")]
            if cpu != 0 {
                // AP storage work runs outside a user/kernel thread slice.
                // Its idle one-shot may have expired before the request.
                lapic_write(base, LAPIC_TIMER, 0xe2);
                lapic_write(base, LAPIC_INITIAL, AP_WORKER_PERIOD[cpu].load(Ordering::Acquire) as u32);
            }
            unsafe { core::arch::asm!("sti", "hlt", "cli", options(nostack)); }
        }
        waiter.store(u64::MAX, Ordering::SeqCst);
    });
    true
}

#[cfg(feature="hw-smp-mtss")]
pub(super) fn ack_dispatch_timer(){
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if base!=0 {lapic_write(base,0xb0,0);}
}

// Scoped kernel work is published only by the BSP at a syscall/dispatch
// boundary. APs use the shared kernel root, never a borrowed user mapping.
// A separate mailbox prevents confusion with MTSS user-context ownership.
#[cfg(feature="qfs-mtss-workers")]
struct StorageMailbox {
    state: AtomicU64,
    job: core::cell::UnsafeCell<core::mem::MaybeUninit<StorageJob>>,
}
#[cfg(feature="qfs-mtss-workers")]
#[derive(Clone,Copy)]
struct StorageJob {
    context: usize,
    index: usize,
    call: unsafe fn(usize,usize),
}
#[cfg(feature="qfs-mtss-workers")]
unsafe impl Sync for StorageMailbox {}
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_WORK:[StorageMailbox;MAX_CORES]=[const{
    StorageMailbox{state:AtomicU64::new(0),job:core::cell::UnsafeCell::new(core::mem::MaybeUninit::uninit())}
};MAX_CORES];
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_ACTIVE:AtomicBool=AtomicBool::new(false);
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_REPORTED:AtomicBool=AtomicBool::new(false);
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_CURSOR:AtomicU64=AtomicU64::new(0);
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_COMPLETED:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="qfs-mtss-workers")]
static STORAGE_NS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="qfs-mtss-workers")]
pub(super) fn diagnostic_storage_work(cpu:usize)->(u64,u64){
    (STORAGE_COMPLETED[cpu].load(Ordering::Relaxed),STORAGE_NS[cpu].load(Ordering::Relaxed))
}

#[cfg(feature="qfs-mtss-workers")]
pub(super) fn run_storage_workers<F:Fn(usize)+Sync>(count:usize,work:&F)->bool {
    if count==0 || count>=MAX_CORES ||
        STORAGE_ACTIVE.compare_exchange(false,true,Ordering::AcqRel,Ordering::Relaxed).is_err(){
        return false;
    }
    let mut cpus=[0usize;MAX_CORES];
    let mut found=0;
    let first=(STORAGE_CURSOR.load(Ordering::Relaxed) as usize)%(MAX_CORES-1);
    for offset in 0..MAX_CORES-1 {
        let cpu=1+(first+offset)%(MAX_CORES-1);
        #[cfg(feature="qfs-async-writeback")]
        if background_qfs::busy(cpu){continue;}
        if DISPATCH_READY[cpu].load(Ordering::Acquire) &&
            DISPATCH[cpu].state.load(Ordering::Acquire)==0 &&
            STORAGE_WORK[cpu].state.load(Ordering::Acquire)==0 && OWNED_IO[cpu].state.load(Ordering::Acquire)==0 {
            cpus[found]=cpu;found+=1;
            if found==count{break;}
        }
    }
    if found!=count{
        STORAGE_ACTIVE.store(false,Ordering::Release);return false;
    }
    STORAGE_CURSOR.store(cpus[count-1] as u64,Ordering::Relaxed);
    unsafe fn invoke<F:Fn(usize)+Sync>(context:usize,index:usize){
        // The BSP cannot return until every published worker has joined.
        let work=unsafe{&*(context as *const F)};
        work(index);
    }
    for index in 0..count{
        let slot=&STORAGE_WORK[cpus[index]];
        unsafe{(*slot.job.get()).write(StorageJob{context:work as *const F as usize,index,call:invoke::<F>});}
        slot.state.store(1,Ordering::SeqCst);
    }
    for &cpu in &cpus[..count]{wake_executor(cpu);}
    // Do not timeout after publishing borrowed work: that would invalidate
    // live pointers. Periodic AP timers remain the wake fallback.
    for &cpu in &cpus[..count]{
        let slot=&STORAGE_WORK[cpu];
        while slot.state.load(Ordering::Acquire)!=2{core::hint::spin_loop();}
        slot.state.store(0,Ordering::Release);
    }
    STORAGE_ACTIVE.store(false,Ordering::Release);
    if !STORAGE_REPORTED.swap(true,Ordering::Relaxed){
        crate::kprintln!("[QFS-MTSS] joined kernel storage workers cpus={:?}",&cpus[..count]);
    }
    true
}
#[cfg(feature="qfs-mtss-workers")]
fn service_storage_slot(cpu:usize)->bool{
    let slot=&STORAGE_WORK[cpu];
    if slot.state.load(Ordering::Acquire)!=1{return false;}
    let job=unsafe{(*slot.job.get()).assume_init_read()};
    // No VM edits or user execution while the BSP is joining this job.
    let start=crate::kernel::time::KERNEL_TIME.now().as_nanos();
    unsafe{(job.call)(job.context,job.index);}
    STORAGE_COMPLETED[cpu].fetch_add(1,Ordering::Relaxed);
    let elapsed=crate::kernel::time::KERNEL_TIME.now().as_nanos().saturating_sub(start);
    STORAGE_NS[cpu].fetch_add(elapsed.min(u64::MAX as u128) as u64,Ordering::Relaxed);
    slot.state.store(2,Ordering::Release);
    true
}

// Independently published, owned device requests. No user pointer, borrowed
// closure, inode lease or QFS object crosses the mailbox boundary. BSP
// reserves and collects; the AP owns the payload exclusively in state 1.
// A completed slot stays pinned until the matching generation is collected.
#[cfg(feature="qfs-mtss-workers")]
const OWNED_IO_BYTES:usize=4096;
#[cfg(feature="qfs-mtss-workers")]
struct OwnedIo{
    device:&'static (dyn crate::kernel::device::BlockStorageDevice+Sync),
    first:u64,write:bool,bytes:[u8;OWNED_IO_BYTES],
    result:Option<Result<usize,crate::kernel::device::DeviceError>>,
}
#[cfg(feature="qfs-mtss-workers")]
struct OwnedMailbox{
    state:AtomicU64,generation:AtomicU64,
    payload:core::cell::UnsafeCell<core::mem::MaybeUninit<OwnedIo>>,
}
#[cfg(feature="qfs-mtss-workers")]
unsafe impl Sync for OwnedMailbox{}
#[cfg(feature="qfs-mtss-workers")]
static OWNED_IO:[OwnedMailbox;MAX_CORES]=[const{OwnedMailbox{
    state:AtomicU64::new(0),generation:AtomicU64::new(0),
    payload:core::cell::UnsafeCell::new(core::mem::MaybeUninit::uninit())
}};MAX_CORES];
#[cfg(feature="qfs-mtss-workers")]
pub(crate) struct OwnedIoPair{cpus:[usize;2],generations:[u64;2]}
#[cfg(feature="qfs-mtss-workers")]
pub(crate) fn owned_storage_active()->usize{
    OWNED_IO.iter().filter(|s|s.state.load(Ordering::Acquire)!=0).count()
}
#[cfg(feature="qfs-mtss-workers")]
pub(crate) fn submit_owned_pair(
    device:&'static (dyn crate::kernel::device::BlockStorageDevice+Sync),
    first:u64,source:Option<&[u8]>,
)->Option<OwnedIoPair>{
    if super::diagnostic_current_cpu()!=Some(0){return None;}
    let block=device.sector_size();
    if block==0 || OWNED_IO_BYTES%block!=0 || source.is_some_and(|b|b.len()!=2*OWNED_IO_BYTES){return None;}
    let sectors=(OWNED_IO_BYTES/block) as u64;
    if first.checked_add(2*sectors).is_none_or(|end|end>device.sector_count()){return None;}
    let mut pair=OwnedIoPair{cpus:[0;2],generations:[0;2]};
    let mut found=0;
    let cursor=(STORAGE_CURSOR.load(Ordering::Relaxed) as usize)%(MAX_CORES-1);
    for offset in 0..MAX_CORES-1{
        let cpu=1+(cursor+offset)%(MAX_CORES-1);
        #[cfg(feature="qfs-async-writeback")]
        if background_qfs::busy(cpu){continue;}
        if !DISPATCH_READY[cpu].load(Ordering::Acquire)||
            DISPATCH[cpu].state.load(Ordering::Acquire)!=0||
            STORAGE_WORK[cpu].state.load(Ordering::Acquire)!=0{continue;}
        if OWNED_IO[cpu].state.compare_exchange(0,3,Ordering::AcqRel,Ordering::Relaxed).is_err(){continue;}
        pair.cpus[found]=cpu;found+=1;
        if found==2{break;}
    }
    if found!=2{
        for &cpu in &pair.cpus[..found]{OWNED_IO[cpu].state.store(0,Ordering::Release);}
        return None;
    }
    STORAGE_CURSOR.store(pair.cpus[1] as u64,Ordering::Relaxed);
    for i in 0..2{
        let slot=&OWNED_IO[pair.cpus[i]];
        pair.generations[i]=slot.generation.fetch_add(1,Ordering::Relaxed)+1;
        let mut job=OwnedIo{device,first:first+i as u64*sectors,write:source.is_some(),bytes:[0;OWNED_IO_BYTES],result:None};
        if let Some(data)=source{job.bytes.copy_from_slice(&data[i*OWNED_IO_BYTES..(i+1)*OWNED_IO_BYTES]);}
        unsafe{(*slot.payload.get()).write(job);}
        slot.state.store(1,Ordering::SeqCst);
    }
    for &cpu in &pair.cpus{wake_executor(cpu);}
    Some(pair)
}
#[cfg(feature="qfs-mtss-workers")]
fn owned_pair_ready(pair:&OwnedIoPair)->bool{
    (0..2).all(|i|{
        let slot=&OWNED_IO[pair.cpus[i]];
        slot.generation.load(Ordering::Acquire)==pair.generations[i]&&slot.state.load(Ordering::Acquire)==2
    })
}
#[cfg(feature="qfs-mtss-workers")]
pub(crate) fn collect_owned_pair(pair:OwnedIoPair,mut output:Option<&mut [u8]>)->Result<(),crate::kernel::device::DeviceError>{
    use crate::kernel::device::DeviceError;
    assert_eq!(super::diagnostic_current_cpu(),Some(0));
    // Durability/read visibility fence. No early return or cancellation
    // after submission: the underlying extent may not be reused yet.
    while !owned_pair_ready(&pair){core::hint::spin_loop();}
    let mut result=Ok(());
    for &cpu in &pair.cpus{
        let job=unsafe{(*OWNED_IO[cpu].payload.get()).assume_init_ref()};
        match job.result{
            Some(Ok(OWNED_IO_BYTES))=>{},
            Some(Err(e))=>{result=Err(e);},
            _=>{result=Err(DeviceError::Unsupported);}
        }
    }
    if let Some(out)=output.as_mut(){
        if out.len()!=2*OWNED_IO_BYTES{result=Err(DeviceError::BufferTooSmall);}
        if result.is_ok(){
            for (i,&cpu) in pair.cpus.iter().enumerate(){
                let job=unsafe{(*OWNED_IO[cpu].payload.get()).assume_init_ref()};
                out[i*OWNED_IO_BYTES..(i+1)*OWNED_IO_BYTES].copy_from_slice(&job.bytes);
            }
        }
    }
    for &cpu in &pair.cpus{OWNED_IO[cpu].state.store(0,Ordering::Release);}
    result
}
#[cfg(feature="qfs-mtss-workers")]
fn service_owned_io(cpu:usize)->bool{
    let slot=&OWNED_IO[cpu];
    if slot.state.load(Ordering::Acquire)!=1{return false;}
    let job=unsafe{(*slot.payload.get()).assume_init_mut()};
    let start=crate::kernel::time::KERNEL_TIME.now().as_nanos();
    job.result=Some(if job.write{job.device.write_sectors(job.first,&job.bytes)}
        else{job.device.read_sectors(job.first,&mut job.bytes)});
    STORAGE_COMPLETED[cpu].fetch_add(1,Ordering::Relaxed);
    STORAGE_NS[cpu].fetch_add(crate::kernel::time::KERNEL_TIME.now().as_nanos().saturating_sub(start).min(u64::MAX as u128) as u64,Ordering::Relaxed);
    slot.state.store(2,Ordering::Release);
    true
}

// The background QFS transaction owns an Arc, never a pointer into
// Kernel. The AP runs on a separate stack, returns the Arc for BSP reaping,
// and can accept TLB/MSI-X interrupts while the filesystem gate is held.
#[cfg(feature="qfs-async-writeback")]
mod background_qfs{
    use super::*;
    use alloc::sync::Arc;
    use crate::kernel::{SharedQfs,sync::SpinLock};
    struct Job{root:Arc<SharedQfs>,now:u128}
    static JOB:SpinLock<Option<Job>>=SpinLock::new(None);
    static STATE:AtomicU64=AtomicU64::new(0);
    static CPU:AtomicU64=AtomicU64::new(0);
    static SUBMITTED:AtomicU64=AtomicU64::new(0);
    static COMPLETED:AtomicU64=AtomicU64::new(0);
    static ELAPSED:AtomicU64=AtomicU64::new(0);
    const STACK_BYTES:usize=128*1024;
    #[repr(align(64))]
    struct Stack([u8;STACK_BYTES]);
    static mut STACK:Stack=Stack([0;STACK_BYTES]);

    core::arch::global_asm!(r#"
        .section .text
        .global __mirage_qfs_background_stack
        .type __mirage_qfs_background_stack,@function
    __mirage_qfs_background_stack:
        push r12
        mov r12,rsp
        mov rsp,rdi
        and rsp,-16
        sti
        call __mirage_qfs_background_main
        cli
        mov rsp,r12
        pop r12
        ret
    "#);
    extern "C"{fn __mirage_qfs_background_stack(top:u64);}
    #[no_mangle]
    extern "C" fn __mirage_qfs_background_main(){
        let job=JOB.lock().take().expect("published background QFS job");
        job.root.service_writeback(job.now);
        // Never run the allocator destructor on an AP.
        *JOB.lock()=Some(job);
    }
    pub(super) fn reap(){
        if STATE.load(Ordering::Acquire)==2{
            let job=JOB.lock().take();
            STATE.store(0,Ordering::Release);
            drop(job);
        }
    }
    pub(super) fn inflight()->bool{
        reap();
        STATE.load(Ordering::Acquire)==1
    }
    pub(super) fn busy(cpu:usize)->bool{
        STATE.load(Ordering::SeqCst)==1&&CPU.load(Ordering::Acquire)==cpu as u64
    }
    pub(super) fn submit(root:Arc<SharedQfs>,now:u128)->bool{
        assert_eq!(super::super::diagnostic_current_cpu(),Some(0));
        if inflight(){return true;}
        let cursor=(STORAGE_CURSOR.load(Ordering::Relaxed) as usize)%(MAX_CORES-1);
        let Some(cpu)=(0..MAX_CORES-1).map(|offset|1+(cursor+offset)%(MAX_CORES-1)).find(|&cpu|{
            DISPATCH_READY[cpu].load(Ordering::Acquire)&&
            DISPATCH[cpu].state.load(Ordering::Acquire)==0&&
            STORAGE_WORK[cpu].state.load(Ordering::Acquire)==0&&
            OWNED_IO[cpu].state.load(Ordering::Acquire)==0
        })else{return false;};
        CPU.store(cpu as u64,Ordering::Relaxed);
        *JOB.lock()=Some(Job{root,now});
        SUBMITTED.fetch_add(1,Ordering::Relaxed);
        STATE.store(1,Ordering::SeqCst);
        wake_executor(cpu);
        true
    }
    pub(super) fn service(cpu:usize)->bool{
        if !busy(cpu){return false;}
        #[cfg(feature="hw-smp-next")]
        flush_pending_tlb(cpu);
        let start=crate::kernel::time::KERNEL_TIME.now().as_nanos();
        let top=unsafe{core::ptr::addr_of_mut!(STACK.0).cast::<u8>().add(STACK_BYTES)} as u64;
        unsafe{__mirage_qfs_background_stack(top);}
        let ns=crate::kernel::time::KERNEL_TIME.now().as_nanos().saturating_sub(start);
        ELAPSED.fetch_add(ns.min(u64::MAX as u128) as u64,Ordering::Relaxed);
        COMPLETED.fetch_add(1,Ordering::Relaxed);
        // AP no longer accesses JOB or the dedicated stack after release.
        STATE.store(2,Ordering::Release);
        true
    }
    pub(super) fn finish(){
        while STATE.load(Ordering::Acquire)==1{core::hint::spin_loop();}
        reap();
    }
    pub(super) fn diagnostics()->(u64,u64,u64){
        (SUBMITTED.load(Ordering::Relaxed),COMPLETED.load(Ordering::Relaxed),ELAPSED.load(Ordering::Relaxed))
    }
}
#[cfg(feature="qfs-async-writeback")]
pub(crate) fn qfs_background_inflight()->bool{background_qfs::inflight()}
#[cfg(feature="qfs-async-writeback")]
pub(crate) fn qfs_background_busy(cpu:usize)->bool{background_qfs::busy(cpu)}
#[cfg(feature="qfs-async-writeback")]
pub(crate) fn submit_qfs_background(root:alloc::sync::Arc<crate::kernel::SharedQfs>,now:u128)->bool{background_qfs::submit(root,now)}
#[cfg(feature="qfs-async-writeback")]
pub(crate) fn finish_qfs_background(){background_qfs::finish();}
#[cfg(feature="qfs-async-writeback")]
pub(crate) fn qfs_background_diagnostics()->(u64,u64,u64){background_qfs::diagnostics()}

// Boot-only request/ack handshake; sample each admitted CPU without
// reading a foreign CPU's MSRs or assuming identical TSC offsets.
#[cfg(feature="hw-mtss-clock")]
static TSC_REQUEST:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-mtss-clock")]
static TSC_SAMPLE:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-mtss-clock")]
fn service_tsc_sample(cpu:usize)->bool{
    if TSC_REQUEST[cpu].load(Ordering::Acquire)!=1{return false;}
    let value=if super::clock::invariant_tsc(){super::clock::read_tsc()}else{0};
    TSC_SAMPLE[cpu].store(value,Ordering::Relaxed);
    TSC_REQUEST[cpu].store(2,Ordering::Release);true
}
#[cfg(feature="hw-mtss-clock")]
pub(super) fn synchronize_tsc(hz:u64)->Option<[i64;MAX_CORES]>{
    let mut offsets=[0i64;MAX_CORES];
    let mask=executor_mask();
    for cpu in 1..MAX_CORES{
        if !mask.contains(cpu){continue;}
        let mut best=None;
        for _ in 0..5{
            let before=super::clock::read_tsc();
            TSC_REQUEST[cpu].store(1,Ordering::SeqCst);
            wake_executor(cpu);
            if !wait_until(||TSC_REQUEST[cpu].load(Ordering::Acquire)==2){return None;}
            let after=super::clock::read_tsc();
            let sample=TSC_SAMPLE[cpu].load(Ordering::Relaxed);
            TSC_REQUEST[cpu].store(0,Ordering::Release);
            if sample==0||after<before{return None;}
            let rtt=after-before;
            let offset=i64::try_from(before as i128+(rtt/2) as i128-sample as i128).ok()?;
            if best.is_none_or(|(old,_)|rtt<old){best=Some((rtt,offset));}
        }
        let (rtt,offset)=best?;
        // Reject high-jitter synchronization rather than silently using it.
        if rtt>hz/4000{return None;}
        offsets[cpu]=offset;
    }
    Some(offsets)
}

// One-shot AP slice timer; TSC deadline when advertised AND synchronized,
// otherwise LAPIC countdown. BSP retains the reference PIT.
#[cfg(feature="hw-mtss-clock")]
static DEADLINE_ARMS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-mtss-clock")]
static ONESHOT_ARMS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-mtss-clock")]
pub(super) fn arm_ap_slice(cpu:usize)->bool{
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    lapic_write(base,LAPIC_TIMER,MASKED|0xe2);
    lapic_write(base,LAPIC_INITIAL,0);
    let hz=super::clock::tsc_frequency();
    let deadline=hz!=0 && unsafe{core::arch::x86_64::__cpuid(1)}.ecx&(1<<24)!=0;
    if deadline{
        lapic_write(base,LAPIC_TIMER,(1<<18)|0xe2);
        // Serialize xAPIC MMIO LVT writes before the deadline MSR.
        core::sync::atomic::fence(Ordering::SeqCst);
        let target=super::clock::read_tsc().saturating_add(hz/1000);
        unsafe{msr::write(0x6e0,target);}
        DEADLINE_ARMS[cpu].fetch_add(1,Ordering::Relaxed);
    }else{
        lapic_write(base,LAPIC_TIMER,0xe2);
        lapic_write(base,LAPIC_INITIAL,AP_WORKER_PERIOD[cpu].load(Ordering::Relaxed) as u32);
        ONESHOT_ARMS[cpu].fetch_add(1,Ordering::Relaxed);
    }
    deadline
}
#[cfg(feature="hw-mtss-clock")]
pub(super) fn stop_ap_slice(deadline:bool){
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if deadline{unsafe{msr::write(0x6e0,0);}}
    lapic_write(base,LAPIC_TIMER,MASKED|0xe2);
    lapic_write(base,LAPIC_INITIAL,0);
}
#[cfg(feature="hw-mtss-clock")]
fn arm_idle_watchdog(base:u64,period:u32){
    // No periodic AP tick while parked. Retain a 20 ms one-shot watchdog
    // so failed wake IPIs cannot leave a published mailbox stranded.
    lapic_write(base,LAPIC_TIMER,0xe2);
    lapic_write(base,LAPIC_INITIAL,period.saturating_mul(20));
}
#[cfg(feature="hw-mtss-clock")]
pub(super) fn diagnostic_timer_arms(cpu:usize)->(u64,u64){
    (DEADLINE_ARMS[cpu].load(Ordering::Relaxed),ONESHOT_ARMS[cpu].load(Ordering::Relaxed))
}
#[cfg(feature="hw-smp-mtss")]
fn executor_has_work(cpu:usize)->bool{
    #[cfg(feature="hw-smp-next")]
    if user::published(cpu){return true;}
    if DISPATCH[cpu].state.load(Ordering::SeqCst)==1{return true;}
    #[cfg(feature="qfs-async-writeback")]
    if background_qfs::busy(cpu){return true;}
    #[cfg(feature="hw-mtss-kthreads")]
    if super::kthreads::has_work(cpu){return true;}
    #[cfg(feature="hw-mtss-clock")]
    if TSC_REQUEST[cpu].load(Ordering::SeqCst)==1{return true;}
    #[cfg(feature="qfs-mtss-workers")]
    if STORAGE_WORK[cpu].state.load(Ordering::SeqCst)==1 || OWNED_IO[cpu].state.load(Ordering::SeqCst)==1{return true;}
    false
}
#[cfg(feature="hw-smp-mtss")]
fn run_ap_workers(cpu:usize)->! {
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    if base==0 || (base==X2APIC_TRANSPORT)!=local_x2apic(){park();}
    lapic_write(base,0x80,0);
    lapic_write(base,0x350,MASKED);
    lapic_write(base,0x360,MASKED);
    lapic_write(base,0x370,MASKED);
    lapic_write(base,0xf0,0x100|super::apic::SPURIOUS_VECTOR as u32);
    let Some(period)=calibrate_period(base) else{park();};
    // No PCID/global TLB translations in this serialized handoff mode.
    unsafe {
        let mut cr4:u64;
        core::arch::asm!("mov {}, cr4",out(reg) cr4,options(nomem,nostack));
        cr4 &= !((1<<7)|(1<<17));
        if super::__mirage_xstate_mask.load(Ordering::Acquire)==0{cr4 &= !(1<<18);}
        core::arch::asm!("mov cr4, {}",in(reg) cr4,options(nostack));
    }
    if paging::switch_address_space(0).is_none(){park();}
    AP_WORKER_PERIOD[cpu].store(period as u64,Ordering::Release);
    lapic_write(base,LAPIC_TIMER,(1<<17)|0xe2);
    lapic_write(base,LAPIC_INITIAL,period);
    DISPATCH_READY[cpu].store(true,Ordering::Release);
    let slot=&DISPATCH[cpu];
    let mut warm=false;
    loop {
        #[cfg(feature="hw-mtss-clock")]
        if service_tsc_sample(cpu){warm=true;continue;}
        #[cfg(feature="qfs-mtss-workers")]
        if service_storage_slot(cpu){warm=true;continue;}
        #[cfg(feature="qfs-mtss-workers")]
        if service_owned_io(cpu){warm=true;continue;}
        #[cfg(feature="qfs-async-writeback")]
        if background_qfs::service(cpu){warm=true;continue;}
        #[cfg(feature="hw-smp-next")]
        if user::published(cpu){user::run(cpu);warm=true;continue;}
        if slot.state.load(Ordering::Acquire)==1 {
            #[cfg(feature="hw-smp-next")]
            flush_pending_tlb(cpu);
            slot.state.store(2,Ordering::Release);
            execute_slot(cpu);warm=true;continue;
        }
        #[cfg(feature="hw-mtss-kthreads")]
        if super::kthreads::has_work(cpu){
            flush_pending_tlb(cpu);
            if super::kthreads::run_one(cpu){warm=true;continue;}
        }
        // Briefly poll only after real work, absorbing closely spaced
        // submissions without an IPI or HLT round trip.
        if warm {
            warm=false;
            for _ in 0..256{
                if executor_has_work(cpu){break;}
                core::hint::spin_loop();
            }
            if executor_has_work(cpu){continue;}
        }
        EXECUTOR_PARKED[cpu].store(true,Ordering::SeqCst);
        if executor_has_work(cpu){
            EXECUTOR_PARKED[cpu].store(false,Ordering::SeqCst);continue;
        }
        #[cfg(feature="hw-mtss-clock")]
        arm_idle_watchdog(base,period);
        let start=crate::kernel::time::KERNEL_TIME.now().as_nanos();
        unsafe{core::arch::asm!("sti","hlt","cli",options(nostack));}
        EXECUTOR_PARKED[cpu].store(false,Ordering::SeqCst);
        super::account_idle(cpu,start);
    }
}

#[cfg(feature="hw-smp-next")]
static LOCAL_SYSCALLS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-smp-next")]
static LOCAL_SYSCALL_REPORTED:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
#[cfg(feature="hw-smp-next")]
#[no_mangle]
static MTSS_TLB_REQUEST:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-next")]
#[no_mangle]
static MTSS_TLB_ACK:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[cfg(feature="hw-smp-next")]
static TLB_LAST:AtomicU64=AtomicU64::new(u64::MAX);

#[cfg(feature="hw-smp-next")]
extern "C" {pub(super) fn __mirage_ap_tlb_ipi();}

// BSP is the sole page-table publisher in this backend. The request is
// asynchronous: publish and notify, allow eligible executors to start after
// their local acknowledgement, then fence every target before kernel mutation.
// No concurrent page-table edits or physical-frame reclamation is introduced.
#[cfg(feature="hw-smp-next")]
struct TlbTicket{generation:u64,epoch:u64,mask:CpuSet}
#[cfg(feature="hw-smp-next")]
static TLB_COMPLETED:AtomicU64=AtomicU64::new(0);
#[cfg(feature="hw-smp-next")]
fn begin_tlb_shootdown()->Option<TlbTicket>{
    let epoch=paging::mapping_epoch();
    if TLB_LAST.load(Ordering::Acquire)==epoch{return None;}
    let mask=executor_mask();
    let base=AP_WORKER_LAPIC.load(Ordering::Acquire);
    let generation=MTSS_TLB_REQUEST.fetch_add(1,Ordering::AcqRel)+1;
    for cpu in 1..MAX_CORES{
        if mask.contains(cpu){
            // AP local check also observes the request if delivery is delayed.
            // Keep the IPI mandatory for idle APs and the completion fence.
            assert!(send_fixed_ipi(base,EXPECTED[cpu].load(Ordering::Acquire) as u32,0xe3));
        }
    }
    super::interrupts::without_interrupts(||unsafe{
        let cr4:u64;let cr3:u64;
        core::arch::asm!("mov {}, cr4",out(reg) cr4,options(nostack));
        core::arch::asm!("mov {}, cr3",out(reg) cr3,options(nostack));
        if cr4&(1<<7)!=0{core::arch::asm!("mov cr4, {}",in(reg) cr4&!(1<<7),options(nostack));}
        core::arch::asm!("mov cr3, {}",in(reg) cr3,options(nostack));
        if cr4&(1<<7)!=0{core::arch::asm!("mov cr4, {}",in(reg) cr4,options(nostack));}
    });
    MTSS_TLB_ACK[0].store(generation,Ordering::Release);
    Some(TlbTicket{generation,epoch,mask})
}
#[cfg(feature="hw-smp-next")]
fn flush_pending_tlb(cpu:usize){
    let generation=MTSS_TLB_REQUEST.load(Ordering::Acquire);
    if MTSS_TLB_ACK[cpu].load(Ordering::Acquire)>=generation{return;}
    // Called on the owning AP with interrupts disabled, PGE/PCID off.
    unsafe{
        let root:u64;
        core::arch::asm!("mov {}, cr3",out(reg)root,options(nostack));
        core::arch::asm!("mov cr3, {}",in(reg)root,options(nostack));
    }
    MTSS_TLB_ACK[cpu].store(generation,Ordering::Release);
}
#[cfg(feature="hw-smp-next")]
fn finish_tlb_shootdown(ticket:Option<TlbTicket>){
    let Some(ticket)=ticket else{return;};
    for cpu in 1..MAX_CORES{
        if ticket.mask.contains(cpu){
            assert!(wait_until(||MTSS_TLB_ACK[cpu].load(Ordering::Acquire)>=ticket.generation),"TLB IPI acknowledgement missing");
        }
    }
    TLB_LAST.store(ticket.epoch,Ordering::Release);
    TLB_COMPLETED.store(ticket.generation,Ordering::Release);
    if ticket.generation==1{crate::kprintln!("[MTSS-TLB] async generation={} acknowledged_mask={:#x}",ticket.generation,ticket.mask);}
}
#[cfg(feature="hw-smp-next")]
pub(super) fn diagnostic_tlb()->(u64,u64){
    (MTSS_TLB_REQUEST.load(Ordering::Acquire),TLB_COMPLETED.load(Ordering::Acquire))
}

// APs have PCID/PGE disabled. Handle both ring-0 and ring-3 interruption.
// No Rust, SIMD or shared scheduler locks. ACK the sampled generation only.
#[cfg(feature="hw-smp-next")]
core::arch::global_asm!(r#"
.section .text
.global __mirage_ap_tlb_ipi
.type __mirage_ap_tlb_ipi,@function
__mirage_ap_tlb_ipi:
    test byte ptr [rsp+8],3
    jz 90f
    swapgs
90:
    push rax
    push rcx
    push rdx
    push r8
    mov r8,[rip+MTSS_TLB_REQUEST]
    mov rax,cr3
    mov cr3,rax
    mov rax,[rip+AP_WORKER_LAPIC]
    cmp rax,-1
    jne 91f
    mov ecx,0x80b
    xor eax,eax
    xor edx,edx
    wrmsr
    jmp 92f
91:
    mov dword ptr [rax+0xb0],0
92:
    mov rcx,gs:[24]
    lea rdx,[rip+MTSS_TLB_ACK]
    mov [rdx+rcx*8],r8
    pop r8
    pop rdx
    pop rcx
    pop rax
    test byte ptr [rsp+8],3
    jz 93f
    swapgs
93:
    iretq
"#);
