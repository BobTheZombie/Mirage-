//! QFS (Quiet File System) block-backed VFS scaffolding.
//!
//! Mount state starts inline and grows to the on-disk geometry using fallible
//! heap allocation. Mutable state is protected by [`SpinLock`], and persistent
//! storage access goes through [`BlockStorageDevice`].

#[cfg(all(target_os = "none", not(test), not(feature = "qfs-std")))]
use alloc::vec::Vec;

use core::cmp::min;
use crate::kernel::memory::page_cache::{FilePageCache, FilePages};

mod transaction;
use transaction::{Reservation, VolumeGate};
#[cfg(feature = "qfs-writeback")]
use transaction::VolumeGuard;
#[cfg(feature="nvme-parallel-io")]
use crate::kernel::device::BlockExtent;

use crate::kernel::{
    device::{BlockStorageDevice, DeviceError},
    fs::{
        file::{File, FileMode, OpenFlags},
        inode::{DirEntry, InodeId, InodeKind, InodeMetadata},
        path::Path,
        permissions::{AccessMode, Credentials, Permissions},
        vfs::{FileSystem, FsError, SuperBlock, VfsError},
    },
    sync::SpinLock,
};

pub use super::qfs_format::{
    apply_transaction_records, initialize_image, parse_book_header, parse_book_index_entries,
    parse_inode_records, read_book_header, read_inode_table, read_superblock,
    replay_valid_journal_records, scan_journal, serialize_book_header, serialize_book_index_entry,
    serialize_inode_records, write_book_header, write_inode_table, write_superblock, QfsBookHeader,
    QfsBookIndexEntry, QfsBookRole, QfsChapterIndexEntry, QfsExtentRecord, QfsInodeRecord,
    QfsJournalRecord, QfsJournalRecordKind, QfsObjectMutationState, QfsPageLocation, QfsSuperblock,
    QfsTransactionId, QFS_BOOK_INDEX_ENTRY_BYTES, QFS_BOOK_INDEX_SECTORS, QFS_BOOK_PAGES,
    QFS_INLINE_DATA_BYTES, QFS_MAGIC, QFS_MAX_BOOKS, QFS_MAX_BOOK_INDEX_ENTRIES,
    QFS_MAX_CHAPTER_INDEX_ENTRIES, QFS_MAX_INODE_RECORDS, QFS_MAX_JOURNAL_RECORDS, QFS_NAME_BYTES,
    QFS_OBJECT_HAS_CAPABILITY, QFS_OBJECT_HAS_SIGNATURE, QFS_OBJECT_SERVICE_AWARE,
    QFS_PAGE_SECTORS, QFS_SECTOR_SIZE, QFS_VERSION,
};

use super::qfs_format::{
    book_start_sector, checksum_sector, decode_inode_kind, encode_inode_kind, journal_slot_count,
    max_u16, max_u64, next_journal_slot, page_location_sector, parse_superblock, read_sector,
    serialize_journal_record, write_sector, QFS_BOOK_HEADER_SECTORS,
    QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET, QFS_JOURNAL_SLOT_SECTORS, QFS_SUPERBLOCK_SECTOR,
    inode_table_sectors, QFS_INODES_PER_SECTOR, QFS_FULL_TABLE, QFS_LARGE_TABLE,
    read_time_table, serialize_time_sector, QfsTimes, QfsTimestamp, QfsTimeChange,
    QFS_POSIX_TIMES, QFS_TIMES_PER_SECTOR, QFS_GROUP_INODES, QFS_GROUP_PAGES,
    QFS_DYNAMIC_VERSION, inode_sector, time_sector, time_table_sectors,
};

// Keep the const bootstrap root and one free slot without using the allocator
// before memory initialization. All table accesses use the current slice length.
enum Slots<T, const N: usize = 2> {
    Inline([T; N]),
    Heap(Vec<T>),
}

impl<T, const N: usize> core::ops::Deref for Slots<T, N> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        match self {
            Self::Inline(slots) => slots,
            Self::Heap(slots) => slots,
        }
    }
}

impl<T, const N: usize> core::ops::DerefMut for Slots<T, N> {
    fn deref_mut(&mut self) -> &mut [T] {
        match self {
            Self::Inline(slots) => slots,
            Self::Heap(slots) => slots,
        }
    }
}

impl<T: Copy, const N: usize> Slots<T, N> {
    fn reserve_for(&mut self, count: usize) -> Result<(), FsError> {
        if count <= self.len() { return Ok(()); }
        match self {
            Self::Inline(slots) => {
                let mut heap = Vec::new();
                heap.try_reserve(count).map_err(|_| FsError::NoSpace)?;
                heap.extend_from_slice(slots);
                *self = Self::Heap(heap);
            }
            Self::Heap(slots) => {
                slots.try_reserve(count - slots.len()).map_err(|_| FsError::NoSpace)?;
            }
        }
        Ok(())
    }

    fn resize_reserved(&mut self, count: usize, value: T) {
        if let Self::Heap(slots) = self {
            slots.resize(count, value);
        }
    }
}

const MAX_DYNAMIC_LINKS: u16 =
    ((QFS_MAX_JOURNAL_RECORDS - QFS_GROUP_PAGES as usize * QFS_PAGE_SECTORS as usize - 4) / 2) as u16;

struct QfsState {
    mounted: bool,
    superblock: QfsSuperblock,
    book_headers: [Option<QfsBookHeader>; QFS_MAX_BOOKS],
    book_index: [Option<QfsBookIndexEntry>; QFS_MAX_BOOK_INDEX_ENTRIES],
    chapter_index: [Option<QfsChapterIndexEntry>; QFS_MAX_CHAPTER_INDEX_ENTRIES],
    inodes: Slots<Option<QfsInodeRecord>>,
    // Each cached record carries a dirty bit; a sector is dirty if either slot is dirty.
    inode_dirty: Slots<bool>,
    times: Slots<QfsTimes>,
    time_dirty: Slots<bool, 1>,
    table_grew: bool,
    journal: [Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    next_transaction_id: QfsTransactionId,
    next_journal_slot: usize,
    mutation_pending: bool,
    open_refs: Slots<Option<(InodeId, u16)>>,
}

impl QfsState {
    const fn new() -> Self {
        Self {
            mounted: false,
            superblock: QfsSuperblock::empty(),
            book_headers: [None; QFS_MAX_BOOKS],
            book_index: [None; QFS_MAX_BOOK_INDEX_ENTRIES],
            chapter_index: [None; QFS_MAX_CHAPTER_INDEX_ENTRIES],
            inodes: Slots::Inline([Some(QfsInodeRecord::root()), None]),
            inode_dirty: Slots::Inline([false; 2]),
            times: Slots::Inline([QfsTimes::EMPTY; 2]),
            time_dirty: Slots::Inline([false]),
            table_grew: false,
            journal: [None; QFS_MAX_JOURNAL_RECORDS],
            next_transaction_id: 1,
            next_journal_slot: 0,
            mutation_pending: false,
            open_refs: Slots::Inline([None; 2]),
        }
    }

    fn resize_tables(&mut self, count: usize) -> Result<(), FsError> {
        // Do not trust a disk to select an unbounded RAM commitment. Leave
        // space for geometric Vec growth within a 32 MiB metadata budget.
        const SLOT_BYTES: usize = core::mem::size_of::<Option<QfsInodeRecord>>()
            + core::mem::size_of::<QfsTimes>() + core::mem::size_of::<Option<(InodeId, u16)>>() + 2;
        if count > (16 * 1024 * 1024) / SLOT_BYTES { return Err(FsError::NoSpace); }
        let sectors = count.div_ceil(QFS_TIMES_PER_SECTOR);
        // Reserve every allocation before publishing any new slot.
        self.inodes.reserve_for(count)?;
        self.inode_dirty.reserve_for(count)?;
        self.open_refs.reserve_for(count)?;
        self.times.reserve_for(count)?;
        self.time_dirty.reserve_for(sectors)?;
        self.inodes.resize_reserved(count, None);
        self.inode_dirty.resize_reserved(count, false);
        self.open_refs.resize_reserved(count, None);
        self.times.resize_reserved(count, QfsTimes::EMPTY);
        self.time_dirty.resize_reserved(sectors, false);
        Ok(())
    }

    fn load_tables(&mut self, device: &dyn BlockStorageDevice) -> Result<(), FsError> {
        let sb = self.superblock;
        self.resize_tables(inode_table_sectors(&sb) * QFS_INODES_PER_SECTOR)?;
        read_inode_table(device, &sb, &mut self.inodes)?;
        read_time_table(device, &sb, &mut self.times)?;
        self.inode_dirty.fill(false);
        self.time_dirty.fill(false);
        self.table_grew = false;
        self.normalize_object_metadata();
        if self.inode_by_id(InodeId::ROOT).is_none() {
            if sb.flags & QFS_FULL_TABLE != 0 { return Err(FsError::CorruptFilesystem); }
            self.set_inode(0, Some(QfsInodeRecord::root()));
        }
        Ok(())
    }

    fn set_inode(&mut self, slot: usize, value: Option<QfsInodeRecord>) {
        if self.inodes[slot] != value {
            self.inodes[slot] = value;
            self.inode_dirty[slot] = true;
        }
    }
    fn set_time(&mut self,slot:usize,value:QfsTimes) {
        if self.times[slot]!=value {
            self.times[slot]=value;
            self.time_dirty[slot/QFS_TIMES_PER_SECTOR]=true;
        }
    }
    fn reconcile_times(&mut self) {
        if self.superblock.flags&QFS_POSIX_TIMES==0 {return;}
        let now=QfsTimestamp::now().unwrap_or(QfsTimestamp::ZERO);
        for i in 0..self.inodes.len() {
            match self.inodes[i] {
                None=>self.set_time(i,QfsTimes::EMPTY),
                Some(r) if self.times[i].inode!=r.inode=>{
                    let prior=self.times.iter().find(|t|t.inode==r.inode).copied().unwrap_or(QfsTimes::new(r.inode,now));
                    self.set_time(i,prior);
                }
                _=>{}
            }
        }
    }
    fn stamp(&mut self,inode:u64,data:bool) {
        if self.superblock.flags&QFS_POSIX_TIMES==0 {return;}
        self.reconcile_times();
        let Some(now)=QfsTimestamp::now() else{return;};
        for i in 0..self.inodes.len() {
            if inode!=0&&self.times[i].inode==inode {
                let mut t=self.times[i];t.ctime=now;
                if data {t.mtime=now;}
                self.set_time(i,t);
            }
        }
    }
    fn normalize_object_metadata(&mut self) {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(mut record) = self.inodes[idx] {
                if record.object_id == 0 {
                    record.object_id = record.inode;
                }
                record.refresh_path_identity();
                self.set_inode(idx, Some(record));
            }
            idx += 1;
        }
    }

    fn mark_all_inode_mutations(&mut self, transaction_id: QfsTransactionId) {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(mut record) = self.inodes[idx] {
                record.mark_mutation(transaction_id);
                self.set_inode(idx, Some(record));
            }
            idx += 1;
        }
    }

    fn inode_by_id(&self, inode: InodeId) -> Option<QfsInodeRecord> {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(record) = self.inodes[idx] {
                if record.inode == inode.raw() {
                    return Some(record);
                }
            }
            idx += 1;
        }
        None
    }

    fn child_by_name(&self, parent: InodeId, name: &str) -> Option<QfsInodeRecord> {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(record) = self.inodes[idx] {
                if record.parent_inode == parent.raw() && record.name() == name && record.links != 0 {
                    return Some(record);
                }
            }
            idx += 1;
        }
        None
    }

    fn resolve_inode(&self, path: Path<'_>) -> Result<QfsInodeRecord, FsError> {
        if path.is_root() {
            return self.inode_by_id(InodeId::ROOT).ok_or(FsError::NotFound);
        }

        let mut current = self.inode_by_id(InodeId::ROOT).ok_or(FsError::NotFound)?;
        let mut components = path.components();
        while let Some(component) = components.next() {
            if decode_inode_kind(current.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            current = self
                .child_by_name(InodeId::new(current.inode), component)
                .ok_or(FsError::NotFound)?;
        }
        Ok(current)
    }

    fn child_slot_by_name(&self, parent: InodeId, name: &str) -> Option<usize> {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(record) = self.inodes[idx] {
                if record.parent_inode == parent.raw() && record.name() == name && record.links != 0 {
                    return Some(idx);
                }
            }
            idx += 1;
        }
        None
    }

    fn inode_slot_by_id(&self, inode: InodeId) -> Option<usize> {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(record) = self.inodes[idx] {
                if record.inode == inode.raw() {
                    return Some(idx);
                }
            }
            idx += 1;
        }
        None
    }

    fn allocate_inode_slot(&mut self) -> Result<usize, FsError> {
        if let Some(slot) = self.inodes.iter().position(Option::is_none) {
            return Ok(slot);
        }
        let first = self.inodes.len();
        if !self.mounted {
            self.resize_tables(first + QFS_GROUP_INODES)?;
            return Ok(first);
        }
        // Never reinterpret the data area of an older image as metadata.
        if self.superblock.version != QFS_DYNAMIC_VERSION { return Err(FsError::NoSpace); }
        let data_end = QfsFileSystem::data_pages(&self.superblock)
            .checked_sub(QFS_GROUP_PAGES).ok_or(FsError::NoSpace)?;
        for record in self.inodes.iter().flatten() {
            if let Some(start) = QfsFileSystem::extent_start(*record) {
                if start + u64::from(record.extents[0].page_count) > data_end {
                    return Err(FsError::NoSpace);
                }
            }
        }
        let groups = self.superblock.inode_groups.checked_add(1).ok_or(FsError::NoSpace)?;
        self.resize_tables(first + QFS_GROUP_INODES)?;
        // Journal all 40 sectors, including unused slots which could contain
        // stale file data. Publish the new count in the very same transaction.
        self.inode_dirty[first..].fill(true);
        self.time_dirty[first / QFS_TIMES_PER_SECTOR..].fill(true);
        self.superblock.inode_groups = groups;
        self.table_grew = true;
        Ok(first)
    }

    fn next_inode_id(&self) -> Result<InodeId, FsError> {
        self.inodes.iter().flatten().map(|r| r.inode).max()
            .unwrap_or(InodeId::ROOT.raw()).checked_add(1)
            .map(InodeId::new).ok_or(FsError::NoSpace)
    }

    fn set_link_count(&mut self, inode: InodeId, links: u16) {
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(mut record) = self.inodes[idx] {
                if record.inode == inode.raw() {
                    record.links = links;
                    self.set_inode(idx, Some(record));
                }
            }
            idx += 1;
        }
    }

    fn link_count(&self, inode: InodeId) -> u16 {
        let mut count = 0u16;
        let mut idx = 0usize;
        while idx < self.inodes.len() {
            if let Some(record) = self.inodes[idx] {
                if record.inode == inode.raw() {
                    count = count.saturating_add(1);
                }
            }
            idx += 1;
        }
        count
    }

    fn cached_counts(&self) -> (usize, usize, usize, usize, usize) {
        (
            count_options(&self.book_headers),
            count_options(&self.book_index),
            count_options(&self.chapter_index),
            count_options(&self.inodes),
            count_options(&self.journal),
        )
    }
}

// Bounded MTSS-serviced writeback. Preserve the former 16 KiB payload
// budget while admitting multiple independent overwrites in FIFO order.
// Metadata transactions, growth and namespace changes remain synchronous.
#[cfg(feature = "qfs-writeback")]
const WRITEBACK_SLOTS: usize = 4;
#[cfg(feature = "qfs-writeback")]
const WRITEBACK_BYTES: usize = 4 * 1024;
#[cfg(feature = "qfs-writeback")]
const WRITEBACK_AGE_NS: u128 = 100_000_000;
#[cfg(feature = "qfs-writeback")]
#[derive(Clone, Copy)]
struct PendingWrite {
    file: Option<File>,
    offset: u64,
    len: usize,
    bytes: [u8; WRITEBACK_BYTES],
}
#[cfg(feature = "qfs-writeback")]
impl PendingWrite {
    const EMPTY: Self = Self { file: None, offset: 0, len: 0, bytes: [0; WRITEBACK_BYTES] };
}
#[cfg(feature = "qfs-writeback")]
struct PendingWrites {
    schedule: mirage_mtss::deferred_work::DeferredWorkQueue<WRITEBACK_SLOTS>,
    slots: [PendingWrite; WRITEBACK_SLOTS],
    error: Option<FsError>,
}
#[cfg(feature = "qfs-writeback")]
impl PendingWrites {
    const fn new() -> Self {
        Self {
            schedule: mirage_mtss::deferred_work::DeferredWorkQueue::new(),
            slots: [PendingWrite::EMPTY; WRITEBACK_SLOTS],
            error: None,
        }
    }
}

// Bounded sequential append staging. Only one inode is admitted at a time,
// so uncommitted extent allocation never becomes visible to another writer.
#[cfg(feature="qfs-performance")]
const SEQUENTIAL_BYTES:usize=if cfg!(feature="qfs-large-staging"){256*1024}else{64*1024};
#[cfg(feature="qfs-performance")]
static STAGED_WRITES:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="qfs-performance")]
static STAGED_MERGES:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="qfs-performance")]
static STAGED_COMMITS:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="qfs-performance")]
static STAGED_BYTES:core::sync::atomic::AtomicU64=core::sync::atomic::AtomicU64::new(0);
#[cfg(feature="qfs-performance")]
struct SequentialWrite {
    file:Option<File>, offset:u64, len:usize, admitted_at:u128,
    error:Option<FsError>, bytes:[u8;SEQUENTIAL_BYTES],
}
#[cfg(feature="qfs-performance")]
impl SequentialWrite {
    const fn new()->Self{Self{file:None,offset:0,len:0,admitted_at:0,error:None,bytes:[0;SEQUENTIAL_BYTES]}}
}

// Fixed inode lock stripes: aliases use the stable inode ID, not path.
// Namespace, allocation and journal operations still hold the volume gate.
// AP extent readers share the stripe; mutation takes it exclusively.
#[cfg(feature = "qfs-mtss-workers")]
const INODE_GATES: usize = 32;
#[cfg(feature = "qfs-mtss-workers")]
const INODE_WRITER: usize = 1usize << (usize::BITS-1);
#[cfg(feature = "qfs-mtss-workers")]
struct InodeGate(core::sync::atomic::AtomicUsize);
#[cfg(feature = "qfs-mtss-workers")]
struct InodeGuard<'a> { gate: &'a InodeGate, writer: bool }
#[cfg(feature = "qfs-mtss-workers")]
impl InodeGate {
    const fn new() -> Self { Self(core::sync::atomic::AtomicUsize::new(0)) }
    fn try_read(&self) -> Option<InodeGuard<'_>> {
        use core::sync::atomic::Ordering::*;
        let n=self.0.load(Relaxed);
        if n>=INODE_WRITER-1 {return None;}
        self.0.compare_exchange(n,n+1,Acquire,Relaxed).ok()
            .map(|_|InodeGuard{gate:self,writer:false})
    }
    fn read(&self) -> InodeGuard<'_> {
        loop {if let Some(g)=self.try_read(){return g;}core::hint::spin_loop();}
    }
    fn try_write(&self) -> Option<InodeGuard<'_>> {
        use core::sync::atomic::Ordering::*;
        self.0.compare_exchange(0,INODE_WRITER,Acquire,Relaxed).ok()
            .map(|_|InodeGuard{gate:self,writer:true})
    }
    fn write(&self) -> InodeGuard<'_> {
        loop {if let Some(g)=self.try_write(){return g;}core::hint::spin_loop();}
    }
}
#[cfg(feature = "qfs-mtss-workers")]
impl Drop for InodeGuard<'_> {
    fn drop(&mut self) {
        use core::sync::atomic::Ordering::Release;
        if self.writer {self.gate.0.store(0,Release);}
        else {self.gate.0.fetch_sub(1,Release);}
    }
}

// Two distinct kernel-owned bounce buffers. No AP ever dereferences a
// user virtual address. The BSP copies only after every AP has joined.
#[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
const AP_IO_BYTES:usize=4096;
/// Block-backed QFS filesystem with a const bootstrap state.
pub struct QfsFileSystem {
    file_pages: FilePageCache,
    device_id: u64,
    operation: VolumeGate,
    #[cfg(feature="qfs-performance")]
    data_cache: SpinLock<super::qfs_cache::PageCache>,
    #[cfg(feature="qfs-performance")]
    read_pattern:SpinLock<(u64,u64,u8)>,
    #[cfg(feature="qfs-performance")]
    sequential:SpinLock<SequentialWrite>,
    #[cfg(feature = "qfs-mtss-workers")]
    inode_gates: [InodeGate;INODE_GATES],
    #[cfg(feature = "qfs-writeback")]
    pending: SpinLock<PendingWrites>,
    state: SpinLock<QfsState>,
    read_only: bool,
    block_device: Option<&'static dyn BlockStorageDevice>,
}

impl QfsFileSystem {
    pub const fn new(read_only: bool) -> Self {
        Self {
            file_pages: FilePageCache::new(),
            device_id: 0,
            operation: VolumeGate::new(),
            #[cfg(feature="qfs-performance")]
            data_cache:SpinLock::new(super::qfs_cache::PageCache::new()),
            #[cfg(feature="qfs-performance")]
            read_pattern:SpinLock::new((0,0,0)),
            #[cfg(feature="qfs-performance")]
            sequential:SpinLock::new(SequentialWrite::new()),
            #[cfg(feature = "qfs-mtss-workers")]
            inode_gates: [const{InodeGate::new()};INODE_GATES],
            #[cfg(feature = "qfs-writeback")]
            pending: SpinLock::new(PendingWrites::new()),
            state: SpinLock::new(QfsState::new()),
            read_only,
            block_device: None,
        }
    }

    pub const fn new_on_block_device(
        read_only: bool,
        block_device: &'static dyn BlockStorageDevice,
    ) -> Self {
        Self {
            file_pages: FilePageCache::new(),
            device_id: 0,
            operation: VolumeGate::new(),
            #[cfg(feature="qfs-performance")]
            data_cache:SpinLock::new(super::qfs_cache::PageCache::new()),
            #[cfg(feature="qfs-performance")]
            read_pattern:SpinLock::new((0,0,0)),
            #[cfg(feature="qfs-performance")]
            sequential:SpinLock::new(SequentialWrite::new()),
            #[cfg(feature = "qfs-mtss-workers")]
            inode_gates: [const{InodeGate::new()};INODE_GATES],
            #[cfg(feature = "qfs-writeback")]
            pending: SpinLock::new(PendingWrites::new()),
            state: SpinLock::new(QfsState::new()),
            read_only,
            block_device: Some(block_device),
        }
    }

    #[cfg(feature = "qfs-mtss-workers")]
    fn inode_gate(&self,inode:u64)->&InodeGate {
        &self.inode_gates[(inode % INODE_GATES as u64) as usize]
    }

    // The BSP retains the inode and volume leases; only owned block
    // requests cross the AP boundary. Both requests are submitted before
    // either completion is collected.
    #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
    fn ap_read_pair(&self,_inode:u64,first:u64,out:&mut [u8])->Option<Result<(),FsError>>{
        if out.len()!=2*AP_IO_BYTES{return None;}
        let device=self.block_device?.smp_view()?;
        if device.sector_size()!=QFS_SECTOR_SIZE{return None;}
        let pair=crate::arch::x86_64::submit_owned_pair(device,first,None)?;
        Some(crate::arch::x86_64::collect_owned_pair(pair,Some(out)).map_err(map_device_error))
    }
    #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
    fn ap_write_pair(&self,first:u64,data:&[u8])->Option<Result<(),FsError>>{
        if data.len()!=2*AP_IO_BYTES{return None;}
        let device=self.block_device?.smp_view()?;
        if device.sector_size()!=QFS_SECTOR_SIZE{return None;}
        let pair=crate::arch::x86_64::submit_owned_pair(device,first,Some(data))?;
        Some(crate::arch::x86_64::collect_owned_pair(pair,None).map_err(map_device_error))
    }

    /// Caller holds operation lock. Retire exactly one FIFO work item only
    /// after its data and metadata update succeed. A failed item stays queued.
    #[cfg(feature = "qfs-writeback")]
    fn drain_one_pending_inner(&self, worker: Option<VolumeGuard<'_>>) -> Result<bool, FsError> {
        let mut pending = self.pending.lock();
        if let Some(error) = pending.error { return Err(error); }
        let Some(slot) = pending.schedule.front() else { return Ok(false); };
        let item = &pending.slots[slot];
        let file = item.file.ok_or(FsError::CorruptFilesystem)?;
        let result = if pending.schedule.len() == 1 {
            self.writeback_data(worker, &file, &item.bytes[..item.len], item.offset)
        } else {
            // Multiple entries retain strict FIFO order, including barriers.
            self.pwrite_inner(&file, &item.bytes[..item.len], item.offset)
        };
        match result {
            Ok(n) if n == item.len => {
                pending.slots[slot] = PendingWrite::EMPTY;
                let _ = pending.schedule.retire();
                Ok(true)
            }
            other => {
                let error = other.err().unwrap_or(FsError::Io);
                pending.error = Some(error);
                Err(error)
            }
        }
    }

    #[cfg(feature="qfs-performance")]
    fn drain_sequential_inner(&self, worker: Option<VolumeGuard<'_>>)->Result<bool,FsError>{
        let mut staged=self.sequential.lock();
        if let Some(e)=staged.error{return Err(e);}
        let Some(file)=staged.file else{return Ok(false);};
        match self.writeback_data(worker, &file, &staged.bytes[..staged.len], staged.offset) {
            Ok(n) if n==staged.len=>{STAGED_COMMITS.fetch_add(1,core::sync::atomic::Ordering::Relaxed);STAGED_BYTES.fetch_add(n as u64,core::sync::atomic::Ordering::Relaxed);staged.file=None;staged.len=0;Ok(true)}
            other=>{
                let e=other.err().unwrap_or(FsError::Io);
                staged.error=Some(e);Err(e)
            }
        }
    }

    // Check allocation against the still-committed inode map before
    // acknowledging a buffered append. The volume gate excludes competing
    // allocations until this batch commits or reports a sticky error.
    #[cfg(feature="qfs-performance")]
    fn can_stage_extent(&self,record:QfsInodeRecord,end:u64)->bool{
        Self::plan_extent(&self.state.lock(), record, end, &[]).is_ok()
    }

    #[cfg(feature="qfs-performance")]
    fn stage_sequential_inner(&self,file:&File,data:&[u8],offset:u64)->Result<Option<usize>,FsError>{
        let end=offset.checked_add(data.len() as u64).ok_or(FsError::NoSpace)?;
        {
            let staged=self.sequential.lock();
            if let Some(e)=staged.error{return Err(e);}
        }
        let record={
            let state=self.state.lock();
            if state.superblock.flags&QFS_FULL_TABLE!=0{
                state.inode_by_id(file.inode())
            }else{None}
        };
        let eligible=data.len()>=4096 && data.len()<=SEQUENTIAL_BYTES &&
            self.block_device.is_some() && record.is_some_and(|r|
                r.links!=0 && decode_inode_kind(r.kind)==InodeKind::RegularFile);
        if eligible {
            let record=record.unwrap();
            let append_to_batch={
                let staged=self.sequential.lock();
                staged.file.is_some_and(|f|f.inode()==file.inode()) &&
                    staged.offset.checked_add(staged.len as u64)==Some(offset) &&
                    data.len()<=SEQUENTIAL_BYTES-staged.len
            };
            if append_to_batch && self.can_stage_extent(record,end){
                let mut staged=self.sequential.lock();
                let start=staged.len;
                staged.bytes[start..start+data.len()].copy_from_slice(data);
                staged.len+=data.len();
                STAGED_WRITES.fetch_add(1,core::sync::atomic::Ordering::Relaxed);
                STAGED_MERGES.fetch_add(1,core::sync::atomic::Ordering::Relaxed);
                return Ok(Some(data.len()));
            }
        }
        // A non-contiguous request or a full batch is an ordering boundary.
        self.drain_sequential_inner(None)?;
        if !eligible{return Ok(None);}
        let record=self.lookup_inode_record(file.inode())?;
        if offset!=record.size || !self.can_stage_extent(record,end){return Ok(None);}
        self.ensure_clean_mutation()?;
        // Older FIFO overwrites must commit before an append is accepted.
        while self.drain_one_pending_inner(None)?{}
        let mut staged=self.sequential.lock();
        staged.file=Some(*file);staged.offset=offset;staged.len=data.len();
        staged.admitted_at=crate::kernel::time::KERNEL_TIME.now().as_nanos();
        staged.bytes[..data.len()].copy_from_slice(data);
        STAGED_WRITES.fetch_add(1,core::sync::atomic::Ordering::Relaxed);
        Ok(Some(data.len()))
    }

    /// Full ordering barrier; all accepted overwrites precede the next
    /// read, close, namespace change, extent mutation or durability request.
    fn drain_pending_inner(&self) -> Result<(), FsError> {
        #[cfg(feature="qfs-performance")]
        self.drain_sequential_inner(None)?;
        #[cfg(feature = "qfs-writeback")]
        while self.drain_one_pending_inner(None)? {}
        Ok(())
    }

    fn submit_write_inner(&self, file: &File, data: &[u8], offset: u64) -> Result<usize, FsError> {
        if !file.mode().can_write() { return Err(FsError::InvalidHandle); }
        if self.read_only { return Err(FsError::ReadOnly); }
        #[cfg(feature="qfs-performance")]
        {
            if data.is_empty(){return Ok(0);}
            if let Some(n)=self.stage_sequential_inner(file,data,offset)?{return Ok(n);}
        }
        #[cfg(feature = "qfs-writeback")]
        {
            if data.is_empty() { return Ok(0); }
            self.ensure_clean_mutation()?;
            let eligible = {
                let state = self.state.lock();
                state.superblock.flags & QFS_FULL_TABLE != 0 &&
                state.inode_by_id(file.inode()).is_some_and(|r| {
                    r.links != 0 && decode_inode_kind(r.kind) == InodeKind::RegularFile &&
                    r.extent_count != 0 && offset >= QFS_INLINE_DATA_BYTES as u64 &&
                    offset.checked_add(data.len() as u64).is_some_and(|end| end <= r.size)
                })
            };
            if eligible && self.block_device.is_some() && data.len() <= WRITEBACK_BYTES {
                let full = {
                    let mut pending = self.pending.lock();
                    if let Some(error) = pending.error { return Err(error); }
                    if let Some(slot) = pending.schedule.back() {
                        let item = &mut pending.slots[slot];
                        // Only merge adjacent tail writes; overlapping and
                        // nonadjacent writes retain submission order.
                        if item.file.is_some_and(|f| f.inode() == file.inode())
                            && item.offset.checked_add(item.len as u64) == Some(offset)
                            && data.len() <= WRITEBACK_BYTES - item.len
                        {
                            let start = item.len;
                            item.bytes[start..start+data.len()].copy_from_slice(data);
                            item.len += data.len();
                            return Ok(data.len());
                        }
                    }
                    pending.schedule.is_full()
                };
                // Bounded synchronous backpressure, never drop an accepted
                // write and never block while holding the pending lock.
                if full { self.drain_one_pending_inner(None)?; }
                let mut pending = self.pending.lock();
                let now = crate::kernel::time::KERNEL_TIME.now().as_nanos();
                let slot = pending.schedule.admit(now).ok_or(FsError::Io)?;
                let item = &mut pending.slots[slot];
                item.file = Some(*file);
                item.offset = offset;
                item.len = data.len();
                item.bytes[..data.len()].copy_from_slice(data);
                return Ok(data.len());
            }
        }
        self.drain_pending_inner()?;
        self.pwrite_inner(file, data, offset)
    }

    #[cfg(all(feature="qfs-writeback",feature="hw-smp-next",target_os="none",not(feature="emergency-boot"),not(test)))]
    pub(crate) fn writeback_due(&self,now_ns:u128)->bool{
        let Some(_operation)=self.operation.try_lock()else{return false;};
        #[cfg(feature="qfs-performance")]
        {
            let staged=self.sequential.lock();
            if staged.error.is_none()&&staged.file.is_some()&&
                (staged.len==SEQUENTIAL_BYTES||now_ns.saturating_sub(staged.admitted_at)>=WRITEBACK_AGE_NS){return true;}
        }
        let pending=self.pending.lock();
        pending.error.is_none()&&(pending.schedule.due(now_ns,WRITEBACK_AGE_NS)||
            pending.schedule.front().is_some_and(|i|pending.slots[i].len==WRITEBACK_BYTES))
    }

    /// MTSS maintenance budget: at most one deferred overwrite per safe
    /// scheduling boundary. The asynchronous profile may execute this on
    /// an AP using a pinned, reference-counted root and an SMP-safe device.
    /// All transaction and visibility barriers still use the volume gate.
    #[cfg(feature = "qfs-writeback")]
    pub fn service_writeback(&self, now_ns: u128) {
        let Some(_operation) = self.operation.try_lock() else { return; };
        #[cfg(feature="qfs-performance")]
        {
            let due={
                let staged=self.sequential.lock();
                staged.error.is_none() && staged.file.is_some() &&
                    (staged.len==SEQUENTIAL_BYTES || now_ns.saturating_sub(staged.admitted_at)>=WRITEBACK_AGE_NS)
            };
            if due{
                if let Err(e)=self.drain_sequential_inner(Some(_operation)){
                    crate::kprintln!("[QFS-MTSS] sequential writeback failed: {:?}",e);
                }
                return;
            }
        }
        let due = {
            let pending = self.pending.lock();
            pending.error.is_none() && (pending.schedule.due(now_ns, WRITEBACK_AGE_NS)
                || pending.schedule.front().is_some_and(|i| pending.slots[i].len == WRITEBACK_BYTES))
        };
        if due {
            match self.drain_one_pending_inner(Some(_operation)) {
                Ok(true) => {
                    #[cfg(feature = "qfs-verbose-trace")]
                    crate::kprintln!("[QFS-MTSS] serviced overwrite remaining={}", self.pending.lock().schedule.len());
                    #[cfg(not(feature = "qfs-verbose-trace"))]
                    {
                        use core::sync::atomic::{AtomicBool,Ordering};
                        static REPORTED:AtomicBool=AtomicBool::new(false);
                        if !REPORTED.swap(true,Ordering::Relaxed){
                            crate::kprintln!("[QFS-MTSS] first deferred overwrite serviced");
                        }
                    }
                }
                Ok(false) => {}
                Err(error) => crate::kprintln!("[QFS-MTSS] deferred write failed: {:?}", error),
            }
        }
    }

    /// Global durability barrier for the mounted QFS volume.
    pub fn sync_volume(&self) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        if let Some(device) = self.block_device {
            if !self.read_only { device.flush().map_err(map_device_error)?; }
        }
        Ok(())
    }

    /// Runtime restart must not discard a partially committed transaction.
    /// This is stricter than an ordinary sync: incomplete metadata mutations
    /// require recovery, not a userspace/scheduler reset.
    pub fn sync_for_runtime_restart(&self)->Result<(),FsError>{
        let _operation=self.operation.lock();
        self.drain_pending_inner()?;
        if !self.read_only {
            self.ensure_clean_mutation()?;
            if let Some(device)=self.block_device{device.flush().map_err(map_device_error)?;}
        }
        self.file_pages.invalidate(None);
        #[cfg(feature="qfs-performance")]
        self.data_cache.lock().clear();
        Ok(())
    }

    /// Native device registry ID, assigned by the mount path. Zero denotes
    /// an anonymous or host-backed image.
    pub fn set_device_id(&mut self, id: u16) { self.device_id = u64::from(id); }

    fn posix_metadata(state: &QfsState, record: QfsInodeRecord) -> InodeMetadata {
        let mut meta = record.metadata();
        if meta.kind == InodeKind::Directory && record.links != 0 {
            // The on-disk links field counts name records, not POSIX dot
            // references. Compute directory nlink from the current namespace.
            meta.links = 2u16.saturating_add(state.inodes.iter().flatten()
                .filter(|r| r.parent_inode == record.inode && r.inode != record.inode
                    && r.links != 0 && decode_inode_kind(r.kind) == InodeKind::Directory)
                .count() as u16);
        }
        meta
    }

    fn c_stat_record(&self, state: &QfsState, record: QfsInodeRecord) -> super::CStat {
        let mut stat = super::CStat::from_kernel(super::Stat::from_metadata(Self::posix_metadata(state, record)));
        if state.superblock.flags&QFS_POSIX_TIMES!=0 {
            if let Some(i)=state.inode_slot_by_id(InodeId::new(record.inode)) {
                let t=state.times[i];
                stat.st_atime=t.atime.sec;stat.st_atime_nsec=i64::from(t.atime.nsec);
                stat.st_mtime=t.mtime.sec;stat.st_mtime_nsec=i64::from(t.mtime.nsec);
                stat.st_ctime=t.ctime.sec;stat.st_ctime_nsec=i64::from(t.ctime.nsec);
            }
        }
        stat.st_dev = self.device_id;
        stat.st_blksize = (usize::from(QFS_PAGE_SECTORS) * QFS_SECTOR_SIZE) as i64;
        // Inline bytes live in the inode table, not allocated data blocks.
        if state.superblock.flags & QFS_FULL_TABLE != 0 {
            stat.st_blocks = record.extents.iter().take(record.extent_count as usize)
                .map(|e| i64::from(e.page_count) * i64::from(QFS_PAGE_SECTORS)).sum();
        }
        stat
    }

    pub fn c_stat(&self, path: Path<'_>) -> Result<super::CStat, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        let state = self.state.lock();
        Ok(self.c_stat_record(&state, state.resolve_inode(path)?))
    }

    pub fn c_fstat(&self, file: &File) -> Result<super::CStat, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        let state = self.state.lock();
        let record = state.inode_by_id(file.inode()).ok_or(FsError::NotFound)?;
        Ok(self.c_stat_record(&state, record))
    }

    pub fn block_device(&self) -> Option<&dyn BlockStorageDevice> {
        self.block_device
    }

    /// Inspect in-memory staging only; diagnostics never initiate I/O.
    pub(crate) fn diagnostic_pending(&self) -> (Option<(usize,usize,bool)>, Option<(usize,bool)>) {
        #[cfg(feature="qfs-writeback")]
        let pending = {
            let state = self.pending.lock();
            Some((state.slots.iter().filter(|s| s.file.is_some()).count(),
             state.slots.iter().filter(|s| s.file.is_some()).map(|s| s.len).sum(),
             state.error.is_some()))
        };
        #[cfg(not(feature="qfs-writeback"))]
        let pending = None;
        #[cfg(feature="qfs-performance")]
        let sequential = { let state = self.sequential.lock(); Some((state.len,state.error.is_some())) };
        #[cfg(not(feature="qfs-performance"))]
        let sequential = None;
        (pending, sequential)
    }

    #[cfg(feature="qfs-performance")]
    pub(crate) fn diagnostic_staging(&self)->(u64,u64,u64,u64){
        use core::sync::atomic::Ordering::Relaxed;
        (STAGED_WRITES.load(Relaxed),STAGED_MERGES.load(Relaxed),STAGED_COMMITS.load(Relaxed),STAGED_BYTES.load(Relaxed))
    }
    pub fn cached_table_counts(&self) -> (usize, usize, usize, usize, usize) {
        self.state.lock().cached_counts()
    }

    pub fn lookup_object_record(&self, path: Path<'_>) -> Result<QfsInodeRecord, FsError> {
        self.state.lock().resolve_inode(path)
    }

    pub fn lookup_inode_record(&self, inode: InodeId) -> Result<QfsInodeRecord, FsError> {
        self.state
            .lock()
            .inode_by_id(inode)
            .ok_or(FsError::NotFound)
    }

    pub fn write_superblock_to_block_device(&self) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let Some(device) = self.block_device else {
            return Ok(());
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(FsError::Unsupported);
        }
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        self.state.lock().superblock.write_sector(&mut sector)?;
        let transaction_id = self.begin_transaction()?;
        self.journal_write(
            transaction_id,
            QfsJournalRecordKind::MetadataWrite,
            0,
            QFS_SUPERBLOCK_SECTOR,
            &sector,
        )?;
        self.commit_transaction(transaction_id)
    }

    pub fn replay_journal(&self) -> Result<(), VfsError> {
        let _operation = self.operation.lock();
        self.replay_journal_inner()
    }

    fn replay_journal_inner(&self) -> Result<(), VfsError> {
        self.file_pages.invalidate(None);
        #[cfg(feature="qfs-performance")]
        self.data_cache.lock().clear();
        #[cfg(feature="qfs-performance")]
        {*self.read_pattern.lock()=(0,0,0);}
        let Some(device) = self.block_device else {
            return Ok(());
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(VfsError::Unsupported);
        }
        let superblock = { self.state.lock().superblock };
        let mut records = [None; QFS_MAX_JOURNAL_RECORDS];
        let (slot_count, max_transaction_id) = scan_journal(device, &superblock, &mut records)?;
        if slot_count == 0 {
            return Ok(());
        }
        if self.read_only {
            // Read-only inspection cannot replay writes. Fresh/checkpointed
            // full-table images contain no outstanding commit descriptors.
            if superblock.flags & QFS_FULL_TABLE != 0 && records.iter().flatten().any(|r| r.kind() == Some(QfsJournalRecordKind::Commit)) {
                return Err(FsError::JournalRequired);
            }
            return Ok(());
        }
        replay_valid_journal_records(device, &superblock, &records, slot_count)?;
        device.flush().map_err(map_device_error)?;

        let mut state = self.state.lock();
        if superblock.flags & QFS_FULL_TABLE != 0 {
            // A committed growth can reach the journal before the home
            // superblock. Size the cache from the recovered geometry.
            let recovered = read_superblock(device)?;
            let mut expected = superblock;
            expected.free_sectors = recovered.free_sectors;
            expected.inode_groups = recovered.inode_groups;
            if recovered != expected { return Err(FsError::CorruptFilesystem); }
            state.superblock = recovered;
        }
        state.load_tables(device)?;
        state.journal = records;
        state.next_transaction_id = max_u64(
            state.next_transaction_id,
            max_transaction_id.saturating_add(1),
        );
        state.next_journal_slot = next_journal_slot(&records, slot_count);
        drop(state);
        if superblock.flags & QFS_FULL_TABLE != 0 { self.checkpoint_journal()?; }
        Ok(())
    }

    fn ensure_clean_mutation(&self) -> Result<(),FsError> {
        if self.read_only {
            return Err(VfsError::ReadOnly);
        }
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 {
            // A prior incomplete mutation must be recovered before reusing
            // journal slots; never wrap over the current transaction.
            let (pending, begin_only) = {
                let state = self.state.lock();
                (state.journal.iter().any(Option::is_some) || state.mutation_pending,
                 !state.mutation_pending && state.journal.iter().flatten().all(|r| r.kind() == Some(QfsJournalRecordKind::Begin)))
            };
            // Earlier metadata operations may reject an argument after Begin,
            // before altering any inode. Discard these empty transactions.
            if pending {
                if !begin_only { return Err(VfsError::JournalRequired); }
                self.checkpoint_journal()?;
            }
        }
        Ok(())
    }

    pub fn begin_transaction(&self) -> Result<QfsTransactionId, VfsError> {
        self.ensure_clean_mutation()?;
        let transaction_id = {
            let mut state = self.state.lock();
            let id = state.next_transaction_id;
            state.next_transaction_id = state.next_transaction_id.saturating_add(1);
            id
        };
        self.append_journal_record(
            QfsJournalRecord {
                sequence: transaction_id,
                record_type: QfsJournalRecordKind::Begin as u16,
                target_inode: 0,
                sector: 0,
                sector_count: 0,
                checksum: 0,
                flags: 0,
            },
            None,
        )?;
        Ok(transaction_id)
    }

    pub fn journal_write(
        &self,
        transaction_id: QfsTransactionId,
        kind: QfsJournalRecordKind,
        target_inode: u64,
        sector: u64,
        data: &[u8; QFS_SECTOR_SIZE],
    ) -> Result<(), VfsError> {
        if self.read_only {
            return Err(VfsError::ReadOnly);
        }
        if kind != QfsJournalRecordKind::MetadataWrite && kind != QfsJournalRecordKind::DataWrite {
            return Err(VfsError::InvalidArgument);
        }
        self.append_journal_record(
            QfsJournalRecord {
                sequence: transaction_id,
                record_type: kind as u16,
                target_inode,
                sector,
                sector_count: 1,
                checksum: checksum_sector(data),
                flags: 0,
            },
            Some(data),
        )
    }

    pub fn commit_transaction(&self, transaction_id: QfsTransactionId) -> Result<(), VfsError> {
        if self.read_only {
            return Err(VfsError::ReadOnly);
        }
        let Some(device) = self.block_device else {
            return Ok(());
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(VfsError::Unsupported);
        }
        device.flush().map_err(map_device_error)?;
        self.append_journal_record(
            QfsJournalRecord {
                sequence: transaction_id,
                record_type: QfsJournalRecordKind::Commit as u16,
                target_inode: 0,
                sector: 0,
                sector_count: 0,
                checksum: 0,
                flags: 0,
            },
            None,
        )?;
        let state = self.state.lock();
        let journal_start = page_location_sector(&state.superblock, state.superblock.journal)
            .ok_or(VfsError::Unsupported)?;
        let records = state.journal;
        drop(state);
        device.flush().map_err(map_device_error)?;
        apply_transaction_records(device, journal_start, &records, transaction_id)?;
        device.flush().map_err(map_device_error)?;
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 { self.checkpoint_journal()?; }
        Ok(())
    }

    fn checkpoint_journal(&self) -> Result<(), FsError> {
        let Some(device) = self.block_device else { return Ok(()); };
        let mut state = self.state.lock();
        let first = page_location_sector(&state.superblock, state.superblock.journal).ok_or(FsError::CorruptFilesystem)?;
        let zero = [0u8; QFS_SECTOR_SIZE];
        // Home writes are already durable. Clear commit descriptors first,
        // flush, then clear other records before accepting another transaction.
        let count = journal_slot_count(&state.superblock);
        for slot in 0..count {
            if state.journal[slot].is_some_and(|r| r.kind() == Some(QfsJournalRecordKind::Commit)) {
                write_sector(device, first + slot as u64 * QFS_JOURNAL_SLOT_SECTORS, &zero)?;
            }
        }
        device.flush().map_err(map_device_error)?;
        #[cfg(not(feature="qfs-performance"))]
        for slot in 0..count {
            if state.journal[slot].is_some() {
                write_sector(device, first + slot as u64 * QFS_JOURNAL_SLOT_SECTORS, &zero)?;
            }
        }
        #[cfg(feature="qfs-performance")]
        {
            // Commits are already cleared and flushed. Clear contiguous
            // descriptor/payload pairs in runs, never past the journal.
            let zeros=[0u8;8*QFS_SECTOR_SIZE];
            let mut slot=0;
            while slot<count{
                if state.journal[slot].is_none(){slot+=1;continue;}
                let start=slot;slot+=1;
                while slot<count && slot-start<4 && state.journal[slot].is_some(){slot+=1;}
                let len=(slot-start)*2*QFS_SECTOR_SIZE;
                if device.write_sectors(first+start as u64*QFS_JOURNAL_SLOT_SECTORS,&zeros[..len]).map_err(map_device_error)?!=len{
                    return Err(FsError::Io);
                }
            }
        }
        device.flush().map_err(map_device_error)?;
        state.journal.fill(None);
        state.next_journal_slot = 0;
        state.mutation_pending = false;
        Ok(())
    }

    fn append_journal_record(
        &self,
        record: QfsJournalRecord,
        payload: Option<&[u8; QFS_SECTOR_SIZE]>,
    ) -> Result<(), VfsError> {
        let Some(device) = self.block_device else {
            return Ok(());
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(VfsError::Unsupported);
        }
        let mut state = self.state.lock();
        let journal_start = page_location_sector(&state.superblock, state.superblock.journal)
            .ok_or(VfsError::Unsupported)?;
        let slot_count = journal_slot_count(&state.superblock);
        if slot_count == 0 {
            return Err(VfsError::NoSpace);
        }
        let slot = state.next_journal_slot % slot_count;
        if state.superblock.flags & QFS_FULL_TABLE != 0 && (state.journal[slot].is_some() ||
            (record.kind() != Some(QfsJournalRecordKind::Commit) && state.journal[..slot_count].iter().filter(|r| r.is_some()).count() >= slot_count - 1)) {
            return Err(FsError::NoSpace);
        }
        let record_sector = journal_start + slot as u64 * QFS_JOURNAL_SLOT_SECTORS;
        if record_sector + QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET >= device.sector_count() {
            return Err(VfsError::NoSpace);
        }
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        serialize_journal_record(&record, &mut sector)?;
        #[cfg(feature="qfs-performance")]
        if let Some(payload)=payload{
            // No commit descriptor is published until all redo records are
            // flushed. The replay checksum rejects a torn payload.
            let mut pair=[0u8;2*QFS_SECTOR_SIZE];
            pair[..QFS_SECTOR_SIZE].copy_from_slice(&sector);
            pair[QFS_SECTOR_SIZE..].copy_from_slice(payload);
            if device.write_sectors(record_sector,&pair).map_err(map_device_error)?!=pair.len(){
                return Err(FsError::Io);
            }
        }else{write_sector(device,record_sector,&sector)?;}
        #[cfg(not(feature="qfs-performance"))]
        if let Some(payload) = payload {
            write_sector(
                device,
                record_sector + QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET,
                payload,
            )?;
        }
        #[cfg(not(feature="qfs-performance"))]
        write_sector(device, record_sector, &sector)?;
        state.journal[slot] = Some(record);
        state.next_journal_slot = (slot + 1) % slot_count;
        Ok(())
    }

    fn persist_inode_table(&self, transaction_id: QfsTransactionId) -> Result<(), FsError> {
        let Some(device) = self.block_device else { return Ok(()); };
        if device.sector_size() != QFS_SECTOR_SIZE { return Err(FsError::Unsupported); }
        let superblock = self.state.lock().superblock;
        let count = inode_table_sectors(&superblock);
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        for i in 0..count {
            let offset = i * QFS_INODES_PER_SECTOR;
            {
                let mut state = self.state.lock();
                let end = offset + QFS_INODES_PER_SECTOR;
                if !state.inode_dirty[offset..end].iter().any(|dirty| *dirty) { continue; }
                if superblock.flags & QFS_FULL_TABLE != 0 {
                    for slot in offset..end {
                        if state.inode_dirty[slot] {
                            if let Some(record) = state.inodes[slot].as_mut() {
                                record.mark_mutation(transaction_id);
                            }
                        }
                    }
                }
                // Serialize the complete cached sector, preserving its clean neighbour.
                // No disk read is needed; the cache is authoritative under operation lock.
                serialize_inode_records(&state.inodes[offset..end], &mut sector)?;
            }
            self.journal_write(transaction_id, QfsJournalRecordKind::MetadataWrite, 0, inode_sector(&superblock, i)?, &sector)?;
        }
        // Bits remain set until the commit and checkpoint are durable.
        Ok(())
    }

    fn persist_times(&self,tx:QfsTransactionId)->Result<(),FsError> {
        let sb=self.state.lock().superblock;
        if sb.flags&QFS_POSIX_TIMES==0{return Ok(());}
        for i in 0..time_table_sectors(&sb) {
            let mut sector=[0;QFS_SECTOR_SIZE];
            {
                let state=self.state.lock();
                if !state.time_dirty[i]{continue;}
                let off=i*QFS_TIMES_PER_SECTOR;
                serialize_time_sector(&state.times[off..off+QFS_TIMES_PER_SECTOR],&mut sector)?;
            }
            self.journal_write(tx,QfsJournalRecordKind::MetadataWrite,0,time_sector(&sb, i)?,&sector)?;
        }
        Ok(())
    }
    pub fn set_times(&self,path:Option<Path<'_>>,inode:Option<InodeId>,changes:[QfsTimeChange;2],
        nofollow:bool,credentials:Credentials)->Result<(),FsError> {
        let _operation=self.operation.lock();
        self.drain_pending_inner()?;
        let record={
            let state=self.state.lock();
            if let Some(p)=path {state.resolve_inode(p)?}
            else {state.inode_by_id(inode.ok_or(FsError::InvalidArgument)?).ok_or(FsError::NotFound)?}
        };
        if path.is_some()&&!nofollow&&decode_inode_kind(record.kind)==InodeKind::Symlink{return Err(FsError::Unsupported);}
        if changes==[QfsTimeChange::Omit;2]{return Ok(());}
        if self.read_only{return Err(FsError::ReadOnly);}
        if self.state.lock().superblock.flags&QFS_POSIX_TIMES==0{return Err(FsError::Unsupported);}
        let both_now=changes==[QfsTimeChange::Now;2];
        if !credentials.is_kernel&&credentials.uid!=0&&credentials.uid!=record.uid
            && (!both_now||!record.metadata().permissions.allows(credentials,AccessMode::Write)){return Err(FsError::PermissionDenied);}
        for change in changes {
            if let QfsTimeChange::Exact(t)=change {if t.nsec>=1_000_000_000{return Err(FsError::InvalidArgument);}}
        }
        let now=QfsTimestamp::now().ok_or(FsError::Unsupported)?;
        let tx=self.begin_transaction()?;
        {
            let mut state=self.state.lock();
            state.reconcile_times();
            for i in 0..state.inodes.len() {
                if state.times[i].inode!=record.inode{continue;}
                let mut t=state.times[i];
                for (j,change) in changes.iter().enumerate(){
                    let v=match change{QfsTimeChange::Omit=>continue,QfsTimeChange::Now=>now,QfsTimeChange::Exact(v)=>*v};
                    if j==0{t.atime=v;}else{t.mtime=v;}
                }
                t.ctime=now;state.set_time(i,t);
            }
        }
        self.commit_inode_transaction(tx)
    }
    fn commit_inode_transaction(&self, transaction_id: QfsTransactionId) -> Result<(), FsError> {
        let extended = self.state.lock().superblock.flags & QFS_FULL_TABLE != 0;
        if extended { self.state.lock().mutation_pending=true; }
        else { self.state.lock().mark_all_inode_mutations(transaction_id); }
        self.state.lock().reconcile_times();
        self.persist_inode_table(transaction_id)?;
        self.persist_times(transaction_id)?;
        if extended {
            let mut state = self.state.lock();
            let free = Self::free_data_sectors(&state);
            if state.table_grew || free != state.superblock.free_sectors {
                state.superblock.free_sectors = free;
                let mut sector = [0u8;QFS_SECTOR_SIZE];
                state.superblock.write_sector(&mut sector)?;
                drop(state);
                self.journal_write(transaction_id,QfsJournalRecordKind::MetadataWrite,0,QFS_SUPERBLOCK_SECTOR,&sector)?;
            }
        }
        self.commit_transaction(transaction_id)?;
        let mut state = self.state.lock();
        state.inode_dirty.fill(false);
        state.time_dirty.fill(false);
        state.table_grew = false;
        Ok(())
    }

    /// V3 data-page numbering skips book zero and each later book header.
    fn extent_start(record: QfsInodeRecord) -> Option<u64> {
        if record.extent_count != 1 { return None; }
        let e = record.extents[0];
        if e.logical_page != 0 || e.book_id == 0 || e.first_page == 0 ||
            e.first_page >= QFS_BOOK_PAGES || e.page_count == 0 { return None; }
        Some((u64::from(e.book_id) - 1) * (u64::from(QFS_BOOK_PAGES) - 1)
            + u64::from(e.first_page) - 1)
    }

    fn free_data_sectors(state: &QfsState) -> u64 {
        let mut allocated=0u64;
        for (i,r) in state.inodes.iter().enumerate() {
            let Some(record)=r else{continue;};
            if Self::extent_start(*record).is_some() &&
                !state.inodes[..i].iter().flatten().any(|other|other.inode==record.inode) {
                allocated=allocated.saturating_add(u64::from(record.extents[0].page_count));
            }
        }
        Self::data_pages(&state.superblock).saturating_sub(allocated)*u64::from(QFS_PAGE_SECTORS)
    }

    /// True capacity of extended QFS; legacy images lack allocation accounting.
    pub fn usage(&self) -> Option<(u64,u64,u64,u64)> {
        let state=self.state.lock();
        if state.superblock.flags & QFS_FULL_TABLE == 0 {return None;}
        let capacity=(inode_table_sectors(&state.superblock)*QFS_INODES_PER_SECTOR) as u64;
        let free=capacity.saturating_sub(count_options(&state.inodes) as u64);
        Some((Self::data_pages(&state.superblock)*u64::from(QFS_PAGE_SECTORS),
              Self::free_data_sectors(&state),capacity,free))
    }

    fn validate_extents(&self) -> Result<(),FsError> {
        let state=self.state.lock();
        if state.superblock.flags & QFS_FULL_TABLE == 0 {return Ok(());}
        let root=state.inode_by_id(InodeId::ROOT).ok_or(FsError::CorruptFilesystem)?;
        if decode_inode_kind(root.kind)!=InodeKind::Directory || root.parent_inode!=root.inode {return Err(FsError::CorruptFilesystem);}
        let total=Self::data_pages(&state.superblock);
        let page_bytes=u64::from(QFS_PAGE_SECTORS)*QFS_SECTOR_SIZE as u64;
        for (i,record) in state.inodes.iter().enumerate() {
            let Some(r)=record else{continue;};
            if state.superblock.version == QFS_DYNAMIC_VERSION
                && (r.links > MAX_DYNAMIC_LINKS || state.times[i].inode != r.inode) {
                return Err(FsError::CorruptFilesystem);
            }
            if r.inode!=InodeId::ROOT.raw() && r.links!=0 {
                if r.name_len==0 || r.name_len as usize>QFS_NAME_BYTES || r.name().is_empty() || r.name().contains('/') || matches!(r.name(),"."|"..") {
                    return Err(FsError::CorruptFilesystem);
                }
                let mut parent=r.parent_inode;
                let mut depth=0;
                while parent!=InodeId::ROOT.raw() {
                    let p=state.inode_by_id(InodeId::new(parent)).ok_or(FsError::CorruptFilesystem)?;
                    if decode_inode_kind(p.kind)!=InodeKind::Directory || p.links==0 || depth>=state.inodes.len() {return Err(FsError::CorruptFilesystem);}
                    parent=p.parent_inode;depth+=1;
                }
                if state.inodes[..i].iter().flatten().any(|other| other.links!=0 && other.parent_inode==r.parent_inode && other.name()==r.name()) {return Err(FsError::CorruptFilesystem);}
                if state.link_count(InodeId::new(r.inode))!=r.links {return Err(FsError::CorruptFilesystem);}
            }
            if r.extent_count==0 {
                if r.size>QFS_INLINE_DATA_BYTES as u64 && decode_inode_kind(r.kind)==InodeKind::RegularFile {return Err(FsError::CorruptFilesystem);}
                continue;
            }
            let start=Self::extent_start(*r).ok_or(FsError::CorruptFilesystem)?;
            let end=start+u64::from(r.extents[0].page_count);
            if end>total || r.size>u64::from(r.extents[0].page_count)*page_bytes {return Err(FsError::CorruptFilesystem);}
            for other in state.inodes[..i].iter().flatten() {
                if let Some(s)=Self::extent_start(*other) {
                    let e=s+u64::from(other.extents[0].page_count);
                    if other.inode==r.inode {
                        if start!=s || end!=e || r.size!=other.size {return Err(FsError::CorruptFilesystem);}
                    } else if start<e && s<end {return Err(FsError::CorruptFilesystem);}
                }
            }
        }
        Ok(())
    }

    fn data_pages(sb: &QfsSuperblock) -> u64 {
        super::qfs_format::data_pages(sb)
    }

    fn page_sector(sb: &QfsSuperblock, page: u64) -> Option<u64> {
        if page >= Self::data_pages(sb) { return None; }
        let per = u64::from(QFS_BOOK_PAGES) - 1;
        page_location_sector(sb, QfsPageLocation::new((page / per + 1) as u32, (page % per + 1) as u16))
    }

    fn find_free_run(state: &QfsState, pages: u64, reserved: &[Option<Reservation>]) -> Option<u64> {
        let mut start = 0u64;
        while start.checked_add(pages)? <= Self::data_pages(&state.superblock) {
            let end = start + pages;
            let mut next = start;
            for r in state.inodes.iter().flatten() {
                if let Some(other) = Self::extent_start(*r) {
                    let other_end = other + u64::from(r.extents[0].page_count);
                    if start < other_end && other < end { next = next.max(other_end); }
                }
            }
            for other in reserved.iter().flatten() {
                if start < other.end && other.start < end { next = next.max(other.end); }
            }
            if next == start { return Some(start); }
            start = next;
        }
        None
    }

    fn set_extent(record: &mut QfsInodeRecord, start: u64, pages: u16) {
        let per = u64::from(QFS_BOOK_PAGES) - 1;
        record.extents[0] = QfsExtentRecord {
            logical_page: 0, book_id: (start / per + 1) as u32,
            first_page: (start % per + 1) as u16, page_count: pages,
        };
        record.extent_count = 1;
        record.extent_map_version = 1;
    }

    fn extent_sector(sb: &QfsSuperblock, record: QfsInodeRecord, offset: u64) -> Option<(u64, usize)> {
        let page_bytes = u64::from(QFS_PAGE_SECTORS) * QFS_SECTOR_SIZE as u64;
        let page = offset / page_bytes;
        if page >= u64::from(record.extents[0].page_count) { return None; }
        let start = Self::extent_start(record)?;
        Some((Self::page_sector(sb, start + page)? + offset % page_bytes / QFS_SECTOR_SIZE as u64,
              (offset % QFS_SECTOR_SIZE as u64) as usize))
    }

    fn transfer_limit() -> usize {
        if cfg!(feature="qfs-large-staging") { 262144 }
        else if cfg!(feature="qfs-performance") { 65536 }
        else { 16384 }
    }

    // Bytes physically contiguous from a logical offset, stopping before
    // the next book header or extent end.
    fn contiguous_extent_bytes(record:QfsInodeRecord,offset:u64)->Option<usize>{
        let page_bytes=u64::from(QFS_PAGE_SECTORS)*QFS_SECTOR_SIZE as u64;
        let page=offset/page_bytes;
        let pages=u64::from(record.extents[0].page_count);
        if page>=pages{return None;}
        let per=u64::from(QFS_BOOK_PAGES)-1;
        let physical_page=Self::extent_start(record)?.checked_add(page)?;
        let book_left=per-physical_page%per;
        let left=book_left.min(pages-page)*page_bytes-offset%page_bytes;
        Some(left.min(Self::transfer_limit() as u64) as usize)
    }

    // A logical run can cross a reserved book header. Map each subrange
    // independently and keep the packed buffer free of metadata sectors.
    #[cfg(feature="nvme-parallel-io")]
    fn extent_batch(
        sb: &QfsSuperblock, record: QfsInodeRecord, offset: u64, remaining: usize,
    ) -> Option<([BlockExtent; 3], usize, usize)> {
        // At most two boundaries in a 256 KiB window of 63-page books.
        let mut runs = [BlockExtent { first_sector: 0, bytes: 0 }; 3];
        let limit = remaining.min(Self::transfer_limit()) / QFS_SECTOR_SIZE * QFS_SECTOR_SIZE;
        let mut total = 0;
        let mut count = 0;
        while total < limit && count < runs.len() {
            let at = offset.checked_add(total as u64)?;
            let (first_sector, within) = Self::extent_sector(sb, record, at)?;
            let bytes = (limit - total).min(Self::contiguous_extent_bytes(record, at)?);
            if within != 0 || bytes == 0 || bytes % QFS_SECTOR_SIZE != 0 { return None; }
            runs[count] = BlockExtent { first_sector, bytes };
            total += bytes;
            count += 1;
        }
        (count > 1).then_some((runs, count, total))
    }

    /// Pure allocation plan over both committed and in-flight data runs.
    fn plan_extent(
        state: &QfsState, mut record: QfsInodeRecord, end: u64,
        reserved: &[Option<Reservation>],
    ) -> Result<QfsInodeRecord, FsError> {
        if end <= QFS_INLINE_DATA_BYTES as u64 { return Ok(record); }
        let page_bytes = u64::from(QFS_PAGE_SECTORS) * QFS_SECTOR_SIZE as u64;
        let pages = end.checked_add(page_bytes - 1).ok_or(FsError::NoSpace)? / page_bytes;
        let pages16 = u16::try_from(pages).map_err(|_| FsError::NoSpace)?;
        if record.extent_count != 0 && record.extents[0].page_count >= pages16 {
            return Ok(record);
        }
        let extension = Self::extent_start(record).filter(|&start| {
            let end = start + pages;
            end <= Self::data_pages(&state.superblock)
                && !reserved.iter().flatten().any(|r| start < r.end && r.start < end)
                && !state.inodes.iter().flatten().any(|r| r.inode != record.inode &&
                    Self::extent_start(*r).is_some_and(|s| s < end && start < s + u64::from(r.extents[0].page_count)))
        });
        let start = extension.or_else(|| Self::find_free_run(state, pages, reserved))
            .ok_or(FsError::NoSpace)?;
        Self::set_extent(&mut record, start, pages16);
        Ok(record)
    }

    fn reserve_extent(&self, record: &mut QfsInodeRecord, end: u64) -> Result<(), FsError> {
        let planned = Self::plan_extent(&self.state.lock(), *record, end, &[])?;
        self.initialize_extent(*record, planned)?;
        *record = planned;
        Ok(())
    }

    /// Initialize the reserved run before publication. The old run remains
    /// referenced until commit, even while other writers prepare their data.
    fn initialize_extent(&self, before: QfsInodeRecord, planned: QfsInodeRecord) -> Result<(), FsError> {
        if before.extents == planned.extents { return Ok(()); }
        let device = self.block_device.ok_or(FsError::NoSpace)?;
        let sb = self.state.lock().superblock;
        let start = Self::extent_start(planned).ok_or(FsError::CorruptFilesystem)?;
        let pages = u64::from(planned.extents[0].page_count);
        let old = Self::extent_start(before);
        let old_pages = if old.is_some() { u64::from(before.extents[0].page_count) } else { 0 };
        #[cfg(feature="qfs-performance")]
        self.data_cache.lock().clear();
        const PAGE_BYTES: usize = QFS_PAGE_SECTORS as usize * QFS_SECTOR_SIZE;
        let mut page = [0u8; PAGE_BYTES];
        let first = if old == Some(start) { old_pages } else { 0 };
        let mut p=first;
        static ZERO_RUN:[u8;16*PAGE_BYTES]=[0;16*PAGE_BYTES];
        while p<pages {
            let target=Self::page_sector(&sb,start+p).ok_or(FsError::NoSpace)?;
            if p<old_pages{
                let source=Self::page_sector(&sb,old.ok_or(FsError::CorruptFilesystem)?+p)
                    .ok_or(FsError::CorruptFilesystem)?;
                if device.read_sectors(source,&mut page).map_err(map_device_error)?!=PAGE_BYTES ||
                   device.write_sectors(target,&page).map_err(map_device_error)?!=PAGE_BYTES{
                    return Err(FsError::Unsupported);
                }
                p+=1;
            }else{
                let per=u64::from(QFS_BOOK_PAGES)-1;
                let run=(pages-p).min(per-(start+p)%per).min(16);
                let count=run as usize*PAGE_BYTES;
                if device.write_sectors(target,&ZERO_RUN[..count]).map_err(map_device_error)?!=count{
                    return Err(FsError::Unsupported);
                }
                p+=run;
            }
        }
        Ok(())
    }

    /// Ordered-data writes: new sectors are initialized and flushed before
    /// committing inode metadata. Existing data overwrites are not atomic.
    fn write_extent_bytes(&self, record: &mut QfsInodeRecord, offset: u64, data: &[u8]) -> Result<(), FsError> {
        let sb = self.state.lock().superblock;
        let mut written = 0usize;
        while written < data.len() {
            let absolute = offset + written as u64;
            if absolute < QFS_INLINE_DATA_BYTES as u64 {
                let start = absolute as usize;
                let n = min(data.len() - written, QFS_INLINE_DATA_BYTES - start);
                record.inline_data[start..start+n].copy_from_slice(&data[written..written+n]);
                record.inline_data_len = max_u16(record.inline_data_len, (start+n) as u16);
                written += n;
            } else {
                let device = self.block_device.ok_or(FsError::NoSpace)?;
                let (target, at) = Self::extent_sector(&sb, *record, absolute).ok_or(FsError::NoSpace)?;
                // Coalesce across contiguous pages but never cross a book header.
                let remaining = data.len() - written;
                if at == 0 && remaining >= QFS_SECTOR_SIZE {
                    let left=Self::contiguous_extent_bytes(*record,absolute).ok_or(FsError::NoSpace)?;
                    let n = min(remaining, left) / QFS_SECTOR_SIZE * QFS_SECTOR_SIZE;
                    #[cfg(feature="nvme-parallel-io")]
                    if n + QFS_SECTOR_SIZE <= remaining.min(Self::transfer_limit()) {
                        let (runs, count, total) = Self::extent_batch(&sb, *record, absolute, remaining)
                            .ok_or(FsError::NoSpace)?;
                        let runs = &runs[..count];
                        #[cfg(feature="qfs-performance")]
                        for run in runs { self.data_cache.lock().invalidate(run.first_sector, run.bytes); }
                        let bytes = &data[written..written + total];
                        if device.write_extents(runs, bytes).map_err(map_device_error)? != total {
                            return Err(FsError::Unsupported);
                        }
                        #[cfg(feature="qfs-performance")]
                        {
                            let mut at = 0;
                            for run in runs {
                                self.data_cache.lock().insert(run.first_sector, &bytes[at..at + run.bytes]);
                                at += run.bytes;
                            }
                        }
                        written += total;
                        continue;
                    }
                    #[cfg(feature="qfs-performance")]
                    self.data_cache.lock().invalidate(target,n);
                    #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
                    if !cfg!(feature="nvme-parallel-io") && n>=2*AP_IO_BYTES{
                        let count=2*AP_IO_BYTES;
                        if let Some(result)=self.ap_write_pair(target,&data[written..written+count]){
                            result?;
                            #[cfg(feature="qfs-performance")]
                            self.data_cache.lock().insert(target,&data[written..written+count]);
                            written+=count;continue;
                        }
                    }
                    if device.write_sectors(target, &data[written..written+n]).map_err(map_device_error)? != n {
                        return Err(FsError::Unsupported);
                    }
                    #[cfg(feature="qfs-performance")]
                    self.data_cache.lock().insert(target,&data[written..written+n]);
                    written += n;
                } else {
                    let n = min(remaining, QFS_SECTOR_SIZE-at);
                    let mut sector = [0u8; QFS_SECTOR_SIZE];
                    read_sector(device,target,&mut sector)?;
                    sector[at..at+n].copy_from_slice(&data[written..written+n]);
                    #[cfg(feature="qfs-performance")]
                    self.data_cache.lock().invalidate(target,QFS_SECTOR_SIZE);
                    write_sector(device,target,&sector)?;
                    #[cfg(feature="qfs-performance")]
                    self.data_cache.lock().insert(target,&sector);
                    written += n;
                }
            }
        }
        Ok(())
    }

    fn update_file_data(&self, record: QfsInodeRecord) {
        let mut state = self.state.lock();
        // Hard-link records share the data mapping and file contents.
        for slot in 0..state.inodes.len() {
            if let Some(mut entry) = state.inodes[slot].filter(|r| r.inode == record.inode) {
                entry.size = record.size;
                entry.inline_data_len = record.inline_data_len;
                entry.inline_data = record.inline_data;
                entry.extent_count = record.extent_count;
                entry.extent_map_version = record.extent_map_version;
                entry.extents = record.extents;
                state.set_inode(slot, Some(entry));
            }
        }
        state.stamp(record.inode,true);
    }

    fn extend_zeros(&self, record: &mut QfsInodeRecord, end: u64) -> Result<(), FsError> {
        let zero = [0u8; QFS_PAGE_SECTORS as usize * QFS_SECTOR_SIZE];
        let mut pos = record.size;
        while pos < end {
            let n = min(end-pos, zero.len() as u64) as usize;
            self.write_extent_bytes(record,pos,&zero[..n])?;
            pos += n as u64;
        }
        Ok(())
    }

    fn write_v3(&self, file: &File, data: &[u8], offset: u64) -> Result<usize, FsError> {
        self.ensure_clean_mutation()?;
        if !file.mode().can_write(){return Err(FsError::PermissionDenied);}
        let before = self.lookup_inode_record(file.inode())?;
        if decode_inode_kind(before.kind) != InodeKind::RegularFile { return Err(FsError::InvalidArgument); }
        let end = offset.checked_add(data.len() as u64).ok_or(FsError::NoSpace)?;
        let mut record = Self::plan_extent(&self.state.lock(), before, end, &[])?;
        self.prepare_data(before, &mut record, offset, data)?;
        self.publish_data(record)?;
        Ok(data.len())
    }

    fn prepare_data(
        &self, before: QfsInodeRecord, record: &mut QfsInodeRecord, offset: u64, data: &[u8],
    ) -> Result<(), FsError> {
        self.file_pages.invalidate(Some(InodeId::new(before.inode)));
        self.initialize_extent(before, *record)?;
        self.extend_zeros(record, offset)?;
        self.write_extent_bytes(record, offset, data)?;
        record.size = record.size.max(offset + data.len() as u64);
        if let Some(device) = self.block_device { device.flush().map_err(map_device_error)?; }
        Ok(())
    }

    fn publish_data(&self, record: QfsInodeRecord) -> Result<(), FsError> {
        let tx = self.begin_transaction()?;
        self.update_file_data(record);
        self.commit_inode_transaction(tx)
    }

    fn truncate_v3(&self, mut record: QfsInodeRecord, size: u64) -> Result<(), FsError> {
        #[cfg(feature = "qfs-mtss-workers")]
        let _inode=self.inode_gate(record.inode).write();
        self.ensure_clean_mutation()?;
        if decode_inode_kind(record.kind) != InodeKind::RegularFile { return Err(FsError::InvalidArgument); }
        if size > record.size {
            self.reserve_extent(&mut record,size)?;
            self.extend_zeros(&mut record,size)?;
        }
        record.size = size;
        record.inline_data_len = min(record.inline_data_len as u64,size) as u16;
        record.inline_data[record.inline_data_len as usize..].fill(0);
        if size <= QFS_INLINE_DATA_BYTES as u64 {
            record.extent_count = 0;
            record.extent_map_version = 0;
            record.extents = [QfsExtentRecord::empty();2];
        } else {
            let page_bytes = u64::from(QFS_PAGE_SECTORS) * QFS_SECTOR_SIZE as u64;
            record.extents[0].page_count = ((size + page_bytes - 1) / page_bytes) as u16;
        }
        if let Some(device) = self.block_device { device.flush().map_err(map_device_error)?; }
        let tx = self.begin_transaction()?;
        self.update_file_data(record);
        self.commit_inode_transaction(tx)
    }

    fn create_regular(&self, path: Path<'_>, mode: Permissions, credentials: Credentials) -> Result<InodeId, FsError> {
        if self.read_only { return Err(FsError::ReadOnly); }
        let (parent,name,name_len) = self.parent_and_name(path)?;
        let inode = {
            let state = self.state.lock();
            let directory = state.inode_by_id(parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(directory.kind) != InodeKind::Directory { return Err(FsError::NotDirectory); }
            if !directory.metadata().permissions.allows(credentials,AccessMode::Write) ||
               !directory.metadata().permissions.allows(credentials,AccessMode::Execute) {
                return Err(FsError::PermissionDenied);
            }
            let component = core::str::from_utf8(&name[..name_len as usize]).map_err(|_| FsError::InvalidArgument)?;
            if state.child_by_name(parent,component).is_some() { return Err(FsError::AlreadyExists); }
            state.next_inode_id()?
        };
        self.file_pages.invalidate(Some(inode));
        let mut record = QfsInodeRecord {
            inode: inode.raw(), object_id: inode.raw(), parent_inode: parent.raw(),
            kind: encode_inode_kind(InodeKind::RegularFile),name_len,
            metadata_flags: QFS_OBJECT_SERVICE_AWARE, mode: mode.bits(), uid: credentials.uid,
            gid: credentials.gid, links: 1, name, ..QfsInodeRecord::empty()
        };
        record.refresh_path_identity();
        let tx = self.begin_transaction()?;
        {
            let mut state=self.state.lock();
            let slot = state.allocate_inode_slot()?;
            state.set_inode(slot, Some(record));
            state.stamp(parent.raw(),true);
        }
        self.commit_inode_transaction(tx)?;
        Ok(inode)
    }

    fn parent_and_name(
        &self,
        path: Path<'_>,
    ) -> Result<(InodeId, [u8; QFS_NAME_BYTES], u8), FsError> {
        if path.is_root() {
            return Err(FsError::InvalidArgument);
        }
        let mut components = path.components();
        let mut current = InodeId::ROOT;
        let mut pending = components.next().ok_or(FsError::InvalidArgument)?;
        while let Some(next) = components.next() {
            let state = self.state.lock();
            let parent = state.inode_by_id(current).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            current = InodeId::new(
                state
                    .child_by_name(current, pending)
                    .ok_or(FsError::NotFound)?
                    .inode,
            );
            pending = next;
        }
        if pending.len() > QFS_NAME_BYTES {
            return Err(FsError::NameTooLong);
        }
        let mut name = [0u8; QFS_NAME_BYTES];
        name[..pending.len()].copy_from_slice(pending.as_bytes());
        Ok((current, name, pending.len() as u8))
    }

    fn data_sector_for_offset(
        state: &QfsState,
        record: QfsInodeRecord,
        offset: u64,
    ) -> Option<(u64, usize)> {
        let page_bytes = state.superblock.page_sectors as u64 * QFS_SECTOR_SIZE as u64;
        if page_bytes == 0 {
            return None;
        }
        let logical_page = offset / page_bytes;
        let offset_in_page = offset % page_bytes;
        let mut idx = if record.chapter_count == 0 {
            0usize
        } else {
            record.first_chapter as usize
        };
        let end = if record.chapter_count == 0 {
            QFS_MAX_CHAPTER_INDEX_ENTRIES
        } else {
            min(
                QFS_MAX_CHAPTER_INDEX_ENTRIES,
                record.first_chapter.saturating_add(record.chapter_count) as usize,
            )
        };
        while idx < end {
            if let Some(entry) = state.chapter_index[idx] {
                let in_range = logical_page >= entry.logical_page
                    && logical_page < entry.logical_page.saturating_add(entry.page_count as u64);
                if entry.inode == record.inode && in_range {
                    let page = entry
                        .first_page
                        .saturating_add((logical_page - entry.logical_page) as u16);
                    if let Some(page_sector) = page_location_sector(
                        &state.superblock,
                        QfsPageLocation::new(entry.book_id, page),
                    ) {
                        return Some((
                            page_sector + offset_in_page / QFS_SECTOR_SIZE as u64,
                            (offset_in_page % QFS_SECTOR_SIZE as u64) as usize,
                        ));
                    }
                }
            }
            idx += 1;
        }
        None
    }

    fn write_record_data(
        &self,
        transaction_id: QfsTransactionId,
        record: QfsInodeRecord,
        data: &[u8],
        offset: u64,
    ) -> Result<usize, FsError> {
        let Some(device) = self.block_device else {
            return Err(FsError::NoSpace);
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(FsError::Unsupported);
        }
        let mut written = 0usize;
        while written < data.len() {
            let absolute = offset.saturating_add(written as u64);
            let (sector_number, sector_offset) = {
                let state = self.state.lock();
                Self::data_sector_for_offset(&state, record, absolute).ok_or(FsError::NoSpace)?
            };
            let mut sector = [0u8; QFS_SECTOR_SIZE];
            read_sector(device, sector_number, &mut sector)?;
            let to_copy = min(data.len() - written, QFS_SECTOR_SIZE - sector_offset);
            sector[sector_offset..sector_offset + to_copy]
                .copy_from_slice(&data[written..written + to_copy]);
            self.journal_write(
                transaction_id,
                QfsJournalRecordKind::DataWrite,
                record.inode,
                sector_number,
                &sector,
            )?;
            written += to_copy;
        }
        Ok(written)
    }

    #[cfg(test)]
    pub(crate) fn create_test_file(
        &self,
        parent: InodeId,
        name_str: &str,
        mode: Permissions,
        data: &[u8],
        credentials: Credentials,
    ) -> Result<InodeId, FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let name_bytes = name_str.as_bytes();
        if name_bytes.is_empty() || name_bytes.len() > QFS_NAME_BYTES {
            return Err(FsError::InvalidPath(
                crate::kernel::fs::PathError::InvalidByte,
            ));
        }
        let transaction_id = if self.block_device.is_some() {
            self.begin_transaction()?
        } else {
            0
        };
        let inode = {
            let mut state = self.state.lock();
            let parent_record = state.inode_by_id(parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent_record.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            if state.child_by_name(parent, name_str).is_some() {
                return Err(FsError::AlreadyExists);
            }
            let inode = state.next_inode_id()?.raw();
            let slot = state.allocate_inode_slot()?;
            let mut name = [0u8; QFS_NAME_BYTES];
            name[..name_bytes.len()].copy_from_slice(name_bytes);
            let mut inline_data = [0u8; QFS_INLINE_DATA_BYTES];
            let inline_len = min(data.len(), QFS_INLINE_DATA_BYTES);
            inline_data[..inline_len].copy_from_slice(&data[..inline_len]);
            let mut record = QfsInodeRecord {
                inode,
                object_id: inode,
                parent_inode: parent.raw(),
                kind: encode_inode_kind(InodeKind::RegularFile),
                name_len: name_bytes.len() as u8,
                metadata_flags: QFS_OBJECT_SERVICE_AWARE,
                mode: mode.bits(),
                uid: credentials.uid,
                gid: credentials.gid,
                links: 1,
                size: data.len() as u64,
                name,
                inline_data_len: inline_len as u16,
                inline_data,
                ..QfsInodeRecord::empty()
            };
            record.refresh_path_identity();
            state.set_inode(slot, Some(record));
            InodeId::new(inode)
        };
        if self.block_device.is_some() {
            self.commit_inode_transaction(transaction_id)?;
        }
        Ok(inode)
    }

    pub fn refresh_from_block_device(&self) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.file_pages.invalidate(None);
        #[cfg(feature="qfs-performance")]
        self.data_cache.lock().clear();
        let Some(device) = self.block_device else {
            return Ok(());
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(FsError::Unsupported);
        }
        if device.sector_count() == 0 {
            return Err(FsError::NoSpace);
        }

        let mut sector = [0u8; QFS_SECTOR_SIZE];
        read_sector(device, QFS_SUPERBLOCK_SECTOR, &mut sector)?;
        let superblock = parse_superblock(&sector)?;
        let journal_page = if superblock.flags & QFS_LARGE_TABLE != 0 { 24 } else { 8 };
        if superblock.flags & QFS_FULL_TABLE != 0 && (superblock.page_sectors != QFS_PAGE_SECTORS || superblock.book_pages != QFS_BOOK_PAGES || superblock.total_books == 0 || superblock.total_sectors != 1 + u64::from(superblock.total_books)*u64::from(QFS_BOOK_PAGES)*u64::from(QFS_PAGE_SECTORS) || superblock.total_sectors > device.sector_count() || superblock.inode_table != QfsPageLocation::new(0,1) || superblock.journal != QfsPageLocation::new(0,journal_page)) {
            return Err(FsError::CorruptFilesystem);
        }
        let mut next = QfsState::new();
        next.mounted = true;
        next.superblock = superblock;

        let books_to_cache = min(superblock.total_books as usize, QFS_MAX_BOOKS);
        let mut book_idx = 0usize;
        while book_idx < books_to_cache {
            let book_start = book_start_sector(&superblock, book_idx as u32);
            if book_start < device.sector_count() {
                sector.fill(0);
                read_sector(device, book_start, &mut sector)?;
                let header = parse_book_header(&sector)?;
                if header.book_id == book_idx as u32 {
                    next.book_headers[book_idx] = Some(header);

                    let index_sector = book_start + QFS_BOOK_HEADER_SECTORS;
                    if index_sector < device.sector_count() {
                        sector.fill(0);
                        read_sector(device, index_sector, &mut sector)?;
                        parse_book_index_entries(
                            &sector,
                            min(
                                header.index_entry_count as usize,
                                QFS_MAX_BOOK_INDEX_ENTRIES,
                            ),
                            &mut next.book_index,
                        )?;
                    }
                }
            }
            book_idx += 1;
        }

        // Writable mounts load tables after replay. A committed update may
        // have only partially reached the home sectors.
        if self.read_only || journal_slot_count(&superblock) == 0 ||
            page_location_sector(&superblock, superblock.journal).is_none() {
            next.load_tables(device)?;
        }

        *self.state.lock() = next;
        self.replay_journal_inner()?;
        self.validate_extents()?;
        if !self.read_only && superblock.flags & QFS_FULL_TABLE != 0 {
            // No open descriptors survive remount. Reclaim orphaned records.
            // Limit each batch to the journal even for widely scattered orphans.
            while self.state.lock().inodes.iter().flatten().any(|r| r.links == 0) {
                let tx=self.begin_transaction()?;
                {
                    let mut state = self.state.lock();
                    let mut budget = (journal_slot_count(&state.superblock) - 3) / 2;
                    for slot in 0..state.inodes.len() {
                        if state.inodes[slot].is_some_and(|r| r.links==0) {
                            state.set_inode(slot, None);
                            budget -= 1;
                            if budget == 0 { break; }
                        }
                    }
                }
                self.commit_inode_transaction(tx)?;
            }
        }
        Ok(())
    }
}

impl QfsFileSystem {
    fn root_inode_inner(&self) -> InodeId {
        InodeId::ROOT
    }

    fn super_block_inner(&self) -> SuperBlock {
        let state = self.state.lock();
        let mut super_block = SuperBlock::new(InodeId::new(state.superblock.root_inode));
        super_block.device = self.device_id;
        super_block.block_size = state.superblock.sector_size as u32;
        super_block.total_blocks = state.superblock.total_sectors;
        super_block.free_blocks = if state.superblock.flags & QFS_FULL_TABLE != 0 {Self::free_data_sectors(&state)} else {state.superblock.free_sectors};
        super_block.read_only = self.read_only;
        super_block
    }

    fn lookup_inner(&self, path: Path<'_>) -> Result<InodeMetadata, FsError> {
        let state = self.state.lock();
        Ok(Self::posix_metadata(&state, state.resolve_inode(path)?))
    }

    fn open_inner(&self, path: Path<'_>, flags: OpenFlags, credentials: Credentials) -> Result<File,FsError> {
        self.open_with_mode_inner(path,flags,Permissions::new(0o666,credentials.uid,credentials.gid),credentials)
    }

    fn open_with_mode_inner(&self,path: Path<'_>,flags: OpenFlags,mode: Permissions,credentials: Credentials) -> Result<File,FsError> {
        let writing = flags.access_mode().can_write();
        if self.read_only && (writing || flags.contains(OpenFlags::CREATE) || flags.contains(OpenFlags::TRUNCATE)) {
            return Err(FsError::ReadOnly);
        }
        let existing = self.lookup_inner(path);
        let inode = match existing {
            Ok(metadata) => {
                if flags.contains(OpenFlags::CREATE) && flags.contains(OpenFlags::EXCLUSIVE) { return Err(FsError::AlreadyExists); }
                if flags.contains(OpenFlags::DIRECTORY) && metadata.kind != InodeKind::Directory { return Err(FsError::NotDirectory); }
                if writing && metadata.kind == InodeKind::Directory { return Err(FsError::IsDirectory); }
                if metadata.kind == InodeKind::Symlink { return Err(FsError::Unsupported); }
                let access = match flags.access_mode() { FileMode::ReadOnly=>AccessMode::Read, FileMode::WriteOnly=>AccessMode::Write, FileMode::ReadWrite=>AccessMode::ReadWrite };
                if !metadata.permissions.allows(credentials,access) { return Err(FsError::PermissionDenied); }
                if flags.contains(OpenFlags::TRUNCATE) {
                    if !writing { return Err(FsError::InvalidArgument); }
                    self.truncate_inner(path,0,credentials)?;
                }
                metadata.id
            }
            Err(FsError::NotFound) if flags.contains(OpenFlags::CREATE) => {
                if flags.contains(OpenFlags::DIRECTORY) { return Err(FsError::NotDirectory); }
                self.create_regular(path,mode,credentials)?
            }
            Err(error) => return Err(error),
        };
        if !self.read_only {
            let mut state = self.state.lock();
            if let Some((_,count)) = state.open_refs.iter_mut().flatten().find(|(id,_)| *id == inode) {
                *count = count.checked_add(1).ok_or(FsError::NoSpace)?;
            } else {
                let slot = state.open_refs.iter_mut().find(|s| s.is_none()).ok_or(FsError::NoSpace)?;
                *slot = Some((inode,1));
            }
        }
        Ok(File::with_flags(inode,flags).with_path(path))
    }

    fn close_inner(&self,file: File) -> Result<(),FsError> {
        let inode = file.inode();
        let orphan = {
            let mut state = self.state.lock();
            if let Some(slot) = state.open_refs.iter_mut().find(|s| s.is_some_and(|(id,_)| id==inode)) {
                let (_,count) = slot.ok_or(FsError::InvalidHandle)?;
                if count > 1 { *slot=Some((inode,count-1)); return Ok(()); }
                *slot=None;
            } else { return Ok(()); }
            state.inode_by_id(inode).is_some_and(|r| r.links==0)
        };
        if orphan {
            let tx=self.begin_transaction()?;
            let mut state=self.state.lock();
            if let Some(slot)=state.inode_slot_by_id(inode){state.set_inode(slot, None);}
            drop(state);
            self.commit_inode_transaction(tx)?;
        }
        Ok(())
    }

    fn lookup_inode_inner(&self, inode: InodeId) -> Result<InodeMetadata, FsError> {
        let state = self.state.lock();
        state.inode_by_id(inode)
            .map(|record| Self::posix_metadata(&state, record))
            .ok_or(FsError::NotFound)
    }

    /// Pin a coherent private mapping while the volume gate excludes writes
    /// and after the same deferred-write barrier as an ordinary read.
    pub(crate) fn pin_file_pages(&self, file: &File, offset: u64, length: usize)
        -> Result<Option<FilePages>, FsError>
    {
        if !file.mode().can_read() { return Err(FsError::PermissionDenied); }
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        let record = self.lookup_inode_record(file.inode())?;
        if decode_inode_kind(record.kind) != InodeKind::RegularFile {
            return Err(FsError::InvalidArgument);
        }
        let pages = self.file_pages.pin(file.inode(), record.size, offset, length,
            |at, dst| self.pread_inner(file, dst, at))?;
        if pages.is_some() { self.record_access(file, length)?; }
        Ok(pages)
    }

    fn record_access(&self, file: &File, n: usize) -> Result<(), FsError> {
        // Relatime avoids a transaction for every read.
        if n!=0&&!self.read_only {
            if let Some(now)=QfsTimestamp::now(){
                let due={
                    let state=self.state.lock();
                    state.superblock.flags&QFS_POSIX_TIMES!=0&&state.inode_slot_by_id(file.inode()).is_some_and(|i|{
                        let t=state.times[i];t.atime<t.mtime||t.atime<t.ctime||now.sec.saturating_sub(t.atime.sec)>=86400
                    })
                };
                if due{
                    let tx=self.begin_transaction()?;
                    {
                        let mut state=self.state.lock();
                        for i in 0..state.inodes.len() {
                            if state.times[i].inode==file.inode().raw(){
                                let mut t=state.times[i];t.atime=now;state.set_time(i,t);
                            }
                        }
                    }
                    self.commit_inode_transaction(tx)?;
                }
            }
        }
        Ok(())
    }

    fn pread_inner(&self, file: &File, buffer: &mut [u8], offset: u64) -> Result<usize, FsError> {
        #[cfg(feature = "qfs-mtss-workers")]
        let _inode=self.inode_gate(file.inode().raw()).read();
        if !file.mode().can_read() { return Err(FsError::InvalidHandle); }
        let state = self.state.lock();
        let record = state.inode_by_id(file.inode()).ok_or(FsError::NotFound)?;
        if decode_inode_kind(record.kind) == InodeKind::Directory {
            return Err(FsError::IsDirectory);
        }
        if offset >= record.size || buffer.is_empty() {
            return Ok(0);
        }
        let available = min((record.size - offset) as usize, buffer.len());
        #[cfg(feature="qfs-performance")]
        let ahead={
            let mut pattern=self.read_pattern.lock();
            let streak=if pattern.0==record.inode&&pattern.1==offset{pattern.2.saturating_add(1)}else{0};
            *pattern=(record.inode,offset+available as u64,streak);
            if streak>=4{8192}else if streak>=2{4096}else{0}
        };
        if state.superblock.flags & QFS_FULL_TABLE != 0 {
            let sb = state.superblock;
            drop(state);
            let mut read = 0usize;
            while read < available {
                let at = offset + read as u64;
                if at < QFS_INLINE_DATA_BYTES as u64 {
                    let start = at as usize;
                    let n = min(available-read,QFS_INLINE_DATA_BYTES-start);
                    buffer[read..read+n].copy_from_slice(&record.inline_data[start..start+n]);
                    read += n;
                } else {
                    let device = self.block_device.ok_or(FsError::CorruptFilesystem)?;
                    let (target,pos) = Self::extent_sector(&sb,record,at).ok_or(FsError::CorruptFilesystem)?;
                    let remaining = available - read;
                    if pos == 0 && remaining >= QFS_SECTOR_SIZE {
                        let left=Self::contiguous_extent_bytes(record,at).ok_or(FsError::CorruptFilesystem)?;
                        let n = min(remaining,left) / QFS_SECTOR_SIZE * QFS_SECTOR_SIZE;
                        #[cfg(feature="qfs-performance")]
                        if self.data_cache.lock().copy(target,&mut buffer[read..read+n]){
                            read+=n;continue;
                        }
                        #[cfg(feature="nvme-parallel-io")]
                        if n + QFS_SECTOR_SIZE <= remaining.min(Self::transfer_limit()) {
                            let (runs, count, total) = Self::extent_batch(&sb, record, at, remaining)
                                .ok_or(FsError::CorruptFilesystem)?;
                            let bytes = &mut buffer[read..read + total];
                            if device.read_extents(&runs[..count], bytes).map_err(map_device_error)? != total {
                                return Err(FsError::Unsupported);
                            }
                            #[cfg(feature="qfs-performance")]
                            {
                                let mut at = 0;
                                for run in &runs[..count] {
                                    self.data_cache.lock().insert(run.first_sector, &bytes[at..at + run.bytes]);
                                    at += run.bytes;
                                }
                            }
                            read += total;
                            continue;
                        }
                        #[cfg(feature="qfs-performance")]
                        if ahead>n{
                            let speculative=(ahead.min(left).min((record.size-at) as usize)/QFS_SECTOR_SIZE)*QFS_SECTOR_SIZE;
                            if speculative>n{
                                let mut scratch=[0u8;8192];
                                if device.read_sectors(target,&mut scratch[..speculative]).ok()==Some(speculative){
                                    buffer[read..read+n].copy_from_slice(&scratch[..n]);
                                    self.data_cache.lock().insert(target,&scratch[..speculative]);
                                    read+=n;continue;
                                }
                                // A speculative failure must not fail a valid smaller read.
                            }
                        }
                        #[cfg(all(feature="qfs-mtss-workers",target_os="none",not(feature="emergency-boot"),not(test)))]
                        if !cfg!(feature="nvme-parallel-io") && n>=2*AP_IO_BYTES {
                            let count=2*AP_IO_BYTES;
                            if let Some(result)=self.ap_read_pair(file.inode().raw(),target,&mut buffer[read..read+count]){
                                result?;
                                #[cfg(feature="qfs-performance")]
                                self.data_cache.lock().insert(target,&buffer[read..read+count]);
                                read+=count;continue;
                            }
                        }
                        if device.read_sectors(target,&mut buffer[read..read+n]).map_err(map_device_error)? != n {
                            return Err(FsError::Unsupported);
                        }
                        #[cfg(feature="qfs-performance")]
                        self.data_cache.lock().insert(target,&buffer[read..read+n]);
                        read += n;
                    } else {
                        let mut sector = [0u8;QFS_SECTOR_SIZE];
                        #[cfg(feature="qfs-performance")]
                        let cached=self.data_cache.lock().copy(target,&mut sector);
                        #[cfg(not(feature="qfs-performance"))]
                        let cached=false;
                        if !cached{
                            read_sector(device,target,&mut sector)?;
                            #[cfg(feature="qfs-performance")]
                            self.data_cache.lock().insert(target,&sector);
                        }
                        let n = min(remaining,QFS_SECTOR_SIZE-pos);
                        buffer[read..read+n].copy_from_slice(&sector[pos..pos+n]);
                        read += n;
                    }
                }
            }
            return Ok(read);
        }
        let inline_len = min(record.inline_data_len as usize, QFS_INLINE_DATA_BYTES);
        if (offset as usize) < inline_len {
            let to_copy = min(available, inline_len - offset as usize);
            let start = offset as usize;
            buffer[..to_copy].copy_from_slice(&record.inline_data[start..start + to_copy]);
            return Ok(to_copy);
        }
        let Some(device) = self.block_device else {
            return Ok(0);
        };
        if device.sector_size() != QFS_SECTOR_SIZE {
            return Err(FsError::Unsupported);
        }
        let mut read = 0usize;
        drop(state);
        while read < available {
            let absolute = offset.saturating_add(read as u64);
            let (sector_number, sector_offset) = {
                let state = self.state.lock();
                Self::data_sector_for_offset(&state, record, absolute).ok_or(FsError::NoSpace)?
            };
            let mut sector = [0u8; QFS_SECTOR_SIZE];
            read_sector(device, sector_number, &mut sector)?;
            let to_copy = min(available - read, QFS_SECTOR_SIZE - sector_offset);
            buffer[read..read + to_copy]
                .copy_from_slice(&sector[sector_offset..sector_offset + to_copy]);
            read += to_copy;
        }
        Ok(read)
    }

    fn pwrite_inner(&self, file: &File, data: &[u8], offset: u64) -> Result<usize, FsError> {
        #[cfg(feature = "qfs-mtss-workers")]
        let _inode=self.inode_gate(file.inode().raw()).write();
        if !file.mode().can_write() { return Err(FsError::InvalidHandle); }
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 {
            return self.write_v3(file,data,offset);
        }
        self.file_pages.invalidate(Some(file.inode()));
        let initial_record = {
            let state = self.state.lock();
            let record = state.inode_by_id(file.inode()).ok_or(FsError::NotFound)?;
            if decode_inode_kind(record.kind) == InodeKind::Directory {
                return Err(FsError::IsDirectory);
            }
            record
        };
        if offset.saturating_add(data.len() as u64) > QFS_INLINE_DATA_BYTES as u64 {
            if self.block_device.is_none() {
                return Err(FsError::NoSpace);
            }
            let mut checked = if (offset as usize) < QFS_INLINE_DATA_BYTES {
                QFS_INLINE_DATA_BYTES - offset as usize
            } else {
                0usize
            };
            while checked < data.len() {
                let absolute = offset.saturating_add(checked as u64);
                let state = self.state.lock();
                Self::data_sector_for_offset(&state, initial_record, absolute)
                    .ok_or(FsError::NoSpace)?;
                checked = checked.saturating_add(QFS_SECTOR_SIZE);
            }
        }
        let transaction_id = self.begin_transaction()?;
        let mut wrote_inline = 0usize;
        let record = {
            let mut state = self.state.lock();
            let slot = state
                .inode_slot_by_id(file.inode())
                .ok_or(FsError::NotFound)?;
            let mut record = state.inodes[slot].ok_or(FsError::NotFound)?;
            if (offset as usize) < QFS_INLINE_DATA_BYTES {
                wrote_inline = min(data.len(), QFS_INLINE_DATA_BYTES - offset as usize);
                let start = offset as usize;
                record.inline_data[start..start + wrote_inline]
                    .copy_from_slice(&data[..wrote_inline]);
                record.inline_data_len =
                    max_u16(record.inline_data_len, (start + wrote_inline) as u16);
            }
            record.size = max_u64(record.size, offset.saturating_add(data.len() as u64));
            state.set_inode(slot, Some(record));
            record
        };
        let mut written = wrote_inline;
        if written < data.len() {
            written += self.write_record_data(
                transaction_id,
                record,
                &data[written..],
                offset.saturating_add(written as u64),
            )?;
        }
        self.commit_inode_transaction(transaction_id)?;
        Ok(written)
    }

    fn mkdir_inner(
        &self,
        path: Path<'_>,
        mode: Permissions,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let (parent, name, name_len) = self.parent_and_name(path)?;
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let parent_record = state.inode_by_id(parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent_record.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            if !parent_record.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let name_str = core::str::from_utf8(&name[..name_len as usize]).unwrap_or("");
            if state.child_by_name(parent, name_str).is_some() {
                return Err(FsError::AlreadyExists);
            }
            let inode = state.next_inode_id()?.raw();
            let slot = state.allocate_inode_slot()?;
            let mut record = QfsInodeRecord {
                inode,
                object_id: inode,
                parent_inode: parent.raw(),
                kind: encode_inode_kind(InodeKind::Directory),
                name_len,
                metadata_flags: QFS_OBJECT_SERVICE_AWARE,
                mode: mode.bits(),
                uid: credentials.uid,
                gid: credentials.gid,
                links: 1,
                name,
                ..QfsInodeRecord::empty()
            };
            record.refresh_path_identity();
            state.set_inode(slot, Some(record));
            state.stamp(parent.raw(),true);
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn rmdir_inner(&self, path: Path<'_>, credentials: Credentials) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.state.lock().resolve_inode(path)?;
        if record.inode == InodeId::ROOT.raw() {
            return Err(FsError::Busy);
        }
        if decode_inode_kind(record.kind) != InodeKind::Directory {
            return Err(FsError::NotDirectory);
        }
        // Open-directory lifetime is not implemented yet: fail closed
        // instead of reusing a still-referenced directory inode.
        if self.state.lock().open_refs.iter().flatten().any(|(id,_)|id.raw()==record.inode){return Err(FsError::Busy);}
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let mut idx = 0usize;
            while idx < state.inodes.len() {
                if let Some(child) = state.inodes[idx] {
                    if child.parent_inode == record.inode && child.inode != record.inode {
                        return Err(FsError::Busy);
                    }
                }
                idx += 1;
            }
            let parent = state
                .inode_by_id(InodeId::new(record.parent_inode))
                .ok_or(FsError::NotFound)?;
            if !parent.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let slot = state
                .child_slot_by_name(InodeId::new(record.parent_inode), record.name())
                .ok_or(FsError::NotFound)?;
            state.set_inode(slot, None);
            state.stamp(record.parent_inode,true);
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn unlink_inner(&self, path: Path<'_>, credentials: Credentials) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.state.lock().resolve_inode(path)?;
        if decode_inode_kind(record.kind) == InodeKind::Directory {
            return Err(FsError::IsDirectory);
        }
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let parent = state
                .inode_by_id(InodeId::new(record.parent_inode))
                .ok_or(FsError::NotFound)?;
            if !parent.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let slot = state
                .child_slot_by_name(InodeId::new(record.parent_inode), record.name())
                .ok_or(FsError::NotFound)?;
            let inode=InodeId::new(record.inode);
            let links=state.link_count(inode).saturating_sub(1);
            if links==0 && state.open_refs.iter().flatten().any(|(id,_)| *id==inode) {
                let mut orphan=record;
                orphan.links=0;orphan.parent_inode=0;orphan.name_len=0;orphan.name.fill(0);
                orphan.refresh_path_identity();
                state.set_inode(slot, Some(orphan));
            } else {
                state.set_inode(slot, None);
                state.set_link_count(inode,links);
            }
            state.stamp(record.parent_inode,true);
            state.stamp(record.inode,false);
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn rename_inner(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.state.lock().resolve_inode(old_path)?;
        let (new_parent, new_name, new_name_len) = self.parent_and_name(new_path)?;
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let old_parent = state
                .inode_by_id(InodeId::new(record.parent_inode))
                .ok_or(FsError::NotFound)?;
            let parent = state.inode_by_id(new_parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            if !old_parent.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) || !parent.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let new_name_str =
                core::str::from_utf8(&new_name[..new_name_len as usize]).unwrap_or("");
            if state.child_by_name(new_parent, new_name_str).is_some() {
                return Err(FsError::AlreadyExists);
            }
            let slot = state
                .child_slot_by_name(InodeId::new(record.parent_inode), record.name())
                .ok_or(FsError::NotFound)?;
            let mut updated = state.inodes[slot].ok_or(FsError::NotFound)?;
            updated.parent_inode = new_parent.raw();
            updated.name = new_name;
            updated.name_len = new_name_len;
            updated.refresh_path_identity();
            state.set_inode(slot, Some(updated));
            state.stamp(record.parent_inode,true);
            state.stamp(new_parent.raw(),true);
            state.stamp(record.inode,false);
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn link_inner(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let source = self.state.lock().resolve_inode(old_path)?;
        if decode_inode_kind(source.kind) == InodeKind::Directory {
            return Err(FsError::IsDirectory);
        }
        let (parent, name, name_len) = self.parent_and_name(new_path)?;
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let parent_record = state.inode_by_id(parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent_record.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            if !parent_record.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let name_str = core::str::from_utf8(&name[..name_len as usize]).unwrap_or("");
            if state.child_by_name(parent, name_str).is_some() {
                return Err(FsError::AlreadyExists);
            }
            // Each scattered alias can dirty an inode and a timestamp sector.
            // Keep room for a full growth group plus parent, superblock and
            // transaction markers, even when all aliases are in distinct sectors.
            if state.superblock.version == QFS_DYNAMIC_VERSION && source.links >= MAX_DYNAMIC_LINKS {
                return Err(FsError::TooManyLinks);
            }
            let slot = state.allocate_inode_slot()?;
            let mut entry = source;
            entry.parent_inode = parent.raw();
            entry.name = name;
            entry.name_len = name_len;
            entry.refresh_path_identity();
            entry.links = state
                .link_count(InodeId::new(source.inode))
                .saturating_add(1);
            state.set_inode(slot, Some(entry));
            state.set_link_count(InodeId::new(source.inode), entry.links);
            state.stamp(parent.raw(),true);
            state.stamp(source.inode,false);
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn symlink_inner(
        &self,
        target: &str,
        link_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let target_bytes = target.as_bytes();
        // Long symlinks need the same extent allocation path as files.
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 && target_bytes.len() > QFS_INLINE_DATA_BYTES { return Err(FsError::NameTooLong); }
        let (parent, name, name_len) = self.parent_and_name(link_path)?;
        let transaction_id = self.begin_transaction()?;
        let record = {
            let mut state = self.state.lock();
            let parent_record = state.inode_by_id(parent).ok_or(FsError::NotFound)?;
            if decode_inode_kind(parent_record.kind) != InodeKind::Directory {
                return Err(FsError::NotDirectory);
            }
            if !parent_record.metadata().permissions.allows(
                credentials,
                crate::kernel::fs::permissions::AccessMode::Write,
            ) {
                return Err(FsError::PermissionDenied);
            }
            let name_str = core::str::from_utf8(&name[..name_len as usize]).unwrap_or("");
            if state.child_by_name(parent, name_str).is_some() {
                return Err(FsError::AlreadyExists);
            }
            let inode = state.next_inode_id()?.raw();
            let slot = state.allocate_inode_slot()?;
            let mut inline_data = [0u8; QFS_INLINE_DATA_BYTES];
            let inline_len = min(target_bytes.len(), QFS_INLINE_DATA_BYTES);
            inline_data[..inline_len].copy_from_slice(&target_bytes[..inline_len]);
            let mut record = QfsInodeRecord {
                inode,
                object_id: inode,
                parent_inode: parent.raw(),
                kind: encode_inode_kind(InodeKind::Symlink),
                name_len,
                metadata_flags: QFS_OBJECT_SERVICE_AWARE,
                mode: 0o777,
                uid: credentials.uid,
                gid: credentials.gid,
                links: 1,
                size: target_bytes.len() as u64,
                name,
                inline_data_len: inline_len as u16,
                inline_data,
                ..QfsInodeRecord::empty()
            };
            record.refresh_path_identity();
            state.set_inode(slot, Some(record));
            state.stamp(parent.raw(),true);
            record
        };
        if target_bytes.len() > QFS_INLINE_DATA_BYTES {
            self.write_record_data(
                transaction_id,
                record,
                &target_bytes[QFS_INLINE_DATA_BYTES..],
                QFS_INLINE_DATA_BYTES as u64,
            )?;
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn readlink_inner(&self, path: Path<'_>, buffer: &mut [u8]) -> Result<usize, FsError> {
        let record = self.state.lock().resolve_inode(path)?;
        if decode_inode_kind(record.kind) != InodeKind::Symlink {
            return Err(FsError::InvalidArgument);
        }
        let file = File::new(
            InodeId::new(record.inode),
            crate::kernel::fs::file::FileMode::ReadOnly,
        );
        self.pread_inner(&file, buffer, 0)
    }

    fn chmod_inner(&self, path: Path<'_>, mode: u16, credentials: Credentials) -> Result<(), FsError> {
        if self.read_only { return Err(FsError::ReadOnly); }
        let record = self.state.lock().resolve_inode(path)?;
        self.chmod_record_inner(record,mode,credentials)
    }

    fn fchmod_inner(&self,file:&File,mode:u16,credentials:Credentials)->Result<(),FsError>{
        if self.read_only{return Err(FsError::ReadOnly);}
        let record=self.lookup_inode_record(file.inode())?;
        self.chmod_record_inner(record,mode,credentials)
    }

    fn chmod_record_inner(&self,record:QfsInodeRecord,mode:u16,credentials:Credentials)->Result<(),FsError>{
        if !credentials.is_kernel && credentials.uid != 0 && credentials.uid != record.uid {
            return Err(FsError::PermissionDenied);
        }
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let mut idx = 0usize;
            while idx < state.inodes.len() {
                if let Some(mut candidate) = state.inodes[idx] {
                    if candidate.inode == record.inode {
                        candidate.mode = mode & 0o777;
                        state.set_inode(idx, Some(candidate));
                    }
                }
                idx += 1;
            }
        }
        self.state.lock().stamp(record.inode,false);
        self.commit_inode_transaction(transaction_id)
    }

    fn chown_inner(
        &self,
        path: Path<'_>,
        uid: u16,
        gid: u16,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.state.lock().resolve_inode(path)?;
        self.fchown_inner(&File::new(InodeId::new(record.inode), crate::kernel::fs::file::FileMode::ReadOnly), uid, gid, credentials)
    }

    fn fchown_inner(
        &self,
        file: &File,
        uid: u16,
        gid: u16,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.lookup_inode_record(file.inode())?;
        if !credentials.is_kernel && credentials.uid != 0 {
            return Err(FsError::PermissionDenied);
        }
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let mut idx = 0usize;
            while idx < state.inodes.len() {
                if let Some(mut candidate) = state.inodes[idx] {
                    if candidate.inode == record.inode {
                        candidate.uid = uid;
                        candidate.gid = gid;
                        state.set_inode(idx, Some(candidate));
                    }
                }
                idx += 1;
            }
        }
        self.state.lock().stamp(record.inode,false);
        self.commit_inode_transaction(transaction_id)
    }

    fn truncate_inner(&self, path: Path<'_>, size: u64, credentials: Credentials) -> Result<(), FsError> {
        if self.read_only {
            return Err(FsError::ReadOnly);
        }
        let record = self.state.lock().resolve_inode(path)?;
        if !record.metadata().permissions.allows(
            credentials,
            crate::kernel::fs::permissions::AccessMode::Write,
        ) {
            return Err(FsError::PermissionDenied);
        }
        if self.read_only { return Err(FsError::ReadOnly); }
        self.file_pages.invalidate(Some(InodeId::new(record.inode)));
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 { return self.truncate_v3(record,size); }
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let mut idx = 0usize;
            while idx < state.inodes.len() {
                if let Some(mut candidate) = state.inodes[idx] {
                    if candidate.inode == record.inode {
                        candidate.size = size;
                        candidate.inline_data_len = min(
                            candidate.inline_data_len as usize,
                            min(size as usize, QFS_INLINE_DATA_BYTES),
                        ) as u16;
                        state.set_inode(idx, Some(candidate));
                    }
                }
                idx += 1;
            }
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn ftruncate_inner(&self, file: &File, size: u64, credentials: Credentials) -> Result<(), FsError> {
        if !file.mode().can_write(){return Err(FsError::InvalidHandle);}
        let record = self
            .state
            .lock()
            .inode_by_id(file.inode())
            .ok_or(FsError::NotFound)?;
        if !record.metadata().permissions.allows(
            credentials,
            crate::kernel::fs::permissions::AccessMode::Write,
        ) {
            return Err(FsError::PermissionDenied);
        }
        if self.read_only { return Err(FsError::ReadOnly); }
        self.file_pages.invalidate(Some(file.inode()));
        if self.state.lock().superblock.flags & QFS_FULL_TABLE != 0 { return self.truncate_v3(record,size); }
        let transaction_id = self.begin_transaction()?;
        {
            let mut state = self.state.lock();
            let mut idx = 0usize;
            while idx < state.inodes.len() {
                if let Some(mut candidate) = state.inodes[idx] {
                    if candidate.inode == file.inode().raw() {
                        candidate.size = size;
                        candidate.inline_data_len = min(
                            candidate.inline_data_len as usize,
                            min(size as usize, QFS_INLINE_DATA_BYTES),
                        ) as u16;
                        state.set_inode(idx, Some(candidate));
                    }
                }
                idx += 1;
            }
        }
        self.commit_inode_transaction(transaction_id)
    }

    fn fsync_inner(&self, _file: &File) -> Result<(), FsError> {
        if let Some(device) = self.block_device {
            return device.flush().map_err(map_device_error);
        }
        Ok(())
    }

    fn readdir_inner(
        &self,
        path: Path<'_>,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, FsError> {
        let inode = self.state.lock().resolve_inode(path)?.inode;
        self.readdir_inode_inner(InodeId::new(inode), offset, entries)
    }

    fn readdir_inode_inner(
        &self,
        inode: InodeId,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, FsError> {
        let state = self.state.lock();
        let directory = state.inode_by_id(inode).ok_or(FsError::NotFound)?;
        if decode_inode_kind(directory.kind) != InodeKind::Directory {
            return Err(FsError::NotDirectory);
        }

        // Directory stream cookies are logical entry indices. Include the
        // POSIX self and parent entries before enumerating stored children.
        let parent = state.inode_by_id(InodeId::new(directory.parent_inode))
            .map(|record| InodeId::new(record.inode))
            .unwrap_or(inode);
        let mut written = 0usize;
        if offset == 0 && written < entries.len() {
            entries[written] = DirEntry::new(inode, InodeKind::Directory, ".")?;
            written += 1;
        }
        if offset <= 1 && written < entries.len() {
            entries[written] = DirEntry::new(parent, InodeKind::Directory, "..")?;
            written += 1;
        }
        let mut seen = 2usize;
        let mut idx = 0usize;
        while idx < state.inodes.len() && written < entries.len() {
            if let Some(record) = state.inodes[idx] {
                if record.parent_inode == inode.raw() && record.inode != inode.raw() {
                    if seen >= offset {
                        entries[written] = DirEntry::new(
                            InodeId::new(record.inode),
                            decode_inode_kind(record.kind),
                            record.name(),
                        )?;
                        written += 1;
                    }
                    seen += 1;
                }
            }
            idx += 1;
        }
        Ok(written)
    }
}

// Volume barriers exclude outstanding reservations. A prepared writer
// releases the gate before data I/O and re-enters for journal publication.
// No IRQ callback may enter this VFS.
impl FileSystem for QfsFileSystem {
    fn root_inode(&self) -> InodeId {
        let _operation = self.operation.lock();
        self.root_inode_inner()
    }

    fn super_block(&self) -> SuperBlock {
        let _operation = self.operation.lock();
        self.super_block_inner()
    }

    fn lookup(&self, path: Path<'_>) -> Result<InodeMetadata, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.lookup_inner(path)
    }

    fn open(&self, path: Path<'_>, flags: OpenFlags, credentials: Credentials) -> Result<File,FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.open_inner(path, flags, credentials)
    }

    fn open_with_mode(&self,path: Path<'_>,flags: OpenFlags,mode: Permissions,credentials: Credentials) -> Result<File,FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.open_with_mode_inner(path, flags, mode, credentials)
    }

    fn close(&self,file: File) -> Result<(),FsError> {
        let _operation = self.operation.lock();
        let flushed = self.drain_pending_inner();
        let closed = self.close_inner(file);
        flushed.and(closed)
    }

    fn lookup_inode(&self, inode: InodeId) -> Result<InodeMetadata, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.lookup_inode_inner(inode)
    }

    fn pread(&self,file:&File,buffer:&mut [u8],offset:u64)->Result<usize,FsError>{
        let _operation=self.operation.lock();
        self.drain_pending_inner()?;
        if !file.mode().can_read() { return Err(FsError::InvalidHandle); }
        let record = self.lookup_inode_record(file.inode())?;
        if decode_inode_kind(record.kind) != InodeKind::RegularFile {
            return self.pread_inner(file, buffer, offset);
        }
        let n = self.file_pages.read(file.inode(), record.size, offset, buffer,
            |at, dst| self.pread_inner(file, dst, at))?;
        self.record_access(file, n)?;
        Ok(n)
    }

    fn pwrite(&self, file: &File, data: &[u8], offset: u64) -> Result<usize, FsError> {
        if let Some(result) = self.try_prepare_write(file, data, Some(offset)) {
            return result.map(|(_, bytes)| bytes);
        }
        let _operation = self.operation.lock();
        self.submit_write_inner(file, data, offset)
    }

    fn mkdir(
        &self,
        path: Path<'_>,
        mode: Permissions,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.mkdir_inner(path, mode, credentials)
    }

    fn rmdir(&self, path: Path<'_>, credentials: Credentials) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.rmdir_inner(path, credentials)
    }

    fn unlink(&self, path: Path<'_>, credentials: Credentials) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.unlink_inner(path, credentials)
    }

    fn rename(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.rename_inner(old_path, new_path, credentials)
    }

    fn link(
        &self,
        old_path: Path<'_>,
        new_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.link_inner(old_path, new_path, credentials)
    }

    fn symlink(
        &self,
        target: &str,
        link_path: Path<'_>,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.symlink_inner(target, link_path, credentials)
    }

    fn readlink(&self, path: Path<'_>, buffer: &mut [u8]) -> Result<usize, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.readlink_inner(path, buffer)
    }

    fn chmod(&self, path: Path<'_>, mode: u16, credentials: Credentials) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.chmod_inner(path, mode, credentials)
    }

    fn chown(
        &self,
        path: Path<'_>,
        uid: u16,
        gid: u16,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.chown_inner(path, uid, gid, credentials)
    }

    fn fchmod(&self,file:&File,mode:u16,credentials:Credentials)->Result<(),FsError>{
        let _operation=self.operation.lock();
        self.drain_pending_inner()?;
        self.fchmod_inner(file,mode,credentials)
    }

    fn fchown(
        &self,
        file: &File,
        uid: u16,
        gid: u16,
        credentials: Credentials,
    ) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.fchown_inner(file, uid, gid, credentials)
    }

    fn truncate(&self, path: Path<'_>, size: u64, credentials: Credentials) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.truncate_inner(path, size, credentials)
    }

    fn ftruncate(&self, file: &File, size: u64, credentials: Credentials) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.ftruncate_inner(file, size, credentials)
    }

    fn fsync(&self, _file: &File) -> Result<(), FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.fsync_inner(_file)
    }

    fn readdir(
        &self,
        path: Path<'_>,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.readdir_inner(path, offset, entries)
    }

    fn readdir_inode(
        &self,
        inode: InodeId,
        offset: usize,
        entries: &mut [DirEntry],
    ) -> Result<usize, FsError> {
        let _operation = self.operation.lock();
        self.drain_pending_inner()?;
        self.readdir_inode_inner(inode, offset, entries)
    }

    // Claiming the inode serializes append offset selection across all aliases.
    fn write(&self, file: &mut File, data: &[u8]) -> Result<usize, FsError> {
        let offset = (!file.is_append()).then_some(file.cursor());
        if let Some(result) = self.try_prepare_write(file, data, offset) {
            let (start, bytes) = result?;
            file.seek(start);
            file.advance(bytes);
            return Ok(bytes);
        }
        let _operation = self.operation.lock();
        if !file.mode().can_write() { return Err(FsError::InvalidHandle); }
        if file.is_append() {
            let end=self.lookup_inode_inner(file.inode())?.size;
            #[cfg(feature="qfs-performance")]
            let end={
                let staged=self.sequential.lock();
                if staged.file.is_some_and(|f|f.inode()==file.inode()){
                    end.max(staged.offset.saturating_add(staged.len as u64))
                }else{end}
            };
            file.seek(end);
        }
        let bytes = self.submit_write_inner(file, data, file.cursor())?;
        file.advance(bytes);
        Ok(bytes)
    }
}

fn count_options<T>(table: &[Option<T>]) -> usize {
    let mut idx = 0usize;
    let mut count = 0usize;
    while idx < table.len() {
        if table[idx].is_some() {
            count += 1;
        }
        idx += 1;
    }
    count
}

fn map_device_error(error: DeviceError) -> FsError {
    match error {
        DeviceError::NotFound | DeviceError::RegistryFull => FsError::NoSpace,
        DeviceError::Busy => FsError::Busy,
        DeviceError::Unsupported | DeviceError::BufferTooSmall => FsError::Unsupported,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::kernel::fs::{file::{FileMode, OpenFlags}, permissions::AccessMode};

    mod preparation;

    struct MemBlockDevice {
        pause_write: Mutex<Option<std::sync::mpsc::Sender<std::sync::mpsc::Sender<()>>>>,
        sectors: Mutex<Vec<[u8; QFS_SECTOR_SIZE]>>,
        inode_reads: std::sync::atomic::AtomicUsize,
        read_calls: std::sync::atomic::AtomicUsize,
        multi_writes: std::sync::atomic::AtomicUsize,
        fail_writes: std::sync::atomic::AtomicBool,
        fail_superblock: std::sync::atomic::AtomicBool,
    }

    impl MemBlockDevice {
        fn new(sector_count: usize) -> Self {
            Self {
                pause_write: Mutex::new(None),
                sectors: Mutex::new(vec![[0; QFS_SECTOR_SIZE]; sector_count]),
                inode_reads: std::sync::atomic::AtomicUsize::new(0),
                read_calls: std::sync::atomic::AtomicUsize::new(0),
                multi_writes: std::sync::atomic::AtomicUsize::new(0),
                fail_writes: std::sync::atomic::AtomicBool::new(false),
                fail_superblock: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn read_sector_copy(&self, sector: u64) -> [u8; QFS_SECTOR_SIZE] {
            self.sectors.lock().unwrap()[sector as usize]
        }

        fn write_sector_copy(&self, sector: u64, data: &[u8; QFS_SECTOR_SIZE]) {
            self.sectors.lock().unwrap()[sector as usize] = *data;
        }
    }

    impl BlockStorageDevice for MemBlockDevice {
        fn smp_view(&self) -> Option<&(dyn BlockStorageDevice + Sync)> { Some(self) }

        fn sector_size(&self) -> usize {
            QFS_SECTOR_SIZE
        }

        fn sector_count(&self) -> u64 {
            self.sectors.lock().unwrap().len() as u64
        }

        fn read_sectors(&self, first_sector: u64, buffer: &mut [u8]) -> Result<usize, DeviceError> {
            if buffer.len() % QFS_SECTOR_SIZE != 0 {
                return Err(DeviceError::BufferTooSmall);
            }
            let sectors = buffer.len() / QFS_SECTOR_SIZE;
            self.read_calls.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
            // Extended inode table occupies sectors 9 through 136.
            if first_sector < 137 && first_sector.saturating_add(sectors as u64) > 9 {
                self.inode_reads.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
            }
            let guard = self.sectors.lock().unwrap();
            if first_sector as usize + sectors > guard.len() {
                return Err(DeviceError::NotFound);
            }
            let mut idx = 0usize;
            while idx < sectors {
                let start = idx * QFS_SECTOR_SIZE;
                buffer[start..start + QFS_SECTOR_SIZE]
                    .copy_from_slice(&guard[first_sector as usize + idx]);
                idx += 1;
            }
            Ok(buffer.len())
        }

        fn write_sectors(&self, first_sector: u64, data: &[u8]) -> Result<usize, DeviceError> {
            let pause = self.pause_write.lock().unwrap().take();
            if let Some(entered) = pause {
                let (resume, wait) = std::sync::mpsc::channel();
                entered.send(resume).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            }
            if first_sector == QFS_SUPERBLOCK_SECTOR && self.fail_superblock.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(DeviceError::NotFound);
            }
            if self.fail_writes.load(std::sync::atomic::Ordering::Relaxed) { return Err(DeviceError::NotFound); }
            if data.len() % QFS_SECTOR_SIZE != 0 {
                return Err(DeviceError::BufferTooSmall);
            }
            let sectors = data.len() / QFS_SECTOR_SIZE;
            if sectors>1 { self.multi_writes.fetch_add(1,std::sync::atomic::Ordering::Relaxed); }
            let mut guard = self.sectors.lock().unwrap();
            if first_sector as usize + sectors > guard.len() {
                return Err(DeviceError::NotFound);
            }
            let mut idx = 0usize;
            while idx < sectors {
                let start = idx * QFS_SECTOR_SIZE;
                guard[first_sector as usize + idx]
                    .copy_from_slice(&data[start..start + QFS_SECTOR_SIZE]);
                idx += 1;
            }
            Ok(data.len())
        }

        fn flush(&self) -> Result<(), DeviceError> {
            Ok(())
        }

        fn discard(&self, first_sector: u64, sector_count: u64) -> Result<(), DeviceError> {
            let mut zeroes = vec![0u8; sector_count as usize * QFS_SECTOR_SIZE];
            self.write_sectors(first_sector, &mut zeroes).map(|_| ())
        }
    }

    fn path(raw: &str) -> Path<'_> {
        Path::new(raw).unwrap()
    }

    fn test_superblock(total_books: u32) -> QfsSuperblock {
        QfsSuperblock {
            total_books,
            total_sectors: 1 + total_books as u64 * QFS_BOOK_PAGES as u64 * QFS_PAGE_SECTORS as u64,
            free_sectors: 123,
            inode_table: QfsPageLocation::new(0, 1),
            journal: QfsPageLocation::new(0, 8),
            free_space_bitmap: QfsPageLocation::new(0, 2),
            flags: 0x55aa,
            ..QfsSuperblock::empty()
        }
    }

    fn named_inode(
        inode: u64,
        parent_inode: u64,
        kind: InodeKind,
        name: &str,
        mode: u16,
        uid: u16,
        gid: u16,
    ) -> QfsInodeRecord {
        let mut record = QfsInodeRecord {
            inode,
            object_id: inode,
            parent_inode,
            kind: encode_inode_kind(kind),
            name_len: name.len() as u8,
            metadata_flags: QFS_OBJECT_SERVICE_AWARE,
            mode,
            uid,
            gid,
            links: 1,
            name: [0; QFS_NAME_BYTES],
            ..QfsInodeRecord::empty()
        };
        record.name[..name.len()].copy_from_slice(name.as_bytes());
        record.refresh_path_identity();
        record
    }

    fn filesystem_with_device(
        device: &'static dyn BlockStorageDevice,
        superblock: QfsSuperblock,
    ) -> QfsFileSystem {
        let fs = QfsFileSystem::new_on_block_device(false, device);
        {
            let mut state = fs.state.lock();
            state.mounted = true;
            state.superblock = superblock;
        }
        fs
    }

    fn format_device_with_inode(
        device: &dyn BlockStorageDevice,
        superblock: QfsSuperblock,
        inode: QfsInodeRecord,
    ) {
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        superblock.write_sector(&mut sector).unwrap();
        device
            .write_sectors(QFS_SUPERBLOCK_SECTOR, &sector)
            .unwrap();

        let mut header = QfsBookHeader::empty();
        header.book_id = 0;
        header.chapter_count = 2;
        header.index_entry_count = 2;
        header.write_sector(&mut sector).unwrap();
        device
            .write_sectors(book_start_sector(&superblock, 0), &sector)
            .unwrap();

        sector.fill(0);
        QfsBookIndexEntry {
            chapter_id: 1,
            first_page: 1,
            page_count: 1,
            role: QfsBookRole::Inode,
            flags: 0,
            reserved: [0; 6],
        }
        .write(&mut sector[0..QFS_BOOK_INDEX_ENTRY_BYTES])
        .unwrap();
        QfsBookIndexEntry {
            chapter_id: 2,
            first_page: 3,
            page_count: 2,
            role: QfsBookRole::Data,
            flags: 0,
            reserved: [0; 6],
        }
        .write(&mut sector[QFS_BOOK_INDEX_ENTRY_BYTES..QFS_BOOK_INDEX_ENTRY_BYTES * 2])
        .unwrap();
        device
            .write_sectors(
                book_start_sector(&superblock, 0) + QFS_BOOK_HEADER_SECTORS,
                &sector,
            )
            .unwrap();

        let mut inodes = [None; QFS_MAX_INODE_RECORDS];
        inodes[0] = Some(QfsInodeRecord::root());
        inodes[1] = Some(inode);
        serialize_inode_records(&inodes, &mut sector).unwrap();
        device
            .write_sectors(
                page_location_sector(&superblock, superblock.inode_table).unwrap(),
                &sector,
            )
            .unwrap();
        device.flush().unwrap();
    }

    fn add_data_mapping(fs: &QfsFileSystem, inode: InodeId) {
        let mut state = fs.state.lock();
        state.chapter_index[0] = Some(QfsChapterIndexEntry {
            inode: inode.raw(),
            logical_page: 0,
            book_id: 0,
            first_page: 3,
            page_count: 2,
            flags: 0,
        });
        state.chapter_index[1] = Some(QfsChapterIndexEntry {
            inode: inode.raw(),
            logical_page: 2,
            book_id: 1,
            first_page: 3,
            page_count: 2,
            flags: 0,
        });
        if let Some(slot) = state.inode_slot_by_id(inode) {
            let mut record = state.inodes[slot].unwrap();
            record.first_chapter = 0;
            record.chapter_count = 2;
            state.inodes[slot] = Some(record);
        }
    }

    #[test]
    fn mapped_pages_follow_hard_links_and_survive_cache_invalidation() {
        use crate::kernel::memory::PAGE_SIZE;
        use std::sync::atomic::Ordering;

        let device = Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device, 2049).unwrap();
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let cred = Credentials::kernel();
        let f = fs.open(path("/map"), OpenFlags::RDWR.union(OpenFlags::CREATE), cred).unwrap();
        fs.pwrite(&f, &vec![0x55; PAGE_SIZE + 3], 0).unwrap();
        fs.link(path("/map"), path("/link"), cred).unwrap();
        let alias = fs.open(path("/link"), OpenFlags::RDWR, cred).unwrap();
        let off = PAGE_SIZE as u64;
        let page = fs.pin_file_pages(&f, off, PAGE_SIZE).unwrap().unwrap();
        assert_eq!(&page.bytes()[..4], &[0x55, 0x55, 0x55, 0]);
        let reads = device.read_calls.load(Ordering::Relaxed);
        let mut data = [0; 4];
        assert_eq!(fs.pread(&alias, &mut data, off), Ok(3));
        assert_eq!(&data, &page.bytes()[..4]);
        assert_eq!(device.read_calls.load(Ordering::Relaxed), reads);

        fs.pwrite(&alias, b"new", off).unwrap();
        let updated = fs.pin_file_pages(&f, off, 3).unwrap().unwrap();
        assert_eq!(&updated.bytes()[..4], b"new\0");
        fs.ftruncate(&alias, 1, cred).unwrap();
        assert!(matches!(fs.pin_file_pages(&f, off, 1), Err(FsError::InvalidArgument)));
        fs.ftruncate(&f, off + 3, cred).unwrap();
        assert_eq!(fs.pread(&alias, &mut data, off), Ok(3));
        assert_eq!(data, [0;4]);
        fs.close(alias).unwrap();
        fs.close(f).unwrap();
        assert_eq!(page.bytes()[0], 0x55);
        assert_eq!(updated.bytes()[0], b'n');
    }

    fn fill_base_table(fs: &QfsFileSystem) -> Vec<File> {
        let flags = OpenFlags::RDWR.union(OpenFlags::CREATE).union(OpenFlags::EXCLUSIVE);
        (1..QFS_MAX_INODE_RECORDS)
            .map(|i| fs.open(path(&format!("/entry-{i}")), flags, Credentials::kernel()).unwrap())
            .collect()
    }

    #[test]
    fn dynamic_table_grows_twice_and_preserves_aliases_times_and_open_files() {
        let device = Box::leak(Box::new(MemBlockDevice::new(2049)));
        let original = initialize_image(device, 2049).unwrap();
        // Reused tail pages contain stale bytes. Newly allocated slots must be zeroed.
        for sector in 2049 - 80..2049 {
            device.write_sector_copy(sector, &[0xa5; QFS_SECTOR_SIZE]);
        }
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let cred = Credentials::kernel();
        let mut handles = fill_base_table(&fs);
        assert_eq!(fs.usage().unwrap().3, 0);
        fs.link(path("/entry-1"), path("/alias"), cred).unwrap();
        for i in 1..=QFS_GROUP_INODES {
            let name = format!("/extra-{i}");
            handles.push(fs.open(path(&name), OpenFlags::RDWR.union(OpenFlags::CREATE), cred).unwrap());
        }
        assert_eq!(fs.usage().unwrap(), (original.free_sectors - 80, original.free_sectors - 80, 384, 63));
        let last = handles.last().unwrap();
        fs.pwrite(last, b"last group", 0).unwrap();
        fs.pwrite(&handles[0], b"base", 0).unwrap();
        let time = QfsTimestamp { sec: 123, nsec: 456 };
        fs.set_times(None, Some(last.inode()), [QfsTimeChange::Omit, QfsTimeChange::Exact(time)], false, cred).unwrap();
        let mut entry = [DirEntry::empty()];
        assert_eq!(fs.readdir(path("/"), 321, &mut entry).unwrap(), 1);
        assert_eq!(entry[0].name(), "extra-64");
        for file in handles { fs.close(file).unwrap(); }

        let mounted = QfsFileSystem::new_on_block_device(false, device);
        mounted.refresh_from_block_device().unwrap();
        assert_eq!(mounted.usage(), fs.usage());
        let stat = mounted.c_stat(path("/extra-64")).unwrap();
        assert_eq!((stat.st_mtime, stat.st_mtime_nsec), (123, 456));
        let alias = mounted.open(path("/alias"), OpenFlags::RDONLY, cred).unwrap();
        assert_eq!(mounted.c_fstat(&alias).unwrap().st_nlink, 2);
        let mut bytes = [0; 4];
        mounted.pread(&alias, &mut bytes, 0).unwrap();
        assert_eq!(&bytes, b"base");
        mounted.close(alias).unwrap();
        mounted.unlink(path("/alias"), cred).unwrap();
        mounted.mkdir(path("/reused"), Permissions::new(0o755, 0, 0), cred).unwrap();
        assert_eq!(read_superblock(device).unwrap().inode_groups, 2);
        assert_eq!(mounted.usage().unwrap().3, 63);
    }

    #[test]
    fn dynamic_table_replay_recovers_committed_growth_before_reading_tables() {
        use std::sync::atomic::Ordering;
        let device = Box::leak(Box::new(MemBlockDevice::new(1025)));
        initialize_image(device, 1025).unwrap();
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let _handles = fill_base_table(&fs);
        let cred = Credentials::kernel();
        device.fail_superblock.store(true, Ordering::Relaxed);
        assert!(fs.symlink("/entry-1", path("/tail"), cred).is_err());
        assert_eq!(read_superblock(device).unwrap().inode_groups, 0);
        let readonly = QfsFileSystem::new_on_block_device(true, device);
        assert_eq!(readonly.refresh_from_block_device(), Err(FsError::JournalRequired));
        device.fail_superblock.store(false, Ordering::Relaxed);
        let recovered = QfsFileSystem::new_on_block_device(false, device);
        recovered.refresh_from_block_device().unwrap();
        assert_eq!(read_superblock(device).unwrap().inode_groups, 1);
        assert_eq!(recovered.usage().unwrap().2, 320);
        assert_eq!(recovered.lookup(path("/tail")).unwrap().kind, InodeKind::Symlink);
        readonly.refresh_from_block_device().unwrap();
        assert_eq!(readonly.usage(), recovered.usage());
    }

    #[test]
    fn dynamic_table_refuses_occupied_tail_and_retries_after_truncate() {
        let device = Box::leak(Box::new(MemBlockDevice::new(1025)));
        let sb = initialize_image(device, 1025).unwrap();
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let cred = Credentials::kernel();
        let handles = fill_base_table(&fs);
        let data = vec![0x55; sb.free_sectors as usize * QFS_SECTOR_SIZE];
        assert_eq!(fs.pwrite(&handles[0], &data, 0).unwrap(), data.len());
        let mode = Permissions::new(0o755, 0, 0);
        assert_eq!(fs.mkdir(path("/growth"), mode, cred), Err(FsError::NoSpace));
        assert_eq!(read_superblock(device).unwrap().inode_groups, 0);
        assert_eq!(device.read_sector_copy(1024), [0x55; QFS_SECTOR_SIZE]);
        fs.truncate(path("/entry-1"), 0, cred).unwrap();
        fs.mkdir(path("/growth"), mode, cred).unwrap();
        assert_eq!(read_superblock(device).unwrap().inode_groups, 1);
    }

    #[test]
    fn dynamic_table_geometry_skips_book_headers_and_rejects_corrupt_counts() {
        let device = MemBlockDevice::new(1537);
        let mut sb = initialize_image(&device, 1537).unwrap();
        sb.inode_groups = 13; // Group thirteen spans a header.
        let mut occupied = std::collections::BTreeSet::new();
        let sectors = (0..inode_table_sectors(&sb)).map(|i| inode_sector(&sb, i).unwrap())
            .chain((0..time_table_sectors(&sb)).map(|i| time_sector(&sb, i).unwrap()));
        for sector in sectors {
            assert!(occupied.insert(sector));
            assert!((sector - 1) % 512 >= 8);
            assert!(sector < sb.total_sectors);
        }
        assert_eq!(occupied.len(), 160 + 13 * 40);
        let mut sector = [0; QFS_SECTOR_SIZE];
        sb.write_sector(&mut sector).unwrap();
        assert_eq!(parse_superblock(&sector).unwrap(), sb);
        sector[128] ^= 1;
        assert_eq!(parse_superblock(&sector), Err(FsError::CorruptFilesystem));
        sb.inode_groups = 26; // Only 126 data pages in two data books.
        sb.write_sector(&mut sector).unwrap();
        assert_eq!(parse_superblock(&sector), Err(FsError::CorruptFilesystem));
    }

    #[test]
    fn dynamic_table_keeps_v4_fixed_and_reuses_freed_slots() {
        let device = Box::leak(Box::new(MemBlockDevice::new(1025)));
        let mut sb = initialize_image(device, 1025).unwrap();
        sb.version = super::super::qfs_format::QFS_POSIX_VERSION;
        write_superblock(device, &sb).unwrap();
        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let mut handles = fill_base_table(&fs);
        let cred = Credentials::kernel();
        assert_eq!(fs.symlink("/entry-1", path("/tail"), cred), Err(FsError::NoSpace));
        fs.unlink(path("/entry-255"), cred).unwrap();
        assert_eq!(fs.usage().unwrap().3, 0);
        fs.close(handles.pop().unwrap()).unwrap();
        fs.symlink("/entry-1", path("/tail"), cred).unwrap();
        assert_eq!(read_superblock(device).unwrap(), sb);
        assert_eq!(fs.usage().unwrap().2, 256);
    }

    #[test]
    fn superblock_parse_serialize_round_trip() {
        let mut superblock = test_superblock(3);
        superblock.root_inode = 42;
        superblock.reserved[0] = 0xab;
        superblock.reserved[63] = 0xcd;

        let mut sector = [0u8; QFS_SECTOR_SIZE];
        superblock.write_sector(&mut sector).unwrap();
        let parsed = QfsSuperblock::parse_sector(&sector).unwrap();

        assert_eq!(parsed, superblock);
    }

    #[test]
    fn inode_object_metadata_round_trips_fixed_record() {
        let mut record = named_inode(
            9,
            InodeId::ROOT.raw(),
            InodeKind::RegularFile,
            "signed",
            0o640,
            7,
            8,
        );
        record.metadata_flags =
            QFS_OBJECT_HAS_SIGNATURE | QFS_OBJECT_HAS_CAPABILITY | QFS_OBJECT_SERVICE_AWARE;
        record.service_class = 3;
        record.extent_map_version = 4;
        record.extent_count = 1;
        record.extents[0] = QfsExtentRecord {
            logical_page: 5,
            book_id: 2,
            first_page: 11,
            page_count: 6,
        };
        record.signature_len = 16;
        record.signature_ref = [0xa5; 16];
        record.capability_len = 16;
        record.capability_ref = [0x5a; 16];
        record.last_transaction_id = 77;
        record.mutation_state = QfsObjectMutationState::Committed as u16;

        let mut inodes = [None; QFS_MAX_INODE_RECORDS];
        inodes[0] = Some(record);
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        serialize_inode_records(&inodes, &mut sector).unwrap();

        let mut parsed = [None; QFS_MAX_INODE_RECORDS];
        parse_inode_records(&sector, &mut parsed).unwrap();
        assert_eq!(parsed[0], Some(record));
        assert_eq!(parsed[1], None);
    }

    #[test]
    fn book_header_round_trip_and_chapter_index_lookup() {
        let mut header = QfsBookHeader::empty();
        header.book_id = 7;
        header.chapter_count = 3;
        header.index_entry_count = 1;
        header.checksum = 0xdead_beef;
        header.generation = 9;
        header.reserved[0] = 0x5a;

        let mut sector = [0u8; QFS_SECTOR_SIZE];
        header.write_sector(&mut sector).unwrap();
        assert_eq!(QfsBookHeader::parse_sector(&sector).unwrap(), header);

        let entry = QfsBookIndexEntry {
            chapter_id: 77,
            first_page: 4,
            page_count: 6,
            role: QfsBookRole::Data,
            flags: 0x80,
            reserved: [1, 2, 3, 4, 5, 6],
        };
        sector.fill(0);
        entry
            .write(&mut sector[..QFS_BOOK_INDEX_ENTRY_BYTES])
            .unwrap();
        let mut parsed_entries = [None; QFS_MAX_BOOK_INDEX_ENTRIES];
        parse_book_index_entries(&sector, 1, &mut parsed_entries).unwrap();
        assert_eq!(parsed_entries[0], Some(entry));

        let fs = QfsFileSystem::new(false);
        let inode = InodeId::new(12);
        {
            let mut state = fs.state.lock();
            state.superblock = test_superblock(2);
            state.inodes[1] = Some(named_inode(
                inode.raw(),
                InodeId::ROOT.raw(),
                InodeKind::RegularFile,
                "data",
                0o644,
                0,
                0,
            ));
            state.chapter_index[0] = Some(QfsChapterIndexEntry {
                inode: inode.raw(),
                logical_page: 2,
                book_id: 1,
                first_page: 5,
                page_count: 3,
                flags: 0,
            });
        }
        let state = fs.state.lock();
        let record = state.inode_by_id(inode).unwrap();
        assert_eq!(
            QfsFileSystem::data_sector_for_offset(
                &state,
                record,
                QFS_PAGE_SECTORS as u64 * QFS_SECTOR_SIZE as u64 * 2
            ),
            Some((
                book_start_sector(&state.superblock, 1) + 5 * QFS_PAGE_SECTORS as u64,
                0
            ))
        );
    }

    #[test]
    fn file_offset_translates_to_book_chapter_page_and_sector() {
        let fs = QfsFileSystem::new(false);
        let inode = InodeId::new(20);
        {
            let mut state = fs.state.lock();
            state.superblock = QfsSuperblock {
                total_books: 3,
                page_sectors: 2,
                book_pages: 8,
                ..QfsSuperblock::empty()
            };
            state.inodes[1] = Some(named_inode(
                inode.raw(),
                InodeId::ROOT.raw(),
                InodeKind::RegularFile,
                "mapped",
                0o644,
                0,
                0,
            ));
            state.chapter_index[3] = Some(QfsChapterIndexEntry {
                inode: inode.raw(),
                logical_page: 4,
                book_id: 2,
                first_page: 6,
                page_count: 2,
                flags: 0,
            });
            let mut record = state.inodes[1].unwrap();
            record.first_chapter = 3;
            record.chapter_count = 1;
            state.inodes[1] = Some(record);
        }

        let state = fs.state.lock();
        let record = state.inode_by_id(inode).unwrap();
        let offset = 5 * (2 * QFS_SECTOR_SIZE) as u64 + QFS_SECTOR_SIZE as u64 + 17;
        let expected_sector = book_start_sector(&state.superblock, 2) + 7 * 2 + 1;
        assert_eq!(
            QfsFileSystem::data_sector_for_offset(&state, record, offset),
            Some((expected_sector, 17))
        );
    }

    #[test]
    fn inode_allocation_and_lookup() {
        let fs = QfsFileSystem::new(false);
        fs.mkdir(
            path("/docs"),
            Permissions::new(0o755, 0, 0),
            Credentials::kernel(),
        )
        .unwrap();
        fs.symlink("/docs", path("/docs-link"), Credentials::kernel())
            .unwrap();

        let docs = fs.lookup(path("/docs")).unwrap();
        let link = fs.lookup(path("/docs-link")).unwrap();

        assert_eq!(docs.kind, InodeKind::Directory);
        assert_eq!(link.kind, InodeKind::Symlink);
        assert_eq!(fs.lookup_inode(docs.id).unwrap().id, docs.id);
        assert!(docs.id.raw() > InodeId::ROOT.raw());
        assert!(link.id.raw() > docs.id.raw());
    }

    #[test]
    fn descriptor_chmod_targets_inode_after_rename() {
        let fs=QfsFileSystem::new(false);
        let root=Credentials::kernel();
        fs.mkdir(path("/old"),Permissions::new(0o755,0,0),root).unwrap();
        let file=fs.open(path("/old"),OpenFlags::RDONLY,root).unwrap();
        fs.rename(path("/old"),path("/new"),root).unwrap();
        fs.mkdir(path("/old"),Permissions::new(0o755,0,0),root).unwrap();
        assert_eq!(fs.fchmod(&file,0o700,Credentials::user(7,8)),Err(FsError::PermissionDenied));
        fs.fchmod(&file,0o700,root).unwrap();
        assert_eq!(fs.stat(path("/new")).unwrap().mode&0o777,0o700);
        assert_eq!(fs.stat(path("/old")).unwrap().mode&0o777,0o755);
    }

    #[test]
    fn descriptor_chown_targets_inode_after_rename() {
        let fs = QfsFileSystem::new(false);
        let root = Credentials::kernel();
        fs.mkdir(path("/old"), Permissions::new(0o755, 0, 0), root).unwrap();
        let file = fs.open(path("/old"), OpenFlags::RDONLY, root).unwrap();
        fs.rename(path("/old"), path("/new"), root).unwrap();
        fs.mkdir(path("/old"), Permissions::new(0o755, 0, 0), root).unwrap();
        assert_eq!(fs.fchown(&file, 7, 8, Credentials::user(7, 8)), Err(FsError::PermissionDenied));
        fs.fchown(&file, 7, 8, root).unwrap();
        let stat = fs.stat(path("/new")).unwrap();
        assert_eq!((stat.uid, stat.gid), (7, 8));
        let stat = fs.stat(path("/old")).unwrap();
        assert_eq!((stat.uid, stat.gid), (0, 0));
    }

    #[cfg(feature = "qfs-writeback")]
    #[test]
    fn deferred_overwrite_coalesces_and_drains_at_barriers() {
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let f=fs.open(path("/deferred"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let bytes=vec![0x55;8192];
        fs.pwrite(&f,&bytes,0).unwrap(); // growth is synchronous
        fs.pwrite(&f,b"AB",512).unwrap();
        fs.pwrite(&f,b"CD",514).unwrap();
        { let p=fs.pending.lock(); assert_eq!(p.schedule.len(),1); assert_eq!(p.slots[p.schedule.front().unwrap()].len,4); }
        fs.fsync(&f).unwrap();
        assert!(fs.pending.lock().schedule.is_empty());
        let mut read=[0;4];
        fs.pread(&f,&mut read,512).unwrap();
        assert_eq!(&read,b"ABCD");
        fs.pwrite(&f,b"EF",4096).unwrap();
        fs.service_writeback(u128::MAX);
        assert!(fs.pending.lock().schedule.is_empty());
        fs.pwrite(&f,b"GH",4098).unwrap();
        fs.sync_volume().unwrap();
        fs.close(f).unwrap();
        let again=QfsFileSystem::new_on_block_device(false,device);
        again.refresh_from_block_device().unwrap();
        let f=again.open(path("/deferred"),OpenFlags::RDONLY,cred).unwrap();
        again.pread(&f,&mut read,4096).unwrap();
        assert_eq!(&read,b"EFGH");
    }

    #[cfg(feature = "qfs-mtss-workers")]
    #[test]
    fn inode_gate_shared_readers_exclude_writer() {
        let gate=InodeGate::new();
        let first=gate.read();
        let second=gate.read();
        assert!(gate.try_write().is_none());
        drop(first);assert!(gate.try_write().is_none());
        drop(second);
        let writer=gate.write();
        assert!(gate.try_read().is_none());
        assert!(gate.try_write().is_none());
        drop(writer);
        assert!(gate.try_read().is_some());
    }

    #[cfg(feature = "qfs-writeback")]
    #[test]
    fn mtss_writeback_fifo_pressure_and_barriers() {
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let a=fs.open(path("/mtss-a"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let b=fs.open(path("/mtss-b"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let bytes=vec![0x55;8192];
        fs.pwrite(&a,&bytes,0).unwrap();
        fs.pwrite(&b,&bytes,0).unwrap();
        fs.pwrite(&a,b"AA",512).unwrap();
        fs.pwrite(&b,b"BB",512).unwrap();
        fs.pwrite(&a,b"CC",512).unwrap();
        fs.pwrite(&b,b"DD",512).unwrap();
        assert_eq!(fs.pending.lock().schedule.len(),WRITEBACK_SLOTS);
        // Full queue: exactly one old job retires before new admission.
        fs.pwrite(&a,b"EE",514).unwrap();
        assert_eq!(fs.pending.lock().schedule.len(),WRITEBACK_SLOTS);
        fs.service_writeback(u128::MAX);
        assert_eq!(fs.pending.lock().schedule.len(),WRITEBACK_SLOTS-1);
        fs.fsync(&a).unwrap();
        assert!(fs.pending.lock().schedule.is_empty());
        let mut read=[0;4];
        fs.pread(&a,&mut read,512).unwrap();
        assert_eq!(&read,b"CCEE");
        fs.pread(&b,&mut read[..2],512).unwrap();
        assert_eq!(&read[..2],b"DD");
        fs.close(a).unwrap();fs.close(b).unwrap();
        let remount=QfsFileSystem::new_on_block_device(false,device);
        remount.refresh_from_block_device().unwrap();
        let a=remount.open(path("/mtss-a"),OpenFlags::RDONLY,cred).unwrap();
        remount.pread(&a,&mut read,512).unwrap();
        assert_eq!(&read,b"CCEE");
    }

    #[cfg(feature = "qfs-writeback")]
    #[test]
    fn mtss_failed_work_is_retained_and_reported() {
        use std::sync::atomic::Ordering;
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let f=fs.open(path("/mtss-fail"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        fs.pwrite(&f,&vec![0x55;8192],0).unwrap();
        fs.pwrite(&f,b"AB",512).unwrap();
        fs.pwrite(&f,b"CD",1024).unwrap();
        device.fail_writes.store(true,Ordering::Relaxed);
        fs.service_writeback(u128::MAX);
        {
            let p=fs.pending.lock();
            assert_eq!(p.schedule.len(),2);
            assert!(p.error.is_some());
            let i=p.schedule.front().unwrap();
            assert_eq!(&p.slots[i].bytes[..2],b"AB");
        }
        // Sticky failure: a later barrier must not acknowledge durability.
        device.fail_writes.store(false,Ordering::Relaxed);
        assert!(fs.fsync(&f).is_err());
        assert!(fs.sync_volume().is_err());
        assert_eq!(fs.pending.lock().schedule.len(),2);
    }

    #[cfg(feature="qfs-performance")]
    #[test]
    fn sequential_batch_commits_once_and_cache_reads_without_device_io(){
        use std::sync::atomic::Ordering;
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let f=fs.open(path("/sequential"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let tx=fs.state.lock().next_transaction_id;
        let bytes=vec![0x55;16384];
        // Sixteen 4 KiB requests should share a single durable transaction.
        for i in 0..16{
            assert_eq!(fs.pwrite(&f,&bytes[..4096],i*4096).unwrap(),4096);
        }
        assert_eq!(fs.sequential.lock().len,65536);
        assert_eq!(fs.state.lock().next_transaction_id,tx);
        fs.fsync(&f).unwrap();
        assert_eq!(fs.state.lock().next_transaction_id,tx+1);
        assert!(fs.sequential.lock().file.is_none());
        // Populate the cache if any direct-mapped page was evicted.
        let mut out=[0u8;8192];
        fs.pread_inner(&f,&mut out,4096).unwrap();
        assert_eq!(out,[0x55;8192]);
        let reads=device.read_calls.load(Ordering::Relaxed);
        fs.pread_inner(&f,&mut out,4096).unwrap();
        assert_eq!(device.read_calls.load(Ordering::Relaxed),reads);
        fs.pwrite(&f,b"AB",4096).unwrap();
        fs.fsync(&f).unwrap();
        fs.pread_inner(&f,&mut out,4096).unwrap();
        assert_eq!(&out[..2],b"AB");
        assert!(out[2..].iter().all(|&b|b==0x55));
        fs.close(f).unwrap();
        let mounted=QfsFileSystem::new_on_block_device(false,device);
        mounted.refresh_from_block_device().unwrap();
        let f=mounted.open(path("/sequential"),OpenFlags::RDONLY,cred).unwrap();
        assert_eq!(mounted.lookup_inode(f.inode()).unwrap().size,65536);
        mounted.pread(&f,&mut out,4096).unwrap();
        assert_eq!(&out[..2],b"AB");
        assert!(out[2..].iter().all(|&b|b==0x55));
    }

    #[cfg(feature="qfs-large-staging")]
    #[test]
    fn large_append_batch_commits_across_book_boundary(){
        let device=Box::leak(Box::new(MemBlockDevice::new(8193)));
        initialize_image(device,8193).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let f=fs.open(path("/large-stage"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let tx=fs.state.lock().next_transaction_id;
        let bytes:Vec<u8>=(0..256*1024).map(|i|(i/4096) as u8).collect();
        for (i,chunk) in bytes.chunks(4096).enumerate(){
            assert_eq!(fs.pwrite(&f,chunk,(i*4096) as u64).unwrap(),4096);
        }
        assert_eq!(fs.sequential.lock().len,256*1024);
        assert_eq!(fs.state.lock().next_transaction_id,tx);
        fs.fsync(&f).unwrap();
        assert_eq!(fs.state.lock().next_transaction_id,tx+1);
        fs.close(f).unwrap();
        let mounted=QfsFileSystem::new_on_block_device(false,device);
        mounted.refresh_from_block_device().unwrap();
        let f=mounted.open(path("/large-stage"),OpenFlags::RDONLY,cred).unwrap();
        let mut out=vec![0;bytes.len()];
        assert_eq!(mounted.pread(&f,&mut out,0).unwrap(),bytes.len());
        assert_eq!(out,bytes);
    }

    #[cfg(feature="qfs-performance")]
    #[test]
    fn sequential_writeback_failure_is_sticky(){
        use std::sync::atomic::Ordering;
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let f=fs.open(path("/failed-batch"),OpenFlags::RDWR.union(OpenFlags::CREATE),Credentials::kernel()).unwrap();
        assert_eq!(fs.pwrite(&f,&vec![0x11;8192],0).unwrap(),8192);
        device.fail_writes.store(true,Ordering::Relaxed);
        assert!(fs.fsync(&f).is_err());
        device.fail_writes.store(false,Ordering::Relaxed);
        assert!(fs.sync_volume().is_err());
        let staged=fs.sequential.lock();
        assert_eq!(staged.len,8192);
        assert!(staged.error.is_some());
    }

    #[test]
    fn cached_inode_sectors_and_page_io_survive_remount() {
        use std::sync::atomic::Ordering;
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let f=fs.open(path("/batch"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let neighbour=fs.open(path("/neighbour"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        fs.pwrite(&neighbour,b"untouched",0).unwrap();
        device.inode_reads.store(0,Ordering::Relaxed);
        device.multi_writes.store(0,Ordering::Relaxed);
        // Cross page and book boundaries, including the inline prefix.
        let bytes:Vec<u8>=(0..(300*1024)).map(|i|(i%251) as u8).collect();
        assert_eq!(fs.pwrite(&f,&bytes,0).unwrap(),bytes.len());
        assert_eq!(device.inode_reads.load(Ordering::Relaxed),0);
        assert!(device.multi_writes.load(Ordering::Relaxed)>0);
        let mut result=vec![0;bytes.len()];
        assert_eq!(fs.pread(&f,&mut result,0).unwrap(),bytes.len());
        assert_eq!(result,bytes);
        fs.close(f).unwrap();fs.close(neighbour).unwrap();
        let again=QfsFileSystem::new_on_block_device(false,device);
        again.refresh_from_block_device().unwrap();
        let f=again.open(path("/batch"),OpenFlags::RDONLY,cred).unwrap();
        assert_eq!(again.pread(&f,&mut result,0).unwrap(),bytes.len());
        assert_eq!(result,bytes);
        let other=again.open(path("/neighbour"),OpenFlags::RDONLY,cred).unwrap();
        let mut unchanged=[0;9];
        assert_eq!(again.pread(&other,&mut unchanged,0).unwrap(),9);
        assert_eq!(&unchanged,b"untouched");
    }

    #[test]
    fn v4_timestamps_round_trip_and_omit(){
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let file=fs.open(path("/timed"),OpenFlags::RDWR.union(OpenFlags::CREATE),cred).unwrap();
        let before=fs.c_fstat(&file).unwrap();
        fs.set_times(None,Some(file.inode()),[QfsTimeChange::Omit,QfsTimeChange::Exact(QfsTimestamp{sec:-42,nsec:123456789})],false,cred).unwrap();
        let after=fs.c_fstat(&file).unwrap();
        assert_eq!((after.st_atime,after.st_atime_nsec),(before.st_atime,before.st_atime_nsec));
        assert_eq!((after.st_mtime,after.st_mtime_nsec),(-42,123456789));
        fs.close(file).unwrap();
        let again=QfsFileSystem::new_on_block_device(false,device);
        again.refresh_from_block_device().unwrap();
        let stat=again.c_stat(path("/timed")).unwrap();
        assert_eq!((stat.st_mtime,stat.st_mtime_nsec),(-42,123456789));
    }

    #[test]
    fn posix_directory_links_and_preferred_io_size() {
        let mut fs = QfsFileSystem::new(false);
        fs.set_device_id(42);
        let credentials = Credentials::kernel();
        let mode = Permissions::new(0o755, 0, 0);
        assert_eq!(fs.c_stat(path("/")).unwrap().st_nlink, 2);
        fs.mkdir(path("/alpha"), mode, credentials).unwrap();
        fs.mkdir(path("/alpha/beta"), mode, credentials).unwrap();
        assert_eq!(fs.c_stat(path("/")).unwrap().st_nlink, 3);
        let stat = fs.c_stat(path("/alpha")).unwrap();
        assert_eq!(stat.st_nlink, 3);
        assert_eq!(stat.st_dev, 42);
        assert_eq!(stat.st_blksize, (usize::from(QFS_PAGE_SECTORS) * QFS_SECTOR_SIZE) as i64);
        fs.rmdir(path("/alpha/beta"), credentials).unwrap();
        assert_eq!(fs.c_stat(path("/alpha")).unwrap().st_nlink, 2);
    }

    #[test]
    fn directory_stream_cookies_include_self_and_parent() {
        let fs = QfsFileSystem::new(false);
        fs.mkdir(path("/alpha"), Permissions::new(0o755, 0, 0), Credentials::kernel()).unwrap();
        fs.mkdir(path("/alpha/beta"), Permissions::new(0o755, 0, 0), Credentials::kernel()).unwrap();
        let alpha = fs.lookup(path("/alpha")).unwrap().id;
        let mut entry = [DirEntry::empty(); 1];
        for (offset, name) in [".", "..", "beta"].iter().enumerate() {
            assert_eq!(fs.readdir_inode(alpha, offset, &mut entry).unwrap(), 1);
            assert_eq!(entry[0].name(), *name);
        }
        assert_eq!(fs.readdir_inode(alpha, 3, &mut entry).unwrap(), 0);
        assert_eq!(fs.readdir_inode(alpha, 0, &mut []).unwrap(), 0);
    }

    #[test]
    fn directory_create_remove_and_rename_operations() {
        let fs = QfsFileSystem::new(false);
        fs.mkdir(
            path("/alpha"),
            Permissions::new(0o755, 0, 0),
            Credentials::kernel(),
        )
        .unwrap();
        fs.rename(path("/alpha"), path("/beta"), Credentials::kernel())
            .unwrap();

        assert_eq!(fs.lookup(path("/alpha")), Err(FsError::NotFound));
        assert_eq!(fs.lookup(path("/beta")).unwrap().kind, InodeKind::Directory);

        fs.rmdir(path("/beta"), Credentials::kernel()).unwrap();
        assert_eq!(fs.lookup(path("/beta")), Err(FsError::NotFound));
    }

    #[test]
    fn journal_replay_ignores_begin_without_commit() {
        let device = Box::leak(Box::new(MemBlockDevice::new(256)));
        let superblock = test_superblock(1);
        let target_sector = 20;
        let original = [0x11u8; QFS_SECTOR_SIZE];
        let replacement = [0x22u8; QFS_SECTOR_SIZE];
        device.write_sector_copy(target_sector, &original);

        let fs = filesystem_with_device(device, superblock);
        let tx = fs.begin_transaction().unwrap();
        fs.journal_write(
            tx,
            QfsJournalRecordKind::MetadataWrite,
            0,
            target_sector,
            &replacement,
        )
        .unwrap();

        let replay = filesystem_with_device(device, superblock);
        replay.replay_journal().unwrap();

        assert_eq!(device.read_sector_copy(target_sector), original);
    }

    #[test]
    fn journal_replay_completes_committed_transaction_with_incomplete_home_writes() {
        let device = Box::leak(Box::new(MemBlockDevice::new(256)));
        let superblock = test_superblock(1);
        let target_sector = 21;
        let partial = [0x33u8; QFS_SECTOR_SIZE];
        let committed = [0x44u8; QFS_SECTOR_SIZE];
        device.write_sector_copy(target_sector, &partial);

        let fs = filesystem_with_device(device, superblock);
        let tx = fs.begin_transaction().unwrap();
        fs.journal_write(
            tx,
            QfsJournalRecordKind::MetadataWrite,
            0,
            target_sector,
            &committed,
        )
        .unwrap();
        fs.append_journal_record(
            QfsJournalRecord {
                sequence: tx,
                record_type: QfsJournalRecordKind::Commit as u16,
                target_inode: 0,
                sector: 0,
                sector_count: 0,
                checksum: 0,
                flags: 0,
            },
            None,
        )
        .unwrap();

        let replay = filesystem_with_device(device, superblock);
        replay.replay_journal().unwrap();

        assert_eq!(device.read_sector_copy(target_sector), committed);
    }

    #[test]
    fn pread_pwrite_cross_page_and_book_boundaries() {
        let device = Box::leak(Box::new(MemBlockDevice::new(256)));
        let inode = InodeId::new(30);
        let superblock = QfsSuperblock {
            total_books: 2,
            page_sectors: 1,
            book_pages: 32,
            inode_table: QfsPageLocation::new(0, 1),
            journal: QfsPageLocation::new(0, 8),
            total_sectors: 65,
            ..QfsSuperblock::empty()
        };
        let fs = filesystem_with_device(device, superblock);
        {
            let mut state = fs.state.lock();
            state.inodes[1] = Some(named_inode(
                inode.raw(),
                InodeId::ROOT.raw(),
                InodeKind::RegularFile,
                "big",
                0o666,
                0,
                0,
            ));
        }
        add_data_mapping(&fs, inode);
        let file = File::new(inode, FileMode::ReadWrite);

        let page_boundary_offset = QFS_SECTOR_SIZE as u64 - 5;
        let page_data = *b"page-boundary-write";
        assert_eq!(
            fs.pwrite(&file, &page_data, page_boundary_offset).unwrap(),
            page_data.len()
        );
        let mut page_read = [0u8; 19];
        assert_eq!(
            fs.pread(&file, &mut page_read, page_boundary_offset)
                .unwrap(),
            page_read.len()
        );
        assert_eq!(page_read, page_data);

        let book_boundary_offset = QFS_SECTOR_SIZE as u64 * 2 - 7;
        let book_data = *b"book-boundary-write";
        assert_eq!(
            fs.pwrite(&file, &book_data, book_boundary_offset).unwrap(),
            book_data.len()
        );
        let mut book_read = [0u8; 19];
        assert_eq!(
            fs.pread(&file, &mut book_read, book_boundary_offset)
                .unwrap(),
            book_read.len()
        );
        assert_eq!(book_read, book_data);
    }

    #[test]
    fn permission_checks_use_permissions_and_credentials() {
        let fs = QfsFileSystem::new(false);
        let owner = Credentials::user(1000, 1000);
        let stranger = Credentials::user(2000, 2000);
        let group_member = Credentials::user(2001, 1000);
        let perms = Permissions::new(0o640, owner.uid, owner.gid);

        assert!(perms.allows(owner, AccessMode::ReadWrite));
        assert!(perms.allows(group_member, AccessMode::Read));
        assert!(!perms.allows(group_member, AccessMode::Write));
        assert!(!perms.allows(stranger, AccessMode::Read));
        assert!(perms.allows(Credentials::kernel(), AccessMode::ReadWrite));

        fs.chmod(path("/"), 0o555, Credentials::kernel()).unwrap();
        assert_eq!(
            fs.mkdir(
                path("/blocked"),
                Permissions::new(0o755, 2000, 2000),
                stranger
            ),
            Err(FsError::PermissionDenied)
        );
        fs.mkdir(
            path("/allowed"),
            Permissions::new(0o755, 0, 0),
            Credentials::kernel(),
        )
        .unwrap();
    }

    #[test]
    fn qfs_v3_growing_files_survive_remount_and_unlink_open() {
        let device=Box::leak(Box::new(MemBlockDevice::new(2049)));
        initialize_image(device,2049).unwrap();
        let fs=QfsFileSystem::new_on_block_device(false,device);
        fs.refresh_from_block_device().unwrap();
        let cred=Credentials::kernel();
        let mode=Permissions::new(0o600,0,0);
        let flags=OpenFlags::RDWR.union(OpenFlags::CREATE).union(OpenFlags::EXCLUSIVE);
        fs.mkdir(path("/tmp"),Permissions::new(0o755,0,0),cred).unwrap();
        for i in 0..40 {
            let name=std::format!("/tmp/f{i}");
            let f=fs.open_with_mode(path(&name),flags,mode,cred).unwrap();
            fs.close(f).unwrap();
        }
        let file=fs.open_with_mode(path("/tmp/data"),flags,mode,cred).unwrap();
        let payload=std::vec![0xa5u8;300*1024];
        assert_eq!(fs.pwrite(&file,&payload,0).unwrap(),payload.len());
        fs.close(file).unwrap();
        let old_free=fs.usage().unwrap().1;
        let remount=QfsFileSystem::new_on_block_device(false,device);
        remount.refresh_from_block_device().unwrap();
        assert!(remount.lookup(path("/tmp/f39")).is_ok());
        let mut f=remount.open(path("/tmp/data"),OpenFlags::RDWR.union(OpenFlags::APPEND),cred).unwrap();
        let mut data=std::vec![0;payload.len()];
        assert_eq!(remount.pread(&f,&mut data,0).unwrap(),data.len());
        assert_eq!(data,payload);
        assert_eq!(remount.write(&mut f,b"tail").unwrap(),4);
        remount.unlink(path("/tmp/data"),cred).unwrap();
        assert_eq!(remount.lookup(path("/tmp/data")),Err(FsError::NotFound));
        let mut tail=[0;4];
        assert_eq!(remount.pread(&f,&mut tail,payload.len() as u64).unwrap(),4);
        assert_eq!(&tail,b"tail");
        remount.close(f).unwrap();
        assert!(remount.usage().unwrap().1>old_free);
        let again=QfsFileSystem::new_on_block_device(false,device);
        again.refresh_from_block_device().unwrap();
        assert_eq!(again.lookup(path("/tmp/data")),Err(FsError::NotFound));
    }

    #[cfg(feature = "qfs-std")]
    #[test]
    fn host_backed_qfs_image_persists_inline_file_data_across_remount() {
        use std::fs::OpenOptions;
        use std::path::PathBuf;

        use crate::kernel::fs::qfs_std::StdQfsBlockDevice;

        fn image_path() -> PathBuf {
            let mut path = std::env::temp_dir();
            path.push(format!(
                "mirage_qfs_mount_{}_{}.img",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            path
        }

        let image = image_path();
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&image)
            .unwrap();
        let device = Box::leak(Box::new(
            StdQfsBlockDevice::create_sized(file, QFS_SECTOR_SIZE, 256).unwrap(),
        ));
        let file_inode = named_inode(
            2,
            InodeId::ROOT.raw(),
            InodeKind::RegularFile,
            "persist",
            0o666,
            0,
            0,
        );
        let superblock = test_superblock(1);
        format_device_with_inode(device, superblock, file_inode);

        let fs = QfsFileSystem::new_on_block_device(false, device);
        fs.refresh_from_block_device().unwrap();
        let metadata = fs.lookup(path("/persist")).unwrap();
        let file = File::new(metadata.id, FileMode::ReadWrite);
        let payload = b"persistent qfs inline payload";
        assert_eq!(fs.pwrite(&file, payload, 0).unwrap(), payload.len());

        let remounted = QfsFileSystem::new_on_block_device(false, device);
        remounted.refresh_from_block_device().unwrap();
        let metadata = remounted.lookup(path("/persist")).unwrap();
        let file = File::new(metadata.id, FileMode::ReadOnly);
        let mut read_back = [0u8; 29];
        assert_eq!(
            remounted.pread(&file, &mut read_back, 0).unwrap(),
            payload.len()
        );
        assert_eq!(&read_back[..payload.len()], payload);

        std::fs::remove_file(image).ok();
    }
}
