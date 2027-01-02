//! AMD-Vi hardware-memory layouts, explicit disabled-engine register test,
//! and per-requester *candidate* domains. AMD publication 48882 Rev 3.09:
//! Figure 7, Sections 2.4, 2.5, and MMIO device/command/event base formats.
//! No global enable, command tail MMIO, or endpoint bus-master writes.
use super::{table,Staging,OfflineMapping,PAGE,kernel_error,failed,denied};
use crate::arch::x86_64::dma_remap::{self,Target,RegisterResult};
use crate::kernel::{KernelError,KernelResult,services::network::ax200_context as ax,process::ProcessId,sync::SpinLock};
use crate::subkernel::{CapabilityObject,CapabilityRight,SecurityKernel};
use core::{fmt::Write,sync::atomic::{fence,Ordering,AtomicU64}};
extern crate alloc;
use self::alloc::vec::Vec;

const DTE_BYTES:usize=32;
const DTE_PAGES:usize=512; // all 65536 requester IDs, contiguous 2 MiB
const RING_ENTRY:usize=16;
const RING_ENTRIES:usize=PAGE/RING_ENTRY;
const IOVA:u64=0x20_1000;
const BLOB_LIMIT:usize=2*1024*1024;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Dte([u64;4]);
impl Dte{
    // V=0 permits passthrough on non-SNP systems, not a blocked device!
    // V=TV=1, mode=0, R=W=0 makes a denied candidate DMA entry.
    const DENIED:Self=Self([3,0,0,0]);
    fn mapped(root:u64,domain:u16)->Option<Self>{
        if !table::valid_frame(root)||domain==0{return None;}
        Some(Self([root|3|(3<<9)|(1<<61)|(1<<62),u64::from(domain),0,0]))
    }
    fn bytes(self)->[u8;DTE_BYTES]{
        let mut b=[0;DTE_BYTES];for (i,w) in self.0.iter().enumerate(){b[i*8..i*8+8].copy_from_slice(&w.to_le_bytes());}b
    }
}
fn dte_register(base:u64)->Option<u64>{table::valid_frame(base).then_some(base|(DTE_PAGES as u64-1))}
fn ring_register(base:u64)->Option<u64>{table::valid_frame(base).then_some(base|(8u64<<56))}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Command([u32;4]);
impl Command{
    fn invalidate_dte(rid:u16)->Self{Self([u32::from(rid),2<<28,0,0])}
    fn invalidate_domain(domain:u16)->Option<Self>{
        if domain==0{return None;}
        // S=1, PDE=1, address[63:12]=0x7ffffffffffff: entire domain.
        Some(Self([0,(3<<28)|u32::from(domain),0xffff_f003,0x7fff_ffff]))
    }
    fn invalidate_page(domain:u16,address:u64)->Option<Self>{
        if domain==0||table::indices(address).is_none(){return None;}
        Some(Self([0,(3<<28)|u32::from(domain),address as u32,(address>>32) as u32]))
    }
    // Remote device ATS IOTLB is a distinct command. No such command is
    // queued by the diagnostics: no device ATS capability has been admitted.
    #[allow(dead_code)]
    fn invalidate_device_page(rid:u16,queue_id:u16,max_pending:u8,address:u64)->Option<Self>{
        if table::indices(address).is_none(){return None;}
        Some(Self([u32::from(rid)|(u32::from(max_pending)<<24),(4<<28)|u32::from(queue_id),address as u32,(address>>32) as u32]))
    }
    fn completion(address:u64,token:u64)->Option<Self>{
        if address==0||address&7!=0||address>=1<<52||token==0{return None;}
        // Completion store, strict queue ordering. Interrupt disabled.
        Some(Self([address as u32|5,(1<<28)|((address>>32) as u32),token as u32,(token>>32) as u32]))
    }
    fn bytes(self)->[u8;RING_ENTRY]{
        let mut b=[0;RING_ENTRY];for(i,w)in self.0.iter().enumerate(){b[4*i..4*i+4].copy_from_slice(&w.to_le_bytes());}b
    }
}
fn next(pointer:usize)->Option<usize>{
    if pointer>=PAGE||pointer%RING_ENTRY!=0{return None;}
    Some((pointer+RING_ENTRY)%PAGE)
}
fn enqueue(ring:&mut Staging,head:usize,tail:usize,cmd:Command)->Option<usize>{
    next(head)?;let new=next(tail)?;
    if new==head{return None;} // one reserved slot distinguishes full/empty
    ring.write(tail,&cmd.bytes());
    fence(Ordering::Release);
    Some(new)
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Event{code:u8,requester:u16,domain_or_pasid:u16,address:u64}
fn decode_event(b:[u8;16])->Option<Event>{
    let code=b[7]>>4;
    if code==0{return None;}
    Some(Event{code,requester:u16::from_le_bytes([b[0],b[1]]),
        domain_or_pasid:u16::from_le_bytes([b[4],b[5]]),address:u64::from_le_bytes(b[8..16].try_into().unwrap())})
}
fn completion_matches(page:&Staging,token:u64)->bool{
    // This is the polling primitive for the coherent completion slot;
    // the diagnostic never synthesizes a hardware completion.
    if token==0{return false;}
    let v=unsafe{core::ptr::read_volatile(page.pages[0].virt as *const u64)};
    fence(Ordering::Acquire);
    u64::from_le(v)==token
}
fn poll_completion(page:&Staging,token:u64,limit:usize)->bool{
    for _ in 0..limit.min(100_000){
        if completion_matches(page,token){return true;}
        core::hint::spin_loop();
    }
    false
}
fn consume_event(ring:&Staging,head:usize,tail:usize)->core::result::Result<Option<(Event,usize)>,()>{
    let new=next(head).ok_or(())?;next(tail).ok_or(())?;
    if head==tail{return Ok(None);}
    fence(Ordering::Acquire);
    let mut b=[0;16];ring.read(head,&mut b);
    Ok(Some((decode_event(b).ok_or(())?,new)))
}
struct HardwareMemory{dte:Staging,command:Staging,event:Staging,completion:Staging}
impl HardwareMemory{
    fn new<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId)->KernelResult<Self>{
        let mut m=Self{dte:Staging::new_contiguous(DTE_PAGES,1,52).map_err(kernel_error)?,
            command:Staging::new_contiguous(1,1,52).map_err(kernel_error)?,
            event:Staging::new_contiguous(1,1,52).map_err(kernel_error)?,
            completion:Staging::new_contiguous(1,1,52).map_err(kernel_error)?};
        for allocation in [&m.dte,&m.command,&m.event,&m.completion]{allocation.authorize(security,owner)?;}
        for id in 0..=u16::MAX {m.write_dte(id,Dte::DENIED);}
        Ok(m)
    }
    fn write_dte(&mut self,id:u16,dte:Dte){
        // Each 32-byte DTE fits wholly in one 4 KiB page.
        self.dte.write(id as usize*DTE_BYTES,&dte.bytes());
    }
    fn check_dte(&self,id:u16,dte:Dte)->bool{
        let mut b=[0;DTE_BYTES];self.dte.read(id as usize*DTE_BYTES,&mut b);b==dte.bytes()
    }
    fn bind_candidate(&mut self,target:Target,root:u64,domain:u16)->KernelResult<()> {
        let entry=Dte::mapped(root,domain).ok_or_else(failed)?;
        self.write_dte(target.rid,entry);
        self.write_dte(target.source,entry);
        // Verify every slot, including unpopulated IDs and guards. No V=0
        // bypass slots and no accidental collision from an alias.
        for id in 0..=u16::MAX{
            let expected=if id==target.rid||id==target.source{entry}else{Dte::DENIED};
            if !self.check_dte(id,expected){return Err(failed());}
        }
        Ok(())
    }
    fn verify_queues(&mut self,target:Target,domain:u16)->KernelResult<()>{
        let token=0x4d49_5241_4745_0001;
        let mut expected=[Command::invalidate_dte(target.rid);5];
        let mut count=1;
        if target.rid!=target.source{expected[count]=Command::invalidate_dte(target.source);count+=1;}
        expected[count]=Command::invalidate_page(domain,IOVA).ok_or_else(failed)?;count+=1;
        expected[count]=Command::invalidate_domain(domain).ok_or_else(failed)?;count+=1;
        expected[count]=Command::completion(self.completion.pages[0].phys,token).ok_or_else(failed)?;count+=1;
        // Start at the last slot to verify 16-byte wrap and reserved-slot
        // semantics; no hardware head/tail register is modified.
        let start=PAGE-RING_ENTRY;
        let mut tail=start;
        for &cmd in &expected[..count]{tail=enqueue(&mut self.command,start,tail,cmd).ok_or_else(failed)?;}
        let mut at=start;
        for cmd in &expected[..count]{
            let mut bytes=[0;RING_ENTRY];self.command.read(at,&mut bytes);
            if bytes!=cmd.bytes(){return Err(failed());}
            at=next(at).ok_or_else(failed)?;
        }
        if tail!=at||enqueue(&mut self.command,0,PAGE-RING_ENTRY,expected[0]).is_some(){return Err(failed());}
        // Completion remains zero: no command has executed. Check the
        // event page is genuinely empty, never manufacture a hardware fault.
        if poll_completion(&self.completion,token,64)||consume_event(&self.event,0,0)!=Ok(None){return Err(failed());}
        for i in 0..RING_ENTRIES{
            let mut b=[0;16];self.event.read(i*16,&mut b);
            if b!=[0;16]||decode_event(b).is_some(){return Err(failed());}
        }
        Ok(())
    }
    fn test_registers(&self,unit:u64)->KernelResult<RegisterResult>{
        let dte=dte_register(self.dte.pages[0].phys).ok_or_else(failed)?;
        let commands=ring_register(self.command.pages[0].phys).ok_or_else(failed)?;
        let events=ring_register(self.event.pages[0].phys).ok_or_else(failed)?;
        // Prove hardware-memory contiguity before exporting bases to MMIO.
        let first=self.dte.pages[0].phys;
        for (i,p) in self.dte.pages.iter().enumerate(){if p.phys!=first+i as u64*PAGE as u64{return Err(failed());}}
        fence(Ordering::SeqCst);
        Ok(dma_remap::register_test(unit,dte,commands,events))
    }
}
#[derive(Clone,Copy)]
struct Report{status:&'static str,requester:u16,source:u16,domain:u16,ivmd:usize,flags:u8,extended:u32,boot_master:bool,pages:usize,sections:usize,bytes:usize}
const EMPTY:Report=Report{status:"not-attempted",requester:0,source:0,domain:0,ivmd:0,flags:0,extended:0,boot_master:false,pages:0,sections:0,bytes:0};
static GPU:SpinLock<Report>=SpinLock::new(EMPTY);
static WIFI:SpinLock<Report>=SpinLock::new(EMPTY);
static TEST_LOCK:SpinLock<()>=SpinLock::new(());
static QUARANTINED:AtomicU64=AtomicU64::new(0);
fn privileged<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId)->KernelResult<()>{
    // The existing PCI capability namespace is kernel device IDs, not RID.
    // Until a verified binding exists require explicit supervisor wildcard,
    // not a fabricated PciDevice(rid) grant or just effective UID 0.
    for object in [CapabilityObject::PciDevice(u64::MAX),CapabilityObject::DmaRegion{base:0,length:u64::MAX}]{
        security.check_capability(owner,object,CapabilityRight::Control).map_err(|_|denied())?;
    }
    Ok(())
}
fn candidate(vendor:u16,device:u16,domain:u16,report:&SpinLock<Report>)->KernelResult<Target>{
    let t=match dma_remap::target(vendor,device){Ok(t)=>t,Err(e)=>{report.lock().status=e;return Err(failed());}};
    *report.lock()=Report{status:"candidate-build-pending",requester:t.rid,source:t.source,domain,ivmd:t.reserved_count,
        flags:t.flags,extended:t.extended,boot_master:t.bus_master,..EMPTY};
    if t.shared||t.special_source{
        report.lock().status="alias-group-not-exclusive";
        return Err(failed());
    }
    // IVMD, firmware flags and active bus mastering are reported, not
    // applied. They prevent live admission but not offline table creation.
    Ok(t)
}
fn exercise<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,target:Target,domain:u16,
    data:Staging,directions:&[table::Direction],registers:bool,report:&SpinLock<Report>)->KernelResult<u64>{
    let pages=data.pages.len();
    let mapping=OfflineMapping::new(security,owner,&data,IOVA,directions)?;
    let mut memory=HardwareMemory::new(security,owner)?;
    memory.bind_candidate(target,mapping.tables.pages[0].phys,domain)?;
    memory.verify_queues(target,domain)?;
    report.lock().pages=pages;
    if registers{
        match memory.test_registers(target.unit_base)?{
            RegisterResult::Verified=>{report.lock().status="base-registers-restored";},
            RegisterResult::Rejected|RegisterResult::FailedRestored=>{
                report.lock().status="base-register-test-not-passed";return Err(failed());
            }
            RegisterResult::Quarantine=>{
                // The hardware register may still contain a pointer to our
                // table. Keep every reachable allocation pinned until reboot.
                QUARANTINED.fetch_add((DTE_PAGES+3+3+pages) as u64,Ordering::Relaxed);
                core::mem::forget(memory);
                core::mem::forget(mapping);
                core::mem::forget(data);
                report.lock().status="quarantined-unconfirmed-restore";
                return Err(failed());
            }
        }
    }
    // No device has observed this table. Clear DTE then mappings, verify
    // software teardown. No hardware invalidation completion is claimed.
    memory.write_dte(target.rid,Dte::DENIED);memory.write_dte(target.source,Dte::DENIED);
    if !memory.check_dte(target.rid,Dte::DENIED)||!memory.check_dte(target.source,Dte::DENIED){return Err(failed());}
    mapping.unmap()?;
    drop(memory);drop(data);
    report.lock().status=if registers{"register-test-passed-disabled"}else{"candidate-domain-verified"};
    Ok(pages as u64)
}
pub(super) fn gpu_test<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,registers:bool)->KernelResult<u64>{
    let _guard=TEST_LOCK.lock();
    privileged(security,owner)?;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    if registers&&crate::arch::x86_64::ax200::is_live(){return Err(failed());}
    if !cfg!(feature="hw-amdgpu"){return Err(failed());}
    let target=candidate(0x1002,0x1636,1,&GPU)?;
    if registers {
        let mmio=CapabilityObject::MmioRegion{base:target.unit_base,length:0x3000};
        for right in [CapabilityRight::Read,CapabilityRight::Write,CapabilityRight::Control]{
            security.check_capability(owner,mmio,right).map_err(|_|denied())?;
        }
    }
    #[cfg(feature="hw-amdgpu")]
    {
        let mut data=Staging::new(8*PAGE).map_err(kernel_error)?;
        gpu_aperture_plan(&mut data)?;
        // Three PSP scratch pages plus five GPU tables. IOVAs are only
        // candidate system addresses, NOT PSP MC addresses.
        let mut directions=[table::Direction::FromMemory;8];
        directions[1]=table::Direction::Bidirectional;
        directions[2]=table::Direction::ToMemory;
        exercise(security,owner,target,1,data,&directions,registers,&GPU)
    }
    #[cfg(not(feature="hw-amdgpu"))]
    {let _=target;Err(failed())}
}
#[cfg(feature="hw-amdgpu")]
fn gpu_aperture_plan(data:&mut Staging)->KernelResult<()>{
    use mirage_amdgpu::memory::{Gart,VmWindow,Domain};
    let payload=[IOVA,IOVA+PAGE as u64,IOVA+2*PAGE as u64];
    let vm_tables=core::array::from_fn(|i|IOVA+(4+i as u64)*PAGE as u64);
    let mut g=Gart::new().map_err(|_|failed())?;
    g.map(1,&payload,Domain::System,true).map_err(|_|failed())?;
    let va=0x40_0000;
    let mut vm=VmWindow::new(va,vm_tables).map_err(|_|failed())?;
    vm.map(va+PAGE as u64,&payload,Domain::System,true).map_err(|_|failed())?;
    // The table values are candidate IOVAs instead of raw CPU physical
    // addresses. No claim that the GPU walker or PSP accepts those addresses.
    for level in 0..5{
        let entries=if level==0{g.entries()}else{vm.table(level-1).ok_or_else(failed)?};
        for (i,entry) in entries.iter().enumerate(){
            let offset=(3+level)*PAGE+i*8;
            data.write(offset,&entry.to_le_bytes());
            let mut readback=[0;8];data.read(offset,&mut readback);
            if u64::from_le_bytes(readback)!=*entry{return Err(failed());}
        }
    }
    Ok(())
}
/// Offline context/table verification or explicitly requested real AX200
/// boot attempt. No global IOMMU changes; identity admission is rechecked.
pub(super) fn wifi_test<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,blob:&[u8],mode:u8)->KernelResult<u64>{
    let _guard=TEST_LOCK.lock();
    let live=mode!=0;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    if crate::arch::x86_64::ax200::is_live(){return Err(failed());}
    *WIFI.lock()=Report{status:"supervisor-capability-check",..EMPTY};
    privileged(security,owner).map_err(|e|{WIFI.lock().status="supervisor-pci-dma-capability-denied";e})?;
    if !cfg!(feature="hw-intel-wifi")||blob.len()>BLOB_LIMIT||blob.len()<88{return Err(KernelError::InvalidArgument);}
    let target=candidate(0x8086,0x2723,2,&WIFI)?;
    let mut copy=Vec::new();copy.try_reserve_exact(blob.len()).map_err(|_|{WIFI.lock().status="firmware-copy-allocation-failed";KernelError::AllocationFailed})?;
    copy.extend_from_slice(blob);
    let plan=match ax::Plan::parse(&copy){Ok(p)=>p,Err(e)=>{
        WIFI.lock().status=match e{
            ax::Error::Firmware=>"runtime-firmware-header-or-record-invalid",
            ax::Error::Separator=>"runtime-firmware-image-separator-invalid",
            ax::Error::Section=>"runtime-firmware-section-invalid",
            ax::Error::Capacity=>"runtime-firmware-context-capacity",
            ax::Error::Address=>"runtime-firmware-address-invalid",
        };
        return Err(KernelError::InvalidArgument);
    }};
    let pages=plan.pages+if mode==2{crate::kernel::services::network::ax200_peer::EXTRA_PAGES}else{0};
    if mode>2||pages>ax::MAX_PAGES{return Err(KernelError::InvalidArgument);}
    let revision=if live{
        #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
        {
            let Some((base,rev))=crate::arch::x86_64::ax200::identity()else{WIFI.lock().status="ax200-csr-probe-required";return Err(failed());};
            if let Err(e)=dma_remap::ax200_identity_admission(){WIFI.lock().status=e;return Err(failed());}
            if u32::from_le_bytes(copy[72..76].try_into().unwrap())!=72{WIFI.lock().status="ax200-api-72-required";return Err(failed());}
            for right in [CapabilityRight::Read,CapabilityRight::Write,CapabilityRight::Control]{
                security.check_capability(owner,CapabilityObject::MmioRegion{base,length:8192},right)
                    .map_err(|_|{WIFI.lock().status="ax200-mmio-capability-denied";denied()})?;
            }
            rev
        }
        #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
        {return Err(failed());}
    }else{0x340}; // synthetic revision for offline encoding, not hardware
    let mut data=(if live{Staging::new_contiguous(pages,1,32)}else{Staging::new(pages*PAGE)})
        .map_err(|e|{WIFI.lock().status=match e{
            super::Error::Invalid=>"ax200-dma-allocation-invalid",
            super::Error::Unavailable=>"ax200-dma-frame-unverified",
            super::Error::OutOfMemory=>"ax200-dma-contiguous-allocation-failed",
        };kernel_error(e)})?;
    data.authorize(security,owner).map_err(|e|{WIFI.lock().status="ax200-dma-frame-capability-denied";e})?;
    WIFI.lock().status="ax200-context-layout-or-readback-failed";
    let base=if live{data.pages[0].phys}else{IOVA};
    if live&&data.pages.iter().enumerate().any(|(i,p)|p.phys!=base+i as u64*PAGE as u64){return Err(failed());}
    let context=plan.context(base,revision).map_err(|_|failed())?;
    data.write(0,&context);
    for i in 0..ax::RX_POSTED{
        let address=base+((ax::RX_FIRST+i)*PAGE)as u64;
        let rbd=ax::free_descriptor(address,(i+1)as u16).map_err(|_|failed())?;
        data.write(ax::FREE_PAGE*PAGE+i*8,&rbd);
    }
    // Leave all command descriptors empty; no host command may be issued
    // until the firmware has negotiated the command transport.
    ax::command_descriptor(base+(ax::RX_FIRST*PAGE)as u64,32).map_err(|_|failed())?;
    let mut check=[0u8;256];
    for (i,chunk) in context.chunks(check.len()).enumerate(){
        data.read(i*check.len(),&mut check[..chunk.len()]);
        if &check[..chunk.len()]!=chunk{return Err(failed());}
    }
    for section in &plan.sections{
        let offset=section.page*PAGE;
        data.write(offset,section.bytes);
        for (i,chunk) in section.bytes.chunks(check.len()).enumerate(){
            data.read(offset+i*check.len(),&mut check[..chunk.len()]);
            if &check[..chunk.len()]!=chunk{return Err(failed());}
        }
    }
    {let mut r=WIFI.lock();r.sections=plan.sections.len();r.bytes=plan.payload_bytes;r.pages=pages;}
    if live{
        #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
        {
            let (ok,pin)=if mode==2{
                crate::arch::x86_64::ax200::start_live(data,base,plan.pages,&copy)
            }else{
                let result=crate::arch::x86_64::ax200::boot_test(&mut data,base);
                if result.1{core::mem::forget(data);}else{drop(data);}
                result
            };
            if pin{QUARANTINED.fetch_add(pages as u64,Ordering::Relaxed);}
            WIFI.lock().status=if pin{"identity-dma-quarantined"}else if ok&&mode==2{"identity-host-command-running"}else if ok{"identity-firmware-alive-stopped"}else{"identity-firmware-start-failed"};
            return if ok{Ok(pages as u64)}else{Err(failed())};
        }
        #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
        {return Err(failed());}
    }
    let mut directions=Vec::new();directions.try_reserve_exact(pages).map_err(|_|KernelError::AllocationFailed)?;
    directions.resize(pages,table::Direction::FromMemory);
    for direction in &mut directions[ax::USED_PAGE..=ax::STATUS_PAGE]{*direction=table::Direction::ToMemory;}
    for direction in &mut directions[ax::RX_FIRST..ax::FW_FIRST]{*direction=table::Direction::ToMemory;}
    exercise(security,owner,target,2,data,&directions,false,&WIFI)
}
pub(super) fn wifi_control<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,mode:u8,selector:u64)->KernelResult<u64>{
    let _guard=TEST_LOCK.lock();
    privileged(security,owner)?;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    {
        use crate::arch::x86_64::ax200;
        let (base,pages)=ax200::live_span().ok_or_else(failed)?;
        let (mmio,_)=ax200::identity().ok_or_else(failed)?;
        for right in [CapabilityRight::Read,CapabilityRight::Write,CapabilityRight::Control]{
            security.check_capability(owner,CapabilityObject::MmioRegion{base:mmio,length:8192},right).map_err(|_|denied())?;
            for i in 0..pages{security.check_capability(owner,CapabilityObject::DmaRegion{base:base+i as u64*PAGE as u64,length:PAGE as u64},right).map_err(|_|denied())?;}
        }
        let (ok,pin)=ax200::control_live(mode,selector);
        if pin!=0{QUARANTINED.fetch_add(pin as u64,Ordering::Relaxed);}
        WIFI.lock().status=if pin!=0{"identity-dma-quarantined"}else if ok&&mode==3{"identity-initialized-stopped"}else if ax200::is_live(){"identity-host-command-running"}else{"identity-transport-failed"};
        if ok{Ok(0)}else{Err(failed())}
    }
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    {let _=(mode,selector);Err(failed())}
}
pub(super) fn wifi_status(out:&mut impl Write)->core::fmt::Result{
    let report=*WIFI.lock();
    writeln!(out,"ax200_dma_prepare: {}\nax200_requester: {:04x} source={:04x} pages={} ivmd={}",
        report.status,report.requester,report.source,report.pages,report.ivmd)
}
pub(super) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    for (name,report) in [("renoir",*GPU.lock()),("ax200",*WIFI.lock())]{
        writeln!(out,"{}_domain_plan: {} rid={:04x} source={:04x} domain_id={} pages={} ivmd={} flags={:#x}/{:#x} boot_master={}",
            name,report.status,report.requester,report.source,report.domain,report.pages,report.ivmd,report.flags,report.extended,report.boot_master)?;
        if name=="ax200"{writeln!(out,"ax200_sections_staged: {}\nax200_payload_bytes_verified: {}\nax200_transport_queue_format: context-v0-tfh-rfh",report.sections,report.bytes)?;}
    }
    writeln!(out,"amdvi_quarantined_pages: {}",QUARANTINED.load(Ordering::Relaxed))?;
    writeln!(out,"amdvi_device_table_bytes: {}\namdvi_command_entries: {}\namdvi_event_entries: {}\namdvi_hardware_completions: 0\namdvi_remote_ats: not-admitted\nrenoir_psp_mc_binding: unavailable",
        DTE_PAGES*PAGE,RING_ENTRIES,RING_ENTRIES)
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn hardware_encodings(){
        assert_eq!(Dte::mapped(0x1234_5000,5),Some(Dte([0x6000_0000_1234_5603,5,0,0])));
        assert_eq!(Dte::mapped(0x1234_5001,5),None);
        assert_eq!(Dte::mapped(4096,0),None);
        assert_eq!(dte_register(0x200000),Some(0x2001ff));
        assert_eq!(ring_register(0x3000),Some(0x0800_0000_0000_3000));
        assert_eq!(Command::invalidate_dte(0x200),Command([0x200,0x2000_0000,0,0]));
        assert_eq!(Command::invalidate_domain(2),Some(Command([0,0x3000_0002,0xffff_f003,0x7fff_ffff])));
        assert_eq!(Command::completion(0x1000_0000_2000,7),Some(Command([0x2005,0x1000_1000,7,0])));
        assert_eq!(Command::completion(1,1),None);
        assert_eq!(Command::invalidate_device_page(0x200,3,4,0x201000),Some(Command([0x0400_0200,0x4000_0003,0x201000,0])));
        assert_eq!(next(4080),Some(0));assert_eq!(next(4096),None);assert_eq!(next(1),None);
        let mut event=[0;16];event[1]=2;event[4]=2;event[7]=0x20;event[9]=0x20;
        assert_eq!(decode_event(event),Some(Event{code:2,requester:0x200,domain_or_pasid:2,address:0x2000}));
        assert_eq!(decode_event([0;16]),None);
    }
}

pub(super) fn wifi_link_io<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,tx:Option<&[u8]>,rx:Option<&mut[u8]>)->KernelResult<u64>{
    let _guard=TEST_LOCK.lock();privileged(security,owner)?;
    #[cfg(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot")))]
    {
        use crate::arch::x86_64::ax200;
        let (base,pages)=ax200::live_span().ok_or_else(failed)?;
        let (mmio,_)=ax200::identity().ok_or_else(failed)?;
        for right in [CapabilityRight::Read,CapabilityRight::Write,CapabilityRight::Control]{
            security.check_capability(owner,CapabilityObject::MmioRegion{base:mmio,length:8192},right).map_err(|_|denied())?;
            for i in 0..pages{security.check_capability(owner,CapabilityObject::DmaRegion{base:base+i as u64*PAGE as u64,length:PAGE as u64},right).map_err(|_|denied())?;}
        }
        let (result,pinned)=ax200::link_io(tx,rx);
        if pinned!=0{QUARANTINED.fetch_add(pinned as u64,Ordering::Relaxed);}
        WIFI.lock().status=if pinned!=0{"identity-dma-quarantined"}else if ax200::is_live(){"identity-host-command-running"}else{"identity-transport-failed"};
        result.map(|n|n as u64).map_err(|_|failed())
    }
    #[cfg(not(all(feature="hw-intel-wifi",target_os="none",not(test),not(feature="emergency-boot"))))]
    {let _=(tx,rx);Err(failed())}
}
