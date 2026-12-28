//! Portable graphics service mechanism. Clients name owned objects, not
//! physical addresses, GPU addresses or hardware packet streams. The current
//! executor is synchronous CPU transfer; a device backend must separately
//! implement GPU VM, DMA coherency and trusted command retirement.
use alloc::vec::Vec;

pub const PAGE_BYTES: usize = 4096;
pub const MAX_OBJECTS: usize = 64;
pub const MAX_OBJECT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_OWNER_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_TRANSFER: usize = 1024 * 1024;
pub const MAX_BATCH_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_COMMANDS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error { Invalid, Denied, NoObject, Limit, OutOfMemory, Unavailable, Busy }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Domain { System, Pinned }
impl Domain {
    pub fn from_raw(v: u64) -> Result<Self, Error> {
        match v { 0 => Ok(Self::System), 1 => Ok(Self::Pinned), _ => Err(Error::Invalid) }
    }
}

/// Trusted backend storage, always exclusively allocated for one object.
/// Calls are made only after complete range validation by Graphics.
pub trait Backing {
    fn len(&self) -> usize;
    fn read(&self, offset: usize, out: &mut [u8]);
    fn write(&mut self, offset: usize, bytes: &[u8]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Fill { dst: u64, offset: usize, bytes: usize, value: u8 },
    Copy { src: u64, dst: u64, src_offset: usize, dst_offset: usize, bytes: usize },
}
impl Command {
    // Stable eight-u64 wire record. All unused fields must be zero.
    // Fill: [1,dst,0,dst_offset,0,bytes,value,0]
    // Copy: [2,dst,src,dst_offset,src_offset,bytes,0,0]
    pub fn decode(v: [u64; 8]) -> Result<Self, Error> {
        let n = |i: usize| usize::try_from(v[i]).map_err(|_| Error::Invalid);
        match v[0] {
            1 if v[2] == 0 && v[4] == 0 && v[6] <= 255 && v[7] == 0 =>
                Ok(Self::Fill { dst: v[1], offset: n(3)?, bytes: n(5)?, value: v[6] as u8 }),
            2 if v[6] == 0 && v[7] == 0 =>
                Ok(Self::Copy { src: v[2], dst: v[1], src_offset: n(4)?, dst_offset: n(3)?, bytes: n(5)? }),
            _ => Err(Error::Invalid),
        }
    }
}
struct Object<B> {
    owner: u64,
    handle: u64,
    size: usize,
    charge: usize,
    domain: Domain,
    backing: B,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub objects: usize,
    pub system_bytes: usize,
    pub pinned_bytes: usize,
    pub allocations: u64,
    pub releases: u64,
    pub submissions: u64,
    pub commands: u64,
    pub fill_bytes: u64,
    pub copy_bytes: u64,
    pub uploaded_bytes: u64,
    pub downloaded_bytes: u64,
    pub completed_fence: u64,
}

pub struct Graphics<B: Backing> {
    objects: Vec<Object<B>>,
    next_handle: u64,
    stats: Stats,
}
impl<B: Backing> Graphics<B> {
    pub const fn new() -> Self {
        Self {
            objects: Vec::new(),
            next_handle: 1,
            stats: Stats {
                objects: 0, system_bytes: 0, pinned_bytes: 0, allocations: 0, releases: 0,
                submissions: 0, commands: 0, fill_bytes: 0, copy_bytes: 0,
                uploaded_bytes: 0, downloaded_bytes: 0, completed_fence: 0,
            },
        }
    }
    pub fn stats(&self) -> Stats { self.stats }
    pub fn create(&mut self, owner: u64, size: usize, domain: Domain,
                  allocate: impl FnOnce(usize, Domain) -> Result<B, Error>) -> Result<u64, Error> {
        if owner == 0 || size == 0 || size > MAX_OBJECT_BYTES { return Err(Error::Invalid); }
        let charge = (size + PAGE_BYTES - 1) / PAGE_BYTES * PAGE_BYTES;
        if self.objects.len() >= MAX_OBJECTS
            || self.stats.system_bytes + self.stats.pinned_bytes + charge > MAX_TOTAL_BYTES
            || self.objects.iter().filter(|o| o.owner == owner).map(|o| o.charge).sum::<usize>() + charge > MAX_OWNER_BYTES {
            return Err(Error::Limit);
        }
        let next = self.next_handle.checked_add(1).filter(|n| *n <= i64::MAX as u64).ok_or(Error::Limit)?;
        self.objects.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
        let backing = allocate(charge, domain)?;
        if backing.len() != charge { return Err(Error::Invalid); }
        let handle = self.next_handle;
        self.next_handle = next;
        self.objects.push(Object { owner, handle, size, charge, domain, backing });
        self.stats.objects += 1;
        match domain { Domain::System => self.stats.system_bytes += charge, Domain::Pinned => self.stats.pinned_bytes += charge }
        self.stats.allocations = self.stats.allocations.saturating_add(1);
        Ok(handle)
    }
    fn index(&self, owner: u64, handle: u64) -> Result<usize, Error> {
        let i = self.objects.iter().position(|o| o.handle == handle).ok_or(Error::NoObject)?;
        if self.objects[i].owner != owner { return Err(Error::Denied); }
        Ok(i)
    }
    fn range(&self, owner: u64, handle: u64, offset: usize, len: usize) -> Result<usize, Error> {
        let i = self.index(owner, handle)?;
        if len == 0 || offset.checked_add(len).is_none_or(|end| end > self.objects[i].size) {
            return Err(Error::Invalid);
        }
        Ok(i)
    }
    pub fn validate_range(&self, owner: u64, handle: u64, offset: usize, len: usize) -> Result<(), Error> {
        self.range(owner, handle, offset, len).map(|_| ())
    }
    fn remove(&mut self, i: usize) {
        let o = self.objects.swap_remove(i);
        match o.domain { Domain::System => self.stats.system_bytes -= o.charge, Domain::Pinned => self.stats.pinned_bytes -= o.charge }
        self.stats.objects -= 1;
        self.stats.releases = self.stats.releases.saturating_add(1);
        drop(o);
    }
    pub fn destroy(&mut self, owner: u64, handle: u64) -> Result<(), Error> {
        let i = self.index(owner, handle)?;
        self.remove(i);
        Ok(())
    }
    pub fn release_owner(&mut self, owner: u64) {
        let mut i = 0;
        while i < self.objects.len() {
            if self.objects[i].owner == owner { self.remove(i); } else { i += 1; }
        }
    }
    pub fn release_all(&mut self) {
        while !self.objects.is_empty() { self.remove(self.objects.len() - 1); }
    }
    pub fn upload(&mut self, owner: u64, handle: u64, offset: usize, data: &[u8]) -> Result<(), Error> {
        if data.len() > MAX_TRANSFER { return Err(Error::Limit); }
        let i = self.range(owner, handle, offset, data.len())?;
        self.objects[i].backing.write(offset, data);
        self.stats.uploaded_bytes = self.stats.uploaded_bytes.saturating_add(data.len() as u64);
        Ok(())
    }
    pub fn download(&mut self, owner: u64, handle: u64, offset: usize, data: &mut [u8]) -> Result<(), Error> {
        if data.len() > MAX_TRANSFER { return Err(Error::Limit); }
        let i = self.range(owner, handle, offset, data.len())?;
        self.objects[i].backing.read(offset, data);
        self.stats.downloaded_bytes = self.stats.downloaded_bytes.saturating_add(data.len() as u64);
        Ok(())
    }
    /// All validation precedes execution. No partial batch on malformed input.
    /// No raw hardware packet is accepted, and no async ownership is implied.
    pub fn submit(&mut self, owner: u64, commands: &[Command]) -> Result<u64, Error> {
        if commands.is_empty() || commands.len() > MAX_COMMANDS { return Err(Error::Invalid); }
        let fence = self.stats.completed_fence.checked_add(1).filter(|n| *n <= i64::MAX as u64).ok_or(Error::Limit)?;
        let mut total = 0usize;
        for c in commands {
            let bytes = match *c {
                Command::Fill { dst, offset, bytes, .. } => { self.range(owner, dst, offset, bytes)?; bytes }
                Command::Copy { src, dst, src_offset, dst_offset, bytes } => {
                    self.range(owner, src, src_offset, bytes)?;
                    self.range(owner, dst, dst_offset, bytes)?;
                    if src == dst && src_offset < dst_offset + bytes && dst_offset < src_offset + bytes {
                        return Err(Error::Invalid);
                    }
                    bytes
                },
            };
            total = total.checked_add(bytes).ok_or(Error::Limit)?;
            if total > MAX_BATCH_BYTES { return Err(Error::Limit); }
        }
        let mut scratch = [0u8; PAGE_BYTES];
        for c in commands {
            match *c {
                Command::Fill { dst, offset, bytes, value } => {
                    let i = self.index(owner, dst)?;
                    scratch.fill(value);
                    for at in (0..bytes).step_by(PAGE_BYTES) {
                        self.objects[i].backing.write(offset + at, &scratch[..(bytes - at).min(PAGE_BYTES)]);
                    }
                    self.stats.fill_bytes = self.stats.fill_bytes.saturating_add(bytes as u64);
                },
                Command::Copy { src, dst, src_offset, dst_offset, bytes } => {
                    let s = self.index(owner, src)?;
                    let d = self.index(owner, dst)?;
                    for at in (0..bytes).step_by(PAGE_BYTES) {
                        let n = (bytes - at).min(PAGE_BYTES);
                        self.objects[s].backing.read(src_offset + at, &mut scratch[..n]);
                        self.objects[d].backing.write(dst_offset + at, &scratch[..n]);
                    }
                    self.stats.copy_bytes = self.stats.copy_bytes.saturating_add(bytes as u64);
                },
            }
        }
        self.stats.commands = self.stats.commands.saturating_add(commands.len() as u64);
        self.stats.submissions = self.stats.submissions.saturating_add(1);
        self.stats.completed_fence = fence;
        Ok(fence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    struct Mem(Vec<u8>);
    impl Backing for Mem {
        fn len(&self) -> usize { self.0.len() }
        fn read(&self, i: usize, out: &mut [u8]) { out.copy_from_slice(&self.0[i..i+out.len()]); }
        fn write(&mut self, i: usize, data: &[u8]) { self.0[i..i+data.len()].copy_from_slice(data); }
    }
    fn allocate(n: usize, _: Domain) -> Result<Mem, Error> { Ok(Mem(vec![0;n])) }
    #[test] fn cross_page_copy_fill_and_fence() {
        let mut g = Graphics::new();
        let a = g.create(1, 9000, Domain::System, allocate).unwrap();
        let b = g.create(1, 9000, Domain::Pinned, allocate).unwrap();
        assert_eq!(g.submit(1, &[Command::Fill { dst:a, offset:3, bytes:8500, value:0xa7 },
            Command::Copy { src:a,dst:b,src_offset:3,dst_offset:19,bytes:8500 }]), Ok(1));
        let mut data = vec![0;8502]; g.download(1,b,18,&mut data).unwrap();
        assert_eq!(data[0],0); assert!(data[1..8501].iter().all(|v|*v==0xa7)); assert_eq!(data[8501],0);
        assert_eq!(g.stats().copy_bytes,8500); assert_eq!(g.stats().completed_fence,1);
    }
    #[test] fn rejected_batch_leaves_memory_and_fence_untouched() {
        let mut g = Graphics::new();
        let a = g.create(1, 6, Domain::System, allocate).unwrap();
        let b = g.create(2, 6, Domain::System, allocate).unwrap();
        assert_eq!(g.submit(1,&[Command::Fill{dst:a,offset:0,bytes:6,value:9},
            Command::Copy{src:a,dst:b,src_offset:0,dst_offset:0,bytes:6}]),Err(Error::Denied));
        let mut data=[1;6];g.download(1,a,0,&mut data).unwrap();
        assert_eq!(data,[0;6]);assert_eq!(g.stats().completed_fence,0);
        assert_eq!(g.upload(1,a,usize::MAX,&[1]),Err(Error::Invalid));
        assert_eq!(g.upload(1,a,5,&[1,2]),Err(Error::Invalid));
        assert_eq!(g.destroy(2,a),Err(Error::Denied));
    }
    #[test] fn release_stale_and_reallocated_objects() {
        let mut g=Graphics::new();
        let a=g.create(1,1,Domain::Pinned,allocate).unwrap();
        let b=g.create(2,1,Domain::System,allocate).unwrap();
        g.upload(1,a,0,&[99]).unwrap();g.release_owner(1);
        assert_eq!(g.stats().pinned_bytes,0);assert_eq!(g.stats().objects,1);
        assert_eq!(g.destroy(1,a),Err(Error::NoObject));
        let c=g.create(1,1,Domain::Pinned,allocate).unwrap();
        assert!(c>b);let mut data=[99];g.download(1,c,0,&mut data).unwrap();assert_eq!(data,[0]);
        g.release_all();assert_eq!(g.stats().objects,0);assert_eq!(g.stats().system_bytes,0);
    }
    #[test] fn limits_before_allocator_and_wire_rejection() {
        let mut g=Graphics::<Mem>::new();
        assert_eq!(g.create(1,MAX_OBJECT_BYTES+1,Domain::System,|_,_|panic!()),Err(Error::Invalid));
        for _ in 0..MAX_OBJECTS {g.create(1,1,Domain::System,allocate).unwrap();}
        assert_eq!(g.create(2,1,Domain::System,|_,_|panic!()),Err(Error::Limit));
        assert_eq!(Command::decode([1,1,0,0,0,1,256,0]),Err(Error::Invalid));
        assert_eq!(Command::decode([2,1,2,0,0,1,1,0]),Err(Error::Invalid));
    }
    #[test] fn rejects_overlap_and_excess_batch() {
        let mut g=Graphics::new();
        let a=g.create(1,MAX_BATCH_BYTES+1,Domain::System,allocate).unwrap();
        assert_eq!(g.submit(1,&[Command::Copy{src:a,dst:a,src_offset:0,dst_offset:1,bytes:4}]),Err(Error::Invalid));
        assert_eq!(g.submit(1,&[Command::Fill{dst:a,offset:0,bytes:MAX_BATCH_BYTES+1,value:0}]),Err(Error::Limit));
        assert_eq!(g.submit(1,&[]),Err(Error::Invalid));
    }
}
