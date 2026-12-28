//! Local-CPU HLT idle driver. Polling is C0; HLT requests architectural
//! idle, not a measurement of hardware core/package C-state residency.
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
use crate::kernel::cpu::MAX_CORES;

const ENABLED:bool=cfg!(all(feature="hw-cpuidle",target_os="none",not(test),not(feature="emergency-boot")));
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
#[repr(u64)]
pub(crate) enum Policy{Auto=0,Powersave=1,Latency=2}
impl Policy{
    pub(crate) fn from_raw(n:u64)->Option<Self>{Some(match n{0=>Self::Auto,1=>Self::Powersave,2=>Self::Latency,_=>return None})}
    fn name(self)->&'static str{match self{Self::Auto=>"auto",Self::Powersave=>"powersave",Self::Latency=>"latency"}}
    fn budget(self,last_hlt:u64)->usize{match self{Self::Powersave=>0,Self::Latency=>256,Self::Auto=>if last_hlt>2_000_000{64}else{256}}}
}
static POLICY:AtomicU64=AtomicU64::new(0);
static GENERATION:AtomicU64=AtomicU64::new(0);
struct Local{
    online:AtomicBool,monitor:AtomicBool,mwait_substates:AtomicU64,
    requests:AtomicU64,returns:AtomicU64,last_hlt_ns:AtomicU64,
    poll_windows:AtomicU64,poll_hits:AtomicU64,poll_ns:AtomicU64,
}
impl Local{const fn new()->Self{Self{
    online:AtomicBool::new(false),monitor:AtomicBool::new(false),mwait_substates:AtomicU64::new(0),
    requests:AtomicU64::new(0),returns:AtomicU64::new(0),last_hlt_ns:AtomicU64::new(0),
    poll_windows:AtomicU64::new(0),poll_hits:AtomicU64::new(0),poll_ns:AtomicU64::new(0),
}}}
static CPUS:[Local;MAX_CORES]=[const{Local::new()};MAX_CORES];
fn policy()->Policy{Policy::from_raw(POLICY.load(Ordering::Acquire)).unwrap_or(Policy::Auto)}
pub(crate) fn request(raw:u64)->bool{
    if !ENABLED || Policy::from_raw(raw).is_none() || !CPUS[0].online.load(Ordering::Acquire){return false;}
    POLICY.store(raw,Ordering::Release);
    GENERATION.fetch_add(1,Ordering::Relaxed);
    true
}
pub(super) fn probe_local(cpu:usize){
    if !ENABLED{return;}
    let s=&CPUS[cpu];
    let monitor=super::cpuid_count(0,0).eax>=5 && super::cpuid_count(1,0).ecx&(1<<3)!=0;
    if monitor{s.mwait_substates.store(super::cpuid_count(5,0).edx as u64,Ordering::Relaxed);}
    s.monitor.store(monitor,Ordering::Relaxed);
    s.online.store(true,Ordering::Release);
}
// Called only after actual executor work. No extra wake IRQ or unbounded spin.
// The parked handshake and the final runnable check remain in the caller.
pub(super) fn poll_warm(cpu:usize,mut work:impl FnMut()->bool)->bool{
    let s=&CPUS[cpu];
    let n=if ENABLED{policy().budget(s.last_hlt_ns.load(Ordering::Relaxed))}else{256};
    let start=if ENABLED&&n>0{crate::kernel::time::KERNEL_TIME.now().as_nanos()}else{0};
    let mut hit=false;
    for _ in 0..n{
        if work(){hit=true;break;}
        core::hint::spin_loop();
    }
    hit|=work();
    if ENABLED&&n>0{
        s.poll_windows.fetch_add(1,Ordering::Relaxed);
        if hit{s.poll_hits.fetch_add(1,Ordering::Relaxed);}
        let elapsed=crate::kernel::time::KERNEL_TIME.now().as_nanos().saturating_sub(start);
        s.poll_ns.fetch_add(elapsed.min(u64::MAX as u128) as u64,Ordering::Relaxed);
    }
    hit
}
pub(super) fn begin_halt(cpu:usize)->u128{
    if ENABLED{CPUS[cpu].requests.fetch_add(1,Ordering::Relaxed);}
    crate::kernel::time::KERNEL_TIME.now().as_nanos()
}
pub(super) fn record_halt(cpu:usize,start:u128){
    let elapsed=super::account_idle(cpu,start);
    if ENABLED{
        CPUS[cpu].last_hlt_ns.store(elapsed,Ordering::Relaxed);
        CPUS[cpu].returns.fetch_add(1,Ordering::Relaxed);
    }
}
pub(crate) fn diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result{
    writeln!(out,"interface: mirage-cpuidle\nfeature_enabled: {}\npolicy: {}\ngeneration: {}\nstate0: C0 bounded-warm-poll (AP only)\nstate1: C1-request HLT\nresidency_source: elapsed-wall-domain-not-hardware-counters\ndeeper_states: discovery-only /proc/acpi\nmwait_execution: disabled",ENABLED,policy().name(),GENERATION.load(Ordering::Relaxed))?;
    for (cpu,s) in CPUS.iter().enumerate(){
        if !s.online.load(Ordering::Acquire){continue;}
        let (_,hlt_ns)=super::diagnostic_cpu_time(cpu);
        writeln!(out,"cpu{}: halt_requests={} halt_returns={} hlt_ns={} last_hlt_ns={} poll_windows={} poll_hits={} poll_ns={} monitor_supported={} cpuid5_substates={:#x}",cpu,
            s.requests.load(Ordering::Relaxed),s.returns.load(Ordering::Relaxed),hlt_ns,s.last_hlt_ns.load(Ordering::Relaxed),
            s.poll_windows.load(Ordering::Relaxed),s.poll_hits.load(Ordering::Relaxed),s.poll_ns.load(Ordering::Relaxed),
            s.monitor.load(Ordering::Relaxed),s.mwait_substates.load(Ordering::Relaxed))?;
    }
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn cpuidle_policy_bounds(){
        assert_eq!(Policy::Auto.budget(0),256);
        assert_eq!(Policy::Auto.budget(2_000_001),64);
        assert_eq!(Policy::Latency.budget(u64::MAX),256);
        assert_eq!(Policy::Powersave.budget(0),0);
        assert_eq!(Policy::from_raw(3),None);
        assert!(!request(0));
    }
    #[test]fn cpuidle_final_work_check(){
        let mut n=0;
        assert!(!poll_warm(0,||{n+=1;false}));
        assert_eq!(n,257);
        assert!(poll_warm(0,||true));
    }
}
