//! Native PCM transport, deliberately distinct from physical HDA playback.
//! The bounded loopback is explicit opt-in; a hardware open never falls back
//! silently. PCI discovery does not claim devices or enable DMA.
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
}
impl Pcm {
    const fn new() -> Self {
        Self { owner: 0, head: 0, len: 0, bytes: [0; CAPACITY], written: 0, read: 0, backpressure: 0 }
    }
    fn open(&mut self, owner: u64) -> Result<(), VfsError> {
        if owner == 0 || self.owner != 0 { return Err(VfsError::Busy); }
        self.owner = owner; self.head = 0; self.len = 0; Ok(())
    }
    fn close(&mut self, owner: u64) {
        if owner != 0 && self.owner == owner {
            self.bytes.fill(0); self.head = 0; self.len = 0; self.owner = 0;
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
        let n = out.len().min(self.len);
        let first = n.min(CAPACITY - self.head);
        out[..first].copy_from_slice(&self.bytes[self.head..self.head+first]);
        out[first..n].copy_from_slice(&self.bytes[..n-first]);
        self.head = (self.head + n) % CAPACITY; self.len -= n;
        self.read = self.read.saturating_add(n as u64); Ok(n)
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
pub(crate) fn release_owner(owner: u64) { PCM.lock().close(owner); }
pub(crate) fn reset() {
    let mut pcm = PCM.lock();
    let owner = pcm.owner;
    pcm.close(owner);
}
pub(crate) fn control(owner: u64, a: [u64;6]) -> KernelResult<u64> {
    let err = KernelError::Filesystem;
    let zero = |n:usize| a[n..].iter().all(|v| *v == 0);
    match a[0] {
        // mode 0 is physical playback (unavailable until verified HDA); mode 1 is loopback.
        0 if a[1] <= 1 && a[2] == RATE && a[3] == 2 && a[4] == 16 && zero(5) => {
            if a[1] == 0 { return Err(err(VfsError::Unsupported)); }
            PCM.lock().open(owner).map_err(err)?; Ok(0)
        }
        1 | 2 if zero(3) && a[2] != 0 && a[2] <= MAX_IO as u64 && a[2] % FRAME as u64 == 0 => {
            let n = a[2] as usize;
            let mut pcm = PCM.lock();
            pcm.check(owner, n).map_err(err)?;
            if a[0] == 1 { pcm.write(owner, user_slice(a[1], n)?).map(|n| n as u64).map_err(err) }
            else { pcm.read(owner, user_slice_mut(a[1], n)?).map(|n| n as u64).map_err(err) }
        }
        3 if zero(1) => { release_owner(owner); Ok(0) }
        _ => Err(KernelError::InvalidArgument),
    }
}
pub(crate) fn diagnostics(out: &mut impl Write) -> core::fmt::Result {
    let pcm = PCM.lock();
    writeln!(out, "interface: mirage-pcm-v1\nhda_probe_enabled: {}\nformat: s16le stereo 48000Hz\nphysical_playback: unavailable\nbackend: explicit-software-loopback\nqueue_capacity: {CAPACITY}\nowner: {}\nqueued_bytes: {}\nwritten_bytes: {}\nread_bytes: {}\nbackpressure: {}\nPCI audio inventory (unclaimed):", cfg!(feature="hw-hda-probe"), pcm.owner, pcm.len, pcm.written, pcm.read, pcm.backpressure)?;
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
