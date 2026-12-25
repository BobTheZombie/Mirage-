//! Clean file pages shared by buffered reads, executable loading and user
//! mappings. One index per mount, keyed by inode and logical file offset.
//! Contiguous runs preserve large device requests and the kernel's contiguous
//! copyin alias. Eviction and writes detach runs without revoking private maps.

use super::{SpinLock, PAGE_SIZE};
use crate::kernel::fs::{InodeId, VfsError};
#[cfg(target_os = "none")]
use alloc::{sync::Arc, vec::Vec};
#[cfg(not(target_os = "none"))]
use std::{sync::Arc, vec::Vec};

const SLOTS: usize = 32;
const MAX_RUN: usize = 64 * PAGE_SIZE;
const MAX_RESIDENT: usize = 256 * PAGE_SIZE;

#[repr(C, align(4096))]
struct Page([u8; PAGE_SIZE]);
const _: () = assert!(
    core::mem::size_of::<Page>() == PAGE_SIZE && core::mem::align_of::<Page>() == PAGE_SIZE
);

/// Immutable after publication. The metadata and refcount are never on a
/// user-visible page. The pin outlives the file, cache entry and even mount.
#[derive(Clone)]
pub(crate) struct FilePages {
    storage: Arc<Vec<Page>>,
    start: usize,
    length: usize,
}

impl FilePages {
    pub(crate) fn bytes(&self) -> &[u8] {
        // Page has no padding. Every byte is initialized before publication.
        unsafe {
            core::slice::from_raw_parts(
                self.storage.as_ptr().cast::<u8>().add(self.start),
                self.length,
            )
        }
    }
}

struct Entry {
    inode: InodeId,
    first: u64,
    pages: FilePages,
    used: u64,
}

struct Index {
    slots: [Option<Entry>; SLOTS],
    clock: u64,
    epoch: u64,
}

impl Index {
    fn find(&mut self, inode: InodeId, first: u64, len: usize) -> Option<FilePages> {
        self.clock = self.clock.wrapping_add(1);
        let entry = self.slots.iter_mut().flatten().find(|e| {
            e.inode == inode
                && first.checked_sub(e.first).is_some_and(|delta| {
                    delta <= e.pages.length as u64 && len <= e.pages.length - delta as usize
                })
        })?;
        entry.used = self.clock;
        Some(FilePages {
            storage: entry.pages.storage.clone(),
            start: (first - entry.first) as usize,
            length: len,
        })
    }

    fn insert(&mut self, inode: InodeId, first: u64, pages: FilePages) {
        let mut total = pages.length;
        for slot in &mut self.slots {
            if let Some(e) = slot {
                if e.inode == inode
                    && first < e.first.saturating_add(e.pages.length as u64)
                    && e.first < first.saturating_add(pages.length as u64)
                {
                    *slot = None;
                } else {
                    total += e.pages.length;
                }
            }
        }
        while total > MAX_RESIDENT || self.slots.iter().all(Option::is_some) {
            let Some(oldest) = self
                .slots
                .iter_mut()
                .filter(|s| s.is_some())
                .min_by_key(|s| s.as_ref().map(|e| e.used))
            else {
                return;
            };
            if let Some(evicted) = oldest.take() {
                total -= evicted.pages.length;
            }
        }
        if let Some(slot) = self.slots.iter_mut().find(|s| s.is_none()) {
            *slot = Some(Entry {
                inode,
                first,
                pages,
                used: self.clock,
            });
        }
    }
}

pub(crate) struct FilePageCache(SpinLock<Index>);
impl FilePageCache {
    pub(crate) const fn new() -> Self {
        Self(SpinLock::new(Index {
            slots: [const { None }; SLOTS],
            clock: 0,
            epoch: 0,
        }))
    }

    /// The filesystem orders mutating operations against new reads. A fill
    /// already in flight must never repopulate the index after invalidation.
    pub(crate) fn invalidate(&self, inode: Option<InodeId>) {
        let mut index = self.0.lock();
        index.epoch = index.epoch.wrapping_add(1);
        for slot in &mut index.slots {
            if inode.is_none() || slot.as_ref().is_some_and(|e| Some(e.inode) == inode) {
                *slot = None;
            }
        }
    }

    /// A miss never holds the index across allocation or device I/O. None
    /// permits normal reads to bypass the cache under memory pressure.
    pub(crate) fn pin(
        &self,
        inode: InodeId,
        size: u64,
        first: u64,
        length: usize,
        load: impl FnOnce(u64, &mut [u8]) -> Result<usize, VfsError>,
    ) -> Result<Option<FilePages>, VfsError> {
        let mask = PAGE_SIZE - 1;
        let len = length.checked_add(mask).ok_or(VfsError::InvalidArgument)? & !mask;
        // No pages wholly beyond EOF. The final partial page is zero-filled.
        if first % PAGE_SIZE as u64 != 0
            || len == 0
            || first >= size
            || len - PAGE_SIZE >= (size - first) as usize
        {
            return Err(VfsError::InvalidArgument);
        }
        if len > MAX_RUN {
            return Ok(None);
        }
        let epoch = {
            let mut index = self.0.lock();
            if let Some(hit) = index.find(inode, first, len) {
                return Ok(Some(hit));
            }
            index.epoch
        };
        let mut storage = Vec::<Page>::new();
        let count = len / PAGE_SIZE;
        if storage.try_reserve_exact(count).is_err() {
            return Ok(None);
        }
        // The allocation covers count complete, page-aligned Page values.
        // Zero is valid for all bytes, including any tail after EOF.
        let buffer = unsafe {
            storage.as_mut_ptr().write_bytes(0, count);
            storage.set_len(count);
            core::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), len)
        };
        let valid = len.min((size - first) as usize);
        if load(first, &mut buffer[..valid])? != valid {
            return Err(VfsError::Io);
        }
        #[cfg(target_os = "none")]
        let Ok(storage) = Arc::try_new(storage) else {
            return Ok(None);
        };
        #[cfg(not(target_os = "none"))]
        let storage = Arc::new(storage);
        let pages = FilePages {
            storage,
            start: 0,
            length: len,
        };
        let mut index = self.0.lock();
        if epoch == index.epoch {
            if let Some(hit) = index.find(inode, first, len) {
                return Ok(Some(hit));
            }
            index.insert(inode, first, pages.clone());
        }
        Ok(Some(pages))
    }

    pub(crate) fn read(
        &self,
        inode: InodeId,
        size: u64,
        offset: u64,
        out: &mut [u8],
        mut load: impl FnMut(u64, &mut [u8]) -> Result<usize, VfsError>,
    ) -> Result<usize, VfsError> {
        let count = out.len().min(size.saturating_sub(offset) as usize);
        let mut done = 0;
        while done < count {
            let at = offset + done as u64;
            let skip = at as usize % PAGE_SIZE;
            let n = (count - done).min(MAX_RUN - skip);
            let first = at - skip as u64;
            let Some(pages) = self.pin(inode, size, first, skip + n, &mut load)? else {
                return load(at, &mut out[done..count]).map(|n| done + n);
            };
            out[done..done + n].copy_from_slice(&pages.bytes()[skip..skip + n]);
            done += n;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FILE: InodeId = InodeId::new(17);

    #[test]
    fn private_map_and_buffered_reads_share_frames_but_mounts_do_not() {
        let cache = FilePageCache::new();
        let size = PAGE_SIZE as u64 + 17;
        let mut out = [0; 32];
        let n = cache
            .read(FILE, size, PAGE_SIZE as u64 - 8, &mut out, |start, data| {
                assert_eq!(start, 0);
                data.fill(0xaa);
                Ok(data.len())
            })
            .unwrap();
        assert_eq!(n, 25);
        assert_eq!(out[..n], [0xaa; 25]);
        let run = cache
            .pin(FILE, size, 0, size as usize, |_, _| panic!("refill"))
            .unwrap()
            .unwrap();
        let last = cache
            .pin(FILE, size, PAGE_SIZE as u64, 1, |_, _| panic!("refill"))
            .unwrap()
            .unwrap();
        assert_eq!(last.bytes().as_ptr() as usize % PAGE_SIZE, 0);
        assert_eq!(run.bytes()[PAGE_SIZE..].as_ptr(), last.bytes().as_ptr());
        assert!(last.bytes()[17..].iter().all(|&b| b == 0));
        let other = FilePageCache::new();
        other
            .read(FILE, size, 0, &mut out, |_, bytes| {
                bytes.fill(0xcc);
                Ok(bytes.len())
            })
            .unwrap();
        assert_eq!(out, [0xcc; 32]);
        cache.invalidate(Some(FILE));
        assert_eq!(last.bytes()[0], 0xaa);
    }

    #[test]
    fn eviction_does_not_recycle_a_pin_and_failed_or_stale_fills_are_not_published() {
        let cache = FilePageCache::new();
        let size = MAX_RUN as u64;
        assert!(matches!(
            cache.pin(FILE, size, 0, 1, |_, _| Ok(0)),
            Err(VfsError::Io)
        ));
        let held = cache
            .pin(FILE, size, 0, 1, |_, data| {
                cache.invalidate(Some(FILE));
                data[0] = 17;
                Ok(data.len())
            })
            .unwrap()
            .unwrap();
        let fresh = cache
            .pin(FILE, size, 0, 1, |_, data| {
                data[0] = 42;
                Ok(data.len())
            })
            .unwrap()
            .unwrap();
        assert_eq!(fresh.bytes()[0], 42);
        for id in 100..106 {
            cache
                .pin(InodeId::new(id), size, 0, MAX_RUN, |_, d| Ok(d.len()))
                .unwrap()
                .unwrap();
        }
        assert!(cache.0.lock().find(FILE, 0, PAGE_SIZE).is_none());
        assert_eq!((held.bytes()[0], fresh.bytes()[0]), (17, 42));
        for (start, len) in [(0, 0), (1, 1), (size, 1), (0, MAX_RUN + 1), (0, usize::MAX)] {
            assert!(matches!(
                cache.pin(FILE, size, start, len, |_, _| panic!("invalid read")),
                Err(VfsError::InvalidArgument)
            ));
        }
    }
}
