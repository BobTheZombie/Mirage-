//! Explicit, root-only Renoir staging and gated PSP control operations.
//! Staging never changes GPU registers, display ownership, IOMMU or PSP state. CPU physical frames
//! are NOT assumed to be GPU-visible bus addresses.
use super::{Pinned,zeroed,INVENTORY,map_error};
use core::fmt::Write;
use core::sync::atomic::{AtomicU64,Ordering};
use crate::kernel::{KernelError as K,KernelResult,user_slice,sync::SpinLock,fs::VfsError as V};
use mirage_amdgpu::{firmware::{self,Blob},memory::{Gart,VmWindow,Domain,Extent,Vram},sdma,offload_packets::GpuRange};

static FIRMWARE:SpinLock<[Option<Blob>;8]>=SpinLock::new([const {None};8]);
static STAGING_TESTS:AtomicU64=AtomicU64::new(0);
fn supported()->bool{
    INVENTORY.lock().iter().flatten().any(|d|d.vendor_id==Some(0x1002)&&d.device_id==Some(0x1636))
}
fn invalid<T>(_:T)->K{K::InvalidArgument}
pub(super) fn control(args:[u64;6])->KernelResult<u64>{
    if !supported(){return Err(K::Filesystem(V::Unsupported));}
    match args[0] {
        // Firmware comes from local QFS via the native loader. The kernel
        // snapshots and validates it, never maps arbitrary client buffers.
        7 if args[4..].iter().all(|&x|x==0)=>{
            let id=usize::try_from(args[1]).map_err(invalid)?;
            let len=usize::try_from(args[3]).map_err(invalid)?;
            if id>=firmware::NAMES.len()||!(32..=firmware::MAX_BLOB).contains(&len){return Err(K::InvalidArgument);}
            let mut copy=zeroed(len).map_err(map_error)?;
            copy.copy_from_slice(user_slice(args[2],len)?);
            let blob=Blob::from_owned(copy).map_err(|e|match e{
                firmware::Error::NoMemory=>K::AllocationFailed,_=>K::InvalidArgument
            })?;
            FIRMWARE.lock()[id]=Some(blob);
            Ok(len as u64)
        },
        // Build actual allocator-owned page-table frames, verify encodings
        // and release all of them. No GPU access, not a fake DMA test.
        8 if args[1..].iter().all(|&v|v==0)=>staging_test(),
        9 if args[1..].iter().all(|&v|v==0)=>{
            let fw=FIRMWARE.lock();
            Ok(fw.iter().enumerate().fold(0,|mask,(i,f)|mask|if f.is_some(){1<<i}else{0}))
        },
        #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
        10 if args[1..].iter().all(|&v|v==0)=>crate::arch::x86_64::renoir_stage3::query().map(u64::from).map_err(|_|K::Filesystem(V::Unsupported)),
        #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
        11 if args[1..].iter().all(|&v|v==0)=>crate::arch::x86_64::renoir_stage3::ring_test().map_err(|_|K::Filesystem(V::Unsupported)),
        #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
        15 if args[1..].iter().all(|&v|v==0)=>{
            let payload={
                let fw=FIRMWARE.lock();
                let blob=fw[1].as_ref().ok_or(K::Filesystem(V::Unsupported))?;
                if blob.header.header_version.0!=1||blob.header.ip_version.0!=4||
                    blob.header.payload_bytes>1024*1024{return Err(K::InvalidArgument);}
                let mut payload=zeroed(blob.header.payload_bytes).map_err(map_error)?;
                payload.copy_from_slice(blob.payload());
                payload
            };
            crate::arch::x86_64::renoir_stage3::accelerate(&payload).map_err(|_|K::Filesystem(V::Unsupported))
        },
        #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
        16 if args[1..].iter().all(|&v|v==0)=>{
            Ok(crate::arch::x86_64::renoir_stage3::acceleration_stats().0 as u64)
        },
        _=>Err(K::InvalidArgument)
    }
}
fn staging_test()->KernelResult<u64>{
    const PAGE:usize=4096;
    let mut tables=Pinned::new(5*PAGE).map_err(super::dma_error).map_err(map_error)?;
    let data=Pinned::new(3*PAGE).map_err(super::dma_error).map_err(map_error)?;
    // CPU physical addresses for OFFLINE geometry validation only. No claim
    // of device DMA reachability, even when IOMMU happens to be disabled.
    let frames=core::array::from_fn(|i|tables.pages[i+1].phys);
    let mut g=Gart::new().map_err(invalid)?;
    let pages=[data.pages[0].phys,data.pages[1].phys,data.pages[2].phys];
    g.map(1,&pages,Domain::System,true).map_err(invalid)?;
    let va=0x20_0000;
    let mut vm=VmWindow::new(va,frames).map_err(invalid)?;
    vm.map(va+PAGE as u64,&pages,Domain::System,true).map_err(invalid)?;
    let mut serialized=zeroed(PAGE).map_err(map_error)?;
    for level in 0..5{
        let entries=if level==0{g.entries()}else{vm.table(level-1).ok_or(K::InvalidArgument)?};
        for (i,e) in entries.iter().enumerate(){serialized[8*i..8*i+8].copy_from_slice(&e.to_le_bytes());}
        tables.write(level*PAGE,&serialized);
        let mut readback=zeroed(PAGE).map_err(map_error)?;
        tables.read(level*PAGE,&mut readback);
        if readback!=serialized{return Err(K::InvalidArgument);}
    }
    vm.unmap(va+PAGE as u64,3).map_err(invalid)?;
    g.unmap(1,3).map_err(invalid)?;
    // Exercise reserved ranges using a synthetic aperture ONLY.
    let mut v=Vram::new(Extent{base:0,bytes:16*PAGE as u64},&[
        Extent{base:0,bytes:4*PAGE as u64}]).map_err(invalid)?;
    let extent=v.allocate(2*PAGE as u64,PAGE as u64).map_err(invalid)?;
    if extent.base!=4*PAGE as u64{return Err(K::InvalidArgument);}
    v.free(extent).map_err(invalid)?;
    let a=GpuRange::new(va+PAGE as u64,PAGE as u64).map_err(invalid)?;
    let b=GpuRange::new(va+2*PAGE as u64,PAGE as u64).map_err(invalid)?;
    let words=sdma::commands(a,0,b,0,PAGE as u64,va+3*PAGE as u64,1).map_err(invalid)?;
    if words[0]!=1||words[1]!=4095||words[7]!=5||words[11]!=6{return Err(K::InvalidArgument);}
    STAGING_TESTS.fetch_add(1,Ordering::Relaxed);
    Ok(5)
}
pub(super) fn reset(){*FIRMWARE.lock()=[const {None};8];STAGING_TESTS.store(0,Ordering::Relaxed);}
pub(super) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    let present=supported();
    writeln!(out,"amdgpu_renoir_detected: {present}\namdgpu_gmc: firmware-local-aperture\namdgpu_gart: offline-builder\namdgpu_gpuvm: offline-builder\namdgpu_ih: unbound\namdgpu_staging_tests: {}",STAGING_TESTS.load(Ordering::Relaxed))?;
    #[cfg(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot")))]
    crate::arch::x86_64::renoir_stage3::diagnostics(out)?;
    #[cfg(not(all(feature="hw-amdgpu-stage3",target_os="none",not(test),not(feature="emergency-boot"))))]
    writeln!(out,"amdgpu_stage3_probe: disabled")?;
    let fw=FIRMWARE.lock();
    writeln!(out,"amdgpu_firmware_staged: {}/{}",fw.iter().flatten().count(),firmware::NAMES.len())?;
    for (i,b) in fw.iter().enumerate(){
        if let Some(b)=b {
            let h=b.header;
            writeln!(out,"  {} bytes={} ip={}.{} header={}.{} version={:#x} payload={} crc={:08x}/{:08x}",
                firmware::NAMES[i],b.len(),h.ip_version.0,h.ip_version.1,h.header_version.0,h.header_version.1,h.version,h.payload_bytes,h.crc32,h.calculated_crc32)?;
        }
    }
    Ok(())
}

/// Device-facing port for an already initialized SDMA4 queue. The only
/// permitted transfers are between the two dedicated, disjoint staging
/// mappings whose non-aliasing was proved at bind time. This is deliberately
/// NOT constructed by PCI detection or the staging syscall.
#[allow(dead_code)]
struct DmaPort {
    ring:*mut u32, doorbell:*mut u64, fence:*const u32,
    source:GpuRange,destination:GpuRange,capacity:usize,
}
#[allow(dead_code)]
impl DmaPort {
    /// # Safety
    /// The supervisor must have exclusive SDMA ownership, a halted/zeroed
    /// queue configured with these coherent DMA pages, validated doorbell
    /// MMIO, verified VM and IOMMU translations for both non-overlapping
    /// allocations, ring and writeback, firmware authenticated/loaded, and
    /// IRQ ownership. All resources must outlive this port and device DMA.
    /// Publish requires SDMA's 64-bit byte-count doorbell mode. No binding
    /// from an unverified BAR base, firmware scanout, or CPU physical address.
    unsafe fn bind(ring:*mut u32,doorbell:*mut u64,fence:*const u32,
        source:GpuRange,destination:GpuRange,capacity:usize)->Option<Self>{
        if ring.is_null()||doorbell.is_null()||fence.is_null()||
            ring as usize%4!=0||doorbell as usize%8!=0||fence as usize%4!=0||
            source==destination||capacity<32||capacity>16384||!capacity.is_power_of_two(){return None;}
        Some(Self{ring,doorbell,fence,source,destination,capacity})
    }
}
impl sdma::Port for DmaPort{
    fn validate_copy(&self,s:GpuRange,_:u64,d:GpuRange,_:u64,_:u64)->bool{
        s==self.source&&d==self.destination
    }
    fn write_word(&mut self,i:usize,v:u32){
        assert!(i<self.capacity);
        unsafe{core::ptr::write_volatile(self.ring.add(i),v.to_le());}
    }
    fn publish(&mut self,bytes:u64)->Result<(),sdma::Error>{
        // Order coherent ring writes before MMIO doorbell (x86).
        core::sync::atomic::fence(Ordering::Release);
        unsafe{
            core::arch::asm!("sfence",options(nostack,preserves_flags));
            core::ptr::write_volatile(self.doorbell,bytes.to_le());
        }
        Ok(())
    }
    fn read_fence(&self)->u32{
        let value=unsafe{core::ptr::read_volatile(self.fence)};
        core::sync::atomic::fence(Ordering::Acquire);
        u32::from_le(value)
    }
}
