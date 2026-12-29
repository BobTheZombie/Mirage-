//! Native PCM transport: explicit hardware or software loopback. Physical
//! output drains allocator-owned HDA DMA periods at BSP scheduler boundaries.
#[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
use crate::arch::x86_64::hda::playback;
#[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
use super::time::KERNEL_TIME;
use core::fmt::Write;
use mirage_platform::{PlatformDevice, PlatformRegistry};
use super::{fs::VfsError, sync::SpinLock, KernelError, KernelResult, user_slice, user_slice_mut};

const CAPACITY: usize = 16 * 1024;
const MAX_IO: usize = 4096;
const FRAME: usize = 4; // interleaved signed 16-bit little-endian stereo
const RATE: u64 = 48_000;
struct Pcm {
    owner: u64, head: usize, len: usize, bytes: [u8; CAPACITY],
    written: u64, read: u64, backpressure: u64,
    physical: bool, failed: bool, pending: usize, queued_since: Option<u64>,
}
impl Pcm {
    const fn new() -> Self {
        Self { owner: 0, head: 0, len: 0, bytes: [0; CAPACITY], written: 0, read: 0, backpressure: 0, physical:false, failed:false, pending:0, queued_since:None }
    }
    fn open(&mut self, owner: u64) -> Result<(), VfsError> {
        if owner == 0 || self.owner != 0 { return Err(VfsError::Busy); }
        self.owner = owner; self.head = 0; self.len = 0; self.physical=false; self.failed=false; self.pending=0; self.queued_since=None; Ok(())
    }
    fn close(&mut self, owner: u64) {
        if owner != 0 && self.owner == owner {
            self.bytes.fill(0); self.head = 0; self.len = 0; self.owner = 0; self.physical=false; self.pending=0; self.failed=false; self.queued_since=None;
        }
    }
    fn check(&self, owner: u64, n: usize) -> Result<(), VfsError> {
        if owner == 0 || owner != self.owner { return Err(VfsError::PermissionDenied); }
        if n == 0 || n > MAX_IO || n % FRAME != 0 { return Err(VfsError::InvalidArgument); }
        Ok(())
    }
    fn write(&mut self, owner: u64, data: &[u8]) -> Result<usize, VfsError> {
        self.check(owner, data.len())?;
        let n = data.len().min(CAPACITY - self.len);
        if n < data.len() { self.backpressure = self.backpressure.saturating_add(1); }
        let tail = (self.head + self.len) % CAPACITY;
        let first = n.min(CAPACITY - tail);
        self.bytes[tail..tail+first].copy_from_slice(&data[..first]);
        self.bytes[..n-first].copy_from_slice(&data[first..n]);
        self.len += n; self.written = self.written.saturating_add(n as u64); Ok(n)
    }
    fn read(&mut self, owner: u64, out: &mut [u8]) -> Result<usize, VfsError> {
        self.check(owner, out.len())?;
        Ok(self.take(out))
    }
    fn take(&mut self, out:&mut[u8])->usize {
        let n = out.len().min(self.len);
        let first = n.min(CAPACITY - self.head);
        out[..first].copy_from_slice(&self.bytes[self.head..self.head+first]);
        out[first..n].copy_from_slice(&self.bytes[..n-first]);
        self.head = (self.head + n) % CAPACITY; self.len -= n;
        self.read = self.read.saturating_add(n as u64); n
    }
}
static PCM: SpinLock<Pcm> = SpinLock::new(Pcm::new());
static INVENTORY: SpinLock<[Option<PlatformDevice>; 16]> = SpinLock::new([None;16]);
pub(crate) fn discover<const N: usize>(registry: &PlatformRegistry<N>) {
    let mut items = INVENTORY.lock();
    *items = [None;16];
    registry.platform_iter_pci(|d| {
        if d.class_code == Some(4) && matches!(d.subclass, Some(1 | 3)) {
            if let Some(slot) = items.iter_mut().find(|s| s.is_none()) { *slot = Some(d); }
        }
    });
}
fn close(pcm:&mut Pcm,owner:u64)->Result<(),VfsError>{
    if owner==0||pcm.owner!=owner{return Ok(());}
    #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
    let result=if pcm.physical{playback::close()}else{Ok(())};
    #[cfg(not(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot"))))]
    let result=Ok(());
    pcm.close(owner);
    result
}
pub(crate) fn release_owner(owner:u64){let _=close(&mut PCM.lock(),owner);}
pub(crate) fn reset(){let mut pcm=PCM.lock();let owner=pcm.owner;let _=close(&mut pcm,owner);}
#[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
fn now()->u64{KERNEL_TIME.now().as_nanos().min(u64::MAX as u128) as u64}
/// No interrupt-context calls; the BSP owns this lock at joined MTSS barriers.
#[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
fn service(pcm:&mut Pcm,at:u64,force:bool)->Result<(),VfsError>{
    if !pcm.physical{return Ok(());}
    if pcm.failed{return Err(VfsError::Io);}
    let start=pcm.len!=0&&(force||pcm.len==CAPACITY||
        pcm.queued_since.is_some_and(|t|at.saturating_sub(t)>=20_000_000));
    match playback::service(at,start,|out|pcm.take(out)){
        Ok(n)=>{pcm.pending=n;if pcm.len==0{pcm.queued_since=None;}Ok(())},
        Err(e)=>{pcm.failed=true;Err(e)}
    }
}
#[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
pub(crate) fn tick(at:u128){
    if let Some(mut pcm)=PCM.try_lock(){if pcm.physical&&!pcm.failed{let _=service(&mut pcm,at.min(u64::MAX as u128) as u64,false);}}
}
pub(crate) fn control(owner:u64,a:[u64;6])->KernelResult<u64>{
    let err=KernelError::Filesystem;
    let zero=|n:usize|a[n..].iter().all(|v|*v==0);
    match a[0]{
        0 if a[1]<=1&&a[2]==RATE&&a[3]==2&&a[4]==16&&zero(5)=>{
            let mut pcm=PCM.lock();
            pcm.open(owner).map_err(err)?;
            if a[1]==0{
                #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
                {
                    if let Err(e)=playback::open(){pcm.close(owner);return Err(err(e));}
                    pcm.physical=true;
                }
                #[cfg(not(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot"))))]
                {pcm.close(owner);return Err(err(VfsError::Unsupported));}
            }
            Ok(0)
        }
        1|2 if zero(3)&&a[2]!=0&&a[2]<=MAX_IO as u64&&a[2]%FRAME as u64==0=>{
            let n=a[2] as usize;
            let mut pcm=PCM.lock();pcm.check(owner,n).map_err(err)?;
            if pcm.failed{return Err(err(VfsError::Io));}
            if a[0]==2{
                if pcm.physical{return Err(err(VfsError::Unsupported));}
                return pcm.read(owner,user_slice_mut(a[1],n)?).map(|n|n as u64).map_err(err);
            }
            let data=user_slice(a[1],n)?;
            #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
            service(&mut pcm,now(),false).map_err(err)?;
            let n=pcm.write(owner,data).map_err(err)?;
            #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
            if pcm.physical {
                if n!=0&&pcm.queued_since.is_none(){pcm.queued_since=Some(now());}
                service(&mut pcm,now(),false).map_err(err)?;
            }
            Ok(n as u64)
        }
        3 if zero(1)=>{
            let mut pcm=PCM.lock();
            if pcm.owner!=owner||owner==0{return Err(err(VfsError::PermissionDenied));}
            close(&mut pcm,owner).map_err(err)?;Ok(0)
        }
        // Nonblocking drain: force short-buffer start and return actual
        // accepted but not yet link-retired bytes. Zero means drained.
        4 if zero(1)=>{
            let mut pcm=PCM.lock();
            if pcm.owner!=owner||owner==0{return Err(err(VfsError::PermissionDenied));}
            if !pcm.physical{return Err(err(VfsError::Unsupported));}
            #[cfg(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot")))]
            {service(&mut pcm,now(),true).map_err(err)?;Ok((pcm.len+pcm.pending) as u64)}
            #[cfg(not(all(feature="hw-hda-playback",target_os="none",not(test),not(feature="emergency-boot"))))]
            Err(err(VfsError::Unsupported))
        }
        _=>Err(KernelError::InvalidArgument),
    }
}
pub(crate) fn diagnostics(out: &mut impl Write) -> core::fmt::Result {
    let pcm = PCM.lock();
    writeln!(out, "interface: mirage-pcm-v1\nhda_probe_enabled: {}\nhda_playback_enabled: {}\nformat: s16le stereo 48000Hz\nphysical_playback: {}\nbackend: {}\nphysical_pending_bytes: {}\nphysical_fault: {}\nqueue_capacity: {CAPACITY}\nowner: {}\nqueued_bytes: {}\nwritten_bytes: {}\nread_bytes: {}\nbackpressure: {}\nPCI audio inventory (unclaimed):", cfg!(feature="hw-hda-probe"),cfg!(feature="hw-hda-playback"),if pcm.physical&&!pcm.failed{"route-open"}else{"not-open"},if pcm.physical{"native-hda"}else if pcm.owner!=0{"explicit-software-loopback"}else{"none"},pcm.pending,pcm.failed, pcm.owner, pcm.len, pcm.written, pcm.read, pcm.backpressure)?;
    drop(pcm);
    for d in INVENTORY.lock().iter().flatten() {
        writeln!(out, "device: {} {:?} vendor={:#06x} device={:#06x} subclass={:#04x}", d.name, d.location, d.vendor_id.unwrap_or(0), d.device_id.unwrap_or(0), d.subclass.unwrap_or(0))?;
        for b in d.bars.iter().flatten().filter(|b| b.is_present()) {
            writeln!(out,"  bar{} base={:#x} mmio={} width={}", b.index, b.base, b.is_mmio, if b.is_64bit {64} else {32})?;
        }
    }
    #[cfg(all(feature="hw-hda-probe", not(feature="emergency-boot"), target_os="none", not(test)))]
    crate::arch::x86_64::hda::diagnostics(out)?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn pcm_ownership_wrap_backpressure() {
        let mut p = Pcm::new();
        assert_eq!(p.open(1), Ok(()));
        assert_eq!(p.open(2), Err(VfsError::Busy));
        assert_eq!(p.write(2, &[0;4]), Err(VfsError::PermissionDenied));
        assert_eq!(p.write(1, &[0;3]), Err(VfsError::InvalidArgument));
        let data = [0x5a; MAX_IO];
        for _ in 0..4 { assert_eq!(p.write(1, &data), Ok(MAX_IO)); }
        assert_eq!(p.write(1, &data), Ok(0));
        let mut out = [0; MAX_IO];
        assert_eq!(p.read(1, &mut out[..4]), Ok(4));
        assert_eq!(p.write(1, &[1,2,3,4]), Ok(4));
        for _ in 0..4 { assert_eq!(p.read(1, &mut out), Ok(MAX_IO)); }
        assert_eq!(&out[MAX_IO-4..], &[1,2,3,4]);
        p.close(2); assert_eq!(p.owner, 1);
        p.close(1); assert_eq!(p.owner, 0);
        assert!(p.bytes.iter().all(|b| *b == 0));
    }
}
