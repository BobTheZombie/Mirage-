//! Kernel bridge for the portable graphics service. Current native backend:
//! RAM objects, allocator-owned pinned staging pages, CPU transfers, and
//! pixel blits through the already validated boot framebuffer. No GPU BAR
//! mapping, bus-master changes, firmware upload, or device-address export.
extern crate alloc;
use self::alloc::vec::Vec;
use core::fmt::Write;
use mirage_gpu::runtime::{Backing, Command, Domain, Error, Graphics, MAX_COMMANDS, MAX_TRANSFER, PAGE_BYTES};
use crate::kernel::{memory, sync::SpinLock};
use crate::arch::x86_64::paging;
use mirage_platform::{PlatformDevice, PlatformRegistry};

const ENABLED: bool = cfg!(all(feature="hw-graphics",target_os="none",not(test),not(feature="emergency-boot")));
struct PinnedPage { phys: u64, virt: u64 }
impl Drop for PinnedPage {
    fn drop(&mut self) {
        // Never submitted to hardware: no outstanding DMA to retire.
        // Scrub before returning the frame to the general allocator.
        unsafe { core::ptr::write_bytes(self.virt as *mut u8, 0, PAGE_BYTES); }
        memory::deallocate_physical_frame(self.phys);
    }
}
struct Pinned { pages: Vec<PinnedPage> }
impl Pinned {
    fn new(bytes: usize) -> Result<Self, Error> {
        if !ENABLED || !memory::physical_allocator_initialized() { return Err(Error::Unavailable); }
        let mut pages = Vec::new();
        pages.try_reserve_exact(bytes / PAGE_BYTES).map_err(|_| Error::OutOfMemory)?;
        for _ in 0..bytes / PAGE_BYTES {
            let phys = memory::allocate_physical_frame().ok_or(Error::OutOfMemory)?;
            let Some(virt) = paging::verified_writable_hhdm_frame(phys) else {
                memory::deallocate_physical_frame(phys);
                return Err(Error::Unavailable);
            };
            // The physical allocator owns this aligned frame until Drop. Each
            // frame is individually verified; contiguity is never assumed.
            unsafe { core::ptr::write_bytes(virt as *mut u8, 0, PAGE_BYTES); }
            pages.push(PinnedPage { phys, virt });
        }
        Ok(Self { pages })
    }
    fn read(&self, mut offset: usize, mut out: &mut [u8]) {
        while !out.is_empty() {
            let at = offset % PAGE_BYTES;
            let n = (PAGE_BYTES - at).min(out.len());
            let page = &self.pages[offset / PAGE_BYTES];
            unsafe { core::ptr::copy_nonoverlapping((page.virt as *const u8).add(at), out.as_mut_ptr(), n); }
            offset += n; out = &mut out[n..];
        }
    }
    fn write(&mut self, mut offset: usize, mut data: &[u8]) {
        while !data.is_empty() {
            let at = offset % PAGE_BYTES;
            let n = (PAGE_BYTES - at).min(data.len());
            let page = &self.pages[offset / PAGE_BYTES];
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (page.virt as *mut u8).add(at), n); }
            offset += n; data = &data[n..];
        }
    }
}
enum Storage { System(Vec<u8>), Pinned(Pinned) }
impl Storage {
    fn new(bytes: usize, domain: Domain) -> Result<Self, Error> {
        match domain {
            Domain::System => Ok(Self::System(zeroed(bytes)?)),
            Domain::Pinned => Ok(Self::Pinned(Pinned::new(bytes)?)),
        }
    }
}
fn zeroed(bytes: usize) -> Result<Vec<u8>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(bytes).map_err(|_| Error::OutOfMemory)?;
    v.resize(bytes, 0);
    Ok(v)
}
impl Backing for Storage {
    fn len(&self) -> usize { match self { Self::System(v)=>v.len(), Self::Pinned(p)=>p.pages.len()*PAGE_BYTES } }
    fn read(&self, at: usize, out: &mut [u8]) {
        match self { Self::System(v)=>out.copy_from_slice(&v[at..at+out.len()]), Self::Pinned(p)=>p.read(at,out) }
    }
    fn write(&mut self, at: usize, bytes: &[u8]) {
        match self { Self::System(v)=>v[at..at+bytes.len()].copy_from_slice(bytes), Self::Pinned(p)=>p.write(at,bytes) }
    }
}
static OBJECTS: SpinLock<Graphics<Storage>> = SpinLock::new(Graphics::new());
static INVENTORY: SpinLock<[Option<PlatformDevice>; 8]> = SpinLock::new([None;8]);
static PRESENTS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static PRESENT_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
use core::sync::atomic::Ordering;

pub(crate) fn discover<const N:usize>(registry:&PlatformRegistry<N>) {
    if !ENABLED { return; }
    let mut inventory=INVENTORY.lock();
    *inventory=[None;8];
    registry.platform_iter_pci(|d| {
        if d.class_code==Some(3) {
            if let Some(slot)=inventory.iter_mut().find(|s|s.is_none()) { *slot=Some(d); }
        }
    });
}
pub(crate) fn release_owner(owner:u64) { if ENABLED { OBJECTS.lock().release_owner(owner); } }
pub(crate) fn reset() { if ENABLED { OBJECTS.lock().release_all();
    #[cfg(feature="hw-amdgpu")]
    renoir::reset();
} }

fn geometry()->[u64;4]{
    #[cfg(feature="hw-framebuffer")]
    if let Some((w,h,pitch))=crate::arch::x86_64::framebuffer_console::graphics_geometry(){
        return [w as u64,h as u64,pitch as u64,32];
    }
    [0;4]
}
fn present(owner:u64,handle:u64,offset:usize,xy:u64,wh:u64)->Result<u64,Error>{
    let (x,y)=((xy>>32) as usize,(xy as u32) as usize);
    let (w,h)=((wh>>32) as usize,(wh as u32) as usize);
    let [sw,sh,_,_]=geometry();
    if sw==0 || sh==0{return Err(Error::Unavailable);}
    if w==0 || h==0 || x.checked_add(w).is_none_or(|v|v>sw as usize)
        || y.checked_add(h).is_none_or(|v|v>sh as usize){return Err(Error::Invalid);}
    let len=w.checked_mul(h).and_then(|v|v.checked_mul(4)).ok_or(Error::Invalid)?;
    if len>MAX_TRANSFER{return Err(Error::Limit);}
    let pixels={
        let mut g=OBJECTS.lock();
        g.validate_range(owner,handle,offset,len)?;
        let mut pixels=zeroed(len)?;
        g.download(owner,handle,offset,&mut pixels)?;
        pixels
    };
    // No graphics object lock while entering the display/console backend.
    #[cfg(feature="hw-framebuffer")]
    if crate::arch::x86_64::framebuffer_console::graphics_blit(owner,x,y,w,h,&pixels) {
        PRESENTS.fetch_add(1,Ordering::Relaxed);
        PRESENT_BYTES.fetch_add(len as u64,Ordering::Relaxed);
        return Ok(0);
    }
    let _=pixels;
    Err(Error::Busy)
}
fn map_error(e:Error)->crate::kernel::KernelError{
    use crate::kernel::{KernelError as K,fs::VfsError as V};
    match e{
        Error::Invalid=>K::InvalidArgument,Error::Denied=>K::Filesystem(V::PermissionDenied),
        Error::NoObject=>K::Filesystem(V::InvalidHandle),Error::Limit=>K::Filesystem(V::NoSpace),
        Error::OutOfMemory=>K::AllocationFailed,Error::Unavailable=>K::Filesystem(V::Unsupported),
        Error::Busy=>K::Filesystem(V::Busy),
    }
}
/// Native service ABI. Syscall entry checks supervisor/root authority before
/// calling this bridge. The portable service checks ownership on every handle.
pub(crate) fn control(owner:u64,args:[u64;6])->crate::kernel::KernelResult<u64>{
    use crate::kernel::{KernelError as K,user_slice,user_slice_mut,user_slice_typed};
    if !ENABLED{return Err(map_error(Error::Unavailable));}
    let n=|i:usize|usize::try_from(args[i]).map_err(|_|K::InvalidArgument);
    let zero=|i:usize|args[i..].iter().all(|&v|v==0);
    match args[0]{
        #[cfg(feature="hw-amdgpu")]
        7..=11 => renoir::control(args),
        0 if zero(2)=>{
            let out=user_slice_mut(args[1],32)?;
            for (i,v) in geometry().into_iter().enumerate(){out[i*8..i*8+8].copy_from_slice(&v.to_le_bytes());}
            Ok(0)
        },
        1 if zero(3)=>OBJECTS.lock().create(owner,n(1)?,Domain::from_raw(args[2]).map_err(map_error)?,Storage::new).map_err(map_error),
        2 if zero(2)=>OBJECTS.lock().destroy(owner,args[1]).map(|_|0).map_err(map_error),
        3|4 if zero(5)=>{
            let len=n(4)?;
            if len==0||len>MAX_TRANSFER{return Err(K::InvalidArgument);}
            let mut g=OBJECTS.lock();
            g.validate_range(owner,args[1],n(2)?,len).map_err(map_error)?;
            if args[0]==3{
                g.upload(owner,args[1],n(2)?,user_slice(args[3],len)?).map_err(map_error)?;
            }else{
                g.download(owner,args[1],n(2)?,user_slice_mut(args[3],len)?).map_err(map_error)?;
            }
            Ok(len as u64)
        },
        5 if zero(3)=>{
            let count=n(2)?;
            if count==0||count>MAX_COMMANDS{return Err(K::InvalidArgument);}
            let raw=user_slice_typed::<[u64;8]>(args[1],count)?;
            // Private command snapshot, never parse mutable client memory
            // after validation. All MTSS executors are joined at this boundary.
            let mut commands=[Command::Fill{dst:0,offset:0,bytes:0,value:0};MAX_COMMANDS];
            for (i,record) in raw.iter().enumerate(){commands[i]=Command::decode(*record).map_err(map_error)?;}
            OBJECTS.lock().submit(owner,&commands[..count]).map_err(map_error)
        },
        6 if zero(5)=>present(owner,args[1],n(2)?,args[3],args[4]).map_err(map_error),
        _=>Err(K::InvalidArgument),
    }
}
pub(crate) fn diagnostics(out:&mut impl Write)->core::fmt::Result{
    let s=OBJECTS.lock().stats();
    let [w,h,pitch,bpp]=geometry();
    writeln!(out,"interface: mirage-graphics-v1\nfeature_enabled: {ENABLED}\nbackend: cpu-transfer\ndisplay: {}\nwidth: {w}\nheight: {h}\npitch: {pitch}\nbits_per_pixel: {bpp}",
        if w!=0{"firmware-framebuffer"}else{"unavailable"})?;
    writeln!(out,"objects: {}\nsystem_bytes: {}\npinned_dma_staging_bytes: {}\nallocations: {}\nreleases: {}\nsubmissions: {}\ncommands: {}\nfill_bytes: {}\ncpu_copy_bytes: {}\nuploaded_bytes: {}\ndownloaded_bytes: {}\ncompleted_fence: {}\npresents: {}\npresent_bytes: {}",
        s.objects,s.system_bytes,s.pinned_bytes,s.allocations,s.releases,s.submissions,s.commands,s.fill_bytes,s.copy_bytes,s.uploaded_bytes,s.downloaded_bytes,s.completed_fence,PRESENTS.load(Ordering::Relaxed),PRESENT_BYTES.load(Ordering::Relaxed))?;
    writeln!(out,"hardware_acceleration: disabled\ngpu_vm: unavailable\nphysical_dma_submissions: 0\nvram_allocated_bytes: 0\ncommand_submission: synchronous-validated-cpu\nPCI graphics inventory (unclaimed, BAR bases only):")?;
    #[cfg(feature="hw-amdgpu")]
    renoir::diagnostics(out)?;
    for d in INVENTORY.lock().iter().flatten(){
        writeln!(out,"device: {} {:?} vendor={:#06x} device={:#06x}",d.name,d.location,d.vendor_id.unwrap_or(0),d.device_id.unwrap_or(0))?;
        for b in d.bars.iter().flatten().filter(|b|b.is_present()){
            writeln!(out,"  bar{} base={:#x} mmio={} prefetchable={} width={}",b.index,b.base,b.is_mmio,b.prefetchable,if b.is_64bit{64}else{32})?;
        }
    }
    Ok(())
}

#[cfg(feature="hw-amdgpu")]
mod renoir;
