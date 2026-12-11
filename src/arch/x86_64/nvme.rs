//! Polling NVMe read/write transport. One controller, one active namespace,
//! one command outstanding. DMA frames remain pinned until controller teardown.
//! Requires identity DMA addressing (no translated IOMMU domain).
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};
use mirage_platform::{PlatformLocation, PlatformRegistry, MAX_PLATFORM_DEVICE_EVENTS};
use crate::kernel::device::{BlockStorageDevice, DeviceDriver, DeviceError, DeviceKind};
use crate::kernel::{memory, mmio::{map_mmio, MmioFlags, PhysAddr}, sync::SpinLock};
use crate::subkernel::{DeviceSecurity, SecurityClass};
use super::io::{inl, outl};

const PAGE: usize = 4096;
const DEPTH: u16 = 16;
const POLLS: usize = 10_000_000;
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
struct Queue { sq: Dma, cq: Dma, tail: u16, head: u16, phase: bool }
impl Queue {
    fn new(hhdm: u64) -> Result<Self> {
        Ok(Self { sq: Dma::new(hhdm)?, cq: Dma::new(hhdm)?, tail: 0, head: 0, phase: true })
    }
}
struct Controller {
    mmio: u64, stride: usize, depth: u16, admin: Queue, io: Queue,
    data: Dma, cid: u16, namespace: Namespace, failed: bool, pci: u32,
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
impl Controller {
    unsafe fn submit(&mut self, qid: u16, mut cmd: [u32;16]) -> Result<u32> {
        if self.failed { return Err("NVMe controller offline"); }
        let cid = self.cid; self.cid = self.cid.wrapping_add(1);
        cmd[0] |= (cid as u32) << 16;
        let q = if qid == 0 { &mut self.admin } else { &mut self.io };
        let sq = (q.sq.virt as *mut u32).add(q.tail as usize * 16);
        for (i, word) in cmd.iter().enumerate() { write_volatile(sq.add(i), *word); }
        fence(Ordering::SeqCst);
        q.tail = (q.tail + 1) % self.depth;
        let db = 0x1000 + 2 * qid as usize * self.stride;
        write32(self.mmio, db, q.tail as u32);
        let cq = (q.cq.virt as *const u32).add(q.head as usize * 4);
        for _ in 0..POLLS {
            let last = read_volatile(cq.add(3));
            if ((last >> 16) & 1 != 0) == q.phase {
                fence(Ordering::SeqCst);
                let result = read_volatile(cq);
                let sq_info = read_volatile(cq.add(2));
                q.head += 1;
                if q.head == self.depth { q.head = 0; q.phase = !q.phase; }
                write32(self.mmio, db+self.stride, q.head as u32);
                if last as u16 != cid || (sq_info >> 16) as u16 != qid {
                    self.failed = true; return Err("NVMe completion identity mismatch");
                }
                if (last >> 17) & 0x7ff != 0 { return Err("NVMe command failed"); }
                return Ok(result);
            }
            if read32(self.mmio, 0x1c) & 2 != 0 { break; }
            core::hint::spin_loop();
        }
        self.failed = true;
        Err("NVMe completion timeout or fatal status")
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
    unsafe fn write_run(&mut self,lba:u64,data:&[u8])->Result<()> {
        let nlb=run_nlb(data.len(),self.namespace.block_size as usize)?;
        for (i,byte) in data.iter().enumerate() {
            write_volatile((self.data.virt as *mut u8).add(i),*byte);
        }
        // submit orders the bounce buffer and SQ before ringing the doorbell.
        self.submit(1,command(1,self.namespace.nsid,self.data.phys,
            lba as u32,(lba>>32) as u32,nlb)).map(|_|())
    }
    unsafe fn flush_namespace(&mut self)->Result<()> {
        // NVM Flush has no PRP or transfer length. Completion is the
        // durability barrier for QFS ordered-data and journal publication.
        self.submit(1,command(0,self.namespace.nsid,0,0,0,0)).map(|_|())
    }
    unsafe fn quiesce(&mut self) {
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
        let regs = map_mmio(PhysAddr(bar.base), 4096, MmioFlags::DEVICE)
            .map_err(|_| "NVMe register mapping failed")?;
        cfg_write(pci, 4, (old_cmd & !4) | 2 | (1<<10));
        let cap = read32(regs.virt.0, 0) as u64 | ((read32(regs.virt.0, 4) as u64)<<32);
        let stride = 4usize << ((cap >> 32) & 15);
        let needed = 0x1000 + 3*stride + 4;
        if needed as u64 > len || (cap >> 37) & 1 == 0 || (cap >> 48) & 15 != 0 {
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
            data: Dma::new(hhdm)?, cid: 0, failed: false, pci,
            namespace: Namespace { nsid: 0, block_size: 0, block_count: 0 },
        };
        // Mask controller interrupts; all queues are polled.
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
            if c.data.u32(516) == 0 { return Err("NVMe no namespaces"); }
            // Active namespace list, rather than assuming NSID 1 exists.
            c.identify(0, 2)?;
            let nsid = c.data.u32(0);
            if nsid == 0 || nsid == u32::MAX { return Err("NVMe no active namespace"); }
            c.identify(nsid, 0)?;
            let format = (c.data.byte(26) & 15) as usize;
            c.namespace = geometry(nsid, c.data.u64(0), c.data.byte(25), c.data.byte(26),
                c.data.u32(128+format*4), c.data.byte(29))?;
            let qsize = ((depth as u32-1)<<16) | 1;
            // Create physically contiguous CQ first, then its SQ.
            c.submit(0, command(5, 0, c.io.cq.phys, qsize, 1, 0))?;
            c.submit(0, command(1, 0, c.io.sq.phys, qsize, (1<<16)|1, 0))?;
            c.read_one(0)?;
            Ok(c.namespace)
        })();
        match result {
            Ok(ns) => { *state = Some(c); Ok(ns) }
            Err(e) => { c.quiesce(); *state = Some(c); Err(e) }
        }
    }
}

pub fn namespace() -> Option<Namespace> {
    DEVICE.lock().as_ref().filter(|c| !c.failed).map(|c| c.namespace)
}

pub struct NvmeBlockDriver;
impl DeviceDriver for NvmeBlockDriver {
    fn kind(&self) -> DeviceKind { DeviceKind::BlockStorage }
    fn name(&self) -> &'static str { "nvme0n1" }
    fn security(&self) -> DeviceSecurity { DeviceSecurity::new(SecurityClass::Confidential, true) }
    fn as_block_storage(&self) -> Option<&dyn BlockStorageDevice> { Some(self) }
}
impl BlockStorageDevice for NvmeBlockDriver {
    fn sector_size(&self) -> usize { namespace().map(|n| n.block_size as usize).unwrap_or(512) }
    fn sector_count(&self) -> u64 { namespace().map(|n| n.block_count).unwrap_or(0) }
    fn read_sectors(&self, first: u64, buffer: &mut [u8]) -> core::result::Result<usize, DeviceError> {
        let mut state = DEVICE.lock();
        let c = state.as_mut().filter(|c| !c.failed).ok_or(DeviceError::NotFound)?;
        let size = c.namespace.block_size as usize;
        if buffer.is_empty() || buffer.len() % size != 0 { return Err(DeviceError::BufferTooSmall); }
        let count = (buffer.len()/size) as u64;
        if first.checked_add(count).map_or(true, |end| end > c.namespace.block_count) {
            return Err(DeviceError::Unsupported);
        }
        for (i, chunk) in buffer.chunks_mut(PAGE).enumerate() {
            unsafe {
                if c.read_run(first+(i*PAGE/size) as u64,chunk.len()).is_err() {
                    if c.failed { c.quiesce(); }
                    return Err(DeviceError::Unsupported);
                }
                for (offset, byte) in chunk.iter_mut().enumerate() { *byte = c.data.byte(offset); }
            }
        }
        Ok(buffer.len())
    }
    fn write_sectors(&self,first:u64,data:&[u8])->core::result::Result<usize,DeviceError> {
        // Do not enable hardware writes for ordinary read-only probe builds.
        if !cfg!(feature="qfs-root-nvme"){return Err(DeviceError::Unsupported);}
        let mut state=DEVICE.lock();
        let c=state.as_mut().filter(|c|!c.failed).ok_or(DeviceError::NotFound)?;
        let size=c.namespace.block_size as usize;
        if size==0 || data.is_empty() || data.len()%size!=0 {return Err(DeviceError::BufferTooSmall);}
        let count=(data.len()/size) as u64;
        if first.checked_add(count).is_none_or(|end|end>c.namespace.block_count){
            return Err(DeviceError::Unsupported);
        }
        for (i,chunk) in data.chunks(PAGE).enumerate(){
            unsafe {
                if c.write_run(first+(i*PAGE/size) as u64,chunk).is_err(){
                    // Quiesce after timeout or identity mismatch; the pinned
                    // DMA page must not be reused by an outstanding command.
                    if c.failed{c.quiesce();}
                    return Err(DeviceError::Unsupported);
                }
            }
        }
        Ok(data.len())
    }
    fn flush(&self)->core::result::Result<(),DeviceError>{
        if !cfg!(feature="qfs-root-nvme"){return Ok(());}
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
    fn discard(&self, _: u64, _: u64) -> core::result::Result<(), DeviceError> { Err(DeviceError::Unsupported) }
}

#[cfg(test)]
mod tests {
    use super::*;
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
