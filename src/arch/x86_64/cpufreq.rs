//! CPU-frequency frontend: capability-gated telemetry and an explicitly
//! selected, hardware-independent utilization governor. The AMD backend
//! owns all performance-control register access.
use core::sync::atomic::{AtomicU64, Ordering};
use crate::kernel::cpu::MAX_CORES;

pub(super) const WINDOW_NS: u64 = 50_000_000;
const UNKNOWN: u64 = u64::MAX;
const MPERF: u32 = 0xe7;
const APERF: u32 = 0xe8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub(crate) enum Policy { Firmware=0, Balanced=1, Performance=2, Powersave=3, Dynamic=4 }
impl Policy {
    pub(crate) fn from_raw(value:u64)->Option<Self>{
        Some(match value {0=>Self::Firmware,1=>Self::Balanced,2=>Self::Performance,
            3=>Self::Powersave,4=>Self::Dynamic,_=>return None})
    }
    pub(super) fn name(self)->&'static str{
        match self {Self::Firmware=>"firmware",Self::Balanced=>"balanced",
            Self::Performance=>"performance",Self::Powersave=>"powersave",Self::Dynamic=>"dynamic"}
    }
}

// Demand is in permille, never an absolute frequency or voltage. Raise
// immediately, lower at most one eighth of the range per 50 ms window.
// Quantization prevents register churn on tiny utilization changes.
pub(super) fn next_demand(previous:u64,busy:u64)->u64{
    let target=(busy.min(1000)*5/4).min(1000);
    let target=((target+124)/125*125).min(1000);
    target.max(previous.min(1000).saturating_sub(125))
}
fn utilization(wall:u64,idle:u64)->u64{
    if wall==0{return 0;}
    ((wall.saturating_sub(idle) as u128*1000)/wall as u128) as u64
}
fn counters(wall:u64,old_a:u64,old_m:u64,a:u64,m:u64)->Option<(u64,u64)>{
    if wall==0{return None;}
    let da=a.checked_sub(old_a)?;let dm=m.checked_sub(old_m)?;
    if da==0 || dm==0{return None;}
    // APERF counts actual core clocks in C0. This value averages them over
    // wall-time (including idle); it is NOT the active/instantaneous MHz.
    let khz=(da as u128*1_000_000)/wall as u128;
    let ratio=(da as u128*1000)/dm as u128;
    if khz>20_000_000 || ratio>10_000{return None;}
    Some((khz as u64,ratio as u64))
}

struct Sample {
    supported:AtomicU64, last_ns:AtomicU64, last_idle:AtomicU64, last_user:AtomicU64,
    last_a:AtomicU64,last_m:AtomicU64,baseline:AtomicU64,
    busy:AtomicU64,user:AtomicU64,demand:AtomicU64, effective_khz:AtomicU64,ratio:AtomicU64,
    samples:AtomicU64, counter_errors:AtomicU64,
}
impl Sample {const fn new()->Self{Self{
    supported:AtomicU64::new(0),last_ns:AtomicU64::new(0),last_idle:AtomicU64::new(0),last_user:AtomicU64::new(0),
    last_a:AtomicU64::new(0),last_m:AtomicU64::new(0),baseline:AtomicU64::new(0),
    busy:AtomicU64::new(UNKNOWN),user:AtomicU64::new(UNKNOWN),demand:AtomicU64::new(500),
    effective_khz:AtomicU64::new(UNKNOWN),ratio:AtomicU64::new(UNKNOWN),
    samples:AtomicU64::new(0),counter_errors:AtomicU64::new(0),
}}}
static SAMPLES:[Sample;MAX_CORES]=[const{Sample::new()};MAX_CORES];

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn now()->u64{crate::kernel::time::KERNEL_TIME.now().as_nanos().min(u64::MAX as u128) as u64}

pub(super) fn probe_local(cpu:usize){
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    {
        let max=super::cpuid_count(0,0).eax;
        if max>=6 {
            let id=super::cpuid_count(1,0);
            if id.ecx&(1<<31)==0 && id.edx&(1<<5)!=0 && super::cpuid_count(6,0).ecx&1!=0{
                SAMPLES[cpu].supported.store(1,Ordering::Release);
            }
        }
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test))))]
    let _=cpu;
}

pub(super) fn demand(cpu:usize)->u64{SAMPLES[cpu].demand.load(Ordering::Relaxed)}

// Called on the local CPU at executor/main-loop boundaries, never inside an
// IRQ or while another CPU owns the context. No extra timer or spin wait.
pub(super) fn sample_local(cpu:usize)->Option<u64>{
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    {
        let s=&SAMPLES[cpu];
        let t=now();let before=s.last_ns.load(Ordering::Relaxed);
        if t==0 || t.saturating_sub(before)<WINDOW_NS{return None;}
        let (user,idle)=super::diagnostic_cpu_time(cpu);
        let previous_user=s.last_user.swap(user,Ordering::Relaxed);
        let previous_idle=s.last_idle.swap(idle,Ordering::Relaxed);
        s.last_ns.store(t,Ordering::Relaxed);
        let elapsed=t.saturating_sub(before);
        // A first or stale sample is a baseline, not a measured workload.
        let valid=before!=0 && elapsed<=2_000_000_000;
        if valid {
            let busy=utilization(elapsed,idle.saturating_sub(previous_idle));
            s.busy.store(busy,Ordering::Relaxed);
            s.user.store(((user.saturating_sub(previous_user).min(elapsed) as u128*1000)/elapsed as u128) as u64,Ordering::Relaxed);
            s.demand.store(next_demand(demand(cpu),busy),Ordering::Relaxed);
            s.samples.fetch_add(1,Ordering::Relaxed);
        }else{s.busy.store(UNKNOWN,Ordering::Relaxed);s.user.store(UNKNOWN,Ordering::Relaxed);}
        if s.supported.load(Ordering::Acquire)==1 {
            // Read MPERF around APERF. Do not reset shared hardware counters.
            let reading=unsafe{super::msr::try_read(MPERF)}.and_then(|m0|
                unsafe{super::msr::try_read(APERF)}.and_then(|a|
                    unsafe{super::msr::try_read(MPERF)}.map(|m1|(m0,a,m1))));
            if let Some((m0,a,m1))=reading {
                let old_a=s.last_a.swap(a,Ordering::Relaxed);
                let old_m=s.last_m.swap(m0,Ordering::Relaxed);
                let had=s.baseline.swap(1,Ordering::Relaxed)!=0;
                // Reject implausible interruption/skew between the reads.
                let good=m1.checked_sub(m0).is_some_and(|d|d<=1_000_000);
                let value=if valid && had && good{counters(elapsed,old_a,old_m,a,m0)}else{None};
                let (khz,ratio)=value.unwrap_or((UNKNOWN,UNKNOWN));
                s.effective_khz.store(khz,Ordering::Relaxed);s.ratio.store(ratio,Ordering::Relaxed);
                if !good{s.baseline.store(0,Ordering::Relaxed);}
            }else{
                s.supported.store(2,Ordering::Release); // stop faulting every sample
                s.effective_khz.store(UNKNOWN,Ordering::Relaxed);s.ratio.store(UNKNOWN,Ordering::Relaxed);
                s.counter_errors.fetch_add(1,Ordering::Relaxed);
            }
        }
        return valid.then(||demand(cpu));
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test))))]
    {let _=cpu;None}
}

pub(crate) fn request(raw:u64)->bool{
    if raw==5{return super::pstate::request_cppc_enable();}
    Policy::from_raw(raw).is_some_and(super::pstate::request_policy)
}
pub(crate) fn diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result{
    writeln!(out,"interface: mirage-cpufreq\nsample_interval_ms: 50\nutilization_source: wall-minus-hlt\nfrequency_source: aperf-mperf")?;
    super::pstate::diagnostics(out)
}
pub(super) fn cpu_diagnostics(cpu:usize,out:&mut impl core::fmt::Write)->core::fmt::Result{
    let s=&SAMPLES[cpu];
    let state=|v|if v==UNKNOWN{None}else{Some(v)};
    write!(out," samples={} demand_permille={} counter_errors={} counters={}",
        s.samples.load(Ordering::Relaxed),demand(cpu),s.counter_errors.load(Ordering::Relaxed),match s.supported.load(Ordering::Acquire){1=>"available",2=>"faulted",_=>"unavailable"})?;
    if let Some(v)=state(s.busy.load(Ordering::Relaxed)){write!(out," busy_permille={v}")?;}
    else{write!(out," busy_permille=unavailable")?;}
    if let Some(v)=state(s.user.load(Ordering::Relaxed)){write!(out," user_permille={v}")?;}
    else{write!(out," user_permille=unavailable")?;}
    if let (Some(khz),Some(ratio))=(state(s.effective_khz.load(Ordering::Relaxed)),state(s.ratio.load(Ordering::Relaxed))){
        write!(out," effective_wall_khz={khz} aperf_mperf_permille={ratio}")?;
    }else{write!(out," effective_wall_khz=unavailable aperf_mperf_permille=unavailable")?;}
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn cpufreq_governor_fast_rise_bounded_decay(){
        assert_eq!(next_demand(0,800),1000);
        assert_eq!(next_demand(1000,0),875);
        assert_eq!(next_demand(875,0),750);
        assert_eq!(next_demand(0,1),125);
        assert_eq!(next_demand(1000,u64::MAX),1000);
        assert_eq!(next_demand(0,0),0);
        assert_eq!(Policy::from_raw(5),None);
    }
    #[test]fn cpufreq_wall_utilization_and_counter_math(){
        assert_eq!(utilization(50_000_000,40_000_000),200);
        assert_eq!(utilization(10,20),0);
        assert_eq!(utilization(0,0),0);
        assert_eq!(counters(50_000_000,0,0,100_000_000,80_000_000),Some((2_000_000,1250)));
        assert_eq!(counters(50_000_000,100,100,99,150),None);
        assert_eq!(counters(50_000_000,0,0,100,0),None);
    }
}
