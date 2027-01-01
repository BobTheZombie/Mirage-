//! Read-only boot DMA inventory plus explicit disabled-engine base-register
//! readback/restore diagnostic. Never enables translation or command fetching.
use super::{boot::{BootInfo,MemoryRegionKind},paging};
use crate::kernel::{mmio::{self,MmioFlags,PhysAddr},sync::SpinLock};
use core::fmt::Write;
mod ivrs;
extern crate alloc;
use self::alloc::vec::Vec;
#[derive(Clone,Copy)]
struct PciObservation {
    rid:u16, vendor:u16, device:u16, class:u8, subclass:u8, master:bool,
    resolved:core::result::Result<ivrs::Resolution,&'static str>,
}
struct Inventory { topology:ivrs::Topology, devices:Vec<PciObservation>, truncated:bool }
static INVENTORY:SpinLock<Option<Inventory>>=SpinLock::new(None);
static TOPOLOGY_STATUS:SpinLock<&'static str>=SpinLock::new("not-probed");
#[derive(Clone,Copy,Debug)]
pub(crate) struct Target {
    pub rid:u16, pub source:u16, pub unit_base:u64, pub reserved_count:usize,
    pub special_source:bool, pub shared:bool, pub bus_master:bool,
    pub flags:u8, pub extended:u32,
}
/// Only the two supported endpoint identities may request a staging domain.
/// Actual PCI device capability IDs belong to the kernel device namespace,
/// not the PCI RID namespace.
pub(crate) fn target(vendor:u16,device:u16)->Result<Target>{
    let inventory=INVENTORY.lock();
    let inv=inventory.as_ref().ok_or_else(||{
        let status=*TOPOLOGY_STATUS.lock();
        if status=="not-probed"{"ivrs-inventory-unavailable"}else{status}
    })?;
    if inv.truncated{return Err("ivrs-pci-inventory-truncated");}
    let mut matching=inv.devices.iter().filter(|d|d.vendor==vendor&&d.device==device&&
        ((vendor==0x1002&&device==0x1636&&d.class==3)||
         (vendor==0x8086&&device==0x2723&&d.class==2&&d.subclass==0x80)));
    let d=matching.next().ok_or("dma-target-not-found")?;
    if matching.next().is_some(){return Err("dma-target-ambiguous");}
    let r=d.resolved?;
    let shared=inv.devices.iter().any(|other|other.rid!=d.rid&&
        (other.rid==r.source||match other.resolved{
            Ok(o)=>o.unit==r.unit&&(o.source==r.source||o.source==d.rid),
            Err(_)=>inv.topology.may_share_source(0,other.rid,r.source)||
                inv.topology.may_share_source(0,other.rid,d.rid),
        }));
    Ok(Target{rid:d.rid,source:r.source,unit_base:r.unit.base,reserved_count:r.reserved_count,
        special_source:r.special_source,shared,bus_master:d.master,flags:r.flags,extended:r.extended})
}
#[cfg(all(feature="hw-amd-iommu",not(feature="emergency-boot")))]
fn inspect_topology(bytes:&[u8]){
    *INVENTORY.lock()=None;
    let topology=match ivrs::Topology::parse(bytes){Ok(t)=>t,Err(e)=>{*TOPOLOGY_STATUS.lock()=e;return;}};
    let mut devices=Vec::new();
    let mut truncated=false;
    // Existing bridge-aware PCI scan, before SMP and storage/audio takeover.
    // This is an observation, not a runtime quiescence or ownership proof.
    let saved=unsafe{super::io::inl(0xcf8)};
    super::scan_pci_devices(|d|{
        if devices.len()>=512 || devices.try_reserve(1).is_err(){truncated=true;return;}
        let rid=ivrs::requester(d.bus,d.device,d.function);
        let cmd=super::pci_probe_read_u32(super::PciProbeFunction{bus:d.bus,device:d.device,function:d.function},4);
        devices.push(PciObservation{rid,vendor:d.vendor_id,device:d.device_id,class:d.class,subclass:d.subclass,
            master:cmd&4!=0,resolved:topology.resolve(0,rid)});
    });
    unsafe{super::io::outl(0xcf8,saved);}
    *TOPOLOGY_STATUS.lock()=if truncated{"pci-inventory-truncated"}
        else if !topology.pci_complete(){"ivrs-partial-segment"}
        else if !topology.complete(){"ivrs-pci-parsed-hid-reserved"}
        else{"ivrs-pci-parsed"};
    *INVENTORY.lock()=Some(Inventory{topology,devices,truncated});
}
#[derive(Clone,Copy)]
struct RegisterPages { base:u64, first:u64, status_page:u64 }
static REGISTER_PAGES:SpinLock<Option<RegisterPages>>=SpinLock::new(None);
static REGISTER_RESULT:SpinLock<&'static str>=SpinLock::new("not-attempted");
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum RegisterResult {Verified,Rejected,FailedRestored,Quarantine}
impl RegisterPages{
    fn read(self,offset:u64)->u64{
        let addr=if offset<4096{self.first+offset}else{self.status_page+offset-0x2000};
        unsafe{core::ptr::read_volatile(addr as *const u64)}
    }
    fn write_base(self,offset:u64,value:u64){
        // Only three base registers. Never write enable, W1C status, doorbell
        // or head/tail registers on the running boot system.
        assert!(matches!(offset,0|8|16));
        unsafe{core::ptr::write_volatile((self.first+offset) as *mut u64,value);}
    }
    fn idle(self)->bool{
        let control=self.read(0x18);
        // Coherent and two passive capability controls seen on Renoir are
        // allowed. Reject all enable, segment and unrecognized control bits.
        let passive=(1u64<<10)|(1u64<<41)|(1u64<<45);
        control&!passive==0 && self.read(0x2020)==0
    }
}
/// Explicit diagnostic: program the three base registers while the IOMMU
/// and all engines are disabled, verify, restore, verify. No command executes.
/// Caller retains all frames until a confirmed restore; quarantine otherwise.
pub(crate) fn register_test(unit:u64,device_table:u64,command_base:u64,event_base:u64)->RegisterResult {
    // Complete global topology (including no unbound HID namespace) is
    // still required for this distinct disabled-engine write diagnostic.
    if *TOPOLOGY_STATUS.lock()!="ivrs-pci-parsed"{return RegisterResult::Rejected;}
    let guard=REGISTER_PAGES.lock();
    if *REGISTER_RESULT.lock()=="quarantined-unconfirmed-restore" {return RegisterResult::Rejected;}
    let Some(regs)=*guard else{*REGISTER_RESULT.lock()="register-mapping-unavailable";return RegisterResult::Rejected;};
    if regs.base!=unit || identity_status()!="identity-verified" || !regs.idle() {
        *REGISTER_RESULT.lock()="register-admission-denied";return RegisterResult::Rejected;
    }
    let control=regs.read(0x18);
    let old=[regs.read(0),regs.read(8),regs.read(16)];
    if old.contains(&u64::MAX)||old[0]&!0x000f_ffff_ffff_f1ff!=0||old[1..].iter().any(|x|x&!0x0f0f_ffff_ffff_f000!=0){*REGISTER_RESULT.lock()="register-read-failed";return RegisterResult::Rejected;}
    let values=[device_table,command_base,event_base];
    let mut verified=true;
    for (i,&value) in values.iter().enumerate(){
        if !regs.idle()||regs.read(0x18)!=control{verified=false;break;}
        regs.write_base(i as u64*8,value);
        if regs.read(i as u64*8)!=value{verified=false;break;}
    }
    verified &= [regs.read(0),regs.read(8),regs.read(16)]==values;
    // If an unexpected enable appeared, changing bases would be unsafe:
    // pin the pages forever, do not try to restore while hardware runs.
    if !regs.idle()||regs.read(0x18)!=control {
        *REGISTER_RESULT.lock()="quarantined-unconfirmed-restore";
        *DMA_ADMISSION.lock()="dma-remapping-state-uncertain";return RegisterResult::Quarantine;
    }
    for (i,&value) in old.iter().enumerate(){
        if !regs.idle()||regs.read(0x18)!=control {
            *REGISTER_RESULT.lock()="quarantined-unconfirmed-restore";
        *DMA_ADMISSION.lock()="dma-remapping-state-uncertain";return RegisterResult::Quarantine;
        }
        regs.write_base(i as u64*8,value);
    }
    if [regs.read(0),regs.read(8),regs.read(16)]!=old||!regs.idle()||regs.read(0x18)!=control {
        *REGISTER_RESULT.lock()="quarantined-unconfirmed-restore";
        *DMA_ADMISSION.lock()="dma-remapping-state-uncertain";return RegisterResult::Quarantine;
    }
    if verified {
        *REGISTER_RESULT.lock()="base-registers-readback-restored";RegisterResult::Verified
    }else{
        *REGISTER_RESULT.lock()="register-readback-failed-restored";RegisterResult::FailedRestored
    }
}

type Result<T> = core::result::Result<T,&'static str>;
#[derive(Clone,Copy)]
struct Unit { base:u64, amd:bool, control:u64, enabled:bool }
static UNITS:SpinLock<[Option<Unit>;64]> = SpinLock::new([None;64]);
fn record(base:u64,amd:bool,control:u64,enabled:bool)->Result<()> {
    let mut units=UNITS.lock();
    if units.iter().flatten().any(|u|u.base==base && u.amd==amd) {return Ok(());}
    let slot=units.iter_mut().find(|u|u.is_none()).ok_or("dma-too-many-remapping-units")?;
    *slot=Some(Unit{base,amd,control,enabled});
    Ok(())
}
/// Explicit AX200 identity DMA only while the observed AMD-Vi unit is
/// disabled. No translated domain or DMA isolation is implied.
#[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
pub(crate) fn ax200_identity_admission()->Result<()>{
    let identity=identity_status();
    if identity!="identity-verified"{return Err(identity);}
    let topology=*TOPOLOGY_STATUS.lock();
    if !matches!(topology,"ivrs-pci-parsed"|"ivrs-pci-parsed-hid-reserved"){return Err(topology);}
    let t=target(0x8086,0x2723)?;
    if t.shared{return Err("ax200-requester-alias-shared");}
    if t.special_source{return Err("ax200-source-reserved-for-special-or-hid");}
    if t.reserved_count!=0{return Err("ax200-ivmd-reservation-unhandled");}
    if t.bus_master{return Err("ax200-firmware-bus-master-active");}
    let guard=REGISTER_PAGES.lock();
    let status=*REGISTER_RESULT.lock();
    if status=="quarantined-unconfirmed-restore"{return Err(status);}
    let Some(regs)=*guard else{return Err(if status=="not-attempted"{"iommu-register-mapping-unavailable"}else{status});};
    if regs.base!=t.unit_base{return Err("ax200-iommu-unit-mismatch");}
    if !regs.idle(){return Err("iommu-engines-not-idle");}
    Ok(())
}
pub(crate) fn identity_status()->&'static str { *DMA_ADMISSION.lock() }
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result {
    writeln!(out,"identity_admission: {}\ntranslation_programming: not-attempted",identity_status())?;
    writeln!(out,"ivrs_topology_status: {}\niommu_register_test: {}",*TOPOLOGY_STATUS.lock(),*REGISTER_RESULT.lock())?;
    if let Some(regs)=*REGISTER_PAGES.lock(){
        writeln!(out,"amdvi_registers: control={:#x} status={:#x} dte={:#x} cmd={:#x} event={:#x}",
            regs.read(0x18),regs.read(0x2020),regs.read(0),regs.read(8),regs.read(16))?;
        writeln!(out,"amdvi_queue_pointers: cmd_head={:#x} cmd_tail={:#x} event_head={:#x} event_tail={:#x}",
            regs.read(0x2000),regs.read(0x2008),regs.read(0x2010),regs.read(0x2018))?;
    }
    if let Some(inv)=INVENTORY.lock().as_ref(){
        writeln!(out,"ivrs_overlapping_rule_pairs: {}\nivrs_hid_reserved_sources: {}\nivrs_conflicting_requesters: {}",
            inv.topology.overlapping_pairs(),inv.topology.hid_source_count(),
            inv.devices.iter().filter(|d|d.resolved==Err("ivhd-requester-conflicting-scope")).count())?;
        writeln!(out,"ivrs_units: {}\nivrs_ivmd_regions: {}\npci_requesters_observed: {}\npci_bus_masters_at_probe: {}",
            inv.topology.units().count(),inv.topology.memory.len(),inv.devices.len(),inv.devices.iter().filter(|d|d.master).count())?;
        for u in inv.topology.units(){
            writeln!(out,"ivhd: segment={} iommu_id={:04x} capability={:#x} type={:#x} base={:#x}",u.segment,u.id,u.capability,u.kind,u.base)?;
        }
        for m in &inv.topology.memory{
            writeln!(out,"ivmd: {:04x}-{:04x} flags={:#x} base={:#x} bytes={:#x}",m.start_id,m.end_id,m.flags,m.base,m.bytes)?;
        }
        for (u,d) in inv.topology.special().take(64){
            writeln!(out,"ivhd_special: unit={:#x} source={:04x} variety={} handle={} flags={:#x}",u.base,d.source,d.variety,d.handle,d.flags)?;
        }
        writeln!(out,"pci_requester_lines_omitted: {}",inv.devices.len().saturating_sub(256))?;
        for d in inv.devices.iter().take(256){
            match d.resolved{
                Ok(r)=>writeln!(out,"pci_rid: {:04x} {:04x}:{:04x} class={:02x}:{:02x} source={:04x} unit={:#x} flags={:#x} extended={:#x} ivmd={} special={} boot_master={}",
                    d.rid,d.vendor,d.device,d.class,d.subclass,r.source,r.unit.base,r.flags,r.extended,r.reserved_count,r.special_source,d.master)?,
                Err(e)=>writeln!(out,"pci_rid: {:04x} {:04x}:{:04x} unresolved={} boot_master={}",d.rid,d.vendor,d.device,e,d.master)?,
            }
        }
    }
    let units=UNITS.lock();
    writeln!(out,"remapping_units_observed: {}",units.iter().flatten().count())?;
    for u in units.iter().flatten(){
        writeln!(out,"remap_unit: {} base={:#x} control_or_status={:#x} translation_bit={}",if u.amd{"amdvi"}else{"vtd"},u.base,u.control,u.enabled)?;
    }
    Ok(())
}
pub(super) fn safe_extent(boot:&BootInfo,base:u64,bytes:u64)->bool {
    let Some(end)=base.checked_add(bytes) else{return false;};
    if base<0x100000||end>1u64<<52||bytes==0{return false;}
    let Some(map)=boot.memory_map else{return false;};
    if map.is_empty(){return false;}
    for i in 0..map.len(){
        let Some(e)=map.entry(i)else{return false;};
        let Some(e_end)=e.base.0.checked_add(e.length)else{return false;};
        if base<e_end && e.base.0<end && e.kind!=MemoryRegionKind::Reserved{return false;}
    }
    if let Some(fb)=boot.framebuffer {
        let fb_base=paging::AddressTranslator::new(boot).physical_for_virtual(fb.address.0);
        let Some(fb_end)=fb.pitch.checked_mul(fb.height).and_then(|n|fb_base.checked_add(n)) else{return false;};
        if base<fb_end && fb_base<end{return false;}
    }
    true
}
/// Map a single verified MMIO page, excluding normal RAM and the framebuffer.
pub(super) fn checked_page(boot:&BootInfo,base:u64,writable:bool)->Result<u64>{
    if base%4096!=0||!safe_extent(boot,base,4096){return Err("bar0-memory-conflict");}
    let flags=if writable{MmioFlags::DEVICE}else{MmioFlags::READ};
    let m=mmio::map_mmio(PhysAddr(base),4096,flags).map_err(|_|"bar0-map-failed")?;
    let p=paging::walk_kernel_page_tables(m.virt.0).ok_or("bar0-map-unverified")?;
    if p.physical!=Some(base)||p.pte&(1<<63)==0||p.pte&(1<<4)==0||p.pte&4!=0||(p.pte&2!=0)!=writable{return Err("bar0-map-unverified");}
    Ok(m.virt.0)
}
/// A validated, disabled IOMMU (or complete ACPI root with no remapping
/// descriptions) is a prerequisite to handing physical addresses to hardware.
/// Never change translation configuration or invent device addresses.
pub(super) fn remap_units(bytes:&[u8],amd:bool,mut inspect:impl FnMut(u64,bool)->Result<()>)->Result<()>{
    if bytes.len()<48{return Err("dma-remap-table-truncated");}
    let mut pos=48;let mut count=0;
    while pos<bytes.len(){
        let hdr=bytes.get(pos..pos+4).ok_or("dma-remap-record-truncated")?;
        let kind=if amd{u16::from(hdr[0])}else{u16::from_le_bytes([hdr[0],hdr[1]])};
        let len=u16::from_le_bytes([hdr[2],hdr[3]]) as usize;
        if len<4||pos.checked_add(len).is_none_or(|e|e>bytes.len()){return Err("dma-remap-record-invalid");}
        let unit=if amd{matches!(kind,0x10|0x11|0x40)}else{kind==0};
        if unit{
            if len<(if amd {if kind==0x10{24}else{40}}else{16}){return Err("dma-remap-unit-truncated");}
            let base=u64::from_le_bytes(bytes[pos+8..pos+16].try_into().unwrap());
            inspect(base,amd)?;count+=1;
            if count>64{return Err("dma-too-many-remapping-units");}
        }else if amd && (!matches!(kind,0x20|0x21|0x22)||len<32){return Err("dma-unknown-or-truncated-ivrs-record");}
        else if !amd && kind>5{return Err("dma-unknown-dmar-record");}
        pos+=len;
    }
    if count==0{return Err("dma-remap-table-no-units");}
    Ok(())
}
static DMA_ADMISSION:SpinLock<&'static str>=SpinLock::new("not-probed");
#[cfg(any(feature="hw-hda-playback",feature="hw-amd-iommu"))]
pub(super) fn probe(boot:&BootInfo){
    *UNITS.lock() = [None;64];
    *REGISTER_PAGES.lock()=None;
    *REGISTER_RESULT.lock()="not-attempted";
    let status=(||{
        let tables=super::acpi::dma_remapping_tables().ok_or("dma-acpi-catalog-incomplete")?;
        for (i,t) in tables.iter().enumerate(){
            if let Some(t)=t{
                remap_units(t,i==0,|base,amd|{
                    if amd&&base&0x3fff!=0{return Err("dma-ivhd-base-invalid");}
                    let v=checked_page(boot,base,false).map_err(|_|"dma-remap-mmio-unverified")?;
                    if amd{
                        let ctl=unsafe{core::ptr::read_volatile((v+0x18) as *const u64)};
                        record(base,true,ctl,ctl&1!=0)?;
                        if ctl==u64::MAX||ctl&1!=0{return Err("dma-amd-iommu-active-or-unavailable");}
                    }else{
                        let status=unsafe{core::ptr::read_volatile((v+0x1c) as *const u32)};
                        record(base,false,u64::from(status),status&(1<<31)!=0)?;
                        // TES (translation enabled status); fail closed.
                        if status==u32::MAX||status&(1<<31)!=0{return Err("dma-intel-iommu-active-or-unavailable");}
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    })();
    *DMA_ADMISSION.lock()=status.err().unwrap_or("identity-verified");
    #[cfg(all(feature="hw-amd-iommu",not(feature="emergency-boot")))]
    {
        if let Some([Some(ivrs),dmar])=super::acpi::dma_remapping_tables(){
            inspect_topology(ivrs);
            // Map registers for a single, fully accounted PCI segment and
            // disabled remapper, without activating any engines. HID source
            // IDs are reserved above; the distinct register-write test still
            // requires complete global topology.
            if dmar.is_none()&&identity_status()=="identity-verified"{
                let selection=INVENTORY.lock().as_ref().and_then(|i|{
                    let mut units=i.topology.units();
                    let first=units.next()?;
                    (units.next().is_none()&&i.topology.pci_complete()&&!i.truncated).then_some(first)
                });
                if let Some(u)=selection{
                    if let (Ok(first),Ok(status_page))=(checked_page(boot,u.base,true),checked_page(boot,u.base+0x2000,false)){
                        let regs=RegisterPages{base:u.base,first,status_page};
                        if regs.idle(){*REGISTER_PAGES.lock()=Some(regs);}
                        else{*REGISTER_RESULT.lock()="register-engines-not-idle";}
                    }else{*REGISTER_RESULT.lock()="register-mmio-unverified";}
                }else{*REGISTER_RESULT.lock()="register-topology-incomplete-or-multiple-units";}
            }
        }else{*TOPOLOGY_STATUS.lock()="ivrs-unavailable";}
    }
}
