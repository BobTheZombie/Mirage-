//! AMD CPU-local performance control. No SMU, voltage, clock-table or boost
//! register writes. See docs/AMD_PSTATE_RNG.md for register provenance.
//! The explicit root policy is separate from the hardware mechanism.
use core::sync::atomic::{AtomicU64,Ordering};
use crate::kernel::cpu::MAX_CORES;

const CPPC_CAP1:u32=0xc001_02b0;
const CPPC_ENABLE:u32=0xc001_02b1;
const CPPC_REQUEST:u32=0xc001_02b3;
const PSTATE_LIMIT:u32=0xc001_0061;
const PSTATE_CONTROL:u32=0xc001_0062;
const PSTATE_STATUS:u32=0xc001_0063;
const PSTATE_DEF:u32=0xc001_0064;
const UNPROBED:u64=0;
const UNSUPPORTED:u64=1;
const VIRTUALIZED:u64=2;
const NO_FEATURE:u64=3;
const CPPC_DISABLED:u64=4;
const FAULT:u64=5;
const CPPC:u64=6;
const LEGACY:u64=7;

pub(crate) use super::cpufreq::Policy;
use super::cpufreq;

// Low three bits policy, upper bits generation. Each CPU owns its MSRs.
static REQUEST:AtomicU64=AtomicU64::new(0);
struct Cpu {
    backend:AtomicU64, caps:AtomicU64, original:AtomicU64,
    command:AtomicU64, observed:AtomicU64, applied:AtomicU64,
    errors:AtomicU64, last_demand:AtomicU64, updates:AtomicU64, writes:AtomicU64,
    cppc_known_disabled:AtomicU64, enable_cookie:AtomicU64, activation_ack:AtomicU64,
    activation_caps:AtomicU64, activation_request:AtomicU64,
}
impl Cpu{const fn new()->Self{Self{
    backend:AtomicU64::new(UNPROBED),caps:AtomicU64::new(0),original:AtomicU64::new(0),
    command:AtomicU64::new(0),observed:AtomicU64::new(0),applied:AtomicU64::new(0),
    errors:AtomicU64::new(0),last_demand:AtomicU64::new(u64::MAX),updates:AtomicU64::new(0),writes:AtomicU64::new(0),
    cppc_known_disabled:AtomicU64::new(0),enable_cookie:AtomicU64::new(0),activation_ack:AtomicU64::new(0),
    activation_caps:AtomicU64::new(0),activation_request:AtomicU64::new(0),
}}}
static CPUS:[Cpu;MAX_CORES]=[const{Cpu::new()};MAX_CORES];

#[derive(Clone,Copy)]
struct Caps{lowest:u8,nonlinear:u8,nominal:u8,highest:u8}
impl Caps{
    fn decode(raw:u64)->Option<Self>{
        let c=Self{lowest:raw as u8,nonlinear:(raw>>8) as u8,
            nominal:(raw>>16) as u8,highest:(raw>>24) as u8};
        (c.lowest>0 && c.lowest<=c.nonlinear && c.nonlinear<=c.nominal &&
            c.nominal<=c.highest).then_some(c)
    }
    fn permits(self,request:u64)->bool{
        let max=request as u8;let min=(request>>8) as u8;
        let desired=(request>>16) as u8;
        min>=self.lowest && max<=self.highest && min<=max &&
            (desired==0 || (min..=max).contains(&desired))
    }
}

// The firmware's min/max bounds are preserved. EPP is a hardware hint,
// never a MHz target; zero desired performance selects autonomous control.
// Restore the saved hint fields, but never widen live firmware bounds.
fn cppc_request(caps:Caps,current:u64,original:u64,policy:Policy,demand:u64)->Option<u64>{
    if !caps.permits(current){return None;}
    if policy==Policy::Firmware{
        let min=(current>>8) as u8;
        let max=current as u8;
        let desired=(original>>16) as u8;
        let desired=if desired==0 || (min..=max).contains(&desired){desired}else{0};
        return Some((current & !0xffff_0000)|(original&0xff00_0000)|((desired as u64)<<16));
    }
    if policy==Policy::Dynamic{
        let min=(current>>8)&0xff;let max=current&0xff;
        let demand=demand.min(1000);
        let desired=min+((max-min)*demand+999)/1000;
        let epp=255-(demand*255/1000);
        return Some((current&!0xffff_0000)|(epp<<24)|(desired<<16));
    }
    let epp=match policy{Policy::Balanced=>128,Policy::Performance=>0,Policy::Powersave=>255,_=>unreachable!()};
    Some((current & !0xffff_0000)|((epp as u64)<<24))
}

// Only indices which the firmware both defined and enabled and which the
// live hardware limits permit. The family 17h/19h legacy table has 8 entries.
fn legacy_request(limits:u64,enabled:u8,original:u64,policy:Policy,demand:u64)->Option<u64>{
    let low=(limits&0xf) as u8;
    let high=((limits>>4)&0xf) as u8;
    if low>high || high>7{return None;}
    let preferred=match policy{
        Policy::Firmware=>(original as u8&7).clamp(low,high),
        Policy::Balanced=>low+(high-low)/2,
        Policy::Performance=>low,
        Policy::Powersave=>high,
        Policy::Dynamic=>high-(((high-low) as u64*demand.min(1000)+999)/1000) as u8,
    };
    (low..=high).filter(|&n|enabled&(1<<n)!=0)
        .min_by_key(|&n|n.abs_diff(preferred)).map(u64::from)
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn read(reg:u32)->Option<u64>{unsafe{super::msr::try_read(reg)}}
#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn write(reg:u32,value:u64)->bool{unsafe{super::msr::try_write(reg,value)}}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn legacy_enabled()->Option<u8>{
    let mut mask=0;
    for n in 0..8{
        if read(PSTATE_DEF+n)?&(1<<63)!=0{mask|=1<<n;}
    }
    Some(mask)
}

// Activation is intentionally restricted to the documented Renoir 60h
// layout, a complete non-SMT package and matching per-CPU hardware facts.
fn package_cookie(apic:u32,width:u32,threads:u32)->u64{
    if width==0 || width>16 || threads==0 || threads as usize>MAX_CORES ||
        threads>(1u32<<width){return 0;}
    ((apic>>width) as u64)<<16 | threads as u64
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn discover(c:&Cpu)->(u64,u64,u64,u64){
    use super::cpuid_count;
    let basic=cpuid_count(0,0);
    if (basic.ebx,basic.edx,basic.ecx)!=(0x68747541,0x69746e65,0x444d4163){
        return (UNSUPPORTED,0,0,0);
    }
    let id=cpuid_count(1,0);
    if id.ecx&(1<<31)!=0{return (VIRTUALIZED,0,0,0);}
    if id.edx&(1<<5)==0{return (NO_FEATURE,0,0,0);}
    let base=(id.eax>>8)&0xf;
    let family=if base==0xf{base+((id.eax>>20)&0xff)}else{base};
    let model=((id.eax>>4)&0xf)|((id.eax>>12)&0xf0);
    let extended=cpuid_count(0x8000_0000,0).eax;
    let mut absent=NO_FEATURE;
    if extended>=0x8000_0008 && cpuid_count(0x8000_0008,0).ebx&(1<<27)!=0{
        let Some(enable)=read(CPPC_ENABLE)else{return (FAULT,0,0,0);};
        if enable&1!=0{
            if let (Some(raw),Some(req))=(read(CPPC_CAP1),read(CPPC_REQUEST)){
                if Caps::decode(raw).is_some_and(|c|c.permits(req)){return (CPPC,raw,req,0);}
            }
            return (FAULT,0,0,0);
        }
        absent=CPPC_DISABLED;
        c.cppc_known_disabled.store(1,Ordering::Relaxed);
        // Explicit activation eligibility, not a boot-time write.
        if family==0x17 && model==0x60 && extended>=0x8000_001e &&
            cpuid_count(0x8000_0001,0).ecx&(1<<22)!=0{
            let ext8=cpuid_count(0x8000_0008,0);
            let topo=cpuid_count(0x8000_001e,0);
            let count=(ext8.ecx&0xff)+1;
            if (topo.ebx>>8)&0xff==0 {
                c.enable_cookie.store(package_cookie(topo.eax,(ext8.ecx>>12)&0xf,count),Ordering::Relaxed);
            }
        }
    }
    // When CPPC is known disabled, the independently advertised legacy
    // hardware P-state mechanism remains a valid fallback. Never use it
    // to override an active or faulting CPPC interface.
    if !matches!(family,0x17|0x19) || extended<0x8000_0007 ||
        cpuid_count(0x8000_0007,0).edx&(1<<7)==0{return (absent,0,0,0);}
    if let (Some(limits),Some(enabled),Some(cmd),Some(status))=
        (read(PSTATE_LIMIT),legacy_enabled(),read(PSTATE_CONTROL),read(PSTATE_STATUS)){
        if legacy_request(limits,enabled,cmd,Policy::Firmware,0).is_some(){
            return (LEGACY,(limits&0xff)|((enabled as u64)<<8),cmd&7,status&7);
        }
    }
    if absent==CPPC_DISABLED{(absent,0,0,0)}else{(FAULT,0,0,0)}
}

pub(super) fn probe_local(cpu:usize){
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    if let Some(c)=CPUS.get(cpu){
        cpufreq::probe_local(cpu);
        let (backend,caps,command,observed)=discover(c);
        c.caps.store(caps,Ordering::Relaxed);
        c.original.store(command,Ordering::Relaxed);
        c.command.store(command,Ordering::Relaxed);
        c.observed.store(observed,Ordering::Relaxed);
        c.backend.store(backend,Ordering::Release);
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test))))]
    let _=cpu;
}

fn controllable(c:&Cpu)->bool{matches!(c.backend.load(Ordering::Acquire),CPPC|LEGACY)}

// Package-scope activation transaction: the BSP alone changes the enable
// bit; all admitted CPUs independently read/validate their own caps and
// request. No demand writes are permitted before every CPU acknowledges.
const ACT_IDLE:u64=0;
const ACT_PROBING:u64=1;
const ACT_READY:u64=2;
const ACT_FAILED:u64=3;
const ACT_ROLLBACK_FAILED:u64=4;
static ACTIVATION:AtomicU64=AtomicU64::new(ACT_IDLE);
static ACT_START:AtomicU64=AtomicU64::new(0);
static ACT_SAVED_ENABLE:AtomicU64=AtomicU64::new(0);
fn activation_decision(all:bool,failed:bool,elapsed:u64)->u64{
    if failed || elapsed>=500_000_000{ACT_FAILED}
    else if all{ACT_READY}else{ACT_PROBING}
}

pub(super) fn pending(cpu:usize)->bool{
    if !cfg!(feature="hw-amd-pstate"){return false;}
    if ACTIVATION.load(Ordering::Acquire)==ACT_PROBING {
        return CPUS[cpu].enable_cookie.load(Ordering::Acquire)!=0 &&
            CPUS[cpu].activation_ack.load(Ordering::Acquire)==0;
    }
    CPUS.get(cpu).is_some_and(|c|controllable(c) &&
        c.applied.load(Ordering::Acquire)!=REQUEST.load(Ordering::SeqCst))
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn act_now()->u64{crate::kernel::time::KERNEL_TIME.now().as_nanos().min(u64::MAX as u128) as u64}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn rollback_enable(){
    let saved=ACT_SAVED_ENABLE.load(Ordering::Relaxed);
    let ok=read(CPPC_ENABLE)==Some(saved) ||
        (write(CPPC_ENABLE,saved) && read(CPPC_ENABLE)==Some(saved));
    if !ok{
        // Uncertain package state: refuse both interfaces until a fresh
        // hardware boot rather than continuing with conflicting controls.
        for c in &CPUS{if c.enable_cookie.load(Ordering::Acquire)!=0{c.backend.store(FAULT,Ordering::Release);}}
    }
    ACTIVATION.store(if ok{ACT_FAILED}else{ACT_ROLLBACK_FAILED},Ordering::Release);
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn activation_service(cpu:usize)->bool{
    let c=&CPUS[cpu];
    let mut worked=false;
    if c.enable_cookie.load(Ordering::Acquire)!=0 && c.activation_ack.load(Ordering::Acquire)==0{
        let mut valid=false;
        // CAP1 can be initialized only after the package-enable write.
        // Bounded local reads, with raw diagnostic evidence on failure.
        for _ in 0..32{
            let (Some(caps),Some(req))=(read(CPPC_CAP1),read(CPPC_REQUEST))else{break;};
            c.activation_caps.store(caps,Ordering::Relaxed);
            c.activation_request.store(req,Ordering::Relaxed);
            if read(CPPC_ENABLE).is_some_and(|e|e&1!=0) &&
                Caps::decode(caps).is_some_and(|v|v.permits(req)){valid=true;break;}
            core::hint::spin_loop();
        }
        c.activation_ack.store(if valid{1}else{2},Ordering::Release);
        worked=true;
    }
    if cpu==0 {
        let mut all=true;let mut failed=false;
        for c in &CPUS{
            if c.enable_cookie.load(Ordering::Acquire)==0{continue;}
            let ack=c.activation_ack.load(Ordering::Acquire);
            all&=ack==1;failed|=ack==2;
        }
        let decision=activation_decision(all,failed,act_now().saturating_sub(ACT_START.load(Ordering::Relaxed)));
        if decision==ACT_FAILED{
            rollback_enable();worked=true;
        }else if decision==ACT_READY{
            // Only metadata publication on BSP; hardware values were
            // obtained on the owning CPU before its release-ack.
            for c in &CPUS{
                if c.enable_cookie.load(Ordering::Acquire)==0{continue;}
                let caps=c.activation_caps.load(Ordering::Relaxed);
                let req=c.activation_request.load(Ordering::Relaxed);
                c.caps.store(caps,Ordering::Relaxed);c.original.store(req,Ordering::Relaxed);
                c.command.store(req,Ordering::Relaxed);c.observed.store(0,Ordering::Relaxed);
                c.backend.store(CPPC,Ordering::Release);
            }
            ACTIVATION.store(ACT_READY,Ordering::Release);worked=true;
        }
    }
    worked
}

pub(crate) fn request_cppc_enable()->bool{
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test),feature="hw-smp-mtss"))]
    {
        // Until per-package rendezvous/SMT coordination exists, accept only
        // one complete, known Renoir package. No force-enable under VM.
        let phase=ACTIVATION.load(Ordering::Acquire);
        if phase==ACT_READY{return true;}
        if phase!=ACT_IDLE{return false;} // no retry of an in-flight/failed transaction until reboot
        let request=REQUEST.load(Ordering::SeqCst);
        if request&7!=0{return false;}
        let mask=super::smp_probe::executor_mask();
        let cookie=CPUS[0].enable_cookie.load(Ordering::Acquire);
        if cookie==0 || mask.count() as u64!=cookie&0xffff{return false;}
        for (i,c) in CPUS.iter().enumerate(){
            let local=c.enable_cookie.load(Ordering::Acquire);
            if mask.contains(i){
                if local!=cookie || !matches!(c.backend.load(Ordering::Acquire),LEGACY|CPPC_DISABLED) ||
                    (controllable(c) && (c.applied.load(Ordering::Acquire)!=request ||
                    (request!=0 && LAST_SUCCESS[i].load(Ordering::Acquire)==0))){return false;}
            }else if local!=0{return false;}
        }
        let Some(saved)=read(CPPC_ENABLE)else{return false;};
        if saved&1!=0 || act_now()==0{return false;}
        ACT_SAVED_ENABLE.store(saved,Ordering::Relaxed);
        for i in mask.iter(){CPUS[i].activation_ack.store(0,Ordering::Relaxed);}
        if !write(CPPC_ENABLE,saved|1) || read(CPPC_ENABLE)!=Some(saved|1){
            rollback_enable();return false;
        }
        ACT_START.store(act_now(),Ordering::Relaxed);
        ACTIVATION.store(ACT_PROBING,Ordering::Release);
        for i in mask.iter().filter(|&i|i!=0){super::smp_probe::wake_executor(i);}
        activation_service(0);
        return true;
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test),feature="hw-smp-mtss")))]
    false
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn apply(c:&Cpu,policy:Policy,demand:u64)->Option<()>{
    match c.backend.load(Ordering::Acquire){
        CPPC=>{
            if read(CPPC_ENABLE)?&1==0{return None;}
            let raw=read(CPPC_CAP1)?;
            let caps=Caps::decode(raw)?;
            let current=read(CPPC_REQUEST)?;
            let next=cppc_request(caps,current,c.original.load(Ordering::Relaxed),policy,demand)?;
            if next!=current && !write(CPPC_REQUEST,next){return None;}
            let actual=read(CPPC_REQUEST)?;
            c.command.store(actual,Ordering::Relaxed);
            c.caps.store(raw,Ordering::Relaxed);
            if actual&0xffff_ffff!=next&0xffff_ffff{return None;}
            if next!=current{c.writes.fetch_add(1,Ordering::Relaxed);}
        }
        LEGACY=>{
            if c.cppc_known_disabled.load(Ordering::Relaxed)!=0 && read(CPPC_ENABLE)?&1!=0{return None;}
            let limits=read(PSTATE_LIMIT)?;
            let enabled=legacy_enabled()?;
            let next=legacy_request(limits,enabled,c.original.load(Ordering::Relaxed),policy,demand)?;
            let current=read(PSTATE_CONTROL)?&7;
            if current!=next && !write(PSTATE_CONTROL,next){return None;}
            let cmd=read(PSTATE_CONTROL)?&7;
            let status=read(PSTATE_STATUS)?&7; // may precede transition completion
            c.command.store(cmd,Ordering::Relaxed);
            c.observed.store(status,Ordering::Relaxed);
            c.caps.store((limits&0xff)|((enabled as u64)<<8),Ordering::Relaxed);
            if cmd!=next{return None;}
            if current!=next{c.writes.fetch_add(1,Ordering::Relaxed);}
        }
        _=>return None,
    }
    Some(())
}

// Called only in the local CPU's idle/dispatch context. A fault records
// failure for this generation, preventing an endlessly spinning retry.
pub(super) fn service_local(cpu:usize)->bool{
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    if let Some(c)=CPUS.get(cpu){
        if ACTIVATION.load(Ordering::Acquire)==ACT_PROBING{return activation_service(cpu);}
        let sampled=cpufreq::sample_local(cpu);
        let value=REQUEST.load(Ordering::SeqCst);
        let policy=Policy::from_raw(value&7).unwrap_or(Policy::Firmware);
        let fresh=c.applied.load(Ordering::Acquire)!=value;
        let demand=cpufreq::demand(cpu);
        let refresh=policy==Policy::Dynamic && sampled.is_some() &&
            LAST_SUCCESS[cpu].load(Ordering::Acquire)!=0;
        if controllable(c) && (fresh || refresh){
            // Re-check hardware limits every control window even if the
            // demand bucket is unchanged. apply skips identical writes.
            let ok=apply(c,policy,demand).is_some();
            if !ok{c.errors.fetch_add(1,Ordering::Relaxed);}
            else{c.updates.fetch_add(1,Ordering::Relaxed);c.last_demand.store(demand,Ordering::Relaxed);}
            LAST_SUCCESS[cpu].store(ok as u64,Ordering::Relaxed);
            c.applied.store(value,Ordering::Release);
            return fresh;
        }
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test))))]
    let _=cpu;
    false
}
static LAST_SUCCESS:[AtomicU64;MAX_CORES]=[const{AtomicU64::new(0)};MAX_CORES];

pub(crate) fn request_policy(policy:Policy)->bool{
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    {
        if ACTIVATION.load(Ordering::Acquire)==ACT_PROBING || !CPUS.iter().any(controllable){return false;}
        let previous=REQUEST.load(Ordering::SeqCst);
        REQUEST.store((previous.wrapping_add(8)&!7)|(policy as u64),Ordering::SeqCst);
        // Called by the serialized BSP syscall service. Wake admitted
        // executors; no remote MSR instructions or indefinite rendezvous.
        service_local(0);
        #[cfg(feature="hw-smp-mtss")]
        {
            let mask=super::smp_probe::executor_mask();
            for cpu in 1..MAX_CORES{
                if mask.contains(cpu) && pending(cpu){super::smp_probe::wake_executor(cpu);}
            }
        }
        return true;
    }
    #[cfg(not(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test))))]
    {let _=policy;false}
}

pub(crate) fn diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result{
    let request=REQUEST.load(Ordering::SeqCst);
    writeln!(out,"driver: amd-pstate\nfeature_enabled: {}\nrequested_policy: {}\ngeneration: {}",
        cfg!(feature="hw-amd-pstate"),Policy::from_raw(request&7).unwrap().name(),request>>3)?;
    writeln!(out,"cppc_activation: {}",match ACTIVATION.load(Ordering::Acquire){
        ACT_IDLE=>"not-requested",ACT_PROBING=>"validating",ACT_READY=>"enabled",
        ACT_FAILED=>"failed-rolled-back",_=>"rollback-failed-reboot-required"})?;
    for (cpu,c) in CPUS.iter().enumerate(){
        let backend=c.backend.load(Ordering::Acquire);
        if backend==UNPROBED{continue;}
        let applied=c.applied.load(Ordering::Acquire);
        let state=match backend{
            CPPC=>"cppc-msr",LEGACY=>"legacy-pstate",UNSUPPORTED=>"not-amd",
            VIRTUALIZED=>"virtualized-skipped",NO_FEATURE=>"unsupported-or-acpi-shared-memory",
            CPPC_DISABLED=>"cppc-firmware-disabled",_=>"probe-failed",
        };
        let result=if !controllable(c){"unavailable"}else if applied!=request{"pending"}
            else if request==0{if ACTIVATION.load(Ordering::Acquire)==ACT_READY{"activated-no-policy"}else{"firmware-unchanged"}}else if LAST_SUCCESS[cpu].load(Ordering::Acquire)!=0{"applied"}else{"failed"};
        let caps=c.caps.load(Ordering::Relaxed);
        let cmd=c.command.load(Ordering::Relaxed);
        write!(out,"cpu{cpu}: backend={state} status={result} errors={}",c.errors.load(Ordering::Relaxed))?;
        if backend==CPPC{
            if let Some(cap)=Caps::decode(caps){
                write!(out," lowest={} nonlinear={} nominal={} highest={} min={} max={} desired={} epp={}",
                    cap.lowest,cap.nonlinear,cap.nominal,cap.highest,(cmd>>8)&0xff,cmd&0xff,(cmd>>16)&0xff,(cmd>>24)&0xff)?;
            }
        }else if backend==LEGACY{
            write!(out," fastest={} slowest={} enabled_mask=0x{:02x} requested_pstate={} sampled_pstate={}",
                caps&0xf,(caps>>4)&0xf,(caps>>8)&0xff,cmd,c.observed.load(Ordering::Relaxed))?;
        }
        write!(out," control_updates={} control_writes={} cppc_was_disabled={} cppc_enable_eligible={} activation_ack={}",
            c.updates.load(Ordering::Relaxed),c.writes.load(Ordering::Relaxed),c.cppc_known_disabled.load(Ordering::Relaxed)!=0,c.enable_cookie.load(Ordering::Relaxed)!=0,c.activation_ack.load(Ordering::Relaxed))?;
        let demand=c.last_demand.load(Ordering::Relaxed);
        if demand!=u64::MAX && Policy::from_raw(applied&7)==Some(Policy::Dynamic){write!(out," applied_demand_permille={demand}")?;}
        if c.activation_ack.load(Ordering::Relaxed)!=0{
            write!(out," activation_cap1=0x{:x} activation_request=0x{:x}",
                c.activation_caps.load(Ordering::Relaxed),c.activation_request.load(Ordering::Relaxed))?;
        }
        cpufreq::cpu_diagnostics(cpu,out)?;
        writeln!(out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn pstate_cppc_caps_and_hints_preserve_firmware_bounds(){
        let c=Caps::decode(0xc0804020).unwrap();
        let original=0x1234_0080_5020; // use a valid max/min/desired below
        let original=(original&!0xffff_ffff)|0x8080_20c0;
        let current=original;
        let req=cppc_request(c,current,original,Policy::Balanced,0).unwrap();
        assert_eq!(req&0xffff,original&0xffff);
        assert_eq!((req>>16)&0xff,0);
        assert_eq!((req>>24)&0xff,128);
        assert_eq!(req>>32,original>>32);
        let perf=cppc_request(c,req,original,Policy::Performance,0).unwrap();
        assert_eq!((perf>>24)&0xff,0);
        assert_eq!(cppc_request(c,perf,original,Policy::Firmware,0),Some(original));
        let narrowed=(perf&!0xffff)|0x4090;
        assert_eq!(cppc_request(c,narrowed,original,Policy::Firmware,0).unwrap()&0xffff,0x4090);
        assert!(cppc_request(c,0,original,Policy::Balanced,0).is_none());
        assert!(Caps::decode(0).is_none());
    }
    #[test]fn pstate_legacy_only_uses_enabled_firmware_indices(){
        let limits=0x51; // P1 through P5
        let mask=0b0010_1010;
        assert_eq!(legacy_request(limits,mask,0,Policy::Performance,0),Some(1));
        assert_eq!(legacy_request(limits,mask,0,Policy::Balanced,0),Some(3));
        assert_eq!(legacy_request(limits,mask,0,Policy::Powersave,0),Some(5));
        assert_eq!(legacy_request(limits,mask,0,Policy::Firmware,0),Some(1));
        assert_eq!(legacy_request(0x15,mask,0,Policy::Balanced,0),None);
        assert_eq!(legacy_request(0xf1,mask,0,Policy::Performance,0),None);
        assert_eq!(legacy_request(limits,0,0,Policy::Performance,0),None);
        assert_eq!(Policy::from_raw(5),None);
    }

    #[test]fn pstate_dynamic_requests_stay_within_limits(){
        let c=Caps::decode(0xc0804020).unwrap();
        let req=0x1234_8080_4090;
        for d in [0,125,500,875,1000,u64::MAX]{
            let n=cppc_request(c,req,req,Policy::Dynamic,d).unwrap();
            assert!(c.permits(n));assert_eq!(n&0xffff,req&0xffff);
            assert_eq!(n>>32,req>>32);
        }
        assert_eq!((cppc_request(c,req,req,Policy::Dynamic,0).unwrap()>>16)&0xff,0x40);
        assert_eq!((cppc_request(c,req,req,Policy::Dynamic,1000).unwrap()>>16)&0xff,0x90);
        assert_eq!(legacy_request(0x51,0b00101010,1,Policy::Dynamic,0),Some(5));
        assert_eq!(legacy_request(0x51,0b00101010,1,Policy::Dynamic,1000),Some(1));
        assert_eq!(package_cookie(0,3,6),6);
        assert_eq!(package_cookie(5,3,6),6);
        assert_ne!(package_cookie(8,3,6),6);
        assert_eq!(package_cookie(0,2,6),0);
    }
    #[test]fn pstate_activation_requires_all_valid_acks_before_deadline(){
        assert_eq!(activation_decision(false,false,0),ACT_PROBING);
        assert_eq!(activation_decision(true,false,499_999_999),ACT_READY);
        assert_eq!(activation_decision(false,false,500_000_000),ACT_FAILED);
        assert_eq!(activation_decision(true,true,1),ACT_FAILED);
        assert_eq!(activation_decision(true,false,500_000_000),ACT_FAILED);
    }
}
