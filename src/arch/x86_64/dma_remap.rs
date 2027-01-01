//! Read-only DMA-remapping admission and hardware inventory, shared by HDA
//! and future GPU/Wi-Fi domains. Never enables translation or changes tables.
use super::{boot::{BootInfo,MemoryRegionKind},paging};
use crate::kernel::{mmio::{self,MmioFlags,PhysAddr},sync::SpinLock};
use core::fmt::Write;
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
pub(crate) fn identity_status()->&'static str { *DMA_ADMISSION.lock() }
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result {
    writeln!(out,"identity_admission: {}\ntranslation_programming: not-attempted",identity_status())?;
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
}
