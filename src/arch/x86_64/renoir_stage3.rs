//! Experimental hardware probe, deliberately before SMP and PCI drivers.
//! No GPU engine initialization, DMA, PCI bus-master enable, or display
//! modesetting is performed. The sole GPU write is an explicit PSP query.
use super::{boot::{BootInfo,MemoryMapEntry,MemoryRegionKind}, interrupts, io, paging,
    pci_config_address,pci_probe_read_u32,scan_pci_devices,PciProbeFunction};
use crate::kernel::{mmio::{self,MmioFlags,MmioRegion,PhysAddr},sync::SpinLock};
use core::fmt::Write;
use mirage_amdgpu::{memory::{Extent,Vram},renoir as hw};

struct Config(PciProbeFunction);
impl hw::Config for Config {
    fn read(&mut self,o:u8)->u32{pci_probe_read_u32(self.0,o)}
    fn write(&mut self,o:u8,v:u32){unsafe{
        io::outl(0xcf8,pci_config_address(self.0,o));
        io::outl(0xcfc,v);
    }}
    fn command(&mut self,v:u16){unsafe{
        io::outl(0xcf8,pci_config_address(self.0,4));
        core::arch::asm!("out dx, ax",in("dx")0xcfcu16,in("ax")v,options(nostack,preserves_flags));
    }}
}

struct State {
    status: &'static str,
    pci: Option<PciProbeFunction>,
    error: Option<hw::Error>,
    aperture: Option<Extent>,
    mapping: Option<MmioRegion>,
    mailbox: Option<MmioRegion>,
    values: [u32;hw::REGISTERS.len()],
    mc: Option<Extent>,
    uma: Option<Extent>,
    excluded: Option<Vram>,
    psp_admission: Option<Result<(),hw::Error>>,
    uma_status: &'static str,
    uma_map: [Option<MemoryMapEntry>;8],
    uma_map_count: usize,
    nbio_bytes: Option<u64>,
    query_attempt: bool,
    query_result: Option<Result<u32,hw::Error>>,
    query_last_status: Option<u32>,
}
static STATE:SpinLock<State>=SpinLock::new(State{
    status:"not-probed",pci:None,error:None,aperture:None,mapping:None,mailbox:None,
    values:[0;hw::REGISTERS.len()],mc:None,uma:None,excluded:None,
    psp_admission:None,uma_status:"not-probed",uma_map:[None;8],uma_map_count:0,nbio_bytes:None,
    query_attempt:false,query_result:None,query_last_status:None,
});

fn overlap(a:Extent,b:Extent)->bool {
    match (a.base.checked_add(a.bytes),b.base.checked_add(b.bytes)) {
        (Some(ae),Some(be))=>a.base<be && b.base<ae,
        _=>true,
    }
}
fn bar_safe(boot:&BootInfo,a:Extent)->bool {
    let Some(map)=boot.memory_map else{return false;};
    if map.is_empty(){return false;}
    for i in 0..map.len(){
        let Some(e)=map.entry(i)else{return false;};
        if overlap(a,Extent{base:e.base.0,bytes:e.length}) && e.kind!=MemoryRegionKind::Reserved{
            return false;
        }
    }
    if let Some(fb)=boot.framebuffer{
        let base=paging::AddressTranslator::new(boot).physical_for_virtual(fb.address.0);
        let Some(bytes)=fb.pitch.checked_mul(fb.height)else{return false;};
        if overlap(a,Extent{base,bytes}){return false;}
    }
    true
}
/// Require explicit, continuous firmware reservation of a candidate UMA
/// range. A hole in the map is not proof that the physical memory is VRAM.
fn boot_reserved(boot:&BootInfo,a:Extent,s:&mut State)->Result<(),&'static str>{
    let Some(map)=boot.memory_map else{return Err("missing-boot-memory-map");};
    let Some(end)=a.base.checked_add(a.bytes)else{return Err("range-overflow");};
    let mut conflict=false;
    for i in 0..map.len(){
        let Some(e)=map.entry(i)else{return Err("invalid-boot-memory-map");};
        if overlap(a,Extent{base:e.base.0,bytes:e.length}){
            if s.uma_map_count<s.uma_map.len(){s.uma_map[s.uma_map_count]=Some(e);}
            s.uma_map_count=s.uma_map_count.saturating_add(1);
            if !matches!(e.kind,MemoryRegionKind::Reserved|MemoryRegionKind::Framebuffer){
                conflict=true;
            }
        }
    }
    if conflict{return Err("conflicting-boot-memory");}
    let mut next=a.base;
    while next<end{
        let mut covered=next;
        for i in 0..map.len(){
            let Some(e)=map.entry(i)else{return Err("invalid-boot-memory-map");};
            let Some(ee)=e.base.0.checked_add(e.length)else{return Err("range-overflow");};
            if e.base.0<=next&&ee>covered&&matches!(e.kind,MemoryRegionKind::Reserved|MemoryRegionKind::Framebuffer){
                covered=ee;
            }
        }
        if covered==next{return Err("uncovered-boot-memory");}
        next=covered;
    }
    Ok(())
}
fn map_checked(a:Extent,writable:bool)->Option<MmioRegion>{
    let flags=if writable{MmioFlags::DEVICE}else{MmioFlags::READ};
    let m=mmio::map_mmio(PhysAddr(a.base),usize::try_from(a.bytes).ok()?,flags).ok()?;
    for offset in (0..a.bytes).step_by(4096){
        let p=paging::walk_kernel_page_tables(m.virt.0+offset)?;
        if p.physical!=Some(a.base+offset) || p.pte & (1<<63)==0
            || p.pte & (1<<4)==0 || p.pte & 4!=0
            || (p.pte&2!=0)!=writable {return None;}
    }
    Some(m)
}
fn read(m:MmioRegion,r:u32)->u32{
    let offset=r as usize*4;
    if offset.checked_add(4).is_none_or(|end|end>m.len){return u32::MAX;}
    // The aperture is kernel-only, cache-disabled and validated above.
    u32::from_le(unsafe{core::ptr::read_volatile((m.virt.0+offset as u64)as *const u32)})
}
pub(crate) fn probe(boot:&BootInfo){
    let mut found=None;
    let mut multiple=false;
    scan_pci_devices(|d|{
        if d.vendor_id==0x1002&&d.device_id==0x1636&&d.class==3{
            if found.is_some(){multiple=true;}
            found=Some(PciProbeFunction{bus:d.bus,device:d.device,function:d.function});
        }
    });
    let mut s=STATE.lock();
    if multiple{ s.status="ambiguous-device";return;}
    let Some(f)=found else{s.status="unsupported-device";return;};
    s.pci=Some(f);
    let a=match interrupts::without_interrupts(||{
        let saved=unsafe{io::inl(0xcf8)};
        let result=hw::size_bar5(&mut Config(f));
        unsafe{io::outl(0xcf8,saved);}
        result
    }){
        Ok(a)=>a,Err(e)=>{s.status="bar5-rejected";s.error=Some(e);return;}
    };
    s.aperture=Some(a);
    if !bar_safe(boot,a){s.status="bar5-memory-conflict";return;}
    let Some(m)=map_checked(a,false)else{s.status="bar5-map-failed";return;};
    s.mapping=Some(m);
    for (i,&(_,reg)) in hw::REGISTERS.iter().enumerate(){s.values[i]=read(m,reg);}
    let snapshot=hw::Snapshot{values:&s.values};
    let observed=snapshot.observed();
    let psp=snapshot.psp();
    let uma=snapshot.uma();
    let memsize=snapshot.memsize_bytes().ok();
    s.psp_admission=Some(psp);
    s.nbio_bytes=memsize;
    if !observed{
        s.status="registers-unavailable";return;
    }
    s.status="bar5-read-only-verified";
    match uma {
        Ok((mc,uma))=>{
            s.mc=Some(mc);s.uma=Some(uma);
            // Capture the overlapping memory-map records independently of
            // the NBIO size check, so a failed admission is diagnosable.
            let reserved=boot_reserved(boot,uma,&mut s);
            s.uma_status=if overlap(a,uma){"bar5-conflict"}
                else if let Err(reason)=reserved{reason}
                else if memsize!=Some(uma.bytes){"nbio-size-unverified"}
                else {
                    s.excluded=Vram::new(uma,&[uma]).ok();
                    if s.excluded.is_some(){"quarantined"}else{"allocator-rejected"}
                };
        }
        Err(_)=>s.uma_status="hub-range-unverified",
    }
    // Dedicated writable mapping of exactly the mailbox page. Never expose
    // this alias to userspace or general register writes. An explicit root
    // operation is required even when stage 3 was enabled at build time.
    let page=(u64::from(hw::PSP_STATUS)*4)&!4095;
    if psp.is_ok() && page+4096<=a.bytes{
        s.mailbox=map_checked(Extent{base:a.base+page,bytes:4096},true);
    }
}
struct Mailbox { read:MmioRegion, write:MmioRegion, last_status:Option<u32> }
impl hw::Mailbox for Mailbox{
    fn read(&mut self,r:u32)->u32{
        let v=read(self.read,r);
        if r==hw::PSP_STATUS{self.last_status=Some(v);}
        v
    }
    fn send_query(&mut self){
        let offset=(u64::from(hw::PSP_STATUS)*4)&4095;
        unsafe{core::ptr::write_volatile((self.write.virt.0+offset)as *mut u32,hw::PSP_CAN_INIT_RINGS.to_le());}
    }
}
pub(crate) fn query()->Result<u32,hw::Error>{
    let mut s=STATE.lock();
    if s.status!="bar5-read-only-verified"||s.query_attempt{return Err(hw::Error::Unavailable);}
    let (Some(read),Some(write))=(s.mapping,s.mailbox)else{return Err(hw::Error::Unavailable);};
    // No other driver owns this mailbox; one attempt per boot, including
    // timeouts and rejection. No policy change, ring init or firmware DMA.
    s.query_attempt=true;
    let mut port=Mailbox{read,write,last_status:None};
    let result=hw::can_init_rings(&mut port,100_000);
    s.query_last_status=port.last_status;
    s.query_result=Some(result);
    result
}
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    let s=STATE.lock();
    writeln!(out,"amdgpu_stage3_probe: {}\namdgpu_stage3_error: {:?}\namdgpu_psp_query: {:?}",
        s.status,s.error,s.query_result)?;
    if let Some(v)=s.query_last_status{writeln!(out,"amdgpu_psp_query_last_status: {v:#010x}")?;}
    if let Some(f)=s.pci{writeln!(out,"amdgpu_stage3_pci: {:02x}:{:02x}.{}",f.bus,f.device,f.function)?;}
    if let Some(a)=s.aperture{writeln!(out,"amdgpu_bar5_base: {:#x}\namdgpu_bar5_bytes: {}",a.base,a.bytes)?;}
    writeln!(out,"amdgpu_bar5_mapping_verified: {}\namdgpu_psp_query_available: {}",
        s.mapping.is_some(),s.mailbox.is_some()&&!s.query_attempt)?;
    writeln!(out,"amdgpu_psp_admission: {:?}\namdgpu_uma_status: {}\namdgpu_nbio_vram_bytes: {:?}",
        s.psp_admission,s.uma_status,s.nbio_bytes)?;
    if s.mapping.is_some(){
        let snapshot=hw::Snapshot{values:&s.values};
        writeln!(out,"amdgpu_sdma_registers_observed: {}",snapshot.sdma_observed())?;
        writeln!(out,"amdgpu_sdma0_halted: {:?}\namdgpu_sdma0_ring_enabled: {:?}\namdgpu_ih_ring_enabled: {:?}\namdgpu_gfxhub_vm0_enabled: {:?}\namdgpu_mmhub_vm0_enabled: {:?}",
            snapshot.bit0(hw::SDMA0+0x2a),snapshot.bit0(hw::SDMA0+0x80),
            snapshot.bit0(hw::IH+0x80),snapshot.bit0(hw::GC+0x0880),
            snapshot.bit0(hw::MMHUB+0x06c0))?;
        for (i,&(name,_)) in hw::REGISTERS.iter().enumerate(){
            writeln!(out,"  {name}: {:#010x}",s.values[i])?;
        }
    }
    if let Some(a)=s.mc{writeln!(out,"amdgpu_mc_candidate: {:#x}+{:#x}",a.base,a.bytes)?;}
    if let Some(a)=s.uma{writeln!(out,"amdgpu_uma_candidate: {:#x}+{:#x}",a.base,a.bytes)?;}
    for e in s.uma_map.iter().flatten(){
        writeln!(out,"amdgpu_uma_boot_map: {:#x}+{:#x} {:?}",e.base.0,e.length,e.kind)?;
    }
    writeln!(out,"amdgpu_uma_boot_map_overlaps: {}",s.uma_map_count)?;
    writeln!(out,"amdgpu_uma_boot_reserved_and_quarantined: {}\namdgpu_vram_allocatable: 0",
        s.excluded.is_some())
}
