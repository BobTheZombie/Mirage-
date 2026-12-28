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

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
#[repr(u64)]
pub(crate) enum Policy { Firmware=0, Balanced=1, Performance=2, Powersave=3 }
impl Policy{
    pub(crate) fn from_raw(value:u64)->Option<Self>{
        Some(match value {0=>Self::Firmware,1=>Self::Balanced,2=>Self::Performance,3=>Self::Powersave,_=>return None})
    }
    fn name(self)->&'static str{match self{Self::Firmware=>"firmware",Self::Balanced=>"balanced",Self::Performance=>"performance",Self::Powersave=>"powersave"}}
}

// Low two bits policy, upper bits generation. A repeated command retries
// a failed prior request. Each CPU owns every hardware access to its MSRs.
static REQUEST:AtomicU64=AtomicU64::new(0);
struct Cpu {
    backend:AtomicU64, caps:AtomicU64, original:AtomicU64,
    command:AtomicU64, observed:AtomicU64, applied:AtomicU64,
    errors:AtomicU64,
}
impl Cpu{const fn new()->Self{Self{
    backend:AtomicU64::new(UNPROBED),caps:AtomicU64::new(0),original:AtomicU64::new(0),
    command:AtomicU64::new(0),observed:AtomicU64::new(0),applied:AtomicU64::new(0),
    errors:AtomicU64::new(0),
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
fn cppc_request(caps:Caps,current:u64,original:u64,policy:Policy)->Option<u64>{
    if !caps.permits(current){return None;}
    if policy==Policy::Firmware{
        let min=(current>>8) as u8;
        let max=current as u8;
        let desired=(original>>16) as u8;
        let desired=if desired==0 || (min..=max).contains(&desired){desired}else{0};
        return Some((current & !0xffff_0000)|(original&0xff00_0000)|((desired as u64)<<16));
    }
    let epp=match policy{Policy::Balanced=>128,Policy::Performance=>0,Policy::Powersave=>255,_=>unreachable!()};
    Some((current & !0xffff_0000)|((epp as u64)<<24))
}

// Only indices which the firmware both defined and enabled and which the
// live hardware limits permit. The family 17h/19h legacy table has 8 entries.
fn legacy_request(limits:u64,enabled:u8,original:u64,policy:Policy)->Option<u64>{
    let low=(limits&0xf) as u8;
    let high=((limits>>4)&0xf) as u8;
    if low>high || high>7{return None;}
    let preferred=match policy{
        Policy::Firmware=>(original as u8&7).clamp(low,high),
        Policy::Balanced=>low+(high-low)/2,
        Policy::Performance=>low,
        Policy::Powersave=>high,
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

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn discover()->(u64,u64,u64,u64){
    use super::cpuid_count;
    let basic=cpuid_count(0,0);
    if (basic.ebx,basic.edx,basic.ecx)!=(0x68747541,0x69746e65,0x444d4163){
        return (UNSUPPORTED,0,0,0);
    }
    let id=cpuid_count(1,0);
    // Deliberately avoid optional power writes/probes under a hypervisor.
    if id.ecx&(1<<31)!=0{return (VIRTUALIZED,0,0,0);}
    if id.edx&(1<<5)==0{return (NO_FEATURE,0,0,0);}
    let base=(id.eax>>8)&0xf;
    let family=if base==0xf{base+((id.eax>>20)&0xff)}else{base};
    let extended=cpuid_count(0x8000_0000,0).eax;
    if extended>=0x8000_0008 && cpuid_count(0x8000_0008,0).ebx&(1<<27)!=0{
        let Some(enable)=read(CPPC_ENABLE)else{return (FAULT,0,0,0);};
        // Firmware must have enabled CPPC. No package-wide enable writes
        // without ACPI _CPC ownership / coordination support.
        if enable&1==0{return (CPPC_DISABLED,0,0,0);}
        if let (Some(raw),Some(req))=(read(CPPC_CAP1),read(CPPC_REQUEST)){
            if Caps::decode(raw).is_some_and(|c|c.permits(req)){return (CPPC,raw,req,0);}
        }
        return (FAULT,0,0,0);
    }
    // Renoir and other Zen parts lacking the MSR CPPC feature may expose
    // ACPI shared-memory CPPC. Do not guess AML/SMU addresses. Use only the
    // documented family 17h/19h hardware-P-state interface if advertised.
    if !matches!(family,0x17|0x19) || extended<0x8000_0007 ||
        cpuid_count(0x8000_0007,0).edx&(1<<7)==0{return (NO_FEATURE,0,0,0);}
    if let (Some(limits),Some(enabled),Some(cmd),Some(status))=
        (read(PSTATE_LIMIT),legacy_enabled(),read(PSTATE_CONTROL),read(PSTATE_STATUS)){
        if legacy_request(limits,enabled,cmd,Policy::Firmware).is_some(){
            return (LEGACY,(limits&0xff)|((enabled as u64)<<8),cmd&7,status&7);
        }
    }
    (FAULT,0,0,0)
}

pub(super) fn probe_local(cpu:usize){
    #[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
    if let Some(c)=CPUS.get(cpu){
        let (backend,caps,command,observed)=discover();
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
pub(super) fn pending(cpu:usize)->bool{
    if !cfg!(feature="hw-amd-pstate"){return false;}
    CPUS.get(cpu).is_some_and(|c|controllable(c) &&
        c.applied.load(Ordering::Acquire)!=REQUEST.load(Ordering::SeqCst))
}

#[cfg(all(feature="hw-amd-pstate",target_os="none",not(feature="emergency-boot"),not(test)))]
fn apply(c:&Cpu,policy:Policy)->Option<()>{
    match c.backend.load(Ordering::Acquire){
        CPPC=>{
            if read(CPPC_ENABLE)?&1==0{return None;}
            let raw=read(CPPC_CAP1)?;
            let caps=Caps::decode(raw)?;
            let current=read(CPPC_REQUEST)?;
            let next=cppc_request(caps,current,c.original.load(Ordering::Relaxed),policy)?;
            if next!=current && !write(CPPC_REQUEST,next){return None;}
            let actual=read(CPPC_REQUEST)?;
            c.command.store(actual,Ordering::Relaxed);
            c.caps.store(raw,Ordering::Relaxed);
            if actual&0xffff_ffff!=next&0xffff_ffff{return None;}
        }
        LEGACY=>{
            let limits=read(PSTATE_LIMIT)?;
            let enabled=legacy_enabled()?;
            let next=legacy_request(limits,enabled,c.original.load(Ordering::Relaxed),policy)?;
            if read(PSTATE_CONTROL)?&7!=next && !write(PSTATE_CONTROL,next){return None;}
            let cmd=read(PSTATE_CONTROL)?&7;
            let status=read(PSTATE_STATUS)?&7; // may precede transition completion
            c.command.store(cmd,Ordering::Relaxed);
            c.observed.store(status,Ordering::Relaxed);
            c.caps.store((limits&0xff)|((enabled as u64)<<8),Ordering::Relaxed);
            if cmd!=next{return None;}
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
        let value=REQUEST.load(Ordering::SeqCst);
        if controllable(c) && c.applied.load(Ordering::Acquire)!=value{
            let policy=Policy::from_raw(value&3).unwrap_or(Policy::Firmware);
            let ok=apply(c,policy).is_some();
            if !ok{c.errors.fetch_add(1,Ordering::Relaxed);}
            // Keep the requested generation so idle CPUs do not spin
            // on failure. The success flag is separate.
            LAST_SUCCESS[cpu].store(ok as u64,Ordering::Relaxed);
            c.applied.store(value,Ordering::Release);
            return true;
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
        if !CPUS.iter().any(controllable){return false;}
        let previous=REQUEST.load(Ordering::SeqCst);
        REQUEST.store((previous.wrapping_add(4)&!3)|(policy as u64),Ordering::SeqCst);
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
        cfg!(feature="hw-amd-pstate"),Policy::from_raw(request&3).unwrap().name(),request>>2)?;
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
            else if request==0{"firmware-unchanged"}else if LAST_SUCCESS[cpu].load(Ordering::Acquire)!=0{"applied"}else{"failed"};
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
        let req=cppc_request(c,current,original,Policy::Balanced).unwrap();
        assert_eq!(req&0xffff,original&0xffff);
        assert_eq!((req>>16)&0xff,0);
        assert_eq!((req>>24)&0xff,128);
        assert_eq!(req>>32,original>>32);
        let perf=cppc_request(c,req,original,Policy::Performance).unwrap();
        assert_eq!((perf>>24)&0xff,0);
        assert_eq!(cppc_request(c,perf,original,Policy::Firmware),Some(original));
        let narrowed=(perf&!0xffff)|0x4090;
        assert_eq!(cppc_request(c,narrowed,original,Policy::Firmware).unwrap()&0xffff,0x4090);
        assert!(cppc_request(c,0,original,Policy::Balanced).is_none());
        assert!(Caps::decode(0).is_none());
    }
    #[test]fn pstate_legacy_only_uses_enabled_firmware_indices(){
        let limits=0x51; // P1 through P5
        let mask=0b0010_1010;
        assert_eq!(legacy_request(limits,mask,0,Policy::Performance),Some(1));
        assert_eq!(legacy_request(limits,mask,0,Policy::Balanced),Some(3));
        assert_eq!(legacy_request(limits,mask,0,Policy::Powersave),Some(5));
        assert_eq!(legacy_request(limits,mask,0,Policy::Firmware),Some(1));
        assert_eq!(legacy_request(0x15,mask,0,Policy::Balanced),None);
        assert_eq!(legacy_request(0xf1,mask,0,Policy::Performance),None);
        assert_eq!(legacy_request(limits,0,0,Policy::Performance),None);
        assert_eq!(Policy::from_raw(4),None);
    }
}
