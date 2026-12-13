//! Opt-in per-executor hardware telemetry. TSC deltas are reference ticks,
//! never a claim that non-invariant TSC is a stable clock or actual core cycles.
//! Architectural fixed counters are enabled only on Intel CPUs advertising them.
use core::sync::atomic::{AtomicU64,Ordering};
use core::arch::x86_64::__cpuid;
use crate::kernel::cpu::MAX_CORES;
static MODE:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static TICKS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static INSTRUCTIONS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
static CYCLES:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];
// mode: 0 uninitialized, 1 unsupported, 2 TSC only, >= 3 fixed counter width+2.
fn init(cpu:usize)->u64{
    let known=MODE[cpu].load(Ordering::Acquire);
    if known!=0{return known;}
    let basic=unsafe{__cpuid(0)};
    let mode=if unsafe{__cpuid(1)}.edx&(1<<4)==0{1}
    else if basic.ebx==0x756e6547&&basic.edx==0x49656e69&&basic.ecx==0x6c65746e&&basic.eax>=0xa{
        let p=unsafe{__cpuid(0xa)};
        let width=(p.edx>>5)&0xff;
        if p.eax&0xff>=2&&p.edx&0x1f>=2&&(1..=64).contains(&width){
            unsafe{
                // User-only counting, no PMI. Preserve other fixed and
                // programmable counters. No PMU MSR access on AMD/unknown CPUs.
                let control=super::msr::read(0x38d);
                super::msr::write(0x38d,(control&!0xff)|0x22);
                let global=super::msr::read(0x38f);
                super::msr::write(0x38f,global|(3u64<<32));
            }
            width as u64+2
        }else{2}
    }else{2};
    MODE[cpu].store(mode,Ordering::Release);
    mode
}
#[inline] fn tsc()->u64{
    let lo:u32;let hi:u32;
    unsafe{core::arch::asm!("lfence","rdtsc","lfence",out("eax")lo,out("edx")hi,options(nostack,preserves_flags));}
    (hi as u64)<<32|lo as u64
}
#[inline] fn fixed(index:u32)->u64{
    let lo:u32;let hi:u32;
    unsafe{core::arch::asm!("lfence","rdpmc","lfence",in("ecx")((1u32<<30)|index),out("eax")lo,out("edx")hi,options(nostack,preserves_flags));}
    (hi as u64)<<32|lo as u64
}
pub(super) struct Sample{mode:u64,tsc:u64,instructions:u64,cycles:u64}
pub(super) fn begin(cpu:usize)->Sample{
    let mode=init(cpu);
    Sample{mode,tsc:if mode>=2{tsc()}else{0},
        instructions:if mode>=3{fixed(0)}else{0},cycles:if mode>=3{fixed(1)}else{0}}
}
pub(super) fn finish(cpu:usize,sample:Sample){
    if sample.mode>=2{if let Some(delta)=tsc().checked_sub(sample.tsc){TICKS[cpu].fetch_add(delta,Ordering::Relaxed);}}
    if sample.mode>=3{
        let width=sample.mode-2;
        let mask=if width==64{u64::MAX}else{(1u64<<width)-1};
        INSTRUCTIONS[cpu].fetch_add(fixed(0).wrapping_sub(sample.instructions)&mask,Ordering::Relaxed);
        CYCLES[cpu].fetch_add(fixed(1).wrapping_sub(sample.cycles)&mask,Ordering::Relaxed);
    }
}
pub(crate) fn diagnostic(cpu:usize)->(&'static str,u64,u64,u64){
    let mode=match MODE[cpu].load(Ordering::Acquire){0=>"not-sampled",1=>"unavailable",2=>"tsc-reference-only",_=>"architectural-fixed"};
    (mode,TICKS[cpu].load(Ordering::Relaxed),INSTRUCTIONS[cpu].load(Ordering::Relaxed),CYCLES[cpu].load(Ordering::Relaxed))
}
