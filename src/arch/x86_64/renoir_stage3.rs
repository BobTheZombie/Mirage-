//! Experimental hardware probe, deliberately before SMP and PCI drivers.
//! No SDMA/GFX engine initialization, PCI bus-master enable, or display
//! modesetting. Explicit PSP management-ring probes require root authority
//! and independent resource admission; no userspace-supplied GPU addresses.
use super::{boot::{BootInfo,MemoryMapEntry,MemoryRegionKind}, interrupts, io, paging,
    pci_config_address,pci_probe_read_u32,scan_pci_devices,PciProbeFunction};
use crate::kernel::{mmio::{self,MmioFlags,MmioRegion,PhysAddr},sync::SpinLock};
use core::fmt::Write;
use mirage_amdgpu::{atom_reservations as atom,memory::{Extent,Vram},psp_ring,renoir as hw};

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

#[derive(Clone,Copy)]
struct RingMemory {mc:u64,phys:u64,virt:u64,flush_line:usize}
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
    bar0:Option<Extent>,
    framebuffer:Option<Extent>,
    reservations:Option<atom::Reservations>,
    ring_memory:Option<RingMemory>,
    ring_admission:&'static str,
    ring_attempt:bool,
    ring_report:Option<psp_ring::Report>,
    command_memory:Option<[RingMemory;2]>,
    command_admission:&'static str,
    command_report:Option<psp_ring::CommandReport>,
}
static STATE:SpinLock<State>=SpinLock::new(State{
    status:"not-probed",pci:None,error:None,aperture:None,mapping:None,mailbox:None,
    values:[0;hw::REGISTERS.len()],mc:None,uma:None,excluded:None,
    psp_admission:None,uma_status:"not-probed",uma_map:[None;8],uma_map_count:0,nbio_bytes:None,
    query_attempt:false,query_result:None,query_last_status:None,
    bar0:None,framebuffer:None,reservations:None,ring_memory:None,
    ring_admission:"not-probed",ring_attempt:false,ring_report:None,
    command_memory:None,command_admission:"not-probed",command_report:None,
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
/// The active boot framebuffer must be mapped contiguously; use the actual
/// kernel page tables, not an assumed HHDM translation.
fn boot_framebuffer(boot:&BootInfo)->Option<Extent>{
    let fb=boot.framebuffer?;
    let bytes=fb.pitch.checked_mul(fb.height)?;
    if bytes==0||bytes>64*1024*1024{return None;}
    let v=fb.address.0;
    let base=paging::kernel_mapped_phys(v)?;
    let mut off=0;
    while off<bytes{
        if paging::kernel_mapped_phys(v.checked_add(off)?)!=Some(base.checked_add(off)?){return None;}
        off=off.checked_add(4096-((v+off)&4095))?;
    }
    if paging::kernel_mapped_phys(v.checked_add(bytes-1)?)!=Some(base.checked_add(bytes-1)?){return None;}
    Some(Extent{base,bytes})
}
/// Map only an explicitly admitted local VRAM page, without introducing
/// another memory type for an existing direct-map alias.
fn map_local_page(boot:&BootInfo,phys:u64,gpu:u64)->Result<RingMemory,&'static str>{
    let page=Extent{base:phys,bytes:4096};
    let map=boot.memory_map.ok_or("missing-memory-map")?;
    // The exact ring page must be wholly marked Reserved, never Framebuffer.
    let mut contained=false;
    for i in 0..map.len(){
        let e=map.entry(i).ok_or("invalid-memory-map")?;
        let r=Extent{base:e.base.0,bytes:e.length};
        if overlap(page,r){
            if e.kind!=MemoryRegionKind::Reserved{return Err("ring-page-not-reserved");}
            if phys>=r.base&&phys+4096<=r.base.checked_add(r.bytes).ok_or("range-overflow")?{contained=true;}
        }
    }
    if !contained{return Err("ring-page-not-reserved");}
    // Prefer an existing supervisor direct-map alias to avoid conflicting
    // cache types. Flush its cache lines before publishing to the device.
    let hhdm=paging::hhdm_virt_for_phys(phys);
    let (virt,flush_line)=if let Some(v)=hhdm.filter(|&v|paging::kernel_mapped_phys(v).is_some()){
        if paging::verified_writable_hhdm_frame(phys)!=Some(v){return Err("ring-hhdm-not-writable");}
        let id=unsafe{core::arch::x86_64::__cpuid(1)};
        let line=((id.ebx>>8)&255)as usize*8;
        if id.edx&(1<<19)==0||line==0||line>4096||!line.is_power_of_two(){return Err("ring-cache-flush-unavailable");}
        (v,line)
    }else{
        let mapped=map_checked(page,true).ok_or("ring-page-map-failed")?;
        (mapped.virt.0,0)
    };
    Ok(RingMemory{mc:gpu,phys,virt,flush_line})
}
/// Reserve up to three driver-designated local VRAM pages. No allocation from
/// the rest of UMA; no mapping of firmware-owned or scanout memory.
fn prepare_ring(boot:&BootInfo,f:PciProbeFunction,s:&mut State)->Result<(),&'static str>{
    if s.excluded.is_none(){return Err("uma-not-quarantined");}
    let (Some(mc),Some(uma),Some(mmio))=(s.mc,s.uma,s.mapping)else{return Err("missing-aperture");};
    if s.mailbox.is_none(){return Err("psp-mailbox-unavailable");}
    let vfct=super::acpi::vfct().ok_or("no-unique-vfct")?;
    let rom=atom::vfct_rom(vfct,f.bus,f.device,f.function).map_err(|_|"vfct-rom-rejected")?;
    let reservations=atom::reservations(rom,uma.bytes).map_err(|e|match e{
        atom::Error::NoDriverRegion=>"atom-no-driver-reservation",
        atom::Error::Missing=>"atom-reservation-missing",
        atom::Error::Unsupported=>"atom-reservation-version-unsupported",
        _=>"atom-reservation-rejected",
    })?;
    s.reservations=Some(reservations);
    let fb=boot_framebuffer(boot).ok_or("framebuffer-physical-unverified")?;
    s.framebuffer=Some(fb);
    // Size BAR0 only if it is needed to translate the actual boot display.
    let bar0=if atom::framebuffer_offset(uma,None,fb).is_err(){
        let result=interrupts::without_interrupts(||{
            let saved=unsafe{io::inl(0xcf8)};
            let result=hw::size_bar0(&mut Config(f));
            unsafe{io::outl(0xcf8,saved);}
            result
        });
        let bar=result.map_err(|e|if e==hw::Error::Restore{"bar0-restore-failed"}else{"bar0-size-rejected"})?;
        s.bar0=Some(bar);
        Some(bar)
    }else{None};
    let fb_offset=atom::framebuffer_offset(uma,bar0,fb).map_err(|_|"framebuffer-outside-vram")?;
    let span=atom::ring_span(reservations,fb_offset,uma.bytes,3).ok();
    let offset=match span{Some(v)=>v,None=>atom::ring_page(reservations,fb_offset,uma.bytes).map_err(|_|"no-safe-driver-ring-page")?};
    let phys=uma.base.checked_add(offset.base).ok_or("ring-address-overflow")?;
    let gpu=mc.base.checked_add(offset.base).ok_or("ring-address-overflow")?;
    // Confirm direct local MC geometry is unchanged. Do not modify GMC.
    if !local_path_idle(mmio,mc,uma){return Err("local-path-not-idle");}
    s.ring_memory=Some(map_local_page(boot,phys,gpu)?);
    s.command_admission="no-safe-three-page-span";
    if span.is_some(){
        let map_extra=|off:u64|map_local_page(boot,phys.checked_add(off).ok_or("ring-address-overflow")?,gpu.checked_add(off).ok_or("ring-address-overflow")?);
        match (map_extra(4096),map_extra(8192)){
            (Ok(cmd),Ok(fence))=>{s.command_memory=Some([cmd,fence]);s.command_admission="driver-pages-verified";}
            (Err(reason),_)|(_,Err(reason))=>s.command_admission=reason,
        }
    }
    Ok(())
}
fn local_path_idle(m:MmioRegion,mc:Extent,uma:Extent)->bool{
    let pair=hw::uma_candidate(
        [read(m,hw::MMHUB+0x082c),read(m,hw::MMHUB+0x082d),read(m,hw::MMHUB+0x0817)],
        [read(m,hw::GC+0x0980),read(m,hw::GC+0x0981),read(m,hw::GC+0x096b)]);
    if pair!=Ok((mc,uma))||u64::from(read(m,hw::NBIO_MEMSIZE))<<20!=uma.bytes{return false;}
    let halt=read(m,hw::SDMA0+0x2a);
    halt!=u32::MAX&&halt&1!=0&&[hw::SDMA0+0x80,hw::IH+0x80,hw::GC+0x0880,hw::MMHUB+0x06c0]
        .iter().all(|&r|{let v=read(m,r);v!=u32::MAX&&v&1==0})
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
    s.ring_admission=match prepare_ring(boot,f,&mut s){Ok(())=>"driver-page-verified",Err(reason)=>reason};
    if s.ring_memory.is_none(){s.command_admission=s.ring_admission;}
    if s.ring_admission=="bar0-restore-failed"{
        s.status="bar0-restore-failed";s.mailbox=None;s.mapping=None;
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
struct RingPort{read:MmioRegion,write:MmioRegion}
impl RingPort{
    fn write_register(&self,r:u32,v:u32){
        // Exactly one mapped PSP register page, no userspace register API.
        assert!((u64::from(r)*4)&!4095==(u64::from(hw::PSP_STATUS)*4)&!4095);
        unsafe{core::ptr::write_volatile((self.write.virt.0+((u64::from(r)*4)&4095))as *mut u32,v.to_le());}
    }
}
impl psp_ring::Port for RingPort{
    fn read(&mut self,r:u32)->u32{read(self.read,r)}
    fn set_ring(&mut self,mc:u64){
        self.write_register(hw::PSP_RING_LO,mc as u32);
        self.write_register(hw::PSP_RING_HI,(mc>>32)as u32);
        self.write_register(hw::PSP_RING_SIZE,psp_ring::RING_BYTES);
    }
    fn issue_init(&mut self){self.write_register(hw::PSP_STATUS,psp_ring::INIT_GPCOM);}
    fn issue_destroy(&mut self){self.write_register(hw::PSP_STATUS,psp_ring::DESTROY);}
}
pub(crate) fn ring_test()->Result<u64,hw::Error>{
    let mut s=STATE.lock();
    if s.ring_attempt||s.query_result!=Some(Ok(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS)){
        return Err(hw::Error::Unavailable);
    }
    let (Some(mem),Some(read_map),Some(write),Some(mc),Some(uma))=(s.ring_memory,s.mapping,s.mailbox,s.mc,s.uma)
        else{return Err(hw::Error::Unavailable);};
    if !local_path_idle(read_map,mc,uma){s.ring_admission="live-local-path-changed";return Err(hw::Error::Busy);}
    // Never retry a ring operation this boot; retain the entire UMA
    // quarantine even if a PSP timeout leaves ownership ambiguous.
    s.ring_attempt=true;
    let mut port=RingPort{read:read_map,write};
    let sol=read(read_map,hw::PSP_SOL);
    let status=read(read_map,hw::PSP_STATUS);
    hw::psp_admission(sol,status,[read(read_map,hw::PSP_RING_LO),read(read_map,hw::PSP_RING_HI),read(read_map,hw::PSP_RING_SIZE)])?;
    if status!=(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS)
        ||read(read_map,psp_ring::GPCOM_WPTR)!=0||read(read_map,psp_ring::GPCOM_RPTR)!=0{
        return Err(hw::Error::Busy);
    }
    mem.clear()?;
    let report=psp_ring::exercise(&mut port,mem.mc,100_000);
    s.ring_report=Some(report);
    if report.stage==psp_ring::Stage::Retired{Ok(1)}
    else{Err(report.error.unwrap_or(hw::Error::Inconsistent))}
}
impl RingMemory{
    fn flush(&self){unsafe{
        if self.flush_line!=0{
            for i in (0..4096).step_by(self.flush_line){
                core::arch::asm!("clflush [{}]",in(reg)self.virt+i as u64,options(nostack,preserves_flags));
            }
        }
        core::arch::asm!("mfence",options(nostack,preserves_flags));
    }}
    fn write_words(&self,words:&[u32]){
        assert!(words.len()<=1024);
        for (i,&v) in words.iter().enumerate(){unsafe{core::ptr::write_volatile((self.virt as *mut u32).add(i),v.to_le());}}
    }
    fn clear(&self)->Result<(),hw::Error>{
        for i in 0..1024{unsafe{core::ptr::write_volatile((self.virt as *mut u32).add(i),0);}}
        self.flush();
        for i in 0..1024{
            if unsafe{core::ptr::read_volatile((self.virt as *const u32).add(i))}!=0{return Err(hw::Error::Inconsistent);}
        }
        Ok(())
    }
    fn read_device_word(&self,i:usize)->u32{
        assert!(i<1024);
        unsafe{
            let addr=self.virt+i as u64*4;
            if self.flush_line!=0{
                let line=addr&!((self.flush_line as u64)-1);
                core::arch::asm!("clflush [{}]",in(reg)line,options(nostack,preserves_flags));
            }
            core::arch::asm!("mfence",options(nostack,preserves_flags));
            u32::from_le(core::ptr::read_volatile(addr as *const u32))
        }
    }
}
struct CommandRingPort{port:RingPort,ring:RingMemory,command:RingMemory,fence:RingMemory}
impl psp_ring::Port for CommandRingPort{
    fn read(&mut self,r:u32)->u32{psp_ring::Port::read(&mut self.port,r)}
    fn set_ring(&mut self,mc:u64){psp_ring::Port::set_ring(&mut self.port,mc);}
    fn issue_init(&mut self){psp_ring::Port::issue_init(&mut self.port);}
    fn issue_destroy(&mut self){psp_ring::Port::issue_destroy(&mut self.port);}
}
impl psp_ring::CommandPort for CommandRingPort{
    fn prepare(&mut self,frame:&[u32;psp_ring::FRAME_WORDS],command:&[u32;psp_ring::COMMAND_WORDS])->Result<(),hw::Error>{
        self.command.write_words(command);
        self.fence.write_words(&[0]);
        self.ring.write_words(frame);
        self.command.flush();self.fence.flush();self.ring.flush();
        Ok(())
    }
    fn publish(&mut self,wptr_dwords:u32){self.port.write_register(psp_ring::GPCOM_WPTR,wptr_dwords);}
    fn completion(&mut self)->(u32,u32){
        (self.fence.read_device_word(0),self.command.read_device_word(psp_ring::RESPONSE_STATUS_WORD))
    }
}
/// Explicit, once-per-boot PSP transport test. Preserve the UMA quarantine
/// on both success and failure; never program SDMA, GMC, or the display.
pub(crate) fn command_test()->Result<u64,hw::Error>{
    let mut s=STATE.lock();
    if s.ring_attempt||s.query_result!=Some(Ok(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS)){
        return Err(hw::Error::Unavailable);
    }
    let (Some(ring),Some([command,fence]),Some(read_map),Some(write),Some(mc),Some(uma))=
        (s.ring_memory,s.command_memory,s.mapping,s.mailbox,s.mc,s.uma)
        else{return Err(hw::Error::Unavailable);};
    if !local_path_idle(read_map,mc,uma){s.command_admission="live-local-path-changed";return Err(hw::Error::Busy);}
    s.ring_attempt=true;
    let pages=psp_ring::Pages{ring:ring.mc,command:command.mc,fence:fence.mc};
    if !pages.valid(){s.command_admission="invalid-command-pages";return Err(hw::Error::Range);}
    let status=read(read_map,hw::PSP_STATUS);
    if hw::psp_admission(read(read_map,hw::PSP_SOL),status,[read(read_map,hw::PSP_RING_LO),read(read_map,hw::PSP_RING_HI),read(read_map,hw::PSP_RING_SIZE)]).is_err()
        ||status!=(hw::PSP_READY|hw::PSP_CAN_INIT_RINGS)||read(read_map,psp_ring::GPCOM_WPTR)!=0||read(read_map,psp_ring::GPCOM_RPTR)!=0{
        s.command_admission="live-mailbox-not-idle";return Err(hw::Error::Busy);
    }
    for page in [ring,command,fence]{
        if let Err(e)=page.clear(){s.command_admission="page-clear-readback-failed";return Err(e);}
    }
    let mut port=CommandRingPort{port:RingPort{read:read_map,write},ring,command,fence};
    let report=psp_ring::exercise_command(&mut port,pages,100_000);
    s.command_report=Some(report);
    if report.passed(){Ok(1)}else{Err(report.lifecycle.error.unwrap_or(hw::Error::Inconsistent))}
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
    writeln!(out,"amdgpu_psp_ring_admission: {}\namdgpu_psp_ring_attempted: {}\namdgpu_psp_ring_result: {:?}",
        s.ring_admission,s.ring_attempt,s.ring_report)?;
    writeln!(out,"amdgpu_psp_command_admission: {}",s.command_admission)?;
    if let Some(r)=s.command_report{
        writeln!(out,"amdgpu_psp_transport: {}",if r.completed{"fence-and-rptr-observed"}else{"not-verified"})?;
        writeln!(out,"amdgpu_psp_command_result: stage={:?} error={:?} init={:?} destroy={:?}",r.lifecycle.stage,r.lifecycle.error,r.lifecycle.init,r.lifecycle.destroy)?;
        writeln!(out,"amdgpu_psp_command_fence: {:#010x} rptr={} status={:#010x} published={} completed={}",r.fence,r.rptr,r.status,r.published,r.completed)?;
    }else{writeln!(out,"amdgpu_psp_transport: not-tested")?;}
    if let Some(a)=s.bar0{writeln!(out,"amdgpu_bar0: {:#x}+{:#x}",a.base,a.bytes)?;}
    if let Some(a)=s.framebuffer{writeln!(out,"amdgpu_boot_framebuffer_phys: {:#x}+{:#x}",a.base,a.bytes)?;}
    if let Some(r)=s.reservations{
        writeln!(out,"amdgpu_atom_vram_usage: {}.{} firmware={:#x}+{:#x} driver={:#x}+{:#x}",
            r.revision.0,r.revision.1,r.firmware.base,r.firmware.bytes,r.driver.base,r.driver.bytes)?;
    }
    if let Some(m)=s.ring_memory{writeln!(out,"amdgpu_psp_ring_page: cpu_phys={:#x} mc={:#x}",m.phys,m.mc)?;}
    if let Some(a)=s.mc{writeln!(out,"amdgpu_mc_candidate: {:#x}+{:#x}",a.base,a.bytes)?;}
    if let Some(a)=s.uma{writeln!(out,"amdgpu_uma_candidate: {:#x}+{:#x}",a.base,a.bytes)?;}
    for e in s.uma_map.iter().flatten(){
        writeln!(out,"amdgpu_uma_boot_map: {:#x}+{:#x} {:?}",e.base.0,e.length,e.kind)?;
    }
    writeln!(out,"amdgpu_uma_boot_map_overlaps: {}",s.uma_map_count)?;
    writeln!(out,"amdgpu_uma_boot_reserved_and_quarantined: {}\namdgpu_vram_allocatable: 0",
        s.excluded.is_some())
}
