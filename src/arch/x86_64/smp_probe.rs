//! Opt-in hardware AP rendezvous, not an SMP scheduler.
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use crate::kernel::cpu::MAX_CORES;
use crate::boot::{self,MpInfo};
use super::{gdt,idt};

const ITERATIONS:u64=10000;
const SPIN_LIMIT:usize=20_000_000;
#[no_mangle]
static __mirage_ap_probe_stacks:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static ACK:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
static DONE:[AtomicBool;MAX_CORES]=[const{AtomicBool::new(false)};MAX_CORES];
static EXPECTED:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(u64::MAX)};MAX_CORES];
static START:AtomicBool=AtomicBool::new(false);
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
    idt::load_on_ap();
    let lapic=unsafe{core::arch::x86_64::__cpuid(1)}.ebx>>24;
    if EXPECTED[cpu].load(Ordering::Acquire)!=lapic as u64{park();}
    ACK[cpu].store(true,Ordering::Release);
    while !START.load(Ordering::Acquire){core::hint::spin_loop();}
    for _ in 0..ITERATIONS{COUNTER.fetch_add(1,Ordering::AcqRel);}
    DONE[cpu].store(true,Ordering::Release);
    park()
}
fn park()->!{loop{unsafe{core::arch::asm!("cli","hlt",options(nomem,nostack));}}}
fn wait(flag:&AtomicBool)->bool{
    for _ in 0..SPIN_LIMIT{if flag.load(Ordering::Acquire){return true;}core::hint::spin_loop();}
    flag.load(Ordering::Acquire)
}
pub(super) fn run(){
    let Some(mp)=boot::mp_response() else{crate::kprintln!("[SMP-PROBE] Limine MP response unavailable");return;};
    if mp.flags&1!=0 || mp.cpus.is_null() || mp.cpu_count==0 || mp.cpu_count>4096{
        crate::kprintln!("[SMP-PROBE] unsupported MP response");return;
    }
    let mut requested=0usize;
    for n in 0..mp.cpu_count as usize {
        if requested>=MAX_CORES-1{break;}
        let Some(info)=(unsafe{(*mp.cpus.add(n)).as_ref()}) else{continue;};
        if info.lapic_id==mp.bsp_lapic_id || info.lapic_id>255 || info.goto_address.load(Ordering::Acquire)!=0{continue;}
        let slot=requested+1;
        EXPECTED[slot].store(info.lapic_id as u64,Ordering::Relaxed);
        __mirage_ap_probe_stacks[slot].store(gdt::kernel_stack_top(slot),Ordering::Relaxed);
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
    crate::kprintln!("[SMP-PROBE] detected={} requested={} acknowledged={} completed={} increments={} result={} (APs parked; not scheduler online)",mp.cpu_count,requested,acked,completed,count,if ok{"PASS"}else{"PENDING/FAIL"});
}
