//! HDA discovery and optional native playback. All BAR sizing and MMIO map
//! creation occurs before SMP. No codec verbs or DMA until a privileged open.
#[cfg(feature="hw-hda-playback")]
mod codec;
#[cfg(feature="hw-hda-playback")]
pub(crate) mod playback;
use super::{boot::{BootInfo,MemoryRegionKind}, interrupts, io, paging,
    pci_config_address,pci_probe_read_u32,scan_pci_devices,PciProbeFunction};
use crate::kernel::{mmio::{self,MmioFlags,PhysAddr},sync::SpinLock};
use core::fmt::Write;

#[derive(Clone, Copy)]
struct Report {
    pci: (u8,u8,u8), vendor: u16, device: u16, status: &'static str,
    base: u64, bytes: u64, gcap: u16, version: (u8,u8), gctl: u32, statests: u16,
}
static REPORTS: SpinLock<[Option<Report>;8]> = SpinLock::new([None;8]);

fn write_config(f:PciProbeFunction,offset:u8,value:u32) {
    unsafe { io::outl(0xcf8,pci_config_address(f,offset)); io::outl(0xcfc,value); }
}
fn write_command(f:PciProbeFunction,value:u16) {
    unsafe {
        io::outl(0xcf8,pci_config_address(f,4));
        core::arch::asm!("out dx, ax",in("dx")0xcfcu16,in("ax")value,options(nostack,preserves_flags));
    }
}
fn extent(mask:u64,wide:bool)->Option<u64> {
    let mask = mask & if wide { !0xfu64 } else { 0xffff_fff0 };
    if mask==0 {return None;}
    let size = if wide { (!mask).checked_add(1)? } else { u64::from((!(mask as u32)).checked_add(1)?) };
    if size.is_power_of_two() && (4096..=1024*1024).contains(&size) {Some(size)} else {None}
}
fn size_bar(f:PciProbeFunction,wide:bool,quiescent:bool)->Result<u64,&'static str> {
    interrupts::without_interrupts(|| {
        let old_cf8=unsafe{io::inl(0xcf8)};
        let command=pci_probe_read_u32(f,4) as u16;
        let low=pci_probe_read_u32(f,0x10);
        let high=if wide{pci_probe_read_u32(f,0x14)}else{0};
        let result=if command&4!=0 && !quiescent {Err("firmware-bus-master-active")}
        else if command&2==0 && !cfg!(feature="hw-hda-playback") {Err("memory-decode-disabled")}
        else {
            write_command(f,command&!7);
            if (pci_probe_read_u32(f,4)&7)!=(u32::from(command&!7)&7) {
                write_command(f,command); Err("decode-disable-failed")
            } else {
                write_config(f,0x10,u32::MAX);
                if wide {write_config(f,0x14,u32::MAX);}
                let lo=pci_probe_read_u32(f,0x10);
                let hi=if wide{pci_probe_read_u32(f,0x14)}else{0};
                if wide {write_config(f,0x14,high);}
                write_config(f,0x10,low);
                write_command(f,command);
                if pci_probe_read_u32(f,0x10)!=low || (wide && pci_probe_read_u32(f,0x14)!=high)
                    || pci_probe_read_u32(f,4) as u16!=command {Err("config-restore-failed")}
                else { extent(u64::from(lo)|(u64::from(hi)<<32),wide).ok_or("invalid-bar-size") }
            }
        };
        unsafe{io::outl(0xcf8,old_cf8);}
        result
    })
}
fn safe_extent(boot:&BootInfo,base:u64,bytes:u64)->bool {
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
/// Read a standard HDA global page only after validating the BAR base and
/// exclusion from normal memory. Required before taking over pre-enabled BME.
fn checked_page(boot:&BootInfo,base:u64,writable:bool)->Result<u64,&'static str>{
    if base%4096!=0||!safe_extent(boot,base,4096){return Err("bar0-memory-conflict");}
    let flags=if writable{MmioFlags::DEVICE}else{MmioFlags::READ};
    let m=mmio::map_mmio(PhysAddr(base),4096,flags).map_err(|_|"bar0-map-failed")?;
    let p=paging::walk_kernel_page_tables(m.virt.0).ok_or("bar0-map-unverified")?;
    if p.physical!=Some(base)||p.pte&(1<<63)==0||p.pte&(1<<4)==0||p.pte&4!=0||(p.pte&2!=0)!=writable{return Err("bar0-map-unverified");}
    Ok(m.virt.0)
}
fn idle_page(base:u64)->bool{
    unsafe{
        let read8=|o:u64|core::ptr::read_volatile((base+o) as *const u8);
        let read16=|o:u64|core::ptr::read_volatile((base+o) as *const u16);
        let read32=|o:u64|core::ptr::read_volatile((base+o) as *const u32);
        let caps=read16(0);
        let gctl=read32(8);
        if read8(3)!=1||caps==u16::MAX||gctl==u32::MAX{return false;}
        if gctl&1==0{return true;}
        if read8(0x4c)&2!=0||read8(0x5c)&2!=0{return false;}
        let n=((caps>>12)&15)+((caps>>8)&15)+((caps>>3)&31);
        (0..u64::from(n)).all(|i|read8(0x80+0x20*i)&2==0)
    }
}
pub(crate) fn probe(boot:&BootInfo) {
    #[cfg(feature="hw-hda-playback")]
    playback::admit_dma(boot);
    let mut reports=REPORTS.lock();
    *reports=[None;8];
    scan_pci_devices(|d|{
        if d.class!=4 || d.subclass!=3 || d.prog_if!=0 || d.header_type&0x7f!=0{return;}
        let Some(slot)=reports.iter_mut().find(|r|r.is_none())else{return;};
        let mut r=Report{pci:(d.bus,d.device,d.function),vendor:d.vendor_id,device:d.device_id,status:"bar0-invalid",base:0,bytes:0,gcap:0,version:(0,0),gctl:0,statests:0};
        let result=(||{
            let b=d.bars[0].filter(|b|b.is_present()&&b.is_mmio&&!b.prefetchable&&b.base%4096==0).ok_or("bar0-invalid")?;
            r.base=b.base;
            let f=PciProbeFunction{bus:d.bus,device:d.device,function:d.function};
            let cmd=pci_probe_read_u32(f,4) as u16;
            // UEFI may leave BME set with all HDA engines stopped. We only
            // clear it temporarily for sizing if verified quiescent.
            let quiescent=if cmd&4!=0&&cmd&2!=0&&cfg!(feature="hw-hda-playback"){idle_page(checked_page(boot,r.base,false)?)}else{false};
            r.bytes=size_bar(f,b.is_64bit,quiescent)?;
            if r.base%r.bytes!=0 || !safe_extent(boot,r.base,r.bytes){return Err("bar0-memory-conflict");}
            let v=checked_page(boot,r.base,cfg!(feature="hw-hda-playback"))?;
            #[cfg(feature="hw-hda-playback")]
            {
                let pm=playback::power_state(f)?;
                if cmd&2==0||pm!=0{
                    if cmd&4!=0{return Err("firmware-bus-master-unverified");}
                    playback::register(f,v,r.base,d.vendor_id,d.device_id,0);
                    return Err("bar0-verified-controller-dormant");
                }
            }
            // HDA standard global register offsets, natural access widths.
            unsafe {
                r.gcap=core::ptr::read_volatile(v as *const u16);
                r.version=(core::ptr::read_volatile((v+3) as *const u8),core::ptr::read_volatile((v+2) as *const u8));
                r.gctl=core::ptr::read_volatile((v+8) as *const u32);
                r.statests=core::ptr::read_volatile((v+0x0e) as *const u16);
            }
            if r.version.0!=1 || r.gcap==u16::MAX || r.gctl==u32::MAX {return Err("registers-unavailable");}
            #[cfg(feature="hw-hda-playback")]
            playback::register(f,v,r.base,d.vendor_id,d.device_id,r.gcap);
            Ok(())
        })();
        r.status=match result{Ok(())=>if cfg!(feature="hw-hda-playback"){"registers-verified-unclaimed"}else{"registers-read-only-verified"},Err(e)=>e};
        *slot=Some(r);
    });
}
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    for r in REPORTS.lock().iter().flatten(){
        writeln!(out,"hda: {:02x}:{:02x}.{} {:04x}:{:04x} status={} bar0={:#x}+{:#x} version={}.{} gcap={:#06x} output_streams={} input_streams={} dma64={} gctl={:#010x} statests={:#06x}",
            r.pci.0,r.pci.1,r.pci.2,r.vendor,r.device,r.status,r.base,r.bytes,r.version.0,r.version.1,r.gcap,
            (r.gcap>>12)&15,(r.gcap>>8)&15,r.gcap&1!=0,r.gctl,r.statests)?;
    }
    #[cfg(feature="hw-hda-playback")]
    playback::diagnostics(out)?;
    Ok(())
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn masks(){assert_eq!(extent(0xffff_c004,false),Some(16384));assert_eq!(extent(0xffff_ffff_ffff_c004,true),Some(16384));assert_eq!(extent(0,false),None);assert_eq!(extent(0xffff_d004,false),None);}
}
