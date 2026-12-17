//! Early kernel memory management.
//!
//! Mirage keeps the public `malloc`, `free`, and `mmap` APIs small, but the
//! backing store can now be promoted from the tiny static bootstrap heap to
//! page-backed virtual memory once x86_64 boot information has been ingested.

use core::{
    cmp,
    ptr::{self, NonNull},
};

#[cfg(all(not(test), not(feature = "qfs-std"), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};

use crate::arch::x86_64::{boot::BootInfo, paging};
use crate::kernel::process::ProcessId;
use crate::kernel::sync::SpinLock;

pub const PAGE_SIZE: usize = mirage_abi::syscall::MIRAGE_PAGE_SIZE;
pub const DEFAULT_HEAP_BYTES: usize = 128 * 1024;
// Reserve virtual address space only; physical pages are committed on demand.
// User mappings (including pthread stacks and TLS) also use this backing heap.
// 196 default 128 KiB worker stacks alone exceed the former 16 MiB reservation.
// Allow all of a 128 GiB machine to be backed without exhausting the
// virtual window first. Only the committed portion consumes RAM.
pub const EARLY_HEAP_BYTES: usize = 256 * 1024 * 1024 * 1024;
pub const TARGET_RAM_BYTES: u64 = 128 * 1024 * 1024 * 1024;
pub const MAX_ALLOCATION_RECORDS: usize = 8192;
pub const MAX_PHYSICAL_REGIONS: usize = 256;
pub const MAX_ADDRESS_SPACES: usize = 64;
// Initial growth quantum, not a fixed global limit.
const USER_MAPPING_GROWTH: usize = 256;
pub const EARLY_HEAP_BASE: usize = 0xffff_9000_0000_0000;
pub const KERNEL_PROCESS_ID: ProcessId = ProcessId::new(0);

pub const PROT_READ: u32 = 0x1;
pub const PROT_WRITE: u32 = 0x2;
pub const PROT_EXECUTE: u32 = 0x4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllocationKind {
    Heap,
    Mapping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryProtection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl MemoryProtection {
    pub const fn new(read: bool, write: bool, execute: bool) -> Self {
        Self {
            read,
            write,
            execute,
        }
    }

    pub const fn read_only() -> Self {
        Self::new(true, false, false)
    }

    pub const fn read_write() -> Self {
        Self::new(true, true, false)
    }

    pub const fn read_exec() -> Self {
        Self::new(true, false, true)
    }

    pub const fn from_bits(bits: u32) -> Self {
        Self::new(
            (bits & PROT_READ) != 0,
            (bits & PROT_WRITE) != 0,
            (bits & PROT_EXECUTE) != 0,
        )
    }

    pub const fn bits(&self) -> u32 {
        (self.read as u32 * PROT_READ)
            | (self.write as u32 * PROT_WRITE)
            | (self.execute as u32 * PROT_EXECUTE)
    }
}

pub mod frame_allocator;
pub mod heap;
pub mod rt_pool;

pub use frame_allocator::{
    MemoryError, PhysFrame, PhysicalFrameAllocator, PhysicalMemoryStats, PhysicalRegion,
    PhysicalRegionKind,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackingStore {
    Static,
    Virtual {
        base: usize,
        capacity: usize,
        committed: usize,
        frames: usize,
    },
    Disabled,
}

impl BackingStore {
    fn capacity<const HEAP_SIZE: usize>(self) -> usize {
        match self {
            BackingStore::Static => HEAP_SIZE,
            BackingStore::Virtual { capacity, .. } => capacity,
            BackingStore::Disabled => 0,
        }
    }

    fn base<const HEAP_SIZE: usize>(self, static_heap: *const u8) -> usize {
        match self {
            BackingStore::Static => static_heap as usize,
            BackingStore::Virtual { base, .. } => base,
            BackingStore::Disabled => 0,
        }
    }
}

const fn align_up_u64(address: u64) -> u64 {
    address.saturating_add((PAGE_SIZE as u64) - 1) & !((PAGE_SIZE as u64) - 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AllocationRecord {
    owner: ProcessId,
    offset: usize,
    size: usize,
    kind: AllocationKind,
    protection: MemoryProtection,
}

impl AllocationRecord {
    const fn new(
        owner: ProcessId,
        offset: usize,
        size: usize,
        kind: AllocationKind,
        protection: MemoryProtection,
    ) -> Self {
        Self {
            owner,
            offset,
            size,
            kind,
            protection,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FreeRegion {
    offset: usize,
    size: usize,
}

impl FreeRegion {
    const fn new(offset: usize, size: usize) -> Self {
        Self { offset, size }
    }

    fn end(&self) -> usize {
        self.offset + self.size
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationStats {
    pub allocated_bytes: usize,
    pub peak_allocated_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapStats {
    pub base: usize,
    pub end: usize,
    pub committed_bytes: usize,
    pub reserved_bytes: usize,
}

// Heap metadata cannot allocate from the heap it manages. Keep the early
// inline slots and grow the live kernel's tables from dedicated, permanently
// owned physical pages through the existing direct-map alias.
const HEAP_META_SLOTS:usize=64;
struct HeapMetaPage<T:Copy+'static>{
    next:Option<&'static mut HeapMetaPage<T>>,
    slots:[Option<T>;HEAP_META_SLOTS],
}
struct HeapSlots<T:Copy+'static,const N:usize>{
    inline:[Option<T>;N],
    head:Option<&'static mut HeapMetaPage<T>>,
    pages:usize,
}
impl<T:Copy+'static,const N:usize> HeapSlots<T,N>{
    const fn new()->Self{Self{inline:[None;N],head:None,pages:0}}
    fn len(&self)->usize{N+self.pages*HEAP_META_SLOTS}
    fn iter(&self)->impl Iterator<Item=&Option<T>>{
        self.inline.iter().chain(core::iter::successors(self.head.as_deref(),|&p|p.next.as_deref())
            .flat_map(|p|p.slots.iter()))
    }
    fn iter_mut(&mut self)->impl Iterator<Item=&mut Option<T>>{
        let mut next=self.head.as_deref_mut();
        self.inline.iter_mut().chain(core::iter::from_fn(move ||{
            let page=next.take()?;
            next=page.next.as_deref_mut();
            Some(page.slots.iter_mut())
        }).flatten())
    }
    fn grow(&mut self)->Option<()>{
        if core::mem::size_of::<HeapMetaPage<T>>()>PAGE_SIZE||
            core::mem::align_of::<HeapMetaPage<T>>()>PAGE_SIZE{return None;}
        #[cfg(all(target_os="none",not(test),not(feature="qfs-std")))]
        let page= {
            let frame=allocate_physical_frame()?;
            let address=paging::active_translator().virtual_for_physical(frame);
            // SAFETY: this frame is exclusively owned by this metadata table,
            // direct-mapped like the physical user page-table frames.
            unsafe{
                let p=address as *mut HeapMetaPage<T>;
                p.write(HeapMetaPage{next:None,slots:[None;HEAP_META_SLOTS]});
                &mut *p
            }
        };
        #[cfg(any(test,feature="qfs-std",not(target_os="none")))]
        let page=alloc::boxed::Box::leak(alloc::boxed::Box::new(
            HeapMetaPage{next:None,slots:[None;HEAP_META_SLOTS]}));
        // Append rather than prepend so record indexes stay stable.
        let mut tail=&mut self.head;
        while let Some(p)=tail{tail=&mut p.next;}
        *tail=Some(page);
        self.pages+=1;
        Some(())
    }
}
impl<T:Copy+'static,const N:usize> core::ops::Index<usize> for HeapSlots<T,N>{
    type Output=Option<T>;
    fn index(&self,i:usize)->&Self::Output{
        if i<N{return &self.inline[i];}
        let mut page=self.head.as_deref().expect("heap metadata page");
        let mut offset=i-N;
        while offset>=HEAP_META_SLOTS{
            page=page.next.as_deref().expect("heap metadata page");
            offset-=HEAP_META_SLOTS;
        }
        &page.slots[offset]
    }
}
impl<T:Copy+'static,const N:usize> core::ops::IndexMut<usize> for HeapSlots<T,N>{
    fn index_mut(&mut self,i:usize)->&mut Self::Output{
        if i<N{return &mut self.inline[i];}
        let mut page=self.head.as_deref_mut().expect("heap metadata page");
        let mut offset=i-N;
        while offset>=HEAP_META_SLOTS{
            page=page.next.as_deref_mut().expect("heap metadata page");
            offset-=HEAP_META_SLOTS;
        }
        &mut page.slots[offset]
    }
}
#[cfg(any(test,feature="qfs-std",not(target_os="none")))]
impl<T:Copy+'static,const N:usize> Drop for HeapSlots<T,N>{
    fn drop(&mut self){
        let mut next=self.head.take();
        while let Some(page)=next{
            next=page.next.take();
            // SAFETY: hosted growth allocated each page with Box::leak.
            unsafe{drop(alloc::boxed::Box::from_raw(page));}
        }
    }
}

pub struct MemoryManager<const HEAP_SIZE: usize, const MAX_AREAS: usize> {
    heap: [u8; HEAP_SIZE],
    bump_offset: usize,
    allocations: HeapSlots<AllocationRecord,MAX_AREAS>,
    free_regions: HeapSlots<FreeRegion,MAX_AREAS>,
    allocated_bytes: usize,
    peak_bytes: usize,
    backing: BackingStore,
}

impl<const HEAP_SIZE: usize, const MAX_AREAS: usize> MemoryManager<HEAP_SIZE, MAX_AREAS> {
    pub const fn new() -> Self {
        Self {
            heap: [0; HEAP_SIZE],
            bump_offset: 0,
            allocations: HeapSlots::new(),
            free_regions: HeapSlots::new(),
            allocated_bytes: 0,
            peak_bytes: 0,
            backing: BackingStore::Static,
        }
    }

    pub fn promote_to_virtual_heap(
        &mut self,
        base: usize,
        capacity: usize,
        committed: usize,
        frames: usize,
    ) {
        if self.allocated_bytes != 0
            || self.bump_offset != 0
            || capacity == 0
            || committed > capacity
        {
            return;
        }
        self.backing = BackingStore::Virtual {
            base,
            capacity,
            committed,
            frames,
        };
    }

    pub fn disable_static_heap(&mut self) {
        if matches!(self.backing, BackingStore::Static) {
            self.backing = BackingStore::Disabled;
        }
    }

    fn ensure_backing(
        &mut self,
        offset: usize,
        size: usize,
        protection: MemoryProtection,
    ) -> Option<()> {
        match self.backing {
            BackingStore::Static => Some(()),
            BackingStore::Disabled => None,
            BackingStore::Virtual {
                base,
                capacity,
                committed,
                frames: _,
            } => {
                let required = offset.checked_add(size)?;
                if required > capacity {
                    return None;
                }
                let target = self.align_up(required, PAGE_SIZE)?;
                let layout =
                    match heap::grow_committed(base, capacity, committed, target, protection){
                        Ok(layout)=>layout,
                        Err(error)=>{crate::kprintln!("[HEAP-FAIL] commit current={} target={} error={:?}",committed,target,error);return None;}
                    };
                self.backing = BackingStore::Virtual {
                    base,
                    capacity,
                    committed: layout.committed_bytes,
                    frames: layout.frame_count,
                };
                Some(())
            }
        }
    }

    pub fn malloc(&mut self, size: usize) -> Option<NonNull<u8>> {
        self.malloc_for(KERNEL_PROCESS_ID, size)
    }

    pub fn malloc_for(&mut self, owner: ProcessId, size: usize) -> Option<NonNull<u8>> {
        if size == 0 {
            return None;
        }

        let align = core::mem::size_of::<usize>();
        let actual_size = self.align_up(size, align)?;
        let offset = self.reserve(actual_size, align)?;
        if self
            .ensure_backing(offset, actual_size, MemoryProtection::read_write())
            .is_none()
        {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        let record = AllocationRecord::new(
            owner,
            offset,
            actual_size,
            AllocationKind::Heap,
            MemoryProtection::read_write(),
        );
        if self.record_allocation(record).is_none() {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        self.update_stats_on_alloc(actual_size);
        Some(self.ptr_for_offset(offset))
    }

    pub fn malloc_aligned(&mut self, size: usize, align: usize) -> Option<NonNull<u8>> {
        self.malloc_aligned_for(KERNEL_PROCESS_ID, size, align)
    }

    pub fn malloc_aligned_for(
        &mut self,
        owner: ProcessId,
        size: usize,
        align: usize,
    ) -> Option<NonNull<u8>> {
        if size == 0 || !Self::valid_alignment(align) {
            return None;
        }

        let actual_align = align.max(core::mem::size_of::<usize>());
        let actual_size = self.align_up(size, core::mem::size_of::<usize>())?;

        let offset = self.reserve(actual_size, actual_align)?;
        if self
            .ensure_backing(offset, actual_size, MemoryProtection::read_write())
            .is_none()
        {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        let record = AllocationRecord::new(
            owner,
            offset,
            actual_size,
            AllocationKind::Heap,
            MemoryProtection::read_write(),
        );
        if self.record_allocation(record).is_none() {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        self.update_stats_on_alloc(actual_size);
        Some(self.ptr_for_offset(offset))
    }

    pub fn realloc(&mut self, ptr: Option<NonNull<u8>>, new_size: usize) -> Option<NonNull<u8>> {
        self.realloc_for(KERNEL_PROCESS_ID, ptr, new_size)
    }

    pub fn realloc_for(
        &mut self,
        owner: ProcessId,
        ptr: Option<NonNull<u8>>,
        new_size: usize,
    ) -> Option<NonNull<u8>> {
        self.realloc_aligned_for(owner, ptr, new_size, core::mem::size_of::<usize>())
    }

    /// Preserve the original caller's layout alignment on a move. Grow into
    /// adjacent free space or the bump frontier without copying when possible.
    pub fn realloc_aligned_for(
        &mut self, owner: ProcessId, ptr: Option<NonNull<u8>>, new_size: usize, align: usize,
    ) -> Option<NonNull<u8>> {
        if !Self::valid_alignment(align) { return None; }
        match (ptr, new_size) {
            (None, 0) => None,
            (None, size) => self.malloc_aligned_for(owner, size, align),
            (Some(p), 0) => { self.free_for(owner, p); None }
            (Some(p), size) => {
                let offset = self.offset_for_ptr(p)?;
                let idx = self.find_allocation_index(owner, offset)?;
                let mut record = self.allocations[idx]?;
                if record.kind != AllocationKind::Heap { return None; }
                let aligned_new = self.align_up(size, core::mem::size_of::<usize>())?;

                if (p.as_ptr() as usize) & (align - 1) == 0 {
                    if aligned_new <= record.size {
                        let leftover = record.size - aligned_new;
                        if leftover != 0 {
                            self.insert_free_region(FreeRegion::new(record.offset + aligned_new, leftover));
                            self.update_stats_on_free(leftover);
                            HEAP_RECLAIM_PENDING.store(true,Ordering::Release);
                        }
                        record.size = aligned_new;
                        self.allocations[idx] = Some(record);
                        return Some(p);
                    }

                    let end = record.offset.checked_add(record.size)?;
                    let extra = aligned_new - record.size;
                    let adjacent = self.free_regions.iter().position(|slot|
                        slot.is_some_and(|r| r.offset == end && r.size >= extra));
                    let frontier = end == self.bump_offset
                        && end.checked_add(extra).is_some_and(|next| next <= self.capacity());
                    // Commit any newly needed backing before changing metadata.
                    if (adjacent.is_some() || frontier)
                        && self.ensure_backing(record.offset, aligned_new, record.protection).is_some()
                    {
                        if let Some(i) = adjacent {
                            let region = self.free_regions[i]?;
                            self.free_regions[i] = if region.size == extra { None }
                                else { Some(FreeRegion::new(end + extra, region.size - extra)) };
                        } else {
                            self.bump_offset = end + extra;
                        }
                        record.size = aligned_new;
                        self.allocations[idx] = Some(record);
                        self.update_stats_on_alloc(extra);
                        return Some(p);
                    }
                }

                let copy_len = cmp::min(record.size, size);
                let new_ptr = self.malloc_aligned_for(owner, size, align)?;
                unsafe { ptr::copy_nonoverlapping(p.as_ptr(), new_ptr.as_ptr(), copy_len); }
                self.free_for(owner, p);
                Some(new_ptr)
            }
        }
    }

    pub fn free(&mut self, ptr: NonNull<u8>) -> bool {
        self.free_for(KERNEL_PROCESS_ID, ptr)
    }

    pub fn free_for(&mut self, owner: ProcessId, ptr: NonNull<u8>) -> bool {
        self.release(owner, ptr, Some(AllocationKind::Heap), None)
    }

    pub fn mmap(&mut self, length: usize, protection: MemoryProtection) -> Option<MappedRegion> {
        self.mmap_for(KERNEL_PROCESS_ID, length, protection)
    }

    pub fn mmap_for(
        &mut self,
        owner: ProcessId,
        length: usize,
        protection: MemoryProtection,
    ) -> Option<MappedRegion> {
        if length == 0 {
            return None;
        }

        let align = PAGE_SIZE;
        let actual_size = self.align_up(length, PAGE_SIZE)?;
        let offset = self.reserve(actual_size, align)?;
        if self
            .ensure_backing(offset, actual_size, protection)
            .is_none()
        {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        let record = AllocationRecord::new(
            owner,
            offset,
            actual_size,
            AllocationKind::Mapping,
            protection,
        );
        if self.record_allocation(record).is_none() {
            self.insert_free_region(FreeRegion::new(offset, actual_size));
            return None;
        }
        self.update_stats_on_alloc(actual_size);
        let ptr = self.ptr_for_offset(offset);
        Some(MappedRegion {
            owner,
            ptr,
            length: actual_size,
            requested: length,
            protection,
            kind: AllocationKind::Mapping,
        })
    }

    pub fn munmap(&mut self, region: MappedRegion) -> bool {
        self.release(
            region.owner,
            region.ptr,
            Some(AllocationKind::Mapping),
            Some(region.length),
        )
    }

    pub fn munmap_ptr(&mut self, ptr: NonNull<u8>, length: usize) -> bool {
        self.munmap_ptr_for(KERNEL_PROCESS_ID, ptr, length)
    }

    pub fn munmap_ptr_for(&mut self, owner: ProcessId, ptr: NonNull<u8>, length: usize) -> bool {
        self.release(owner, ptr, Some(AllocationKind::Mapping), Some(length))
    }

    pub fn release_process(&mut self, owner: ProcessId) {
        HEAP_RECLAIM_PENDING.store(true,Ordering::Release);
        let mut idx = 0;
        while idx < self.allocations.len() {
            if let Some(record) = self.allocations[idx] {
                if record.owner == owner {
                    self.allocations[idx] = None;
                    self.insert_free_region(FreeRegion::new(record.offset, record.size));
                    self.update_stats_on_free(record.size);
                }
            }
            idx += 1;
        }
    }

    pub fn statistics(&self) -> AllocationStats {
        AllocationStats {
            allocated_bytes: self.allocated_bytes,
            peak_allocated_bytes: self.peak_bytes,
        }
    }

    pub fn heap_statistics(&self) -> HeapStats {
        let base = self.base_address();
        let reserved = self.capacity();
        let committed = match self.backing {
            BackingStore::Static => reserved,
            BackingStore::Virtual { committed, .. } => committed,
            BackingStore::Disabled => 0,
        };
        HeapStats {
            base,
            end: base.saturating_add(reserved),
            committed_bytes: committed,
            reserved_bytes: reserved,
        }
    }

    /// Only the free suffix can be decommitted; keep every live allocation.
    fn live_page_end(&self)->usize{
        let end=self.allocations.iter().flatten().map(|r|r.offset+r.size).max().unwrap_or(0);
        end.saturating_add(PAGE_SIZE-1)&!(PAGE_SIZE-1)
    }

    fn trim_free_metadata(&mut self,target:usize){
        self.bump_offset=self.bump_offset.min(target);
        for slot in self.free_regions.iter_mut(){
            if let Some(r)=slot.as_mut(){
                if r.offset>=target{*slot=None;}
                else if r.end()>target{r.size=target-r.offset;}
            }
        }
    }

    fn base_address(&self) -> usize {
        self.backing.base::<HEAP_SIZE>(self.heap.as_ptr())
    }

    fn capacity(&self) -> usize {
        self.backing.capacity::<HEAP_SIZE>()
    }

    fn ptr_for_offset(&mut self, offset: usize) -> NonNull<u8> {
        unsafe { NonNull::new_unchecked((self.base_address() + offset) as *mut u8) }
    }

    fn offset_for_ptr(&self, ptr: NonNull<u8>) -> Option<usize> {
        let base = self.base_address();
        let addr = ptr.as_ptr() as usize;
        if addr < base || addr >= base.saturating_add(self.capacity()) {
            return None;
        }
        Some(addr - base)
    }

    fn reserve(&mut self, size: usize, align: usize) -> Option<usize> {
        if matches!(self.backing,BackingStore::Virtual{..}){
            if self.allocations.iter().all(Option::is_some){
                self.allocations.grow()?;
            }
            // A collection of disjoint live extents has at most live+1 free
            // intervals; leave extra slots for transient alignment splits.
            while self.free_regions.len()<self.allocations.len().checked_add(2)?{
                self.free_regions.grow()?;
            }
        }
        if let Some(offset) = self.reserve_from_free_list(size, align) {
            return Some(offset);
        }

        let old_bump = self.bump_offset;
        let aligned_offset = self.aligned_heap_offset(old_bump, align)?;
        let end = aligned_offset.checked_add(size)?;
        if end > self.capacity() {
            return None;
        }
        self.bump_offset = end;
        // Retain alignment gaps for later small allocations.
        if aligned_offset > old_bump {
            self.insert_free_region(FreeRegion::new(old_bump, aligned_offset-old_bump));
        }
        Some(aligned_offset)
    }

    fn reserve_from_free_list(&mut self, size: usize, align: usize) -> Option<usize> {
        let mut idx = 0;
        while idx < self.free_regions.len() {
            if let Some(region) = self.free_regions[idx] {
                let aligned_start = self.aligned_heap_offset(region.offset, align)?;
                let end = aligned_start.checked_add(size)?;
                if end <= region.end() {
                    self.free_regions[idx] = None;
                    if aligned_start > region.offset {
                        let before = FreeRegion::new(region.offset, aligned_start - region.offset);
                        self.insert_free_region(before);
                    }
                    if end < region.end() {
                        let after = FreeRegion::new(end, region.end() - end);
                        self.insert_free_region(after);
                    }
                    return Some(aligned_start);
                }
            }
            idx += 1;
        }
        None
    }

    fn record_allocation(&mut self, record: AllocationRecord) -> Option<()> {
        let slot=self.allocations.iter_mut().find(|s|s.is_none())?;
        *slot=Some(record);
        Some(())
    }

    fn release(
        &mut self,
        owner: ProcessId,
        ptr: NonNull<u8>,
        expected_kind: Option<AllocationKind>,
        minimum_length: Option<usize>,
    ) -> bool {
        let Some(offset) = self.offset_for_ptr(ptr) else {
            return false;
        };
        if let Some(record) = self.remove_allocation(owner, offset, expected_kind, minimum_length) {
            self.insert_free_region(FreeRegion::new(record.offset, record.size));
            self.update_stats_on_free(record.size);
            HEAP_RECLAIM_PENDING.store(true,Ordering::Release);
            true
        } else {
            false
        }
    }

    fn find_allocation_index(&self, owner: ProcessId, offset: usize) -> Option<usize> {
        let mut idx = 0;
        while idx < self.allocations.len() {
            if let Some(record) = self.allocations[idx] {
                if record.owner == owner && record.offset == offset {
                    return Some(idx);
                }
            }
            idx += 1;
        }
        None
    }

    fn remove_allocation(
        &mut self,
        owner: ProcessId,
        offset: usize,
        expected_kind: Option<AllocationKind>,
        minimum_length: Option<usize>,
    ) -> Option<AllocationRecord> {
        let mut idx = 0;
        while idx < self.allocations.len() {
            if let Some(record) = self.allocations[idx] {
                if record.owner == owner && record.offset == offset {
                    if let Some(kind) = expected_kind {
                        if record.kind != kind {
                            return None;
                        }
                    }
                    if let Some(length) = minimum_length {
                        if record.size < length {
                            return None;
                        }
                    }
                    self.allocations[idx] = None;
                    return Some(record);
                }
            }
            idx += 1;
        }
        None
    }

    fn insert_free_region(&mut self, region: FreeRegion) {
        if region.size == 0 {
            return;
        }

        let mut merged = region;
        let mut idx = 0;
        while idx < self.free_regions.len() {
            if let Some(existing) = self.free_regions[idx] {
                if existing.end() == merged.offset || merged.end() == existing.offset {
                    let start = existing.offset.min(merged.offset);
                    let end = existing.end().max(merged.end());
                    merged = FreeRegion::new(start, end-start);
                    self.free_regions[idx] = None;
                    // A merge may expose a neighbour in an earlier slot.
                    idx = 0;
                    continue;
                }
            }
            idx += 1;
        }

        if let Some(slot)=self.free_regions.iter_mut().find(|s|s.is_none()){
            *slot=Some(merged);
            return;
        }
        // Virtual heaps pre-reserve enough metadata before carving space.
        // Never silently discard a free physical range in the live kernel.
        assert!(!matches!(self.backing,BackingStore::Virtual{..}),"heap free metadata invariant");
    }

    fn aligned_heap_offset(&self, minimum_offset: usize, align: usize) -> Option<usize> {
        if !Self::valid_alignment(align) {
            return None;
        }

        let base_remainder = self.base_address() % align;
        let offset_remainder = minimum_offset % align;
        let current_remainder = if offset_remainder == 0 {
            base_remainder
        } else if base_remainder >= align - offset_remainder {
            base_remainder - (align - offset_remainder)
        } else {
            base_remainder + offset_remainder
        };
        let padding = (align - current_remainder) % align;
        minimum_offset.checked_add(padding)
    }

    fn align_up(&self, value: usize, align: usize) -> Option<usize> {
        if !Self::valid_alignment(align) {
            return None;
        }

        let mask = align - 1;
        value.checked_add(mask).map(|aligned| aligned & !mask)
    }

    const fn valid_alignment(align: usize) -> bool {
        align != 0 && align.is_power_of_two()
    }

    fn update_stats_on_alloc(&mut self, size: usize) {
        self.allocated_bytes = self.allocated_bytes.saturating_add(size);
        if self.allocated_bytes > self.peak_bytes {
            self.peak_bytes = self.allocated_bytes;
        }
    }

    fn update_stats_on_free(&mut self, size: usize) {
        self.allocated_bytes = self.allocated_bytes.saturating_sub(size);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MappedRegion {
    pub owner: ProcessId,
    pub ptr: NonNull<u8>,
    pub length: usize,
    pub requested: usize,
    pub protection: MemoryProtection,
    pub kind: AllocationKind,
}

impl MappedRegion {
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr.as_ptr()
    }
}

type KernelMemory = MemoryManager<DEFAULT_HEAP_BYTES, MAX_ALLOCATION_RECORDS>;

static MEMORY_MANAGER: SpinLock<KernelMemory> = SpinLock::new(MemoryManager::new());
static PHYSICAL_ALLOCATOR: SpinLock<PhysicalFrameAllocator<MAX_PHYSICAL_REGIONS>> =
    SpinLock::new(PhysicalFrameAllocator::new());

// Small, exact-size magazines for Rust GlobalAlloc only. Retained blocks
// keep their normal kernel-owned allocation records; raw malloc/free and
// user mappings never enter these magazines.
#[cfg(all(not(test), not(feature="qfs-std"), target_os="none", feature="hw-mtss-local-window"))]
mod cpu_alloc_cache {
    use super::*;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use crate::kernel::{cpu::MAX_CORES, sync::IrqTicketLock};

    const CLASSES:[usize;5]=[16,32,64,128,256];
    const SLOTS:usize=4;
    #[repr(align(64))]
    struct Magazine {
        entries: IrqTicketLock<[[usize; SLOTS]; 5]>,
    }
    impl Magazine {
        const fn new()->Self { Self { entries:IrqTicketLock::new([[0;SLOTS];5]) } }
    }
    static MAGAZINES:[Magazine;MAX_CORES]=[const { Magazine::new() };MAX_CORES];
    static ENABLED:AtomicBool=AtomicBool::new(false);
    static HITS:AtomicU64=AtomicU64::new(0);
    static MISSES:AtomicU64=AtomicU64::new(0);
    static RETAINED:AtomicU64=AtomicU64::new(0);
    static BYPASS:AtomicU64=AtomicU64::new(0);

    pub(super) fn enable(){ ENABLED.store(true,Ordering::Release); }
    fn class(layout:Layout)->Option<usize>{
        if layout.align()>16 {return None;}
        CLASSES.iter().position(|&size|size==layout.size())
    }
    fn local(layout:Layout)->Option<(&'static Magazine,usize)>{
        if !ENABLED.load(Ordering::Acquire){return None;}
        let class=class(layout)?;
        let cpu=crate::arch::x86_64::diagnostic_current_cpu()?;
        Some((MAGAZINES.get(cpu)?,class))
    }
    pub(super) fn allocate(layout:Layout)->Option<*mut u8>{
        let (mag,class)=local(layout)?;
        if let Some(mut slots)=mag.entries.try_lock(){
            if let Some(entry)=slots[class].iter_mut().find(|entry|**entry!=0){
                let address=core::mem::replace(entry,0);
                RETAINED.fetch_sub(CLASSES[class] as u64,Ordering::Relaxed);
                HITS.fetch_add(1,Ordering::Relaxed);
                return Some(address as *mut u8);
            }
        }
        MISSES.fetch_add(1,Ordering::Relaxed);
        // No magazine lock may be held while entering the global heap.
        Some(malloc_aligned(layout.size(),16).map(NonNull::as_ptr).unwrap_or(ptr::null_mut()))
    }
    pub(super) fn retain(p:NonNull<u8>,layout:Layout)->bool{
        if (p.as_ptr() as usize)&15!=0 {return false;}
        let Some((mag,class))=local(layout) else{return false;};
        if let Some(mut slots)=mag.entries.try_lock(){
            if let Some(entry)=slots[class].iter_mut().find(|entry|**entry==0){
                *entry=p.as_ptr() as usize;
                RETAINED.fetch_add(CLASSES[class] as u64,Ordering::Relaxed);
                return true;
            }
        }
        BYPASS.fetch_add(1,Ordering::Relaxed);
        false
    }
    pub(super) fn stats()->(bool,u64,u64,u64,u64){
        (ENABLED.load(Ordering::Acquire),HITS.load(Ordering::Relaxed),MISSES.load(Ordering::Relaxed),
         RETAINED.load(Ordering::Relaxed),BYPASS.load(Ordering::Relaxed))
    }
}

pub(crate) fn cpu_alloc_cache_stats()->(bool,u64,u64,u64,u64){
    #[cfg(all(not(test), not(feature="qfs-std"), target_os="none", feature="hw-mtss-local-window"))]
    {cpu_alloc_cache::stats()}
    #[cfg(not(all(not(test), not(feature="qfs-std"), target_os="none", feature="hw-mtss-local-window")))]
    { (false,0,0,0,0) }
}

/// Kernel-global allocator for Rust `alloc` types used by the boot skeleton.
///
/// This intentionally delegates to the existing Mirage heap path. Before boot
/// memory is ingested it uses the small static bootstrap heap; after
/// `initialize_from_boot_info` promotes the manager, allocations come from the
/// page-backed early virtual heap. This is a skeleton allocator, not a claim of
/// production-grade memory management.
#[cfg(all(not(test), not(feature = "qfs-std"), target_os = "none"))]
pub struct KernelGlobalAllocator;

#[cfg(all(not(test), not(feature = "qfs-std"), target_os = "none"))]
unsafe impl GlobalAlloc for KernelGlobalAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return NonNull::<u8>::dangling().as_ptr();
        }

        #[cfg(feature="hw-mtss-local-window")]
        if let Some(p)=cpu_alloc_cache::allocate(layout){return p;}
        malloc_aligned(layout.size(), layout.align())
            .map(NonNull::as_ptr)
            .unwrap_or(ptr::null_mut())
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(ptr) = NonNull::new(ptr) {
            #[cfg(feature="hw-mtss-local-window")]
            if cpu_alloc_cache::retain(ptr,layout){return;}
            let _=layout;
            let _ = free(ptr);
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 { return self.alloc(layout); }
        let p=self.alloc(layout);
        if !p.is_null(){ptr::write_bytes(p,0,layout.size());}
        p
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return ptr::null_mut();
        };
        let Some(ptr) = NonNull::new(ptr) else { return self.alloc(new_layout); };
        MEMORY_MANAGER.lock()
            .realloc_aligned_for(KERNEL_PROCESS_ID, Some(ptr), new_size, layout.align())
            .map(NonNull::as_ptr)
            .unwrap_or(ptr::null_mut())
    }
}

#[cfg(all(not(test), not(feature = "qfs-std"), target_os = "none"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: KernelGlobalAllocator = KernelGlobalAllocator;

#[cfg(all(not(test), not(feature = "qfs-std"), target_os = "none"))]
#[alloc_error_handler]
fn alloc_error(_layout: Layout) -> ! {
    loop {
        crate::arch::x86_64::cpu_relax();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddressSpace {
    pub owner: ProcessId,
    pub root: u64,
    pub references: usize,
    dynamic_hint: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UserMappingRecord {
    owner: ProcessId,
    root: u64,
    user_start: u64,
    kernel_start: usize,
    length: usize,
    protection: MemoryProtection,
    dynamic: bool,
    cow: bool,
}

impl UserMappingRecord {
    fn contains(self, root: u64, address: u64, len: usize, write: bool) -> bool {
        if self.root != root || (write && !self.protection.write) {
            return false;
        }
        let end = match address.checked_add(len as u64) {
            Some(end) => end,
            None => return false,
        };
        address >= self.user_start && end <= self.user_start.saturating_add(self.length as u64)
    }
}

extern crate alloc;
use self::alloc::vec::Vec;

struct AddressSpaceTable {
    spaces: [Option<AddressSpace>; MAX_ADDRESS_SPACES],
    mappings: Vec<Option<UserMappingRecord>>,
}

impl AddressSpaceTable {
    const fn new() -> Self {
        Self {
            spaces: [None; MAX_ADDRESS_SPACES],
            mappings: Vec::new(),
        }
    }

    // Fallible growth via the kernel allocator; the address-space lock is
    // always acquired before the heap lock. Never allocate while holding
    // the heap manager itself.
    fn reserve_mapping_slots(&mut self, count:usize)->Option<()>{
        let free=self.mappings.iter().filter(|m|m.is_none()).count();
        let missing=count.saturating_sub(free);
        if missing!=0{
            let grow=missing.max(USER_MAPPING_GROWTH);
            self.mappings.try_reserve_exact(grow).ok()?;
            self.mappings.resize(self.mappings.len()+grow,None);
        }
        Some(())
    }

    fn free_mapping_slot(&mut self)->Option<usize>{
        self.reserve_mapping_slots(1)?;
        self.mappings.iter().position(Option::is_none)
    }
}

static ADDRESS_SPACES: SpinLock<AddressSpaceTable> = SpinLock::new(AddressSpaceTable::new());
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};
static HEAP_RECLAIM_PENDING:AtomicBool=AtomicBool::new(false);
static HEAP_RECLAIMED:AtomicU64=AtomicU64::new(0);
static HEAP_RECLAIM_PASSES:AtomicU64=AtomicU64::new(0);
static COW_FORKS:AtomicU64=AtomicU64::new(0);
static COW_SHARED_BYTES:AtomicU64=AtomicU64::new(0);
static COW_COPIES:AtomicU64=AtomicU64::new(0);
static COW_COPY_BYTES:AtomicU64=AtomicU64::new(0);
static COW_PROMOTIONS:AtomicU64=AtomicU64::new(0);

pub fn cow_stats()->(u64,u64,u64,u64,u64){
    (COW_FORKS.load(Ordering::Relaxed),COW_SHARED_BYTES.load(Ordering::Relaxed),
     COW_COPIES.load(Ordering::Relaxed),COW_COPY_BYTES.load(Ordering::Relaxed),COW_PROMOTIONS.load(Ordering::Relaxed))
}

fn readonly(mut p:MemoryProtection)->MemoryProtection{p.write=false;p}

/// The mapping table owns the backing allocation collectively. Its heap
/// owner is the kernel, never an individual process which can exit first.
fn release_backing_if_last(table:&AddressSpaceTable,record:UserMappingRecord){
    if !table.mappings.iter().flatten().any(|m|m.kernel_start==record.kernel_start){
        let p=NonNull::new(record.kernel_start as *mut u8).expect("mapping backing");
        assert!(MEMORY_MANAGER.lock().munmap_ptr_for(KERNEL_PROCESS_ID,p,record.length));
    }
}

fn privatize_mapping(table:&mut AddressSpaceTable,slot:usize)->Option<UserMappingRecord>{
    let mut record=table.mappings[slot]?;
    if !record.cow{return Some(record);}
    if !record.protection.write{return None;}
    let shared=table.mappings.iter().enumerate().any(|(i,m)|i!=slot&&m.is_some_and(|m|m.kernel_start==record.kernel_start));
    if !shared{
        if paging::remap_user_range(record.root,record.user_start,record.kernel_start,record.length,record.protection).is_none(){
            crate::kprintln!("[COW-FAIL] sole-owner promotion root={:#x} va={:#x} backing={:#x} len={}",record.root,record.user_start,record.kernel_start,record.length);
            return None;
        }
        record.cow=false;
        table.mappings[slot]=Some(record);
        COW_PROMOTIONS.fetch_add(1,Ordering::Relaxed);
        return Some(record);
    }
    let Some(new)=mmap_for(KERNEL_PROCESS_ID,record.length,MemoryProtection::read_write())else{
        let (reusable,largest,used,capacity)=heap_reuse_stats();
        crate::kprintln!("[COW-FAIL] backing allocation root={:#x} va={:#x} bytes={} records={}/{} reusable={} largest={} free_frames={}",record.root,record.user_start,record.length,used,capacity,reusable,largest,physical_stats().free_frame_count);
        return None;
    };
    unsafe{ptr::copy_nonoverlapping(record.kernel_start as *const u8,new.as_ptr(),record.length);}
    if paging::remap_user_range(record.root,record.user_start,new.as_ptr() as usize,record.length,record.protection).is_none(){
        crate::kprintln!("[COW-FAIL] private PTE replacement root={:#x} va={:#x} new_backing={:#x} len={}",record.root,record.user_start,new.as_ptr() as usize,record.length);
        let _=munmap(new);
        return None;
    }
    record.kernel_start=new.as_ptr() as usize;
    record.cow=false;
    table.mappings[slot]=Some(record);
    COW_COPIES.fetch_add(1,Ordering::Relaxed);
    COW_COPY_BYTES.fetch_add(record.length as u64,Ordering::Relaxed);
    Some(record)
}

/// Only present user write-protection faults are eligible. Never promote a
/// genuinely read-only mapping. BSP handles faults after all slices join.
pub fn resolve_cow_fault(root:u64,address:u64,error:u64)->bool{
    if error&0x7f!=7{return false;}
    let mut table=ADDRESS_SPACES.lock();
    let Some(slot)=table.mappings.iter().position(|m|m.is_some_and(|m|m.contains(root,address,1,false)))else{
        crate::kprintln!("[COW-FAIL] no mapping root={:#x} address={:#x} pte={:?}",root,address,paging::translate_user_page(root,address,false));
        return false;
    };
    let record=table.mappings[slot].unwrap();
    if !record.protection.write{
        crate::kprintln!("[COW-FAIL] logically read-only root={:#x} address={:#x} mapping={:#x} len={}",root,address,record.user_start,record.length);
        return false;
    }
    // Another thread in this same root may already have resolved the fault
    // during completion of the same dispatch batch.
    if !table.mappings[slot].is_some_and(|m|m.cow){
        let writable=paging::translate_user_page(root,address,true).is_some();
        if !writable{crate::kprintln!("[COW-FAIL] writable record has protected PTE root={:#x} address={:#x} mapping={:#x} backing={:#x} len={} pte={:?}",root,address,record.user_start,record.kernel_start,record.length,paging::translate_user_page(root,address,false));}
        return writable;
    }
    privatize_mapping(&mut table,slot).is_some()
}


pub fn initialize_from_boot_info(boot_info: &BootInfo) {
    match PHYSICAL_ALLOCATOR.lock().ingest_boot_info(boot_info) {
        Ok(()) => {
            crate::kprintln!("physical frame allocator initialized");
        }
        Err(error) => {
            crate::kprintln!(
                "physical frame allocator initialization failed: {:?}",
                error
            );
            MEMORY_MANAGER.lock().disable_static_heap();
            return;
        }
    }

    match paging::enable_frame_backed_mapping(boot_info) {
        Ok(()) => {
            crate::kprintln!("frame-backed kernel mapper initialized");
        }
        Err(error) => {
            crate::kprintln!(
                "frame-backed kernel mapper initialization failed: {:?}",
                error
            );
            MEMORY_MANAGER.lock().disable_static_heap();
            return;
        }
    }

    match heap::initialize() {
        Ok(layout) => {
            let promoted={
                let mut manager=MEMORY_MANAGER.lock();
                manager.promote_to_virtual_heap(layout.base,layout.reserved_bytes,
                    layout.committed_bytes,layout.frame_count);
                matches!(manager.backing,BackingStore::Virtual{..})
            };
            if promoted {
                #[cfg(all(not(test),not(feature="qfs-std"),target_os="none"))]
                if !rt_pool::initialize() {crate::kprintln!("[MEM-RT] precommitted pool unavailable");}
            }
            #[cfg(all(not(test), not(feature="qfs-std"), target_os="none", feature="hw-mtss-local-window"))]
            if promoted {cpu_alloc_cache::enable();}
        },
        Err(error) => {
            crate::kprintln!("kernel heap initialization failed: {:?}", error);
            MEMORY_MANAGER.lock().disable_static_heap();
        }
    }
}

pub fn physical_allocator_initialized() -> bool {
    PHYSICAL_ALLOCATOR.lock().initialized()
}

pub fn allocate_frame() -> Result<PhysFrame, MemoryError> {
    PHYSICAL_ALLOCATOR.lock().allocate_frame()
}

/// Nonblocking physical-frame acquisition for callers that can tolerate
/// contention or exhaustion. Does not map or zero the physical frame.
pub fn try_allocate_frame()->Option<PhysFrame>{
    PHYSICAL_ALLOCATOR.try_lock()?.allocate_frame().ok()
}


pub fn free_frame(frame: PhysFrame) -> Result<(), MemoryError> {
    PHYSICAL_ALLOCATOR.lock().free_frame(frame)
}

pub fn allocate_physical_frame() -> Option<u64> {
    allocate_frame().ok().map(PhysFrame::start_address)
}

pub fn deallocate_physical_frame(frame: u64) {
    if let Ok(frame) = PhysFrame::from_start_address(frame) {
        let _ = free_frame(frame);
    }
}

pub fn reserve_physical_range(start: u64, length: u64, kind: PhysicalRegionKind) {
    PHYSICAL_ALLOCATOR.lock().reserve_range(start, length, kind);
}

pub fn physical_stats() -> PhysicalMemoryStats {
    PHYSICAL_ALLOCATOR.lock().statistics()
}

pub fn malloc(size: usize) -> Option<NonNull<u8>> {
    malloc_for(KERNEL_PROCESS_ID, size)
}

pub fn malloc_for(owner: ProcessId, size: usize) -> Option<NonNull<u8>> {
    MEMORY_MANAGER.lock().malloc_for(owner, size)
}

pub fn malloc_aligned(size: usize, align: usize) -> Option<NonNull<u8>> {
    malloc_aligned_for(KERNEL_PROCESS_ID, size, align)
}

pub fn malloc_aligned_for(owner: ProcessId, size: usize, align: usize) -> Option<NonNull<u8>> {
    MEMORY_MANAGER.lock().malloc_aligned_for(owner, size, align)
}

/// Allocate zero-filled kernel memory with an explicit power-of-two alignment.
/// The caller owns the allocation and must release it with the existing free API.
pub fn memalloc_zeroed(size: usize, align: usize) -> Option<NonNull<u8>> {
    let block = malloc_aligned(size, align)?;
    unsafe { ptr::write_bytes(block.as_ptr(), 0, size); }
    Some(block)
}

pub fn realloc(ptr: Option<NonNull<u8>>, new_size: usize) -> Option<NonNull<u8>> {
    realloc_for(KERNEL_PROCESS_ID, ptr, new_size)
}

pub fn realloc_for(
    owner: ProcessId,
    ptr: Option<NonNull<u8>>,
    new_size: usize,
) -> Option<NonNull<u8>> {
    MEMORY_MANAGER.lock().realloc_for(owner, ptr, new_size)
}

pub fn free(ptr: NonNull<u8>) -> bool {
    free_for(KERNEL_PROCESS_ID, ptr)
}

pub fn free_for(owner: ProcessId, ptr: NonNull<u8>) -> bool {
    MEMORY_MANAGER.lock().free_for(owner, ptr)
}

pub fn mmap(length: usize, protection: MemoryProtection) -> Option<MappedRegion> {
    mmap_for(KERNEL_PROCESS_ID, length, protection)
}

pub fn mmap_for(
    owner: ProcessId,
    length: usize,
    protection: MemoryProtection,
) -> Option<MappedRegion> {
    MEMORY_MANAGER.lock().mmap_for(owner, length, protection)
}

pub fn vm_record_usage()->(usize,usize,usize,usize){
    let table=ADDRESS_SPACES.lock();
    (table.spaces.iter().flatten().count(),MAX_ADDRESS_SPACES,
     table.mappings.iter().flatten().count(),table.mappings.len())
}

pub fn create_user_address_space(owner: ProcessId) -> Option<u64> {
    let Some(root)=paging::create_user_address_space() else {
        crate::kprintln!("[FORK-VM] pid={} root frame unavailable free_frames={}",owner.raw(),physical_stats().free_frame_count);
        return None;
    };
    let mut table = ADDRESS_SPACES.lock();
    let mut idx = 0usize;
    while idx < MAX_ADDRESS_SPACES {
        if table.spaces[idx].is_none() {
            table.spaces[idx] = Some(AddressSpace {
                owner,
                root,
                references: 1,
                dynamic_hint: USER_DYNAMIC_BASE,
            });
            return Some(root);
        }
        idx += 1;
    }
    drop(table);
    paging::destroy_user_address_space(root);
    crate::kprintln!("[FORK-VM] pid={} address-space slots exhausted ({})",owner.raw(),MAX_ADDRESS_SPACES);
    None
}

pub fn share_user_address_space(root: u64) -> Option<u64> {
    if root == 0 {
        return None;
    }
    let mut table = ADDRESS_SPACES.lock();
    for slot in table.spaces.iter_mut() {
        if let Some(space) = slot.as_mut() {
            if space.root == root {
                space.references = space.references.saturating_add(1);
                return Some(root);
            }
        }
    }
    None
}

pub fn clone_user_address_space(owner: ProcessId, parent_root: u64) -> Option<u64> {
    if parent_root==0{return create_user_address_space(owner);}
    let child_root=create_user_address_space(owner)?;
    let result=(||{
        let mut table=ADDRESS_SPACES.lock();
        let count=table.mappings.iter().flatten().filter(|m|m.root==parent_root).count();
        if table.reserve_mapping_slots(count).is_none(){
            crate::kprintln!("[FORK-VM] pid={} cannot grow mapping metadata for {} inherited mappings",owner.raw(),count);
            return None;
        }
        let mut bytes=0u64;
        let mut free_cursor=0usize;
        for i in 0..table.mappings.len(){
            let Some(mut parent)=table.mappings[i]else{continue;};
            if parent.root!=parent_root{continue;}
            let Some(relative)=table.mappings[free_cursor..].iter().position(Option::is_none) else {
                crate::kprintln!("[FORK-VM] pid={} reserved mapping slots unexpectedly exhausted",owner.raw());
                return None;
            };
            let slot=free_cursor+relative;
            free_cursor=slot+1;
            // Publish the child's mapping record before installing PTEs so
            // rollback owns all partially installed child mappings.
            if parent.protection.write&&!parent.cow{
                if paging::remap_user_range(parent_root,parent.user_start,parent.kernel_start,parent.length,readonly(parent.protection)).is_none(){
                    crate::kprintln!("[FORK-VM] parent write protection failed root={:#x} va={:#x} len={}",parent_root,parent.user_start,parent.length);
                    return None;
                }
                parent.cow=true;
                table.mappings[i]=Some(parent);
            }
            let mut child=parent;
            child.root=child_root;
            child.owner=owner;
            table.mappings[slot]=Some(child);
            let prot=if child.cow{readonly(child.protection)}else{child.protection};
            for off in (0..child.length).step_by(PAGE_SIZE){
                let Some(physical)=paging::translate_kernel_address((child.kernel_start+off) as u64) else {
                    crate::kprintln!("[FORK-VM] missing kernel backing alias={:#x}",child.kernel_start+off);
                    return None;
                };
                if paging::map_user_page(child_root,child.user_start+off as u64,physical,prot).is_none(){
                    crate::kprintln!("[FORK-VM] child PTE installation failed pid={} va={:#x} free_frames={}",owner.raw(),child.user_start+off as u64,physical_stats().free_frame_count);
                    return None;
                }
            }
            bytes=bytes.saturating_add(child.length as u64);
        }
        Some(bytes)
    })();
    match result{
        Some(bytes)=>{
            COW_FORKS.fetch_add(1,Ordering::Relaxed);
            COW_SHARED_BYTES.fetch_add(bytes,Ordering::Relaxed);
            Some(child_root)
        }
        None=>{
            // A failed fork may leave parent PTEs read-only with a COW bit.
            // They are safely promoted on the next write, without copying.
            destroy_user_address_space(child_root);
            None
        }
    }
}

pub fn destroy_user_address_space(root:u64){
    if root==0{return;}
    let mut table=ADDRESS_SPACES.lock();
    let Some(slot)=table.spaces.iter().position(|s|s.is_some_and(|s|s.root==root))else{return;};
    let mut space=table.spaces[slot].unwrap();
    if space.references>1{
        space.references-=1;
        table.spaces[slot]=Some(space);
        return;
    }
    // All executors have joined and switched away from user CR3 before
    // this BSP path. Destroy page tables before recycling their backing.
    #[cfg(all(target_os="none",not(test)))]
    if paging::current_address_space_root()==root{let _=paging::switch_address_space(0);}
    paging::destroy_user_address_space(root);
    table.spaces[slot]=None;
    for i in 0..table.mappings.len(){
        if table.mappings[i].is_some_and(|m|m.root==root){
            let record=table.mappings[i].take().unwrap();
            release_backing_if_last(&table,record);
        }
    }
}

pub fn mmap_user_fixed(
    owner: ProcessId,
    address_space_root: u64,
    virtual_address: u64,
    length: usize,
    protection: MemoryProtection,
) -> Option<MappedRegion> {
    if address_space_root == 0
        || length == 0
        || virtual_address & ((PAGE_SIZE as u64) - 1) != 0
        || virtual_address.checked_add(length as u64)? > 0x0000_8000_0000_0000
    {
        return None;
    }
    let actual_size = length.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    let end = virtual_address.checked_add(actual_size as u64)?;
    if end > 0x0000_8000_0000_0000 {
        return None;
    }
    {
        let table = ADDRESS_SPACES.lock();
        if !table.spaces.iter().flatten().any(|space| space.root == address_space_root && space.owner == owner)
            || table.mappings.iter().flatten().any(|r| r.root == address_space_root
                && virtual_address < r.user_start + r.length as u64 && r.user_start < end) {
            return None;
        }
    }
    // The kernel alias is a writable, non-executable backing allocation.
    // The separate user PTE and mapping record enforce the requested access.
    let mut region = mmap_for(KERNEL_PROCESS_ID, actual_size, MemoryProtection::read_write())?;
    region.protection = protection;
    let mut offset = 0usize;
    while offset < actual_size {
        let kernel_va = region.as_ptr() as u64 + offset as u64;
        let Some(physical) = paging::translate_kernel_address(kernel_va) else {
            // Do not guess a physical frame for an unmapped kernel heap address.
            for mapped_offset in (0..offset).step_by(PAGE_SIZE) {
                let _ = paging::unmap_user_page(address_space_root, virtual_address + mapped_offset as u64);
            }
            let _ = munmap(region);
            return None;
        };
        if paging::map_user_page(
            address_space_root,
            virtual_address + offset as u64,
            physical,
            protection,
        )
        .is_none()
        {
            for mapped_offset in (0..offset).step_by(PAGE_SIZE) {
                let _ = paging::unmap_user_page(address_space_root, virtual_address + mapped_offset as u64);
            }
            let _ = munmap(region);
            return None;
        }
        offset += PAGE_SIZE;
    }
    let mut table = ADDRESS_SPACES.lock();
    if let Some(idx)=table.free_mapping_slot(){
            table.mappings[idx] = Some(UserMappingRecord {
                owner,
                root: address_space_root,
                user_start: virtual_address,
                kernel_start: region.as_ptr() as usize,
                length: actual_size,
                protection,
                dynamic: false,
                cow: false,
            });
            return Some(region);
    }
    drop(table);
    for mapped_offset in (0..actual_size).step_by(PAGE_SIZE) {
        let _ = paging::unmap_user_page(address_space_root, virtual_address + mapped_offset as u64);
    }
    let _ = munmap(region);
    None
}

// Dedicated anonymous mapping window. Keep all returned pointers in ring 3.
// Serialized by the current single-core syscall dispatcher; SMP will need
// an address-space mutation lock spanning reservation and page-table updates.
const USER_DYNAMIC_BASE: u64 = 0x0000_0010_0000_0000;
// 256 GiB of virtual addresses; actual allocation is limited by free RAM.
const USER_DYNAMIC_END: u64 = USER_DYNAMIC_BASE + 256 * 1024 * 1024 * 1024;
pub fn map_user_anonymous(owner: ProcessId, root: u64, length: usize, protection: MemoryProtection) -> Option<u64> {
    if length == 0 || !protection.read || protection.execute { return None; }
    let rounded = length.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
    let address = {
        let table = ADDRESS_SPACES.lock();
        let space=table.spaces.iter().flatten().find(|s|s.root==root&&s.owner==owner&&s.references==1)?;
        let mut candidate = space.dynamic_hint;
        let mut wrapped=false;
        loop {
            let end = candidate.checked_add(rounded as u64)?;
            if end > USER_DYNAMIC_END {
                if wrapped || candidate==USER_DYNAMIC_BASE{return None;}
                candidate=USER_DYNAMIC_BASE;wrapped=true;continue;
            }
            if let Some(next) = table.mappings.iter().flatten().filter(|r| r.root == root
                && candidate < r.user_start + r.length as u64 && r.user_start < end)
                .map(|r| r.user_start + r.length as u64).max() {
                candidate = next;
            } else { break candidate; }
        }
    };
    let region = mmap_user_fixed(owner, root, address, rounded, protection)?;
    // Never expose stale bytes from recycled kernel backing allocations.
    unsafe { ptr::write_bytes(region.as_ptr(), 0, rounded); }
    let mut table=ADDRESS_SPACES.lock();
    if let Some(record) = table.mappings.iter_mut().flatten()
        .find(|r| r.root == root && r.user_start == address) {
        record.dynamic = true;
    }
    if let Some(space)=table.spaces.iter_mut().flatten().find(|s|s.root==root){
        space.dynamic_hint=address+rounded as u64;
    }
    Some(address)
}

pub fn unmap_user_anonymous(owner: ProcessId, root: u64, address: u64, length: usize) -> bool {
    let Some(rounded) = length.checked_add(PAGE_SIZE - 1).map(|n| n & !(PAGE_SIZE - 1)) else { return false; };
    if rounded == 0 { return false; }
    let mut table = ADDRESS_SPACES.lock();
    if !table.spaces.iter().flatten().any(|s| s.root == root && s.owner == owner && s.references == 1) { return false; }
    let Some(slot) = table.mappings.iter_mut().find(|slot| slot.as_ref().is_some_and(|r|
        r.owner == owner && r.root == root && r.dynamic && r.user_start == address && r.length == rounded)) else { return false; };
    let Some(record) = slot.take() else { return false; };
    if let Some(space)=table.spaces.iter_mut().flatten().find(|s|s.root==root){space.dynamic_hint=space.dynamic_hint.min(address);}
    for offset in (0..rounded).step_by(PAGE_SIZE) {
        let _ = paging::unmap_user_page(root, address + offset as u64);
    }
    release_backing_if_last(&table,record);
    true
}

pub fn find_user_mapping(root:u64,address:u64,length:usize,write:bool)->Option<MappedRegion>{
    let mut table=ADDRESS_SPACES.lock();
    let slot=table.mappings.iter().position(|m|m.is_some_and(|m|m.contains(root,address,length,write)))?;
    let mapping=if write{privatize_mapping(&mut table,slot)?}else{table.mappings[slot]?};
    Some(MappedRegion{owner:mapping.owner,ptr:NonNull::new(mapping.kernel_start as *mut u8)?,
        length:mapping.length,requested:mapping.length,protection:mapping.protection,kind:AllocationKind::Mapping})
}

pub fn find_user_mapping_protection(
    address_space_root: u64,
    user_address: u64,
    length: usize,
) -> Option<MemoryProtection> {
    let table = ADDRESS_SPACES.lock();
    let mut idx = 0usize;
    while idx < table.mappings.len() {
        if let Some(mapping) = table.mappings[idx] {
            if mapping.contains(address_space_root, user_address, length, false) {
                return Some(mapping.protection);
            }
        }
        idx += 1;
    }
    None
}

pub fn munmap(region: MappedRegion) -> bool {
    munmap_ptr_for(region.owner, region.ptr, region.length)
}

pub fn munmap_ptr(ptr: NonNull<u8>, length: usize) -> bool {
    munmap_ptr_for(KERNEL_PROCESS_ID, ptr, length)
}

pub fn munmap_ptr_for(owner: ProcessId, ptr: NonNull<u8>, length: usize) -> bool {
    MEMORY_MANAGER.lock().munmap_ptr_for(owner, ptr, length)
}

pub fn release_process(owner: ProcessId) {
    let mut roots = [0u64; MAX_ADDRESS_SPACES];
    let mut count = 0usize;
    {
        let table = ADDRESS_SPACES.lock();
        let mut idx = 0usize;
        while idx < MAX_ADDRESS_SPACES {
            if let Some(space) = table.spaces[idx] {
                if space.owner == owner && count < MAX_ADDRESS_SPACES {
                    roots[count] = space.root;
                    count += 1;
                }
            }
            idx += 1;
        }
    }
    let mut idx = 0usize;
    while idx < count {
        destroy_user_address_space(roots[idx]);
        idx += 1;
    }
    MEMORY_MANAGER.lock().release_process(owner);
}

/// Process exit knows the exact root reference held by its PCB, including CLONE_VM.
pub fn release_process_root(owner:ProcessId,root:u64){
    destroy_user_address_space(root);
    MEMORY_MANAGER.lock().release_process(owner);
}

pub fn active_translated_slice(root:u64,ptr:u64,len:usize,write:bool)->Option<NonNull<u8>>{
    if len==0{return Some(NonNull::dangling());}
    let mut table=ADDRESS_SPACES.lock();
    let slot=table.mappings.iter().position(|m|m.is_some_and(|m|m.contains(root,ptr,len,write)))?;
    let mapping=if write{privatize_mapping(&mut table,slot)?}else{table.mappings[slot]?};
    let offset=ptr.checked_sub(mapping.user_start)? as usize;
    NonNull::new((mapping.kernel_start+offset) as *mut u8)
}

pub fn validate_user_range(root:u64,ptr:u64,len:usize,write:bool)->bool{
    len==0||ADDRESS_SPACES.lock().mappings.iter().flatten().any(|m|m.contains(root,ptr,len,write))
}

pub fn copy_from_user(root: u64, ptr: u64, out: &mut [u8]) -> bool {
    let src = match active_translated_slice(root, ptr, out.len(), false) {
        Some(src) => src,
        None => return false,
    };
    unsafe { ptr::copy_nonoverlapping(src.as_ptr(), out.as_mut_ptr(), out.len()) };
    true
}

pub fn copy_to_user(root: u64, ptr: u64, input: &[u8]) -> bool {
    let dst = match active_translated_slice(root, ptr, input.len(), true) {
        Some(dst) => dst,
        None => return false,
    };
    unsafe { ptr::copy_nonoverlapping(input.as_ptr(), dst.as_ptr(), input.len()) };
    true
}

pub fn stats() -> AllocationStats {
    MEMORY_MANAGER.lock().statistics()
}

pub(crate) fn heap_reclaim_pending()->bool{HEAP_RECLAIM_PENDING.load(Ordering::Acquire)}

pub fn heap_reclaim_stats()->(u64,u64){
    (HEAP_RECLAIMED.load(Ordering::Relaxed),HEAP_RECLAIM_PASSES.load(Ordering::Relaxed))
}

/// Called only at MTSS's joined BSP boundary, with a synchronous global
/// TLB fence. Keep the manager locked until all old translations are gone.
pub(crate) fn reclaim_heap_tail(fence:impl FnOnce()){
    if !HEAP_RECLAIM_PENDING.swap(false,Ordering::AcqRel){return;}
    let Some(mut manager)=MEMORY_MANAGER.try_lock()else{
        HEAP_RECLAIM_PENDING.store(true,Ordering::Release);return;
    };
    let BackingStore::Virtual{base,capacity,committed,..}=manager.backing else{return;};
    // Retain a small warm suffix to avoid remapping on every fork/exec.
    const WARM_BYTES:usize=1024*1024;
    let minimum=manager.live_page_end().saturating_add(WARM_BYTES);
    if committed.saturating_sub(minimum)<WARM_BYTES{return;}
    let target=minimum.max(committed.saturating_sub(heap::RECLAIM_MAX_PAGES*PAGE_SIZE));
    if let Some(layout)=heap::shrink_committed(committed,target,fence){
        manager.trim_free_metadata(target);
        manager.backing=BackingStore::Virtual{base,capacity,committed:layout.committed_bytes,frames:layout.frame_count};
        HEAP_RECLAIMED.fetch_add((committed-target) as u64,Ordering::Relaxed);
        HEAP_RECLAIM_PASSES.fetch_add(1,Ordering::Relaxed);
        if target.saturating_sub(minimum)>=WARM_BYTES{HEAP_RECLAIM_PENDING.store(true,Ordering::Release);}
    }
}

pub fn heap_stats() -> HeapStats {
    MEMORY_MANAGER.lock().heap_statistics()
}

/// Report separately from physical free RAM: these bytes are already
/// mapped and can be recycled without obtaining new frames.
pub fn heap_reuse_stats()->(usize,usize,usize,usize){
    let manager=MEMORY_MANAGER.lock();
    let mut total=0usize;
    let mut largest=0usize;
    for r in manager.free_regions.iter().flatten(){
        total=total.saturating_add(r.size);
        largest=largest.max(r.size);
    }
    (total,largest,manager.allocations.iter().flatten().count(),manager.allocations.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    fn offset_of<const HEAP_SIZE: usize, const MAX_AREAS: usize>(
        manager: &MemoryManager<HEAP_SIZE, MAX_AREAS>,
        ptr: NonNull<u8>,
    ) -> usize {
        ptr.as_ptr() as usize - manager.heap.as_ptr() as usize
    }

    #[test]
    fn physical_frame_allocation_uses_only_mock_usable_regions() {
        let mut allocator: PhysicalFrameAllocator<4> = PhysicalFrameAllocator::new();
        assert!(allocator.add_region(PhysicalRegion::new(
            0x1000,
            PAGE_SIZE as u64,
            PhysicalRegionKind::Reserved,
        )));
        assert!(allocator.add_region(PhysicalRegion::new(
            0x4000,
            (PAGE_SIZE * 2) as u64,
            PhysicalRegionKind::Usable,
        )));
        let mut metadata = [0u8; 16];
        allocator
            .initialize_with_metadata(&mut metadata)
            .expect("metadata initializes");

        assert_eq!(allocator.allocate_frame().unwrap().start_address(), 0x4000);
        assert_eq!(allocator.allocate_frame().unwrap().start_address(), 0x5000);
        assert_eq!(allocator.allocate_frame(), Err(MemoryError::OutOfMemory));
        assert_eq!(allocator.statistics().allocated_frames, 2);

        let frame = PhysFrame::from_start_address(0x4000).unwrap();
        assert_eq!(allocator.free_frame(frame), Ok(()));
        assert_eq!(allocator.free_frame(frame), Err(MemoryError::DoubleFree));
        assert_eq!(allocator.allocate_frame().unwrap().start_address(), 0x4000);
    }

    #[test]
    fn heap_allocation_via_malloc_path_is_host_isolated() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(64).expect("allocation succeeds");

        unsafe {
            ptr::write_bytes(ptr.as_ptr(), 0xab, 64);
            for index in 0..64 {
                assert_eq!(ptr.as_ptr().add(index).read(), 0xab);
            }
        }

        assert!(manager.statistics().allocated_bytes >= 64);
        assert!(manager.free(ptr));
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn box_allocation_smoke_test_stays_on_host_allocator() {
        // Host tests intentionally do not install the kernel global allocator;
        // this verifies `alloc`-style usage without pretending QEMU boot memory
        // was initialized by the unit-test process.
        let boxed = Box::new(0x4d4952414745_u64);

        assert_eq!(*boxed, 0x4d4952414745_u64);
    }

    #[test]
    fn vec_allocation_smoke_test_stays_on_host_allocator() {
        // This is an allocation smoke test for the skeleton API surface, not a
        // production heap stress test.
        let mut values = Vec::new();
        values.extend_from_slice(&[1, 2, 3, 5, 8, 13]);

        assert_eq!(values.len(), 6);
        assert_eq!(values.iter().copied().sum::<u32>(), 32);
    }

    #[test]
    fn malloc_rolls_back_record_exhaustion_reservation() {
        let mut manager: MemoryManager<64, 2> = MemoryManager::new();
        let first = manager.malloc(8).expect("first allocation succeeds");
        let _second = manager.malloc(8).expect("second allocation succeeds");
        let stats_before = manager.statistics();

        assert!(manager.malloc(8).is_none());
        assert_eq!(manager.statistics(), stats_before);
        let rolled_back = manager.free_regions[0].expect("failed reservation was freed");

        assert!(manager.free(first));
        let reused = manager
            .malloc(8)
            .expect("rolled-back reservation can be reused");
        assert_eq!(offset_of(&manager, reused), rolled_back.offset);
    }

    #[test]
    fn malloc_aligned_rolls_back_record_exhaustion_reservation() {
        let mut manager: MemoryManager<128, 2> = MemoryManager::new();
        let first = manager
            .malloc_aligned(8, 16)
            .expect("first aligned allocation succeeds");
        let _second = manager
            .malloc_aligned(8, 16)
            .expect("second aligned allocation succeeds");
        let stats_before = manager.statistics();

        assert!(manager.malloc_aligned(8, 16).is_none());
        assert_eq!(manager.statistics(), stats_before);
        let rolled_back = manager.free_regions[0].expect("failed reservation was freed");

        assert!(manager.free(first));
        let reused = manager
            .malloc_aligned(8, 16)
            .expect("rolled-back aligned reservation can be reused");
        assert_eq!(offset_of(&manager, reused), rolled_back.offset);
    }

    #[test]
    fn mmap_rolls_back_record_exhaustion_reservation() {
        let mut manager: MemoryManager<{ PAGE_SIZE * 4 }, 2> = MemoryManager::new();
        let first = manager
            .mmap(1, MemoryProtection::read_only())
            .expect("first mapping succeeds");
        let _second = manager
            .mmap(1, MemoryProtection::read_write())
            .expect("second mapping succeeds");
        let stats_before = manager.statistics();

        assert!(manager.mmap(1, MemoryProtection::read_exec()).is_none());
        assert_eq!(manager.statistics(), stats_before);
        let rolled_back = manager.free_regions[0].expect("failed reservation was freed");

        assert!(manager.munmap(first));
        let reused = manager
            .mmap(1, MemoryProtection::read_exec())
            .expect("rolled-back mapping reservation can be reused");
        assert_eq!(offset_of(&manager, reused.ptr), rolled_back.offset);
    }

    #[test]
    fn malloc_and_free_cycle() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(32).expect("allocation succeeds");
        assert!(manager.free(ptr));
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn mmap_produces_page_aligned_region() {
        let mut manager: MemoryManager<12288, 32> = MemoryManager::new();
        let heap = manager.malloc(1).expect("heap allocation succeeds");
        let region = manager
            .mmap(4096, MemoryProtection::read_only())
            .expect("mapping succeeds");
        assert_eq!(region.length, 4096);
        assert_eq!((region.ptr.as_ptr() as usize) % PAGE_SIZE, 0);
        assert!(manager.munmap(region));
        assert!(manager.free(heap));
    }

    #[test]
    fn freeing_unknown_pointer_fails() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let bogus = unsafe { NonNull::new_unchecked(0x1000usize as *mut u8) };
        assert!(!manager.free(bogus));
    }

    #[test]
    fn malloc_aligned_respects_alignment() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager
            .malloc_aligned(64, 64)
            .expect("aligned allocation succeeds");
        assert_eq!((ptr.as_ptr() as usize) % 64, 0);
        assert!(manager.free(ptr));
    }

    #[test]
    fn malloc_aligned_rejects_non_power_of_two_alignment() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();

        assert!(manager.malloc_aligned(64, 24).is_none());
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn malloc_aligned_for_rejects_zero_alignment() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();

        assert!(manager
            .malloc_aligned_for(ProcessId::new(7), 64, 0)
            .is_none());
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn align_up_returns_none_on_overflow() {
        let manager: MemoryManager<4096, 16> = MemoryManager::new();

        assert_eq!(manager.align_up(usize::MAX, 8), None);
    }

    #[test]
    fn malloc_aligned_from_free_list_respects_pointer_alignment() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(256).expect("allocation succeeds");
        assert!(manager.free(ptr));

        let aligned = manager
            .malloc_aligned(32, 128)
            .expect("aligned allocation succeeds");
        assert_eq!((aligned.as_ptr() as usize) % 128, 0);
        assert!(manager.free(aligned));
    }

    #[test]
    fn realloc_expands_and_preserves_contents() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(16).expect("allocation succeeds");
        unsafe {
            for i in 0..16 {
                ptr.as_ptr().add(i).write(i as u8);
            }
        }
        let new_ptr = manager
            .realloc(Some(ptr), 64)
            .expect("reallocation succeeds");
        unsafe {
            for i in 0..16 {
                assert_eq!(new_ptr.as_ptr().add(i).read(), i as u8);
            }
        }
        assert!(manager.free(new_ptr));
    }

    #[test]
    fn heap_metadata_pages_grow_without_invalidating_indexes(){
        let mut slots=HeapSlots::<FreeRegion,2>::new();
        slots[0]=Some(FreeRegion::new(32,64));
        slots.grow().unwrap();
        slots[65]=Some(FreeRegion::new(100,20));
        slots.grow().unwrap();
        slots[66]=Some(FreeRegion::new(200,30));
        assert_eq!(slots.len(),130);
        assert_eq!(slots[0],Some(FreeRegion::new(32,64)));
        assert_eq!(slots[65],Some(FreeRegion::new(100,20)));
        assert_eq!(slots[66],Some(FreeRegion::new(200,30)));
        for r in slots.iter_mut().flatten(){r.size+=1;}
        assert_eq!(slots.iter().flatten().count(),3);
        assert_eq!(slots[65].unwrap().size,21);
    }

    #[test]
    fn mapping_metadata_grows_past_old_global_limit(){
        let mut table=AddressSpaceTable::new();
        table.reserve_mapping_slots(17000).unwrap();
        let rec=UserMappingRecord{owner:ProcessId::new(1),root:1,user_start:4096,
            kernel_start:4096,length:4096,protection:MemoryProtection::read_write(),dynamic:true,cow:false};
        for slot in &mut table.mappings[..17000]{*slot=Some(rec);}
        let next=table.free_mapping_slot().unwrap();
        assert!(next>=17000);
        table.mappings[12]=None;
        assert_eq!(table.free_mapping_slot(),Some(12));
    }

    #[test]
    fn heap_reclaim_keeps_partial_live_page_and_trims_free_suffix(){
        let mut manager=MemoryManager::<{PAGE_SIZE*8},16>::new();
        manager.allocations[0]=Some(AllocationRecord::new(
            KERNEL_PROCESS_ID,PAGE_SIZE,17,AllocationKind::Heap,MemoryProtection::read_write()));
        manager.bump_offset=PAGE_SIZE*8;
        manager.free_regions[0]=Some(FreeRegion::new(PAGE_SIZE+17,PAGE_SIZE*7-17));
        assert_eq!(manager.live_page_end(),PAGE_SIZE*2);
        manager.trim_free_metadata(PAGE_SIZE*4);
        assert_eq!(manager.bump_offset,PAGE_SIZE*4);
        let free=manager.free_regions[0].unwrap();
        assert_eq!(free.end(),PAGE_SIZE*4);
        assert_eq!(manager.live_page_end(),PAGE_SIZE*2);
        assert!(manager.allocations[0].is_some());
    }

    #[test]
    fn free_regions_coalesce_across_unsorted_slots() {
        let mut manager=MemoryManager::<4096,8>::new();
        manager.free_regions[0]=Some(FreeRegion::new(0,64));
        manager.free_regions[1]=Some(FreeRegion::new(128,64));
        manager.free_regions[2]=Some(FreeRegion::new(64,64));
        manager.insert_free_region(FreeRegion::new(192,64));
        assert_eq!(manager.free_regions.iter().flatten().count(),1);
        let r=manager.free_regions.iter().flatten().next().unwrap();
        assert_eq!((r.offset,r.size),(0,256));
    }

    #[test]
    fn realloc_preserves_alignment_on_move_and_reuses_adjacent_space() {
        let mut manager: MemoryManager<8192, 32> = MemoryManager::new();
        let owner = KERNEL_PROCESS_ID;
        let a = manager.malloc_aligned_for(owner, 32, 128).unwrap();
        let b = manager.malloc_for(owner, 512).unwrap();
        unsafe { a.as_ptr().write(0x42); }
        let moved = manager.realloc_aligned_for(owner, Some(a), 1024, 128).unwrap();
        assert_eq!(moved.as_ptr() as usize % 128, 0);
        assert_eq!(unsafe { moved.as_ptr().read() }, 0x42);
        assert!(manager.free(b));
        let grown = manager.realloc_aligned_for(owner, Some(moved), 1088, 128).unwrap();
        assert_eq!(grown, moved);
        assert!(manager.free(grown));
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn realloc_shrinks_in_place() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(64).expect("allocation succeeds");
        let stats_before = manager.statistics();
        let new_ptr = manager
            .realloc(Some(ptr), 16)
            .expect("reallocation succeeds");
        assert_eq!(new_ptr, ptr);
        let stats_after = manager.statistics();
        assert!(stats_after.allocated_bytes <= stats_before.allocated_bytes);
        assert!(manager.free(new_ptr));
    }

    #[test]
    fn realloc_zero_size_frees_allocation() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let ptr = manager.malloc(32).expect("allocation succeeds");
        assert!(manager.realloc(Some(ptr), 0).is_none());
        assert_eq!(manager.statistics().allocated_bytes, 0);
    }

    #[test]
    fn allocations_are_owned_by_process() {
        let mut manager: MemoryManager<4096, 16> = MemoryManager::new();
        let owner = ProcessId::new(7);
        let other = ProcessId::new(8);
        let ptr = manager
            .malloc_for(owner, 32)
            .expect("process allocation succeeds");

        assert!(!manager.free_for(other, ptr));
        assert!(manager.free_for(owner, ptr));
    }

    #[test]
    fn release_process_reclaims_owned_records() {
        let mut manager: MemoryManager<8192, 16> = MemoryManager::new();
        let owner = ProcessId::new(7);
        let _heap = manager
            .malloc_for(owner, 32)
            .expect("process allocation succeeds");
        let _mapping = manager
            .mmap_for(owner, 4096, MemoryProtection::read_only())
            .expect("process mapping succeeds");

        manager.release_process(owner);

        assert_eq!(manager.statistics().allocated_bytes, 0);
    }
}
