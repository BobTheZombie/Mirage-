//! Common DMA staging ownership. CPU physical addresses are NOT device
//! addresses. Explicit identity tests may submit owned frames only after
//! admission; callers must prove quiescence before drop or pin them forever.
//! Translated live domains still require IOTLB invalidation and retirement.
extern crate alloc;
use self::alloc::vec::Vec;
use core::{fmt::Write, sync::atomic::{AtomicU64, Ordering}};
use crate::arch::x86_64::paging;
use crate::kernel::{memory, KernelError, KernelResult, fs::VfsError, process::ProcessId};
use crate::subkernel::{CapabilityObject, CapabilityRight, SecurityKernel};
mod table;
mod amdvi;
const PAGE: usize = table::PAGE;
static ACTIVE: AtomicU64 = AtomicU64::new(0);
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static TESTS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error { Invalid, Unavailable, OutOfMemory }
pub(crate) struct Page { pub(crate) phys: u64, virt: u64 }
impl Drop for Page {
    fn drop(&mut self) {
        // Caller must prove device quiescence or retain the allocation.
        unsafe { core::ptr::write_bytes(self.virt as *mut u8, 0, PAGE); }
        memory::deallocate_physical_frame(self.phys);
        RELEASED.fetch_add(1, Ordering::Relaxed);
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}
pub(crate) struct Staging { pub(crate) pages: Vec<Page> }
impl Staging {
    pub(crate) fn new(bytes: usize) -> Result<Self, Error> {
        Self::new_limited(bytes, 52)
    }
    /// Reject frames outside the requested physical-address aperture; never
    /// mask or truncate an address. This is not a device DMA mask guarantee.
    pub(crate) fn new_limited(bytes: usize, address_bits: u8) -> Result<Self, Error> {
        if bytes == 0 || bytes % PAGE != 0 || !(12..=52).contains(&address_bits) { return Err(Error::Invalid); }
        if !cfg!(all(target_os="none", not(test), not(feature="emergency-boot"))) ||
            !memory::physical_allocator_initialized() { return Err(Error::Unavailable); }
        let mut pages = Vec::new();
        pages.try_reserve_exact(bytes / PAGE).map_err(|_| Error::OutOfMemory)?;
        for _ in 0..bytes / PAGE {
            let phys = memory::allocate_physical_frame().ok_or(Error::OutOfMemory)?;
            if !table::valid_frame(phys) || phys >= 1u64 << address_bits {
                memory::deallocate_physical_frame(phys);
                return Err(Error::Unavailable);
            }
            let Some(virt) = paging::verified_writable_hhdm_frame(phys) else {
                memory::deallocate_physical_frame(phys);
                return Err(Error::Unavailable);
            };
            unsafe { core::ptr::write_bytes(virt as *mut u8, 0, PAGE); }
            pages.push(Page { phys, virt });
            ALLOCATED.fetch_add(1, Ordering::Relaxed);
            ACTIVE.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Self { pages })
    }
    /// Acquire a single physical run for hardware tables/rings. The
    /// allocator claims all frames atomically before aliases are verified.
    fn new_contiguous(count:usize,alignment:usize,address_bits:u8)->Result<Self,Error>{
        if count==0||count>512||!alignment.is_power_of_two()||!(12..=52).contains(&address_bits){return Err(Error::Invalid);}
        if !cfg!(all(target_os="none",not(test),not(feature="emergency-boot")))||
            !memory::physical_allocator_initialized(){return Err(Error::Unavailable);}
        let mut pages=Vec::new();
        pages.try_reserve_exact(count).map_err(|_|Error::OutOfMemory)?;
        let base=memory::allocate_contiguous_physical_frames(count,alignment,1u64<<address_bits).ok_or(Error::OutOfMemory)?;
        for i in 0..count{
            let phys=base+i as u64*PAGE as u64;
            let virt=if table::valid_frame(phys){paging::verified_writable_hhdm_frame(phys)}else{None};
            let Some(virt)=virt else{
                for j in i..count {memory::deallocate_physical_frame(base+j as u64*PAGE as u64);}
                return Err(Error::Unavailable);
            };
            unsafe{core::ptr::write_bytes(virt as *mut u8,0,PAGE);}
            pages.push(Page{phys,virt});
            ALLOCATED.fetch_add(1,Ordering::Relaxed);
            ACTIVE.fetch_add(1,Ordering::Relaxed);
        }
        Ok(Self{pages})
    }
    fn authorize<const MAX:usize>(&self,security:&SecurityKernel<MAX>,owner:ProcessId)->KernelResult<()>{
        for page in &self.pages{
            let object=CapabilityObject::DmaRegion{base:page.phys,length:PAGE as u64};
            for right in [CapabilityRight::Read,CapabilityRight::Write,CapabilityRight::Control]{
                security.check_capability(owner,object,right).map_err(|_|denied())?;
            }
        }
        Ok(())
    }
    pub(crate) fn read(&self, mut offset: usize, mut out: &mut [u8]) {
        assert!(offset <= self.pages.len() * PAGE && out.len() <= self.pages.len() * PAGE - offset);
        while !out.is_empty() {
            let at = offset % PAGE;
            let n = (PAGE - at).min(out.len());
            let page = &self.pages[offset / PAGE];
            unsafe { core::ptr::copy_nonoverlapping((page.virt as *const u8).add(at), out.as_mut_ptr(), n); }
            offset += n; out = &mut out[n..];
        }
    }
    // Only for DMA-written buffers; never construct Rust references into
    // device-owned memory. The ownership protocol is enforced by the caller.
    pub(crate) fn volatile_u16(&self,offset:usize)->u16{
        assert!(offset%2==0&&offset+2<=self.pages.len()*PAGE);
        u16::from_le(unsafe{core::ptr::read_volatile((self.pages[offset/PAGE].virt+(offset%PAGE)as u64)as *const u16)})
    }
    pub(crate) fn volatile_u32(&self,offset:usize)->u32{
        assert!(offset%4==0&&offset+4<=self.pages.len()*PAGE);
        u32::from_le(unsafe{core::ptr::read_volatile((self.pages[offset/PAGE].virt+(offset%PAGE)as u64)as *const u32)})
    }
    pub(crate) fn volatile_read(&self,offset:usize,out:&mut[u8]){
        assert!(offset<=self.pages.len()*PAGE&&out.len()<=self.pages.len()*PAGE-offset);
        core::sync::atomic::fence(Ordering::Acquire);
        for (i,b) in out.iter_mut().enumerate(){
            let at=offset+i;
            *b=unsafe{core::ptr::read_volatile((self.pages[at/PAGE].virt+(at%PAGE)as u64)as *const u8)};
        }
    }
    pub(crate) fn write(&mut self, mut offset: usize, mut data: &[u8]) {
        assert!(offset <= self.pages.len() * PAGE && data.len() <= self.pages.len() * PAGE - offset);
        while !data.is_empty() {
            let at = offset % PAGE;
            let n = (PAGE - at).min(data.len());
            let page = &self.pages[offset / PAGE];
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (page.virt as *mut u8).add(at), n); }
            offset += n; data = &data[n..];
        }
    }
    fn entry(&self, page: usize, slot: usize) -> u64 {
        let mut bytes = [0; 8];
        self.read(page * PAGE + slot * 8, &mut bytes);
        u64::from_le_bytes(bytes)
    }
    fn set_entry(&mut self, page: usize, slot: usize, entry: u64) {
        self.write(page * PAGE + slot * 8, &entry.to_le_bytes());
    }
}
fn kernel_error(error: Error) -> KernelError {
    match error { Error::Invalid => KernelError::InvalidArgument, Error::Unavailable => KernelError::Filesystem(VfsError::Unsupported), Error::OutOfMemory => KernelError::AllocationFailed }
}
fn denied() -> KernelError { KernelError::Filesystem(VfsError::PermissionDenied) }
fn failed() -> KernelError { KernelError::Filesystem(VfsError::Unsupported) }
/// A bounded offline domain for one 2 MiB IOVA window. Owns its table
/// frames and borrows the backing pages, so mapped frames cannot be released
/// before the domain. No raw table-root or device-address export is provided.
/// A live backend must add requester ownership, flush and retirement first.
struct OfflineMapping<'a> {
    tables: Staging,
    data: &'a Staging,
    start: u64,
    count: usize,
}
impl<'a> OfflineMapping<'a> {
    fn new<const MAX: usize>(security: &SecurityKernel<MAX>, owner: ProcessId,
        data: &'a Staging, start: u64, directions: &[table::Direction]) -> KernelResult<Self> {
        let [a,b,c] = table::indices(start).ok_or(KernelError::InvalidArgument)?;
        let count = data.pages.len();
        // One leaf table, with at least one unmapped slot on either side.
        if count == 0 || count != directions.len() || c == 0 ||
            count > 511 - c { return Err(KernelError::InvalidArgument); }
        security.check_capability(owner, CapabilityObject::DmaRegion {base:0,length:u64::MAX},
            CapabilityRight::Control).map_err(|_| denied())?;
        let mut tables = Staging::new(3 * PAGE).map_err(kernel_error)?;
        for page in tables.pages.iter().chain(data.pages.iter()) {
            let object = CapabilityObject::DmaRegion { base: page.phys, length: PAGE as u64 };
            for right in [CapabilityRight::Read, CapabilityRight::Write, CapabilityRight::Control] {
                security.check_capability(owner, object, right).map_err(|_| denied())?;
            }
        }
        // Allocation, table creation, and all device-facing encodings are
        // checked against allocator-owned physical pages, never user pointers.
        for (i,page) in tables.pages.iter().chain(data.pages.iter()).enumerate() {
            if tables.pages.iter().chain(data.pages.iter()).take(i).any(|p|p.phys==page.phys) {
                return Err(failed());
            }
        }
        let second = tables.pages[1].phys;
        let third = tables.pages[2].phys;
        tables.set_entry(0, a, table::directory(second, 2).ok_or_else(failed)?);
        tables.set_entry(1, b, table::directory(third, 1).ok_or_else(failed)?);
        for (i,direction) in directions.iter().enumerate() {
            tables.set_entry(2, c+i, table::leaf(data.pages[i].phys,*direction).ok_or_else(failed)?);
        }
        let mapping=Self { tables, data, start, count };
        mapping.verify(directions)?;
        Ok(mapping)
    }
    fn verify(&self, directions: &[table::Direction]) -> KernelResult<()> {
        if directions.len()!=self.count { return Err(KernelError::InvalidArgument); }
        let [a,b,c] = table::indices(self.start).ok_or_else(failed)?;
        if table::resolve_directory(self.tables.entry(0,a),2)!=Some(self.tables.pages[1].phys) ||
            table::resolve_directory(self.tables.entry(1,b),1)!=Some(self.tables.pages[2].phys) { return Err(failed()); }
        for (i,direction) in directions.iter().enumerate() {
            if table::resolve_leaf(self.tables.entry(2,c+i),*direction)!=Some(self.data.pages[i].phys) {
                return Err(failed());
            }
        }
        for p in 0..3 {
            for slot in 0..512 {
                let mapped=match p {0=>slot==a,1=>slot==b,_=>(c..c+self.count).contains(&slot)};
                if (self.tables.entry(p,slot)!=0)!=mapped {return Err(failed());}
            }
        }
        Ok(())
    }
    fn unmap(mut self) -> KernelResult<()> {
        let [a,b,c]=table::indices(self.start).ok_or_else(failed)?;
        for slot in c..c+self.count {self.tables.set_entry(2,slot,0);}
        self.tables.set_entry(1,b,0);
        self.tables.set_entry(0,a,0);
        for p in 0..3 {
            for slot in 0..512 {if self.tables.entry(p,slot)!=0{return Err(failed());}}
        }
        Ok(())
    }
}
/// Validate real allocator-backed table pages with a software walker. Never
/// program an IOMMU register, DTE, command queue, PCI BME or PSP register.
pub(crate) fn self_test<const MAX: usize>(security: &SecurityKernel<MAX>, owner: ProcessId) -> KernelResult<u64> {
    // Require an explicit DMA control grant before allocating even test pages.
    security.check_capability(owner, CapabilityObject::DmaRegion { base: 0, length: u64::MAX }, CapabilityRight::Control).map_err(|_| denied())?;
    let data = Staging::new(3 * PAGE).map_err(kernel_error)?;
    let directions=[table::Direction::FromMemory,table::Direction::ToMemory,table::Direction::Bidirectional];
    let mapping=OfflineMapping::new(security,owner,&data,0x20_1000,&directions)?;
    mapping.unmap()?;
    drop(data);
    TESTS.fetch_add(1, Ordering::Relaxed);
    Ok(3)
}
pub(crate) fn diagnostics(out: &mut impl Write) -> core::fmt::Result {
    writeln!(out, "interface: mirage-dma-v1\npage_bytes: {}\nactive_staging_pages: {}\nallocated_staging_pages: {}\nreleased_staging_pages: {}\namdvi_offline_selftests_passed: {}\nlive_device_domains: 0\nlive_iommu_mappings: 0\npsp_system_memory_ring: pending-address-domain-validation",
        PAGE, ACTIVE.load(Ordering::Relaxed), ALLOCATED.load(Ordering::Relaxed),
        RELEASED.load(Ordering::Relaxed), TESTS.load(Ordering::Relaxed))?;
    amdvi::diagnostics(out)?;
    crate::arch::x86_64::dma_remap::diagnostics(out)
}

pub(crate) fn domain_test<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,registers:bool)->KernelResult<u64>{
    amdvi::gpu_test(security,owner,registers)
}
pub(crate) fn ax200_status(out:&mut impl Write)->core::fmt::Result{amdvi::wifi_status(out)}

pub(crate) fn ax200_test<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,blob:&[u8],mode:u8)->KernelResult<u64>{
    amdvi::wifi_test(security,owner,blob,mode)
}

pub(crate) fn ax200_control<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,mode:u8,selector:u64)->KernelResult<u64>{amdvi::wifi_control(security,owner,mode,selector)}

pub(crate) fn ax200_link_io<const MAX:usize>(security:&SecurityKernel<MAX>,owner:ProcessId,tx:Option<&[u8]>,rx:Option<&mut[u8]>)->KernelResult<u64>{
    amdvi::wifi_link_io(security,owner,tx,rx)
}
