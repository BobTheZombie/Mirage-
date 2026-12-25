//! Admission for ordered-data transactions. The journal and the committed
//! inode map still have a single writer. Independent writers may initialize
//! their reserved pages and issue data I/O while that writer checkpoints.

use super::*;
use crate::kernel::sync::SpinLockGuard;
use core::sync::atomic::{AtomicUsize, Ordering};

const MAX_PREPARATIONS: usize = 8;

/// Half-open range in QFS logical data pages. A relocation pins both runs:
/// the source is still in the inode table and the destination is here.
#[derive(Clone, Copy)]
pub(super) struct Reservation {
    inode: InodeId,
    pub(super) start: u64,
    pub(super) end: u64,
    background: bool,
}

type Reservations = [Option<Reservation>; MAX_PREPARATIONS];
pub(super) type VolumeGuard<'a> = SpinLockGuard<'a, Reservations>;

pub(super) struct VolumeGate {
    active: SpinLock<Reservations>,
    barriers: AtomicUsize,
}

impl VolumeGate {
    pub(super) const fn new() -> Self {
        Self {
            active: SpinLock::new([None; MAX_PREPARATIONS]),
            barriers: AtomicUsize::new(0),
        }
    }

    pub(super) fn try_lock(&self) -> Option<VolumeGuard<'_>> {
        let active = self.active.try_lock()?;
        if active.iter().any(Option::is_some) {
            return None;
        }
        Some(active)
    }

    /// Namespace, reads, staging, allocator changes and sync are exclusive.
    /// Announce the barrier before waiting so a stream of new preparations
    /// cannot continually postpone it. Never wait while holding active.
    pub(super) fn lock(&self) -> VolumeGuard<'_> {
        self.barriers.fetch_add(1, Ordering::AcqRel);
        loop {
            if let Some(guard) = self.try_lock() {
                self.barriers.fetch_sub(1, Ordering::Release);
                return guard;
            }
            core::hint::spin_loop();
        }
    }
}

struct Preparation<'a> {
    gate: &'a VolumeGate,
    slot: usize,
    before: QfsInodeRecord,
    destination: QfsInodeRecord,
    offset: u64,
}

impl Drop for Preparation<'_> {
    fn drop(&mut self) {
        // Covers I/O failures as well as failed journal publication.
        self.gate.active.lock()[self.slot] = None;
    }
}

impl QfsFileSystem {
    /// Under the volume gate, snapshot the inode and reserve any new run.
    /// A conflict falls back to exclusive admission and a fresh allocation
    /// attempt, so temporary reservations never cause spurious ENOSPC.
    fn claim_write(
        &self,
        active: &mut Reservations,
        file: &File,
        len: usize,
        offset: Option<u64>,
        background: bool,
    ) -> Option<Preparation<'_>> {
        if self.read_only
            || !file.mode().can_write()
            || len == 0
            || self.operation.barriers.load(Ordering::Acquire) != 0
            || active.iter().flatten().any(|r| r.inode == file.inode())
        {
            return None;
        }
        let slot = active.iter().position(Option::is_none)?;
        let state = self.state.lock();
        if state.superblock.flags & QFS_FULL_TABLE == 0
            || state.mutation_pending
            || state.journal.iter().any(Option::is_some)
        {
            return None;
        }
        let before = state.inode_by_id(file.inode())?;
        if decode_inode_kind(before.kind) != InodeKind::RegularFile {
            return None;
        }
        let offset = offset.unwrap_or(before.size);
        let end = offset.checked_add(len as u64)?;
        if !background && active.iter().all(Option::is_none) && before.links != 0 {
            // Preserve ordinary batching where no write is in flight.
            #[cfg(feature = "qfs-performance")]
            if offset == before.size && (4096..=SEQUENTIAL_BYTES).contains(&len) {
                return None;
            }
            #[cfg(feature = "qfs-writeback")]
            if len <= WRITEBACK_BYTES
                && offset >= QFS_INLINE_DATA_BYTES as u64
                && before.extent_count != 0
                && end <= before.size
            {
                return None;
            }
        }
        let destination = Self::plan_extent(&state, before, end, active).ok()?;
        let start = Self::extent_start(destination).unwrap_or(0);
        active[slot] = Some(Reservation {
            inode: file.inode(),
            start,
            end: start + u64::from(destination.extents[0].page_count),
            background,
        });
        Some(Preparation {
            gate: &self.operation,
            slot,
            before,
            destination,
            offset,
        })
    }

    fn finish_write(&self, mut tx: Preparation<'_>, data: &[u8]) -> Result<usize, FsError> {
        // Only the reservation is held during the potentially long copy,
        // zero fill, user data transfer and ordered-data flush.
        self.prepare_data(tx.before, &mut tx.destination, tx.offset, data)?;
        let _commit = self.operation.active.lock();
        // Serializing *after* preparation ensures sector neighbours,
        // timestamps and free space are merged against the latest commit.
        let inode = InodeId::new(tx.before.inode);
        if self.lookup_inode_record(inode)? != tx.before {
            return Err(FsError::Busy);
        }
        self.publish_data(tx.destination)?;
        Ok(data.len())
    }

    /// Returns the actual start (including append) and byte count. No data
    /// I/O may have happened when returning None to the exclusive path.
    pub(super) fn try_prepare_write(
        &self,
        file: &File,
        data: &[u8],
        offset: Option<u64>,
    ) -> Option<Result<(u64, usize), FsError>> {
        self.block_device?.smp_view()?;
        let mut active = self.operation.active.lock();
        // A background reservation owns the only queued payload. Independent
        // writes may pass it, but never bypass an older unclaimed FIFO item.
        #[cfg(feature = "qfs-writeback")]
        if !active.iter().flatten().any(|r| r.background) {
            let pending = self.pending.try_lock()?;
            if pending.error.is_some() || !pending.schedule.is_empty() {
                return None;
            }
            #[cfg(feature = "qfs-performance")]
            {
                let staged = self.sequential.try_lock()?;
                if staged.error.is_some() || staged.file.is_some() {
                    return None;
                }
            }
        }
        let tx = self.claim_write(&mut active, file, data.len(), offset, false)?;
        drop(active);
        let start = tx.offset;
        Some(self.finish_write(tx, data).map(|n| (start, n)))
    }

    /// A maintenance worker can release its exclusive gate after pinning a
    /// single queued write. Barrier drains always retain the caller's gate.
    #[cfg(feature = "qfs-writeback")]
    pub(super) fn writeback_data(
        &self,
        mut gate: Option<VolumeGuard<'_>>,
        file: &File,
        data: &[u8],
        offset: u64,
    ) -> Result<usize, FsError> {
        if let Some(active) = gate.as_mut() {
            if self.block_device.and_then(|d| d.smp_view()).is_some() {
                if let Some(tx) = self.claim_write(active, file, data.len(), Some(offset), true) {
                    drop(gate);
                    return self.finish_write(tx, data);
                }
            }
        }
        self.pwrite_inner(file, data, offset)
    }
}
