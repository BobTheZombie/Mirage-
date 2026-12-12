//! Experimental stackful, CPU-pinned ring-0 job scheduler.
//! Every AP owns its dequeue, context, timer preemption and requeue.
//! Admission is BSP-only. Jobs use pinned static storage and must not access
//! the legacy BSP-owned Kernel, process VM, allocator, or scoped QFS requests.
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64,Ordering};
use crate::kernel::{cpu::MAX_CORES,sync::IrqTicketLock,thread::{CpuContext,FpuState,PrivilegeMode}};
use super::smp_probe;

const SLOTS:usize=8;
const STACK_BYTES:usize=16*1024;
pub(crate) type Entry=extern "C" fn(usize);
#[repr(align(16))]
struct Stack([u8;STACK_BYTES]);
static mut STACKS:[Stack;SLOTS]=[const{Stack([0;STACK_BYTES])};SLOTS];
struct Image{context:CpuContext,fpu:FpuState}
struct Slot{
    // 0 free, 1 published/running, 2 complete (retained until reap).
    state:AtomicU64,
    generation:AtomicU64,
    image:UnsafeCell<core::mem::MaybeUninit<Image>>,
}
unsafe impl Sync for Slot{}
impl Slot{
    const fn new()->Self{Self{state:AtomicU64::new(0),generation:AtomicU64::new(0),image:UnsafeCell::new(core::mem::MaybeUninit::uninit())}}
}
static JOBS:[Slot;SLOTS]=[const{Slot::new()};SLOTS];
struct Queue{head:usize,len:usize,entries:[usize;SLOTS]}
impl Queue{
    const fn new()->Self{Self{head:0,len:0,entries:[0;SLOTS]}}
    fn push(&mut self,slot:usize){
        assert!(self.len<SLOTS);
        self.entries[(self.head+self.len)%SLOTS]=slot;self.len+=1;
    }
    fn pop(&mut self)->Option<usize>{
        if self.len==0{return None;}
        let slot=self.entries[self.head];self.head=(self.head+1)%SLOTS;self.len-=1;Some(slot)
    }
}
static QUEUES:[IrqTicketLock<Queue>;MAX_CORES]=[const{IrqTicketLock::new(Queue::new())};MAX_CORES];
static QUEUED:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static SLICES:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static PREEMPTS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static COMPLETED:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
#[derive(Clone,Copy)]
pub(crate) struct Handle{slot:usize,generation:u64}

// Worker return cannot fall through to an arbitrary stack address. The
// ring-0-only software trap unwinds to the owning AP's scheduler stack.
extern "C" fn trampoline(entry:Entry,arg:usize)->!{
    entry(arg);
    unsafe{core::arch::asm!("int 0xe6",options(nomem,nostack));}
    // A completed job is never resumed.
    super::interrupts::halt_forever()
}

/// Safety: entry must terminate, fit the private stack, be preemption-safe,
/// use only pinned/static owned data and IRQ-safe short locks, never sleep
/// with locks held, and never touch the legacy BSP-owned mutable runtime.
/// Admission/reaping are BSP-only. No borrowed closure can cross CPUs.
pub(crate) unsafe fn submit(cpu:usize,entry:Entry,arg:usize)->Option<Handle>{
    if super::diagnostic_current_cpu()!=Some(0)||cpu==0||!smp_probe::executor_mask().contains(cpu){return None;}
    let i=JOBS.iter().position(|slot|slot.state.compare_exchange(0,1,Ordering::AcqRel,Ordering::Relaxed).is_ok())?;
    let slot=&JOBS[i];
    let generation=slot.generation.fetch_add(1,Ordering::Relaxed)+1;
    let top=unsafe{core::ptr::addr_of_mut!(STACKS[i].0).cast::<u8>().add(STACK_BYTES)} as u64;
    let rsp=top-8;
    unsafe{(rsp as *mut u64).write(0);}
    let mut context=CpuContext::new(trampoline as usize as u64,rsp,PrivilegeMode::Kernel);
    context.rdi=entry as usize as u64;
    context.rsi=arg as u64;
    unsafe{(*slot.image.get()).write(Image{context,fpu:FpuState::new()});}
    push(cpu,i);
    // Queue release publishes the image before the parked-state exchange.
    core::sync::atomic::fence(Ordering::SeqCst);
    smp_probe::wake_executor(cpu);
    Some(Handle{slot:i,generation})
}
pub(crate) fn complete(handle:Handle)->bool{
    let slot=&JOBS[handle.slot];
    slot.generation.load(Ordering::Acquire)==handle.generation && slot.state.load(Ordering::Acquire)==2
}
pub(crate) fn reap(handle:Handle)->bool{
    if super::diagnostic_current_cpu()!=Some(0)||!complete(handle){return false;}
    JOBS[handle.slot].state.compare_exchange(2,0,Ordering::AcqRel,Ordering::Relaxed).is_ok()
}
pub(crate) fn active()->usize{
    JOBS.iter().filter(|slot|slot.state.load(Ordering::Acquire)==1).count()
}
fn push(cpu:usize,slot:usize){
    let mut queue=QUEUES[cpu].lock();
    queue.push(slot);
    QUEUED[cpu].store(queue.len as u64,Ordering::SeqCst);
}
fn pop(cpu:usize)->Option<usize>{
    let mut queue=QUEUES[cpu].lock();
    let slot=queue.pop();
    QUEUED[cpu].store(queue.len as u64,Ordering::SeqCst);
    slot
}
// The parked-state handshake may poll this many times; don't acquire a
// contended metadata lock just to observe an empty local queue.
pub(super) fn has_work(cpu:usize)->bool{QUEUED[cpu].load(Ordering::SeqCst)!=0}
pub(crate) fn diagnostic(cpu:usize)->(usize,u64,u64,u64){
    (QUEUED[cpu].load(Ordering::Acquire) as usize,SLICES[cpu].load(Ordering::Relaxed),PREEMPTS[cpu].load(Ordering::Relaxed),COMPLETED[cpu].load(Ordering::Relaxed))
}
pub(super) fn run_one(cpu:usize)->bool{
    let Some(i)=pop(cpu) else{return false;};
    let slot=&JOBS[i];
    assert_eq!(slot.state.load(Ordering::Acquire),1);
    // Exclusive CPU ownership from dequeue until requeue/completion.
    let image=unsafe{(*slot.image.get()).assume_init_mut()};
    let timer=smp_probe::arm_ap_slice(cpu);
    let vector=super::run_kernel_worker_slice(cpu,&mut image.context,&mut image.fpu);
    smp_probe::stop_ap_slice(timer);
    SLICES[cpu].fetch_add(1,Ordering::Relaxed);
    match vector{
        0xe2=>{
            PREEMPTS[cpu].fetch_add(1,Ordering::Relaxed);
            push(cpu,i);
        }
        0xe6=>{
            COMPLETED[cpu].fetch_add(1,Ordering::Relaxed);
            slot.state.store(2,Ordering::Release);
        }
        _=>panic!("unexpected kernel worker trap"),
    }
    true
}

// Two non-yielding ring-0 jobs on the SAME AP. Each waits for its peer
// using a bounded loop. Both can observe each other only if a hardware timer
// suspended one stack and the local scheduler ran the other.
static ARRIVED:AtomicU64=AtomicU64::new(0);
static OBSERVED:AtomicU64=AtomicU64::new(0);
extern "C" fn probe_job(bit:usize){
    ARRIVED.fetch_or(bit as u64,Ordering::AcqRel);
    for _ in 0..20_000_000{
        if ARRIVED.load(Ordering::Acquire)==3{
            OBSERVED.fetch_or(bit as u64,Ordering::AcqRel);return;
        }
        core::hint::spin_loop();
    }
}
pub(crate) fn boot_probe(){
    let Some(cpu)=(1..MAX_CORES).find(|&cpu|smp_probe::executor_mask().contains(cpu))else{
        crate::kprintln!("[MTSS-KTHREAD] skipped: no admitted AP");return;
    };
    let before=PREEMPTS[cpu].load(Ordering::Acquire);
    let Some(a)=(unsafe{submit(cpu,probe_job,1)})else{return;};
    let Some(b)=(unsafe{submit(cpu,probe_job,2)})else{return;};
    // Bound the BSP probe; a timeout never reclaims a running stack.
    for _ in 0..40_000_000{
        if complete(a)&&complete(b){break;}
        core::hint::spin_loop();
    }
    let preemptions=PREEMPTS[cpu].load(Ordering::Acquire).saturating_sub(before);
    let ok=complete(a)&&complete(b)&&OBSERVED.load(Ordering::Acquire)==3&&preemptions!=0;
    let _=reap(a);let _=reap(b);
    crate::kprintln!("[MTSS-KTHREAD] cpu={} independent_ring0_jobs=2 preemptions={} result={}",cpu,preemptions,if ok{"PASS"}else{"PENDING/FAIL"});
}
