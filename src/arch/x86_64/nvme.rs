//! NVMe read/write transport with optional multiple independent I/O queues.
//! Runtime commands own independent pinned DMA spans until CQ retirement.
//! The synchronous block interface joins the same asynchronous requests.
//! Requires identity DMA addressing (no translated IOMMU domain).
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};
use mirage_platform::{PlatformLocation, PlatformRegistry, MAX_PLATFORM_DEVICE_EVENTS};
use crate::kernel::device::{BlockStorageDevice, DeviceDriver, DeviceError, DeviceKind};
use crate::kernel::{memory, mmio::{map_mmio, MmioFlags, PhysAddr}, sync::SpinLock};
use crate::subkernel::{DeviceSecurity, SecurityClass};
use super::io::{inl, outl};

#[cfg(feature="nvme-parallel-io")]
#[path="nvme_runtime.rs"]
mod runtime;
#[cfg(feature="nvme-parallel-io")]
pub use runtime::PendingIo;
#[cfg(feature="nvme-parallel-io")]
use crate::kernel::device::BlockExtent;

const PAGE: usize = 4096;
const DEPTH: u16 = 16;
pub(super) const MAX_IO_QUEUES: usize = 4;
const POLLS: usize = 10_000_000;
#[cfg(feature="nvme-msix")]
pub(crate) const COMPLETION_VECTOR:u8=0xe4;
#[cfg(feature="nvme-msix")]
static COMPLETION_EPOCH:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="nvme-msix")]
pub(super) static HALT_WAITS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="nvme-msix")]
pub(crate) fn notify_completion_irq(){
    // ISR never takes DEVICE or touches CQ/DMA ownership.
    COMPLETION_EPOCH.fetch_add(1,Ordering::SeqCst);
    #[cfg(all(target_os="none",not(feature="emergency-boot"),not(test)))]
    super::smp_probe::wake_nvme_waiters();
}
#[cfg(feature="nvme-msix")]
pub(crate) fn completion_epoch()->u64{COMPLETION_EPOCH.load(Ordering::SeqCst)}
#[cfg(feature="nvme-msix")]
pub(crate) fn report_completion_irq(){
    static REPORTED:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
    static REPORTED_HALT:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
    let halts = HALT_WAITS.load(Ordering::Relaxed);
    if halts != 0 && !REPORTED_HALT.swap(true, Ordering::Relaxed) {
        crate::kprintln!("[NVMe-MTSS] completion waiter halted, waits={}", halts);
    }
    let n=completion_epoch();
    if n!=0 && !REPORTED.swap(true,Ordering::Relaxed){
        crate::kprintln!("[NVMe-MTSS] MSI-X completion notification observed epoch={}",n);
    }
}


#[cfg(feature="nvme-msix")]
#[derive(Clone,Copy)]
struct CompletionIrq {cap:u32,table:u64,apic:u32}

type Result<T> = core::result::Result<T, &'static str>;

#[derive(Clone, Copy)]
pub struct Namespace {
    pub block_size: u32,
    pub block_count: u64,
    pub nsid: u32,
}
#[derive(Clone, Copy)]
struct Dma { phys: u64, virt: u64 }
impl Dma {
    fn new(hhdm: u64) -> Result<Self> {
        let phys = memory::allocate_physical_frame().ok_or("NVMe DMA allocation failed")?;
        let virt = hhdm.checked_add(phys).ok_or("NVMe HHDM overflow")?;
        if phys & 4095 != 0 || virt & 4095 != 0 { return Err("NVMe DMA alignment"); }
        let page = Self { phys, virt };
        unsafe { page.clear(); }
        Ok(page)
    }
    unsafe fn clear(self) {
        for i in 0..PAGE { write_volatile((self.virt as *mut u8).add(i), 0); }
    }
    unsafe fn byte(self, i: usize) -> u8 { read_volatile((self.virt as *const u8).add(i)) }
    unsafe fn u32(self, i: usize) -> u32 {
        u32::from_le_bytes([self.byte(i), self.byte(i+1), self.byte(i+2), self.byte(i+3)])
    }
    unsafe fn u64(self, i: usize) -> u64 {
        self.u32(i) as u64 | ((self.u32(i+4) as u64) << 32)
    }
}
#[derive(Clone, Copy)]
struct Queue { sq: Dma, cq: Dma, tail: u16, head: u16, phase: bool, pending: Option<u16> }
impl Queue {
    fn new(hhdm: u64) -> Result<Self> {
        Ok(Self { sq: Dma::new(hhdm)?, cq: Dma::new(hhdm)?, tail: 0, head: 0, phase: true, pending: None })
    }
}
// Each outstanding runtime command exclusively owns its pinned DMA pages
// and PRP-list page. No list or payload is recycled until its CQE retires.
#[cfg(feature="nvme-parallel-io")]
const RUNTIME_SLOTS:usize=4;
#[cfg(feature="nvme-parallel-io")]
const RUNTIME_PAGES:usize=16;
#[cfg(feature="nvme-parallel-io")]
#[derive(Clone,Copy)]
struct RuntimeDma{pages:[Option<Dma>;RUNTIME_PAGES],count:usize,list:Option<Dma>}
#[cfg(feature="nvme-parallel-io")]
impl RuntimeDma{
    fn new(first:Dma,hhdm:u64,max_pages:usize)->Self{
        let mut b=Self{pages:[None;RUNTIME_PAGES],count:1,list:None};
        b.pages[0]=Some(first);
        // Reserve the PRP list before admitting three or more data pages.
        if max_pages>2{b.list=Dma::new(hhdm).ok();}
        let limit=if b.list.is_some(){max_pages}else{max_pages.min(2)};
        for i in 1..limit{
            let Ok(page)=Dma::new(hhdm)else{break;};
            b.pages[i]=Some(page);b.count+=1;
        }
        b
    }
    fn capacity(&self)->usize{self.count*PAGE}
    fn prps(&self,bytes:usize)->Result<(u64,u64)>{
        if bytes==0||bytes>self.capacity(){return Err("invalid runtime DMA span");}
        let pages=bytes.div_ceil(PAGE);
        let first=self.pages[0].ok_or("missing PRP1")?.phys;
        if pages==1{return Ok((first,0));}
        if pages==2{return Ok((first,self.pages[1].ok_or("missing PRP2")?.phys));}
        let list=self.list.ok_or("missing PRP list")?;
        unsafe{
            for i in 1..pages{
                write_volatile((list.virt as *mut u64).add(i-1),self.pages[i].ok_or("missing DMA page")?.phys);
            }
        }
        Ok((first,list.phys))
    }
    unsafe fn copy_in(&self,src:&[u8]){
        for (i,chunk) in src.chunks(PAGE).enumerate(){
            core::ptr::copy_nonoverlapping(chunk.as_ptr(),self.pages[i].unwrap().virt as *mut u8,chunk.len());
        }
    }
    unsafe fn copy_out(&self,dst:&mut [u8]){
        for (i,chunk) in dst.chunks_mut(PAGE).enumerate(){
            core::ptr::copy_nonoverlapping(self.pages[i].unwrap().virt as *const u8,chunk.as_mut_ptr(),chunk.len());
        }
    }
}
struct IoLane { queue: Queue, data: Dma }
struct Controller {
    mmio: u64, stride: usize, depth: u16, admin: Queue, io: Queue,
    extra: [Option<IoLane>;MAX_IO_QUEUES-1],
    queue_count: usize,
    #[cfg(feature="nvme-parallel-io")]
    runtime_buffers:[[Option<RuntimeDma>;RUNTIME_SLOTS];MAX_IO_QUEUES],
    data: Dma, cid: u16, namespace: Namespace, failed: bool, pci: u32,
    #[cfg(feature="nvme-msix")]
    completion_irq:Option<CompletionIrq>,
}
static DEVICE: SpinLock<Option<Controller>> = SpinLock::new(None);
pub static NVME0_DRIVER: NvmeBlockDriver = NvmeBlockDriver;

unsafe fn cfg_read(pci: u32, offset: u32) -> u32 {
    outl(0xcf8, pci | offset); inl(0xcfc)
}
unsafe fn cfg_write(pci: u32, offset: u32, value: u32) {
    outl(0xcf8, pci | offset); outl(0xcfc, value);
}
unsafe fn read32(base: u64, offset: usize) -> u32 {
    read_volatile((base as *const u8).add(offset).cast::<u32>())
}
unsafe fn write32(base: u64, offset: usize, value: u32) {
    write_volatile((base as *mut u8).add(offset).cast::<u32>(), value);
}
unsafe fn write64(base: u64, offset: usize, value: u64) {
    write32(base, offset, value as u32);
    write32(base, offset+4, (value >> 32) as u32);
}
unsafe fn wait_ready(base: u64, ready: bool) -> Result<()> {
    for _ in 0..POLLS {
        let status = read32(base, 0x1c);
        if status == u32::MAX { return Err("NVMe MMIO unavailable"); }
        if (status & 1 != 0) == ready {
            if ready && status & 2 != 0 { return Err("NVMe controller fatal status"); }
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err("NVMe controller ready timeout")
}
fn command(opcode: u8, nsid: u32, prp: u64, cdw10: u32, cdw11: u32, cdw12: u32) -> [u32;16] {
    let mut cmd = [0;16];
    cmd[0] = opcode as u32; cmd[1] = nsid;
    cmd[6] = prp as u32; cmd[7] = (prp >> 32) as u32;
    cmd[10] = cdw10; cmd[11] = cdw11; cmd[12] = cdw12;
    cmd
}
// One aligned bounce page is sufficient: NLB is zero-based. Keep
// each command within PRP1; no PRP list or additional DMA ownership needed.
fn run_nlb(bytes: usize, block: usize) -> Result<u32> {
    if block == 0 || bytes == 0 || bytes > PAGE || bytes % block != 0 {
        return Err("NVMe invalid transfer length");
    }
    Ok((bytes / block - 1) as u32)
}
fn geometry(nsid: u32, nsze: u64, nlbaf: u8, flbas: u8, lbaf: u32, dps: u8) -> Result<Namespace> {
    let format = flbas & 0x0f;
    let shift = ((lbaf >> 16) & 0xff) as u8;
    if nsid == 0 || nsze == 0 || format > nlbaf || flbas & 0xe0 != 0 ||
        lbaf & 0xffff != 0 || dps & 7 != 0 || !(9..=12).contains(&shift) {
        return Err("NVMe unsupported namespace LBA format");
    }
    Ok(Namespace { nsid, block_count: nsze, block_size: 1u32 << shift })
}
fn max_queues_for_bar(len:u64,stride:usize)->usize{
    if stride==0{return 0;}
    (1..=MAX_IO_QUEUES).filter(|q|0x1000u64+(2*(*q as u64)+1)*stride as u64+4<=len).last().unwrap_or(0)
}
fn granted_queues(result:u32,requested:usize)->usize{
    requested.min((result as u16 as usize)+1).min(((result>>16) as usize)+1)
}
// Check the MSI-X table extent before touching any device MMIO.
#[cfg(feature="nvme-msix")]
fn msix_table_range(control:u32,table:u32,bar_len:u64)->Option<(usize,u64)>{
    let bir=(table&7) as usize;
    let offset=u64::from(table&!7);
    let entries=u64::from((control>>16)&0x7ff)+1;
    if bir>=6 || offset.checked_add(entries*16)? > bar_len{return None;}
    Some((bir,offset))
}
#[cfg(all(feature="nvme-msix",target_os="none",not(feature="emergency-boot"),not(test)))]
unsafe fn prepare_completion_irq(pci:u32,bars:&[Option<mirage_platform::PlatformPciBar>;6],bar0_len:u64)->Option<CompletionIrq>{
    let apic=super::smp_probe::nvme_irq_target()?;
    if cfg_read(pci,4)&(1<<20)==0{return None;}
    let mut cap=cfg_read(pci,0x34)&0xfc;
    let mut found=None;
    // Bounded conventional PCI capability chain walk.
    for _ in 0..48{
        if !(0x40..=0xfc).contains(&cap){break;}
        let header=cfg_read(pci,cap);
        if header&0xff==0x11{found=Some((cap,header));break;}
        let next=(header>>8)&0xfc;
        if next==cap{break;}cap=next;
    }
    let (cap,header)=found?;
    if cap>0xf4{return None;}
    let table=cfg_read(pci,cap+4);
    let bir=(table&7) as usize;
    let bar=bars.get(bir).copied().flatten()?;
    if !bar.is_mmio || bar.base==0 || (bar.is_64bit && bir==5){return None;}
    let len=if bir==0{bar0_len}else{
        // Caller has disabled memory decoding and bus mastering.
        let reg=0x10+4*bir as u32;
        let low=cfg_read(pci,reg);
        let high=if bar.is_64bit{cfg_read(pci,reg+4)}else{0};
        cfg_write(pci,reg,u32::MAX);
        if bar.is_64bit{cfg_write(pci,reg+4,u32::MAX);}
        let mask=cfg_read(pci,reg)&!15;
        let mask_hi=if bar.is_64bit{cfg_read(pci,reg+4)}else{0};
        cfg_write(pci,reg,low);
        if bar.is_64bit{cfg_write(pci,reg+4,high);}
        if bar.is_64bit{(!((mask_hi as u64)<<32|mask as u64)).wrapping_add(1)}
        else{(!mask).wrapping_add(1) as u64}
    };
    if !len.is_power_of_two(){return None;}
    let (_,offset)=msix_table_range(header,table,len)?;
    let phys=bar.base.checked_add(offset)?;
    let table=map_mmio(PhysAddr(phys),16,MmioFlags::DEVICE).ok()?.virt.0;
    Some(CompletionIrq{cap,table,apic})
}
#[cfg(all(feature="nvme-msix",not(all(target_os="none",not(feature="emergency-boot"),not(test)))))]
unsafe fn prepare_completion_irq(_:u32,_:&[Option<mirage_platform::PlatformPciBar>;6],_:u64)->Option<CompletionIrq>{None}

#[cfg(feature="nvme-msix")]
unsafe fn mask_completion_irq(pci:u32,irq:CompletionIrq){
    // Mask the function before disabling this table entry.
    let control=cfg_read(pci,irq.cap);
    cfg_write(pci,irq.cap,(control|(1<<30))&!(1<<31));
    write32(irq.table,12,1);
}
#[cfg(feature="nvme-msix")]
unsafe fn enable_completion_irq(pci:u32,irq:CompletionIrq)->bool{
    let control=cfg_read(pci,irq.cap);
    cfg_write(pci,irq.cap,control|(3<<30)); // enabled, function masked
    write32(irq.table,12,1);
    let address=0xfee0_0000|(irq.apic<<12);
    write32(irq.table,0,address);
    write32(irq.table,4,0);
    write32(irq.table,8,u32::from(COMPLETION_VECTOR));
    fence(Ordering::SeqCst);
    if read32(irq.table,0)!=address || read32(irq.table,4)!=0 ||
        read32(irq.table,8)&0xffff!=u32::from(COMPLETION_VECTOR){
        mask_completion_irq(pci,irq);return false;
    }
    write32(irq.table,12,0);
    cfg_write(pci,irq.cap,(control|(1<<31))&!(1<<30));
    if cfg_read(pci,irq.cap)&(3<<30)!=(1<<31){
        mask_completion_irq(pci,irq);return false;
    }
    true
}

impl Controller {
    fn queue_mut(&mut self,qid:u16)->Result<&mut Queue>{
        match qid{
            0=>Ok(&mut self.admin),
            1=>Ok(&mut self.io),
            _=>self.extra.get_mut(qid as usize-2).and_then(Option::as_mut).map(|v|&mut v.queue).ok_or("NVMe queue missing"),
        }
    }
    fn bounce(&self,qid:u16)->Result<Dma>{
        if qid<=1{Ok(self.data)}else{
            self.extra.get(qid as usize-2).and_then(Option::as_ref).map(|v|v.data).ok_or("NVMe DMA lane missing")
        }
    }
    unsafe fn submit_async(&mut self, qid: u16, mut cmd: [u32;16]) -> Result<()> {
        if self.failed { return Err("NVMe controller offline"); }
        let cid = self.cid; self.cid = self.cid.wrapping_add(1);
        cmd[0] |= (cid as u32) << 16;
        let depth=self.depth;
        let db=0x1000+2*qid as usize*self.stride;
        let mmio=self.mmio;
        let q=self.queue_mut(qid)?;
        if q.pending.is_some(){return Err("NVMe queue already busy");}
        let sq = (q.sq.virt as *mut u32).add(q.tail as usize * 16);
        for (i, word) in cmd.iter().enumerate() { write_volatile(sq.add(i), *word); }
        q.pending=Some(cid);
        fence(Ordering::SeqCst);
        q.tail = (q.tail + 1) % depth;
        write32(mmio, db, q.tail as u32);
        Ok(())
    }
    unsafe fn complete(&mut self,qid:u16)->Result<u32>{
        if self.failed{return Err("NVMe controller offline");}
        let mmio=self.mmio;
        let depth=self.depth;
        let db=0x1000+(2*qid as usize+1)*self.stride;
        let q=self.queue_mut(qid)?;
        let cid=q.pending.ok_or("NVMe queue not pending")?;
        let cq=(q.cq.virt as *const u32).add(q.head as usize*4);
        for _ in 0..POLLS{
            let last=read_volatile(cq.add(3));
            if ((last>>16)&1!=0)==q.phase{
                fence(Ordering::SeqCst);
                let result=read_volatile(cq);
                let sq_info=read_volatile(cq.add(2));
                q.head+=1;
                if q.head==depth{q.head=0;q.phase=!q.phase;}
                write32(mmio,db,q.head as u32);
                q.pending=None;
                if last as u16!=cid || (sq_info>>16) as u16!=qid{
                    self.failed=true;return Err("NVMe completion identity mismatch");
                }
                if (last>>17)&0x7ff!=0{return Err("NVMe command failed");}
                return Ok(result);
            }
            if read32(mmio,0x1c)&2!=0{break;}
            // Admin commands and the initial namespace probe precede
            // runtime publication and use bounded bootstrap polling.
            core::hint::spin_loop();
        }
        self.failed=true;
        Err("NVMe completion timeout or fatal status")
    }
    unsafe fn submit(&mut self,qid:u16,cmd:[u32;16])->Result<u32>{
        self.submit_async(qid,cmd)?;
        self.complete(qid)
    }
    // All issued commands are joined even on ordinary command errors.
    // On a timeout/identity fault the caller disables DMA before returning.
    unsafe fn join_group(&mut self,issued:usize)->Result<()>{
        let mut error=None;
        for lane in 1..=issued{
            if let Err(e)=self.complete(lane as u16){error.get_or_insert(e);}
            if self.failed{break;}
        }
        match error{Some(e)=>Err(e),None=>Ok(())}
    }
    unsafe fn transfer_group(&mut self,first:u64,mut read:Option<&mut [u8]>,write:Option<&[u8]>)->Result<()>{
        let len=read.as_ref().map(|v|v.len()).or_else(||write.map(|v|v.len())).ok_or("NVMe missing buffer")?;
        let block=self.namespace.block_size as usize;
        let nsid=self.namespace.nsid;
        if len==0||len>PAGE*self.queue_count||block==0||len%block!=0{return Err("NVMe invalid group length");}
        let mut issued=0;
        for (i,offset) in (0..len).step_by(PAGE).enumerate(){
            let qid=(i+1) as u16;
            let count=(len-offset).min(PAGE);
            let lba=first+((offset/block) as u64);
            let prepared=(||{
                let dma=self.bounce(qid)?;
                let nlb=run_nlb(count,block)?;
                if let Some(data)=write{
                    for (j,byte) in data[offset..offset+count].iter().enumerate(){
                        write_volatile((dma.virt as *mut u8).add(j),*byte);
                    }
                }
                self.submit_async(qid,command(if write.is_some(){1}else{2},nsid,dma.phys,lba as u32,(lba>>32) as u32,nlb))
            })();
            if let Err(e)=prepared{
                let _=self.join_group(issued);
                return Err(e);
            }
            issued+=1;
        }
        self.join_group(issued)?;
        if let Some(buffer)=read.as_mut(){
            for (i,chunk) in buffer.chunks_mut(PAGE).enumerate(){
                let dma=self.bounce((i+1) as u16)?;
                for (j,byte) in chunk.iter_mut().enumerate(){*byte=dma.byte(j);}
            }
        }
        Ok(())
    }
    unsafe fn identify(&mut self, nsid: u32, cns: u32) -> Result<()> {
        self.data.clear();
        self.submit(0, command(6, nsid, self.data.phys, cns, 0, 0)).map(|_| ())
    }
    unsafe fn read_one(&mut self, lba: u64) -> Result<()> {
        self.read_run(lba, self.namespace.block_size as usize)
    }
    unsafe fn read_run(&mut self, lba: u64, bytes: usize) -> Result<()> {
        let nlb = run_nlb(bytes, self.namespace.block_size as usize)?;
        self.submit(1, command(2, self.namespace.nsid, self.data.phys,
            lba as u32, (lba >> 32) as u32, nlb)).map(|_| ())
    }

    unsafe fn flush_namespace(&mut self)->Result<()> {
        // NVM Flush has no PRP or transfer length. Completion is the
        // durability barrier for QFS ordered-data and journal publication.
        self.submit(1,command(0,self.namespace.nsid,0,0,0,0)).map(|_|())
    }
    unsafe fn quiesce(&mut self) {
        #[cfg(feature="nvme-msix")]
        if let Some(irq)=self.completion_irq.take(){mask_completion_irq(self.pci,irq);}
        write32(self.mmio, 0x14, read32(self.mmio, 0x14) & !1);
        let _ = wait_ready(self.mmio, false);
        let command = cfg_read(self.pci, 4) & 0xffff;
        cfg_write(self.pci, 4, command & !4);
        self.failed = true;
    }
}

pub fn bring_up(platform: &PlatformRegistry<MAX_PLATFORM_DEVICE_EVENTS>, hhdm: Option<u64>) -> Result<Namespace> {
    let mut state = DEVICE.lock();
    if let Some(c) = state.as_ref() {
        return if c.failed { Err("NVMe controller offline") } else { Ok(c.namespace) };
    }
    let device = platform.platform_find_nvme_controller().ok_or("NVMe PCI function missing")?;
    let PlatformLocation::Pci { bus, device: dev, function } = device.location else {
        return Err("NVMe is not a PCI function");
    };
    let bar = device.bars[0].ok_or("NVMe BAR0 missing")?;
    if !bar.is_mmio || bar.base == 0 || bar.base & 4095 != 0 { return Err("NVMe invalid BAR0"); }
    let hhdm = hhdm.ok_or("NVMe requires HHDM")?;
    let pci = 0x8000_0000 | ((bus as u32)<<16) | ((dev as u32)<<11) | ((function as u32)<<8);
    unsafe {
        // Probe BAR extent with decoding and bus mastering disabled. Never
        // echo PCI status W1C bits back into the command/status register.
        let old_cmd = cfg_read(pci, 4) & 0xffff;
        cfg_write(pci, 4, old_cmd & !6);
        let low = cfg_read(pci, 0x10);
        let high = if bar.is_64bit { cfg_read(pci, 0x14) } else { 0 };
        cfg_write(pci, 0x10, u32::MAX);
        if bar.is_64bit { cfg_write(pci, 0x14, u32::MAX); }
        let mask = cfg_read(pci, 0x10) & !15;
        let mask_hi = if bar.is_64bit { cfg_read(pci, 0x14) } else { 0 };
        cfg_write(pci, 0x10, low);
        if bar.is_64bit { cfg_write(pci, 0x14, high); }
        let len = if bar.is_64bit {
            (!((mask_hi as u64)<<32 | mask as u64)).wrapping_add(1)
        } else { (!mask).wrapping_add(1) as u64 };
        if !len.is_power_of_two() || len < 0x2000 { return Err("NVMe invalid BAR extent"); }
        #[cfg(feature="nvme-msix")]
        let prepared_irq=prepare_completion_irq(pci,&device.bars,len);
        let regs = map_mmio(PhysAddr(bar.base), 4096, MmioFlags::DEVICE)
            .map_err(|_| "NVMe register mapping failed")?;
        cfg_write(pci, 4, (old_cmd & !4) | 2 | (1<<10));
        let cap = read32(regs.virt.0, 0) as u64 | ((read32(regs.virt.0, 4) as u64)<<32);
        let stride = 4usize << ((cap >> 32) & 15);
        let max_queues=if cfg!(feature="nvme-multiqueue"){max_queues_for_bar(len,stride)}else{max_queues_for_bar(len,stride).min(1)};
        let needed=0x1000+(2*max_queues+1)*stride+4;
        if max_queues==0 || needed as u64 > len || (cap >> 37) & 1 == 0 || (cap >> 48) & 15 != 0 {
            return Err("NVMe unsupported controller capabilities");
        }
        let depth = core::cmp::min(DEPTH as u32, (cap as u32 & 0xffff)+1) as u16;
        if depth < 2 { return Err("NVMe queue depth unsupported"); }
        let mmio = map_mmio(PhysAddr(bar.base), needed, MmioFlags::DEVICE)
            .map_err(|_| "NVMe doorbell mapping failed")?.virt.0;
        write32(mmio, 0x14, read32(mmio, 0x14) & !1);
        wait_ready(mmio, false)?;
        let mut c = Controller {
            mmio, stride, depth, admin: Queue::new(hhdm)?, io: Queue::new(hhdm)?,
            extra: [const {None};MAX_IO_QUEUES-1], queue_count:1,
            #[cfg(feature="nvme-parallel-io")]
            runtime_buffers:[[None;RUNTIME_SLOTS];MAX_IO_QUEUES],
            data: Dma::new(hhdm)?, cid: 0, failed: false, pci,
            #[cfg(feature="nvme-msix")]
            completion_irq:None,
            namespace: Namespace { nsid: 0, block_size: 0, block_count: 0 },
        };
        // Mask controller interrupts during controller identification.
        write32(mmio, 0x0c, u32::MAX);
        write32(mmio, 0x24, (depth as u32-1) | ((depth as u32-1)<<16));
        write64(mmio, 0x28, c.admin.sq.phys);
        write64(mmio, 0x30, c.admin.cq.phys);
        fence(Ordering::SeqCst);
        cfg_write(pci, 4, old_cmd | 6 | (1<<10));
        if cfg_read(pci, 4) & 6 != 6 { c.quiesce(); return Err("NVMe PCI enable failed"); }
        write32(mmio, 0x14, 1 | (6<<16) | (4<<20));
        let result = (|| {
            wait_ready(mmio, true)?;
            c.identify(0, 1)?;
            #[cfg(feature="nvme-parallel-io")]
            let mdts=c.data.byte(77);
            if c.data.u32(516) == 0 { return Err("NVMe no namespaces"); }
            // Active namespace list, rather than assuming NSID 1 exists.
            c.identify(0, 2)?;
            let nsid = c.data.u32(0);
            if nsid == 0 || nsid == u32::MAX { return Err("NVMe no active namespace"); }
            c.identify(nsid, 0)?;
            let format = (c.data.byte(26) & 15) as usize;
            c.namespace = geometry(nsid, c.data.u64(0), c.data.byte(25), c.data.byte(26),
                c.data.u32(128+format*4), c.data.byte(29))?;
            let negotiated=if max_queues>1{
                let request=(max_queues as u32)-1;
                match c.submit(0,command(9,0,0,7,request|(request<<16),0)){
                    Ok(granted)=>granted_queues(granted,max_queues),
                    Err(e) if c.failed=>return Err(e),
                    Err(_)=>1,
                }
            }else{1};
            for lane in 2..=negotiated{
                c.extra[lane-2]=Some(IoLane{queue:Queue::new(hhdm)?,data:Dma::new(hhdm)?});
            }
            #[cfg(feature="nvme-msix")]
            if let Some(irq)=prepared_irq{
                if enable_completion_irq(pci,irq){
                    c.completion_irq=Some(irq);
                    // INTMS/INTMC are not used in MSI-X mode. CQ IEN
                    // and the MSI-X table own vector-zero delivery.
                }
            }
            let cq_flags=1u32;
            #[cfg(feature="nvme-msix")]
            let cq_flags=if c.completion_irq.is_some(){cq_flags|2}else{cq_flags};
            // Create physically contiguous CQ first, then its SQ.
            for lane in 1..=negotiated{
                let qid=lane as u16;
                let (sq,cq)={let q=c.queue_mut(qid)?;(q.sq.phys,q.cq.phys)};
                let qsize=((depth as u32-1)<<16)|lane as u32;
                c.submit(0,command(5,0,cq,qsize,cq_flags,0))?;
                c.submit(0,command(1,0,sq,qsize,((lane as u32)<<16)|1,0))?;
            }
            c.queue_count=negotiated;
            #[cfg(feature="nvme-parallel-io")]
            {
                // MDTS is in units of the controller minimum page size.
                // CAP.MPSMIN=0 has already been validated.
                let deep=cfg!(feature="nvme-deep-queues");
                let max_pages=if deep{
                    if mdts==0{RUNTIME_PAGES}else{1usize.checked_shl(mdts as u32).unwrap_or(usize::MAX).min(RUNTIME_PAGES)}
                }else{2};
                let slots=if deep{RUNTIME_SLOTS.min(depth as usize-1)}else{1};
                for i in 0..negotiated{
                    let first=if i==0{c.data}else{c.extra[i-1].as_ref().unwrap().data};
                    c.runtime_buffers[i][0]=Some(RuntimeDma::new(first,hhdm,max_pages));
                    for j in 1..slots{
                        let Ok(first)=Dma::new(hhdm)else{break;};
                        c.runtime_buffers[i][j]=Some(RuntimeDma::new(first,hhdm,max_pages));
                    }
                }
                let count=c.runtime_buffers.iter().flatten().flatten().count();
                let bytes:usize=c.runtime_buffers.iter().flatten().flatten().map(|b|b.capacity()).sum();
                crate::kprintln!("[NVMe] runtime commands={} pinned_payload_bytes={} max_pages={} mdts={}",count,bytes,max_pages,mdts);
            }
            c.read_one(0)?;
            #[cfg(feature="nvme-msix")]
            crate::kprintln!("[NVMe] completion_mode={} irq_epoch={}",
                if c.completion_irq.is_some(){"MSI-X with timer watchdog"}else{"polled fallback"},
                completion_epoch());
            crate::kprintln!("[NVMe] io_queues={} depth={} outstanding_per_group={}",c.queue_count,depth,c.queue_count);
            Ok(c.namespace)
        })();
        match result {
            Ok(ns) => {
                #[cfg(feature="nvme-parallel-io")]
                runtime::publish(&c);
                *state = Some(c);
                Ok(ns)
            }
            Err(e) => { c.quiesce(); *state = Some(c); Err(e) }
        }
    }
}

pub fn namespace() -> Option<Namespace> {
    #[cfg(feature="nvme-parallel-io")]
    {runtime::namespace()}
    #[cfg(not(feature="nvme-parallel-io"))]
    {DEVICE.lock().as_ref().filter(|c| !c.failed).map(|c| c.namespace)}
}

pub struct NvmeBlockDriver;
impl DeviceDriver for NvmeBlockDriver {
    fn kind(&self) -> DeviceKind { DeviceKind::BlockStorage }
    fn name(&self) -> &'static str { "nvme0n1" }
    fn security(&self) -> DeviceSecurity { DeviceSecurity::new(SecurityClass::Confidential, true) }
    fn as_block_storage(&self) -> Option<&dyn BlockStorageDevice> { Some(self) }
}
impl BlockStorageDevice for NvmeBlockDriver {
    fn smp_view(&self) -> Option<&(dyn BlockStorageDevice + Sync)> { Some(self) }
    fn sector_size(&self) -> usize { namespace().map(|n| n.block_size as usize).unwrap_or(512) }
    fn sector_count(&self) -> u64 { namespace().map(|n| n.block_count).unwrap_or(0) }
    #[cfg(feature="nvme-parallel-io")]
    fn read_extents(&self, runs: &[BlockExtent], buffer: &mut [u8]) -> core::result::Result<usize, DeviceError> {
        runtime::transfer(runs, Some(buffer), None)
    }
    #[cfg(feature="nvme-parallel-io")]
    fn write_extents(&self, runs: &[BlockExtent], data: &[u8]) -> core::result::Result<usize, DeviceError> {
        runtime::transfer(runs, None, Some(data))
    }
    fn read_sectors(&self, first: u64, buffer: &mut [u8]) -> core::result::Result<usize, DeviceError> {
        #[cfg(feature="nvme-parallel-io")]
        {self.read_extents(&[BlockExtent{first_sector:first,bytes:buffer.len()}], buffer)}
        #[cfg(not(feature="nvme-parallel-io"))]
        {
        let mut state = DEVICE.lock();
        let c = state.as_mut().filter(|c| !c.failed).ok_or(DeviceError::NotFound)?;
        let size = c.namespace.block_size as usize;
        if buffer.is_empty() || buffer.len() % size != 0 { return Err(DeviceError::BufferTooSmall); }
        let count = (buffer.len()/size) as u64;
        if first.checked_add(count).map_or(true, |end| end > c.namespace.block_count) {
            return Err(DeviceError::Unsupported);
        }
        let group_bytes=PAGE*c.queue_count;
        for (i,chunk) in buffer.chunks_mut(group_bytes).enumerate(){
            unsafe{
                if c.transfer_group(first+(i*group_bytes/size) as u64,Some(chunk),None).is_err(){
                    if c.failed{c.quiesce();}
                    return Err(DeviceError::Unsupported);
                }
            }
        }
        Ok(buffer.len())
        }
    }
    fn write_sectors(&self,first:u64,data:&[u8])->core::result::Result<usize,DeviceError> {
        // Do not enable hardware writes for ordinary read-only probe builds.
        if !cfg!(feature="qfs-root-nvme"){return Err(DeviceError::Unsupported);}
        #[cfg(feature="nvme-parallel-io")]
        {self.write_extents(&[BlockExtent{first_sector:first,bytes:data.len()}], data)}
        #[cfg(not(feature="nvme-parallel-io"))]
        {
        let mut state=DEVICE.lock();
        let c=state.as_mut().filter(|c|!c.failed).ok_or(DeviceError::NotFound)?;
        let size=c.namespace.block_size as usize;
        if size==0 || data.is_empty() || data.len()%size!=0 {return Err(DeviceError::BufferTooSmall);}
        let count=(data.len()/size) as u64;
        if first.checked_add(count).is_none_or(|end|end>c.namespace.block_count){
            return Err(DeviceError::Unsupported);
        }
        let group_bytes=PAGE*c.queue_count;
        for (i,chunk) in data.chunks(group_bytes).enumerate(){
            unsafe {
                if c.transfer_group(first+(i*group_bytes/size) as u64,None,Some(chunk)).is_err(){
                    // Quiesce after timeout or identity mismatch; the pinned
                    // DMA page must not be reused by an outstanding command.
                    if c.failed{c.quiesce();}
                    return Err(DeviceError::Unsupported);
                }
            }
        }
        Ok(data.len())
        }
    }
    fn flush(&self)->core::result::Result<(),DeviceError>{
        if !cfg!(feature="qfs-root-nvme"){return Ok(());}
        #[cfg(feature="nvme-parallel-io")]
        {runtime::flush()}
        #[cfg(not(feature="nvme-parallel-io"))]
        {
        let mut state=DEVICE.lock();
        let c=state.as_mut().filter(|c|!c.failed).ok_or(DeviceError::NotFound)?;
        unsafe{
            if c.flush_namespace().is_err(){
                if c.failed{c.quiesce();}
                return Err(DeviceError::Unsupported);
            }
        }
        Ok(())
        }
    }
    fn discard(&self, _: u64, _: u64) -> core::result::Result<(), DeviceError> { Err(DeviceError::Unsupported) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature="nvme-msix")]
    #[test]
    fn msix_table_bounds_and_bir_are_validated(){
        assert_eq!(msix_table_range(3<<16,0x2000|4,0x3000),Some((4,0x2000)));
        assert_eq!(msix_table_range(3<<16,0x2000|4,0x2020),None);
        assert_eq!(msix_table_range(0,0x2000|6,0x3000),None);
    }

    #[test]
    fn queue_negotiation_respects_doorbells_and_controller_grant(){
        assert_eq!(max_queues_for_bar(0x2000,4),4);
        assert_eq!(max_queues_for_bar(0x1010,4),1);
        assert_eq!(max_queues_for_bar(0x100f,4),0);
        assert_eq!(granted_queues(0x00030003,4),4);
        assert_eq!(granted_queues(0x00010003,4),2);
        assert_eq!(granted_queues(0,4),1);
    }
    #[test]
    fn command_encodes_prp_and_lba() {
        let c = command(2, 3, 0x1234_5678_9000, 7, 8, 0);
        assert_eq!((c[0], c[1], c[6], c[7], c[10], c[11]), (2,3,0x56789000,0x1234,7,8));
    }
    #[test]
    fn contiguous_dma_page_transfer_counts() {
        assert_eq!(run_nlb(512,512),Ok(0));
        assert_eq!(run_nlb(4096,512),Ok(7));
        assert_eq!(run_nlb(4096,4096),Ok(0));
        assert!(run_nlb(4608,512).is_err());
        assert!(run_nlb(513,512).is_err());
        assert!(run_nlb(0,512).is_err());
    }

    #[test]
    fn nvm_write_and_flush_command_layouts() {
        let write=command(1,3,0x1234_5678_9000,0x7654_3210,0xfedc_ba98,0);
        assert_eq!((write[0],write[1],write[6],write[7],write[10],write[11],write[12]),
            (1,3,0x5678_9000,0x1234,0x7654_3210,0xfedc_ba98,0));
        let flush=command(0,3,0,0,0,0);
        assert_eq!(flush[1],3);
        assert!(flush.iter().enumerate().all(|(i,v)|i==1||*v==0));
    }
    #[test]
    fn geometry_rejects_metadata_and_invalid_formats() {
        assert_eq!(geometry(1, 99, 0, 0, 9<<16, 0).unwrap().block_size, 512);
        assert_eq!(geometry(1, 99, 0, 0, 12<<16, 0).unwrap().block_size, 4096);
        assert!(geometry(1, 99, 0, 0, (9<<16)|8, 0).is_err());
        assert!(geometry(1, 99, 0, 1, 9<<16, 0).is_err());
        assert!(geometry(1, 99, 0, 0, 13<<16, 0).is_err());
    }
}

#[cfg(feature="nvme-parallel-io")]
pub(crate) fn runtime_queue_diagnostics(lane:usize)->Option<(u64,u64,u64,u64)>{if lane<MAX_IO_QUEUES{Some(runtime::diagnostic(lane))}else{None}}


#[cfg(all(test,feature="nvme-parallel-io"))]
#[test]
fn runtime_prp_list_preserves_noncontiguous_page_order(){
    #[repr(align(4096))]
    struct List([u64;512]);
    let mut list=List([0;512]);
    let mut pages=[None;RUNTIME_PAGES];
    for i in 0..4{pages[i]=Some(Dma{phys:0x100000+(i as u64)*0x3000,virt:0});}
    let buffer=RuntimeDma{pages,count:4,list:Some(Dma{phys:0x900000,virt:list.0.as_mut_ptr() as u64})};
    assert_eq!(buffer.prps(PAGE),Ok((0x100000,0)));
    assert_eq!(buffer.prps(2*PAGE),Ok((0x100000,0x103000)));
    assert_eq!(buffer.prps(3*PAGE+512),Ok((0x100000,0x900000)));
    assert_eq!(&list.0[..3],&[0x103000,0x106000,0x109000]);
    assert!(buffer.prps(4*PAGE+1).is_err());
}
