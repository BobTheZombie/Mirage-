//! Shared QFS on-disk format helpers.
//!
//! This module is intentionally small and stable enough for both the in-kernel
//! QFS driver and hosted `qfsprogs` tooling to agree on the exact wire format.

use core::cmp::min;

use crate::kernel::{
    device::BlockStorageDevice,
    fs::{
        inode::{InodeId, InodeKind, InodeMetadata},
        permissions::Permissions,
        vfs::FsError,
    },
};

/// QFS volume signature stored at the beginning of sector zero.
pub const QFS_MAGIC: [u8; 8] = *b"MIRQFS\0\0";
/// QFS wire-format version with explicit fixed-width object metadata.
pub const QFS_VERSION: u16 = 2;
/// Extended images deliberately reject old v2-only readers.
pub const QFS_EXTENDED_VERSION: u16 = 3;
/// Version 4 adds a journaled, separate POSIX timestamp table in book zero.
pub const QFS_POSIX_VERSION: u16 = 4;
/// Version 5 reserves the final book for a 512-record metadata table.
pub const QFS_WIDE_INODE_VERSION: u16 = 5;
/// Version 6: configurable tail metadata groups, full-sector inode records.
pub const QFS_SCALABLE_VERSION: u16 = 6;
pub const QFS_V6_RECORDS_PER_BOOK: usize = 448;
pub const QFS_V6_TIMES_PAGE: u16 = 57;
pub const QFS_V6_MAX_METADATA_BOOKS: u32 = 586; // 262528 records, bounded mount memory
pub const QFS_V6_MAX_SECTORS: u64 = (4u64 << 40) / 512;
pub const fn v6_metadata_books(sb: &QfsSuperblock) -> u32 {
    u32::from_le_bytes([sb.reserved[0],sb.reserved[1],sb.reserved[2],sb.reserved[3]])
}
pub const fn inode_records_per_sector(sb: &QfsSuperblock) -> usize {
    if sb.version == QFS_SCALABLE_VERSION { 1 } else { QFS_INODES_PER_SECTOR }
}
pub const fn inode_capacity(sb: &QfsSuperblock) -> usize {
    inode_table_sectors(sb) * inode_records_per_sector(sb)
}
pub fn inode_sector_at(sb: &QfsSuperblock, index: usize) -> Option<u64> {
    if index >= inode_table_sectors(sb) { return None; }
    if sb.version == QFS_SCALABLE_VERSION {
        let group = index / QFS_V6_RECORDS_PER_BOOK;
        let book = sb.total_books.checked_sub(v6_metadata_books(sb))?.checked_add(group as u32)?;
        Some(page_location_sector(sb,QfsPageLocation::new(book,1))? + (index % QFS_V6_RECORDS_PER_BOOK) as u64)
    } else { Some(page_location_sector(sb,sb.inode_table)? + index as u64) }
}
pub fn time_sector_at(sb: &QfsSuperblock, index: usize) -> Option<u64> {
    if index >= time_table_sectors(sb) { return None; }
    if sb.version == QFS_SCALABLE_VERSION {
        let per = QFS_V6_RECORDS_PER_BOOK / QFS_TIMES_PER_SECTOR;
        let book = sb.total_books.checked_sub(v6_metadata_books(sb))?.checked_add((index/per) as u32)?;
        Some(page_location_sector(sb,QfsPageLocation::new(book,QFS_V6_TIMES_PAGE))? + (index%per) as u64)
    } else { Some(page_location_sector(sb,time_table_location(sb))? + index as u64) }
}
pub const fn name_capacity(sb: &QfsSuperblock) -> usize {
    if sb.version == QFS_SCALABLE_VERSION { QFS_NAME_BYTES } else { QFS_LEGACY_NAME_BYTES }
}
pub fn validate_v6_layout(sb: &QfsSuperblock) -> Result<(),FsError> {
    if sb.version != QFS_SCALABLE_VERSION { return Ok(()); }
    let groups = v6_metadata_books(sb);
    if groups == 0 || groups > QFS_V6_MAX_METADATA_BOOKS || sb.total_books < groups + 2
        || sb.total_sectors > QFS_V6_MAX_SECTORS + 1
        || sb.inode_table != inode_table_location(sb) {
        return Err(FsError::CorruptFilesystem);
    }
    Ok(())
}
pub const QFS_LEGACY_INODES: usize = 256;
pub const QFS_WIDE_TIMES_PAGE: u16 = 33;
pub const QFS_POSIX_TIMES: u16 = 0x2000;
pub const QFS_TIMES_PAGE: u16 = 18;
pub const QFS_TIMES_PER_SECTOR: usize = 8;
pub const QFS_TIMES_SECTORS: usize = QFS_MAX_INODE_RECORDS / QFS_TIMES_PER_SECTOR;
/// QFS devices are addressed in 512-byte logical sectors.
pub const QFS_SECTOR_SIZE: usize = 512;
/// Number of sectors grouped into a QFS page.
pub const QFS_PAGE_SECTORS: u16 = 8;
/// Number of pages grouped into a QFS book.
pub const QFS_BOOK_PAGES: u16 = 64;

/// Maximum number of book headers cached by the in-kernel QFS mount state.
pub const QFS_MAX_BOOKS: usize = 8;
/// Maximum number of book index entries cached by the in-kernel QFS mount state.
pub const QFS_MAX_BOOK_INDEX_ENTRIES: usize = 16;
/// Maximum number of chapter index entries cached by the in-kernel QFS mount state.
pub const QFS_MAX_CHAPTER_INDEX_ENTRIES: usize = 32;
/// Maximum number of inode records cached by the in-kernel QFS mount state.
pub const QFS_MAX_INODE_RECORDS: usize = 512;
/// Maximum number of journal records cached by the in-kernel QFS mount state.
pub const QFS_MAX_JOURNAL_RECORDS: usize = 160;
/// Feature bit for the full, two-page inode table and ordered journal.
/// Old v2 images without this bit retain their original two-record layout.
pub const QFS_FULL_TABLE: u16 = 0x8000;
/// 256-record metadata layout, distinct from the initial 32-record v3 layout.
pub const QFS_LARGE_TABLE: u16 = 0x4000;
pub const QFS_INODES_PER_SECTOR: usize = QFS_SECTOR_SIZE / QFS_INODE_RECORD_BYTES;
pub const QFS_TABLE_SECTORS: usize = QFS_MAX_INODE_RECORDS / QFS_INODES_PER_SECTOR;
pub const fn inode_table_sectors(sb: &QfsSuperblock) -> usize {
    if sb.flags & QFS_FULL_TABLE == 0 { 1 }
    else if sb.version == QFS_SCALABLE_VERSION { v6_metadata_books(sb) as usize * QFS_V6_RECORDS_PER_BOOK }
    else if sb.version == QFS_WIDE_INODE_VERSION { QFS_TABLE_SECTORS }
    else if sb.flags & QFS_LARGE_TABLE != 0 { QFS_LEGACY_INODES / QFS_INODES_PER_SECTOR }
    else { 16 }
}
/// The final metadata book is excluded from the ordinary data-page range.
pub const fn reserved_book_count(sb: &QfsSuperblock) -> u32 {
    if sb.version == QFS_SCALABLE_VERSION { 1 + v6_metadata_books(sb) } else if sb.version == QFS_WIDE_INODE_VERSION { 2 } else { 1 }
}
pub const fn inode_table_location(sb: &QfsSuperblock) -> QfsPageLocation {
    if sb.version == QFS_SCALABLE_VERSION { QfsPageLocation::new(sb.total_books.saturating_sub(v6_metadata_books(sb)),1) }
    else if sb.version == QFS_WIDE_INODE_VERSION {
        QfsPageLocation::new(sb.total_books.saturating_sub(1), 1)
    } else { QfsPageLocation::new(0, 1) }
}
pub const fn time_table_location(sb: &QfsSuperblock) -> QfsPageLocation {
    if sb.version == QFS_SCALABLE_VERSION { QfsPageLocation::new(sb.total_books.saturating_sub(v6_metadata_books(sb)),QFS_V6_TIMES_PAGE) }
    else if sb.version == QFS_WIDE_INODE_VERSION {
        QfsPageLocation::new(sb.total_books.saturating_sub(1), QFS_WIDE_TIMES_PAGE)
    } else { QfsPageLocation::new(0, QFS_TIMES_PAGE) }
}
pub const fn time_table_sectors(sb: &QfsSuperblock) -> usize {
    if sb.flags & QFS_POSIX_TIMES == 0 { 0 }
    else { inode_capacity(sb) / QFS_TIMES_PER_SECTOR }
}
/// Maximum number of bytes stored inline in one cached QFS inode record.
pub const QFS_INLINE_DATA_BYTES: usize = 76;
/// Fixed extent records embedded in each inode record for bounded extent metadata.
pub const QFS_INLINE_EXTENT_RECORDS: usize = 2;

/// Maximum byte length of a QFS inode name.
pub const QFS_LEGACY_NAME_BYTES: usize = 32;
pub const QFS_NAME_BYTES: usize = 255;
/// Sector containing the QFS superblock.
pub const QFS_SUPERBLOCK_SECTOR: u64 = 0;
/// QFS books begin immediately after the standalone sector-zero superblock.
pub const QFS_FIRST_BOOK_SECTOR: u64 = 1;
/// One sector is reserved for each book header.
pub const QFS_BOOK_HEADER_SECTORS: u64 = 1;
/// Fixed sector count reserved for each book's inline index.
pub const QFS_BOOK_INDEX_SECTORS: u64 = 1;
pub const QFS_SUPERBLOCK_RESERVED_BYTES: usize = 64;
pub const QFS_BOOK_HEADER_RESERVED_BYTES: usize = 496;
pub const QFS_BOOK_INDEX_ENTRY_BYTES: usize = 16;
pub const QFS_INODE_RECORD_BYTES: usize = 256;
pub const QFS_SIGNATURE_REF_BYTES: usize = 16;
pub const QFS_CAPABILITY_REF_BYTES: usize = 16;
pub const QFS_JOURNAL_SLOT_SECTORS: u64 = 2;
pub const QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET: u64 = 1;
pub const QFS_JOURNAL_RECORD_MAGIC: u32 = 0x4a_46_53_51;

/// Book/page address used by sector-zero metadata pointers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsPageLocation {
    pub book_id: u32,
    pub page: u16,
}

impl QfsPageLocation {
    pub const fn new(book_id: u32, page: u16) -> Self {
        Self { book_id, page }
    }

    pub const fn empty() -> Self {
        Self {
            book_id: 0,
            page: 0,
        }
    }
}

/// Logical role assigned to a run of pages in a book index entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum QfsBookRole {
    Free = 0,
    Inode = 1,
    Data = 2,
    Journal = 3,
    FreeMap = 4,
}

impl QfsBookRole {
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Inode,
            2 => Self::Data,
            3 => Self::Journal,
            4 => Self::FreeMap,
            _ => Self::Free,
        }
    }
}

/// QFS sector-zero superblock.
///
/// The on-disk image is always little-endian and exactly one logical sector.
/// Fields are parsed explicitly instead of by transmuting this host struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsSuperblock {
    pub magic: [u8; 8],
    pub version: u16,
    pub sector_size: u16,
    pub page_sectors: u16,
    pub book_pages: u16,
    pub total_books: u32,
    pub root_inode: u64,
    pub inode_table: QfsPageLocation,
    pub journal: QfsPageLocation,
    pub free_space_bitmap: QfsPageLocation,
    pub flags: u16,
    pub total_sectors: u64,
    pub free_sectors: u64,
    pub reserved: [u8; QFS_SUPERBLOCK_RESERVED_BYTES],
}

impl QfsSuperblock {
    pub const fn empty() -> Self {
        Self {
            magic: QFS_MAGIC,
            version: QFS_VERSION,
            sector_size: QFS_SECTOR_SIZE as u16,
            page_sectors: QFS_PAGE_SECTORS,
            book_pages: QFS_BOOK_PAGES,
            total_books: 0,
            root_inode: InodeId::ROOT.raw(),
            inode_table: QfsPageLocation::empty(),
            journal: QfsPageLocation::empty(),
            free_space_bitmap: QfsPageLocation::empty(),
            flags: 0,
            total_sectors: 0,
            free_sectors: 0,
            reserved: [0; QFS_SUPERBLOCK_RESERVED_BYTES],
        }
    }

    pub fn parse_sector(sector: &[u8; QFS_SECTOR_SIZE]) -> Result<Self, FsError> {
        parse_superblock(sector)
    }

    pub fn write_sector(&self, sector: &mut [u8; QFS_SECTOR_SIZE]) -> Result<(), FsError> {
        serialize_superblock(self, sector)
    }
}

/// Cached header for one QFS book (a large allocation group).
///
/// This occupies the first sector of each book on disk; all integer fields are
/// encoded little-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsBookHeader {
    pub book_id: u32,
    pub chapter_count: u16,
    pub index_entry_count: u16,
    pub checksum: u32,
    pub generation: u32,
    pub reserved: [u8; QFS_BOOK_HEADER_RESERVED_BYTES],
}

impl QfsBookHeader {
    pub const fn empty() -> Self {
        Self {
            book_id: 0,
            chapter_count: 0,
            index_entry_count: 0,
            checksum: 0,
            generation: 0,
            reserved: [0; QFS_BOOK_HEADER_RESERVED_BYTES],
        }
    }

    pub fn parse_sector(sector: &[u8; QFS_SECTOR_SIZE]) -> Result<Self, FsError> {
        parse_book_header(sector)
    }

    pub fn write_sector(&self, sector: &mut [u8; QFS_SECTOR_SIZE]) -> Result<(), FsError> {
        serialize_book_header(self, sector)
    }
}

/// Fixed-width book index entry describing chapter page ownership inside a book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsBookIndexEntry {
    pub chapter_id: u32,
    pub first_page: u16,
    pub page_count: u16,
    pub role: QfsBookRole,
    pub flags: u8,
    pub reserved: [u8; 6],
}

impl QfsBookIndexEntry {
    pub const fn empty() -> Self {
        Self {
            chapter_id: 0,
            first_page: 0,
            page_count: 0,
            role: QfsBookRole::Free,
            flags: 0,
            reserved: [0; 6],
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, FsError> {
        parse_book_index_entry(bytes, 0)
    }

    pub fn write(&self, bytes: &mut [u8]) -> Result<(), FsError> {
        serialize_book_index_entry(self, bytes, 0)
    }
}

/// Fixed-width chapter index entry mapping logical file ranges to books/pages.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsChapterIndexEntry {
    pub inode: u64,
    pub logical_page: u64,
    pub book_id: u32,
    pub first_page: u16,
    pub page_count: u16,
    pub flags: u32,
}

impl QfsChapterIndexEntry {
    pub const fn empty() -> Self {
        Self {
            inode: 0,
            logical_page: 0,
            book_id: 0,
            first_page: 0,
            page_count: 0,
            flags: 0,
        }
    }
}

/// Per-object mutation state captured in every serialized inode/object record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum QfsObjectMutationState {
    Clean = 0,
    Committed = 1,
}

impl QfsObjectMutationState {
    pub const fn from_u16(value: u16) -> Self {
        match value {
            1 => Self::Committed,
            _ => Self::Clean,
        }
    }
}

pub const QFS_OBJECT_HAS_SIGNATURE: u16 = 1 << 0;
pub const QFS_OBJECT_HAS_CAPABILITY: u16 = 1 << 1;
pub const QFS_OBJECT_SERVICE_AWARE: u16 = 1 << 2;

/// Fixed-width extent map entry embedded in object metadata.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsExtentRecord {
    pub logical_page: u64,
    pub book_id: u32,
    pub first_page: u16,
    pub page_count: u32,
}

impl QfsExtentRecord {
    pub const fn empty() -> Self {
        Self {
            logical_page: 0,
            book_id: 0,
            first_page: 0,
            page_count: 0,
        }
    }
}

/// Fixed-width inode/object record cached by QFS mount state.
///
/// The `inode` field remains the VFS lookup key, while `object_id` is the
/// stable QFS object identity that survives path/name changes. `path_identity`
/// is a deterministic parent/name fingerprint for directory-entry identity.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsInodeRecord {
    pub inode: u64,
    pub object_id: u64,
    pub parent_inode: u64,
    pub path_identity: u64,
    pub kind: u8,
    pub name_len: u8,
    pub metadata_flags: u16,
    pub mode: u16,
    pub uid: u16,
    pub gid: u16,
    pub links: u16,
    pub service_class: u16,
    pub mutation_state: u16,
    pub size: u64,
    pub first_chapter: u32,
    pub chapter_count: u32,
    pub extent_map_version: u32,
    pub extent_count: u16,
    pub signature_len: u16,
    pub signature_ref: [u8; QFS_SIGNATURE_REF_BYTES],
    pub capability_len: u16,
    pub capability_ref: [u8; QFS_CAPABILITY_REF_BYTES],
    pub last_transaction_id: u64,
    pub extents: [QfsExtentRecord; QFS_INLINE_EXTENT_RECORDS],
    pub name: [u8; QFS_NAME_BYTES],
    pub inline_data_len: u16,
    pub inline_data: [u8; QFS_INLINE_DATA_BYTES],
}

impl QfsInodeRecord {
    pub const fn empty() -> Self {
        Self {
            inode: 0,
            object_id: 0,
            parent_inode: 0,
            path_identity: 0,
            kind: 0,
            name_len: 0,
            metadata_flags: 0,
            mode: 0,
            uid: 0,
            gid: 0,
            links: 0,
            service_class: 0,
            mutation_state: QfsObjectMutationState::Clean as u16,
            size: 0,
            first_chapter: 0,
            chapter_count: 0,
            extent_map_version: 0,
            extent_count: 0,
            signature_len: 0,
            signature_ref: [0; QFS_SIGNATURE_REF_BYTES],
            capability_len: 0,
            capability_ref: [0; QFS_CAPABILITY_REF_BYTES],
            last_transaction_id: 0,
            extents: [QfsExtentRecord::empty(); QFS_INLINE_EXTENT_RECORDS],
            name: [0; QFS_NAME_BYTES],
            inline_data_len: 0,
            inline_data: [0; QFS_INLINE_DATA_BYTES],
        }
    }

    pub const fn root() -> Self {
        Self {
            inode: InodeId::ROOT.raw(),
            object_id: InodeId::ROOT.raw(),
            parent_inode: InodeId::ROOT.raw(),
            path_identity: 0,
            kind: encode_inode_kind(InodeKind::Directory),
            name_len: 0,
            metadata_flags: QFS_OBJECT_SERVICE_AWARE,
            mode: 0o755,
            uid: 0,
            gid: 0,
            links: 1,
            service_class: 0,
            mutation_state: QfsObjectMutationState::Clean as u16,
            size: 0,
            first_chapter: 0,
            chapter_count: 0,
            extent_map_version: 0,
            extent_count: 0,
            signature_len: 0,
            signature_ref: [0; QFS_SIGNATURE_REF_BYTES],
            capability_len: 0,
            capability_ref: [0; QFS_CAPABILITY_REF_BYTES],
            last_transaction_id: 0,
            extents: [QfsExtentRecord::empty(); QFS_INLINE_EXTENT_RECORDS],
            name: [0; QFS_NAME_BYTES],
            inline_data_len: 0,
            inline_data: [0; QFS_INLINE_DATA_BYTES],
        }
    }

    pub fn name(&self) -> &str {
        let len = min(self.name_len as usize, QFS_NAME_BYTES);
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }

    pub fn refresh_path_identity(&mut self) {
        self.path_identity = qfs_path_identity(self.parent_inode, &self.name, self.name_len);
    }

    pub fn mark_mutation(&mut self, transaction_id: u64) {
        self.last_transaction_id = transaction_id;
        self.mutation_state = QfsObjectMutationState::Committed as u16;
    }

    pub(crate) fn metadata(&self) -> InodeMetadata {
        InodeMetadata::with_links(
            InodeId::new(self.inode),
            decode_inode_kind(self.kind),
            self.size,
            Permissions::new(self.mode, self.uid, self.gid),
            self.links,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct QfsTimestamp { pub sec: i64, pub nsec: u32 }
impl QfsTimestamp {
    pub const ZERO: Self = Self { sec: 0, nsec: 0 };
    pub fn now() -> Option<Self> {
        #[cfg(target_os = "none")]
        {
            let ns = crate::kernel::time::KERNEL_TIME.realtime_nanos()?;
            Some(Self { sec: i64::try_from(ns / 1_000_000_000).ok()?, nsec: (ns % 1_000_000_000) as u32 })
        }
        #[cfg(not(target_os = "none"))]
        {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
            Some(Self { sec: i64::try_from(now.as_secs()).ok()?, nsec: now.subsec_nanos() })
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QfsTimeChange { Now, Omit, Exact(QfsTimestamp) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsTimes {
    pub inode: u64,
    pub atime: QfsTimestamp,
    pub mtime: QfsTimestamp,
    pub ctime: QfsTimestamp,
    pub birth: QfsTimestamp,
}
impl QfsTimes {
    pub const EMPTY: Self = Self { inode: 0, atime: QfsTimestamp::ZERO, mtime: QfsTimestamp::ZERO, ctime: QfsTimestamp::ZERO, birth: QfsTimestamp::ZERO };
    pub const fn new(inode: u64, now: QfsTimestamp) -> Self { Self { inode, atime: now, mtime: now, ctime: now, birth: now } }
}
pub fn serialize_time_sector(records: &[QfsTimes], sector: &mut [u8; QFS_SECTOR_SIZE]) -> Result<(), FsError> {
    if records.len() != QFS_TIMES_PER_SECTOR { return Err(FsError::InvalidArgument); }
    sector.fill(0);
    for (i,r) in records.iter().enumerate() {
        let off = i * 64;
        put_u64(sector,off,r.inode)?;
        for (j,t) in [r.atime,r.mtime,r.ctime,r.birth].iter().enumerate() {
            if t.nsec >= 1_000_000_000 { return Err(FsError::InvalidArgument); }
            put_u64(sector,off+8+j*12,t.sec as u64)?;
            put_u32(sector,off+16+j*12,t.nsec)?;
        }
    }
    Ok(())
}
pub fn parse_time_sector(sector: &[u8; QFS_SECTOR_SIZE], records: &mut [QfsTimes]) -> Result<(), FsError> {
    if records.len() != QFS_TIMES_PER_SECTOR { return Err(FsError::InvalidArgument); }
    let cur=LeCursor::new(sector);
    for (i,r) in records.iter_mut().enumerate() {
        let off=i*64;
        let mut times=[QfsTimestamp::ZERO;4];
        for (j,t) in times.iter_mut().enumerate() {
            let nsec=cur.u32_at(off+16+j*12)?;
            if nsec>=1_000_000_000 { return Err(FsError::CorruptFilesystem); }
            *t=QfsTimestamp{sec:cur.u64_at(off+8+j*12)? as i64,nsec};
        }
        *r=QfsTimes{inode:cur.u64_at(off)?,atime:times[0],mtime:times[1],ctime:times[2],birth:times[3]};
    }
    Ok(())
}
pub fn read_time_table(device: &dyn BlockStorageDevice, sb: &QfsSuperblock, records: &mut [QfsTimes]) -> Result<(), FsError> {
    records.fill(QfsTimes::EMPTY);
    if sb.flags & QFS_POSIX_TIMES == 0 { return Ok(()); }
    validate_v6_layout(sb)?;
    if records.len() < inode_capacity(sb) { return Err(FsError::CorruptFilesystem); }
    let mut sector=[0;QFS_SECTOR_SIZE];
    for i in 0..time_table_sectors(sb) {
        read_sector(device,time_sector_at(sb,i).ok_or(FsError::CorruptFilesystem)?,&mut sector)?;
        let off=i*QFS_TIMES_PER_SECTOR;
        parse_time_sector(&sector,&mut records[off..off+QFS_TIMES_PER_SECTOR])?;
    }
    Ok(())
}

pub fn qfs_path_identity(parent_inode: u64, name: &[u8; QFS_NAME_BYTES], name_len: u8) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ parent_inode;
    let len = min(name_len as usize, QFS_NAME_BYTES);
    let mut idx = 0usize;
    while idx < len {
        hash ^= name[idx] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        idx += 1;
    }
    hash
}

/// Monotonic QFS journal transaction identifier.
pub type QfsTransactionId = u64;

/// Journal record kind stored in each fixed-size on-disk journal slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum QfsJournalRecordKind {
    Begin = 1,
    MetadataWrite = 2,
    DataWrite = 3,
    Commit = 4,
    Abort = 5,
}

impl QfsJournalRecordKind {
    const fn from_u16(value: u16) -> Option<Self> {
        match value {
            1 => Some(Self::Begin),
            2 => Some(Self::MetadataWrite),
            3 => Some(Self::DataWrite),
            4 => Some(Self::Commit),
            5 => Some(Self::Abort),
            _ => None,
        }
    }
}

/// Fixed-width journal descriptor for replay-safe metadata and data updates.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QfsJournalRecord {
    pub sequence: QfsTransactionId,
    pub record_type: u16,
    pub target_inode: u64,
    pub sector: u64,
    pub sector_count: u16,
    pub checksum: u32,
    pub flags: u32,
}

impl QfsJournalRecord {
    pub const fn empty() -> Self {
        Self {
            sequence: 0,
            record_type: 0,
            target_inode: 0,
            sector: 0,
            sector_count: 0,
            checksum: 0,
            flags: 0,
        }
    }

    pub const fn kind(self) -> Option<QfsJournalRecordKind> {
        QfsJournalRecordKind::from_u16(self.record_type)
    }
}

/// Reads one QFS sector from a block device.
pub fn read_sector(
    device: &dyn BlockStorageDevice,
    sector: u64,
    buffer: &mut [u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    let bytes = device
        .read_sectors(sector, buffer)
        .map_err(map_device_error)?;
    if bytes == QFS_SECTOR_SIZE {
        Ok(())
    } else {
        Err(FsError::Unsupported)
    }
}

/// Writes one QFS sector to a block device.
pub fn write_sector(
    device: &dyn BlockStorageDevice,
    sector: u64,
    buffer: &[u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    let bytes = device
        .write_sectors(sector, buffer)
        .map_err(map_device_error)?;
    if bytes == QFS_SECTOR_SIZE {
        Ok(())
    } else {
        Err(FsError::Unsupported)
    }
}

/// Reads and parses the sector-zero QFS superblock from a block device.
pub fn read_superblock(device: &dyn BlockStorageDevice) -> Result<QfsSuperblock, FsError> {
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    read_sector(device, QFS_SUPERBLOCK_SECTOR, &mut sector)?;
    parse_superblock(&sector)
}

/// Serializes and writes the sector-zero QFS superblock to a block device.
pub fn write_superblock(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
) -> Result<(), FsError> {
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    serialize_superblock(superblock, &mut sector)?;
    write_sector(device, QFS_SUPERBLOCK_SECTOR, &sector)
}

/// Reads and parses one book header from a block device.
pub fn read_book_header(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    book_id: u32,
) -> Result<QfsBookHeader, FsError> {
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    read_sector(device, book_start_sector(superblock, book_id), &mut sector)?;
    parse_book_header(&sector)
}

/// Serializes and writes one book header to a block device.
pub fn write_book_header(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    header: &QfsBookHeader,
) -> Result<(), FsError> {
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    serialize_book_header(header, &mut sector)?;
    write_sector(
        device,
        book_start_sector(superblock, header.book_id),
        &sector,
    )
}

/// Reads the fixed-size inode table sector referenced by the superblock.
pub fn read_inode_table(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    inodes: &mut [Option<QfsInodeRecord>],
) -> Result<(), FsError> {
    validate_v6_layout(superblock)?;
    let count = inode_table_sectors(superblock);
    let per = inode_records_per_sector(superblock);
    if inodes.len() < inode_capacity(superblock) { return Err(FsError::CorruptFilesystem); }
    inodes.fill(None);
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    for i in 0..count {
        let addr = inode_sector_at(superblock,i).ok_or(FsError::CorruptFilesystem)?;
        read_sector(device, addr, &mut sector)?;
        let offset = i * per;
        parse_volume_inode_sector(superblock,&sector, &mut inodes[offset..offset + per])?;
    }
    Ok(())
}

/// Serialize the complete supported table; never silently drop live records.
pub fn write_inode_table(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    inodes: &[Option<QfsInodeRecord>],
) -> Result<(), FsError> {
    validate_v6_layout(superblock)?;
    let count = inode_table_sectors(superblock);
    let per = inode_records_per_sector(superblock);
    let capacity = inode_capacity(superblock);
    if inodes.len() < capacity || inodes[capacity..].iter().any(Option::is_some) { return Err(FsError::NoSpace); }
    let mut sector = [0u8; QFS_SECTOR_SIZE];
    for i in 0..count {
        let offset = i * per;
        serialize_volume_inode_sector(superblock,&inodes[offset..offset + per], &mut sector)?;
        write_sector(device, inode_sector_at(superblock,i).ok_or(FsError::CorruptFilesystem)?, &sector)?;
    }
    Ok(())
}

/// Scans the on-disk journal descriptors and validates their fixed-width headers.
pub fn scan_journal(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    records: &mut [Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
) -> Result<(usize, QfsTransactionId), FsError> {
    records.fill(None);
    let Some(journal_start) = page_location_sector(superblock, superblock.journal) else {
        return Ok((0, 0));
    };
    let slot_count = journal_slot_count(superblock);
    let mut max_transaction_id = 0u64;
    let mut slot = 0usize;
    while slot < slot_count {
        let mut sector = [0u8; QFS_SECTOR_SIZE];
        let record_sector = journal_start + slot as u64 * QFS_JOURNAL_SLOT_SECTORS;
        if record_sector + QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET >= device.sector_count() {
            break;
        }
        read_sector(device, record_sector, &mut sector)?;
        if let Some(record) = parse_journal_record(&sector)? {
            max_transaction_id = max_u64(max_transaction_id, record.sequence);
            records[slot] = Some(record);
        }
        slot += 1;
    }
    Ok((slot_count, max_transaction_id))
}

/// Replays all complete, non-aborted transactions from a scanned journal.
pub fn replay_valid_journal_records(
    device: &dyn BlockStorageDevice,
    superblock: &QfsSuperblock,
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    slot_count: usize,
) -> Result<(), FsError> {
    let Some(journal_start) = page_location_sector(superblock, superblock.journal) else {
        return Ok(());
    };
    // The ring may wrap. Replay transactions in sequence order, not
    // physical slot order, so older metadata never overwrites newer state.
    let mut last = 0u64;
    loop {
        let next = records[..min(slot_count, records.len())].iter().flatten()
            .filter(|r| r.kind() == Some(QfsJournalRecordKind::Commit)
                && r.sequence > last && transaction_has_begin(records, r.sequence)
                && !transaction_has_abort(records, r.sequence))
            .map(|r| r.sequence).min();
        let Some(sequence) = next else { break; };
        apply_transaction_records(device, journal_start, records, sequence)?;
        last = sequence;
    }
    Ok(())
}

/// Initializes a minimal QFS image containing a root inode and empty metadata tables.
pub fn initialize_image(
    device: &dyn BlockStorageDevice,
    sector_count: u64,
) -> Result<QfsSuperblock, FsError> {
    initialize_image_with_inodes(device, sector_count, false)
}

/// Format v4 for legacy callers or v5 with a dedicated final metadata book.
pub fn initialize_image_with_inodes(
    device: &dyn BlockStorageDevice,
    sector_count: u64,
    wide_inodes: bool,
) -> Result<QfsSuperblock, FsError> {
    initialize_image_layout(device,sector_count,wide_inodes,0)
}
/// V6 capacity is a format parameter, not a fixed kernel table. Round to
/// whole metadata books; bound allocations before touching the device.
pub fn initialize_image_v6(device:&dyn BlockStorageDevice,sector_count:u64,requested_inodes:usize)->Result<QfsSuperblock,FsError>{
    if requested_inodes==0 || requested_inodes > QFS_V6_MAX_METADATA_BOOKS as usize*QFS_V6_RECORDS_PER_BOOK
        || sector_count > QFS_V6_MAX_SECTORS+1 { return Err(FsError::InvalidArgument); }
    let groups=requested_inodes.div_ceil(QFS_V6_RECORDS_PER_BOOK) as u32;
    initialize_image_layout(device,sector_count,true,groups)
}
fn initialize_image_layout(device:&dyn BlockStorageDevice,sector_count:u64,wide_inodes:bool,groups:u32)->Result<QfsSuperblock,FsError>{
    if device.sector_size() != QFS_SECTOR_SIZE {
        return Err(FsError::Unsupported);
    }
    let book_size = QFS_BOOK_PAGES as u64 * QFS_PAGE_SECTORS as u64;
    if sector_count < QFS_FIRST_BOOK_SECTOR + book_size {
        return Err(FsError::NoSpace);
    }
    let total_books: u32 = ((sector_count - QFS_FIRST_BOOK_SECTOR) / book_size)
        .try_into()
        .map_err(|_| FsError::NoSpace)?;
    if wide_inodes && total_books < groups.max(1)+2 { return Err(FsError::NoSpace); }
    let formatted_sectors = QFS_FIRST_BOOK_SECTOR + u64::from(total_books) * book_size;
    if device.sector_count() < formatted_sectors {
        return Err(FsError::NoSpace);
    }
    // Book zero contains the full metadata table and journal. Reserve it
    // entirely; later books reserve page zero for their own headers/indexes.
    let metadata_books = if wide_inodes { 1+groups.max(1) } else { 1 };
    let reserved_sectors = 1 + u64::from(metadata_books) * book_size
        + u64::from(total_books.saturating_sub(metadata_books)) * u64::from(QFS_PAGE_SECTORS);
    let mut superblock = QfsSuperblock {
        total_books,
        root_inode: InodeId::ROOT.raw(),
        inode_table: QfsPageLocation::new(if wide_inodes { total_books - groups.max(1) } else { 0 }, 1),
        free_space_bitmap: QfsPageLocation::new(0, 17),
        journal: QfsPageLocation::new(0, 24),
        flags: QFS_FULL_TABLE | QFS_LARGE_TABLE | QFS_POSIX_TIMES,
        version: if groups!=0 {QFS_SCALABLE_VERSION} else if wide_inodes { QFS_WIDE_INODE_VERSION } else { QFS_POSIX_VERSION },
        total_sectors: formatted_sectors,
        free_sectors: formatted_sectors.saturating_sub(reserved_sectors),
        ..QfsSuperblock::empty()
    };

    if groups!=0 { superblock.reserved[..4].copy_from_slice(&groups.to_le_bytes()); }
    validate_v6_layout(&superblock)?;
    write_superblock(device, &superblock)?;

    let mut header = QfsBookHeader::empty();
    header.book_id = 0;
    header.chapter_count = if wide_inodes { 2 } else { 4 };
    header.index_entry_count = header.chapter_count;
    write_book_header(device, &superblock, &header)?;

    let mut sector = [0u8; QFS_SECTOR_SIZE];
    serialize_book_index_entry(
        &QfsBookIndexEntry {
            chapter_id: 1,
            first_page: 1,
            page_count: 16,
            role: QfsBookRole::Inode,
            flags: 0,
            reserved: [0; 6],
        },
        &mut sector,
        0,
    )?;
    serialize_book_index_entry(
        &QfsBookIndexEntry {
            chapter_id: 2,
            first_page: 17,
            page_count: 1,
            role: QfsBookRole::FreeMap,
            flags: 0,
            reserved: [0; 6],
        },
        &mut sector,
        QFS_BOOK_INDEX_ENTRY_BYTES,
    )?;
    serialize_book_index_entry(
        &QfsBookIndexEntry {
            chapter_id: 3,
            first_page: 24,
            page_count: QFS_BOOK_PAGES - 24,
            role: QfsBookRole::Journal,
            flags: 0,
            reserved: [0; 6],
        },
        &mut sector,
        QFS_BOOK_INDEX_ENTRY_BYTES * 2,
    )?;
    serialize_book_index_entry(&QfsBookIndexEntry {
        chapter_id:4, first_page:QFS_TIMES_PAGE, page_count:((QFS_LEGACY_INODES / QFS_TIMES_PER_SECTOR) as u16)/QFS_PAGE_SECTORS,
        role:QfsBookRole::Inode, flags:0, reserved:[0;6],
    },&mut sector,QFS_BOOK_INDEX_ENTRY_BYTES*3)?;
    if wide_inodes {
        // Keep only the free-map and journal descriptors in book zero.
        sector.copy_within(QFS_BOOK_INDEX_ENTRY_BYTES..3*QFS_BOOK_INDEX_ENTRY_BYTES, 0);
        sector[2*QFS_BOOK_INDEX_ENTRY_BYTES..].fill(0);
    }
    write_sector(
        device,
        book_start_sector(&superblock, 0) + QFS_BOOK_HEADER_SECTORS,
        &sector,
    )?;

    // Initialize every book's header and index. Data pages are zeroed
    // on allocation, not by formatting the entire volume.
    let data_end=total_books - (if wide_inodes { groups.max(1) } else { 0 });
    // V6 data-book headers are implicit except for the bounded diagnostic cache.
    // Avoid millions of writes while formatting a sparse multi-terabyte image.
    let header_end=if groups!=0 { data_end.min(QFS_MAX_BOOKS as u32) } else { data_end };
    for book in 1..header_end {
        let mut header = QfsBookHeader::empty();
        header.book_id = book;
        header.chapter_count = 1;
        header.index_entry_count = 1;
        write_book_header(device,&superblock,&header)?;
        sector.fill(0);
        serialize_book_index_entry(&QfsBookIndexEntry {
            chapter_id: 1, first_page: 1, page_count: QFS_BOOK_PAGES-1,
            role: QfsBookRole::Data, flags: 0, reserved: [0;6],
        }, &mut sector, 0)?;
        write_sector(device,book_start_sector(&superblock,book)+QFS_BOOK_HEADER_SECTORS,&sector)?;
    }
    if groups!=0 {
        for book in data_end..total_books {
            let mut header=QfsBookHeader::empty();header.book_id=book;header.chapter_count=2;header.index_entry_count=2;
            write_book_header(device,&superblock,&header)?;
            sector.fill(0);
            serialize_book_index_entry(&QfsBookIndexEntry{chapter_id:1,first_page:1,page_count:56,role:QfsBookRole::Inode,flags:0,reserved:[0;6]},&mut sector,0)?;
            serialize_book_index_entry(&QfsBookIndexEntry{chapter_id:2,first_page:QFS_V6_TIMES_PAGE,page_count:7,role:QfsBookRole::Inode,flags:0,reserved:[0;6]},&mut sector,QFS_BOOK_INDEX_ENTRY_BYTES)?;
            write_sector(device,book_start_sector(&superblock,book)+QFS_BOOK_HEADER_SECTORS,&sector)?;
        }
    } else if wide_inodes {
        let mut header = QfsBookHeader::empty();
        header.book_id = total_books - 1;
        header.chapter_count = 2;
        header.index_entry_count = 2;
        write_book_header(device, &superblock, &header)?;
        sector.fill(0);
        serialize_book_index_entry(&QfsBookIndexEntry {
            chapter_id:1, first_page:1, page_count:(QFS_TABLE_SECTORS as u16)/QFS_PAGE_SECTORS,
            role:QfsBookRole::Inode, flags:0, reserved:[0;6],
        }, &mut sector, 0)?;
        serialize_book_index_entry(&QfsBookIndexEntry {
            chapter_id:2, first_page:QFS_WIDE_TIMES_PAGE, page_count:(QFS_TIMES_SECTORS as u16)/QFS_PAGE_SECTORS,
            role:QfsBookRole::Inode, flags:0, reserved:[0;6],
        }, &mut sector, QFS_BOOK_INDEX_ENTRY_BYTES)?;
        write_sector(device, book_start_sector(&superblock,total_books-1)+QFS_BOOK_HEADER_SECTORS, &sector)?;
    }
    let root=[Some(QfsInodeRecord::root()),None];
    let per=inode_records_per_sector(&superblock);
    serialize_volume_inode_sector(&superblock,&root[..per],&mut sector)?;
    write_sector(device,inode_sector_at(&superblock,0).ok_or(FsError::CorruptFilesystem)?,&sector)?;
    sector.fill(0);
    for i in 1..inode_table_sectors(&superblock) {
        write_sector(device,inode_sector_at(&superblock,i).ok_or(FsError::CorruptFilesystem)?,&sector)?;
    }
    let mut times=[QfsTimes::EMPTY;QFS_TIMES_PER_SECTOR];
    times[0]=QfsTimes::new(InodeId::ROOT.raw(),QfsTimestamp::now().unwrap_or(QfsTimestamp::ZERO));
    serialize_time_sector(&times,&mut sector)?;
    write_sector(device,time_sector_at(&superblock,0).ok_or(FsError::CorruptFilesystem)?,&sector)?;
    sector.fill(0);
    for i in 1..time_table_sectors(&superblock) { write_sector(device,time_sector_at(&superblock,i).ok_or(FsError::CorruptFilesystem)?,&sector)?; }
    // Reformatting an existing device must never replay an old transaction.
    let zero = [0u8; QFS_SECTOR_SIZE];
    let journal = page_location_sector(&superblock, superblock.journal).ok_or(FsError::CorruptFilesystem)?;
    for slot in 0..journal_slot_count(&superblock) {
        write_sector(device, journal + slot as u64 * QFS_JOURNAL_SLOT_SECTORS, &zero)?;
    }
    device.flush().map_err(map_device_error)?;
    Ok(superblock)
}

fn map_device_error(error: crate::kernel::device::DeviceError) -> FsError {
    match error {
        crate::kernel::device::DeviceError::NotFound
        | crate::kernel::device::DeviceError::RegistryFull => FsError::NoSpace,
        crate::kernel::device::DeviceError::Busy => FsError::Busy,
        crate::kernel::device::DeviceError::Unsupported
        | crate::kernel::device::DeviceError::BufferTooSmall => FsError::Unsupported,
    }
}

pub const fn encode_inode_kind(kind: InodeKind) -> u8 {
    match kind {
        InodeKind::Directory => 1,
        InodeKind::RegularFile => 2,
        InodeKind::Symlink => 3,
        InodeKind::BlockDevice => 4,
        InodeKind::CharDevice => 5,
        InodeKind::Fifo => 6,
        InodeKind::Socket => 7,
    }
}

pub fn decode_inode_kind(kind: u8) -> InodeKind {
    match kind {
        1 => InodeKind::Directory,
        3 => InodeKind::Symlink,
        4 => InodeKind::BlockDevice,
        5 => InodeKind::CharDevice,
        6 => InodeKind::Fifo,
        7 => InodeKind::Socket,
        _ => InodeKind::RegularFile,
    }
}

#[derive(Clone, Copy)]
struct LeCursor<'a> {
    bytes: &'a [u8],
}

impl<'a> LeCursor<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn u8_at(self, offset: usize) -> Result<u8, FsError> {
        self.bytes.get(offset).copied().ok_or(FsError::Unsupported)
    }

    fn u16_at(self, offset: usize) -> Result<u16, FsError> {
        let bytes = self
            .bytes
            .get(offset..offset.saturating_add(2))
            .ok_or(FsError::Unsupported)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32_at(self, offset: usize) -> Result<u32, FsError> {
        let bytes = self
            .bytes
            .get(offset..offset.saturating_add(4))
            .ok_or(FsError::Unsupported)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn u64_at(self, offset: usize) -> Result<u64, FsError> {
        let bytes = self
            .bytes
            .get(offset..offset.saturating_add(8))
            .ok_or(FsError::Unsupported)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }
}

fn put_u16(out: &mut [u8], offset: usize, value: u16) -> Result<(), FsError> {
    let dst = out
        .get_mut(offset..offset.saturating_add(2))
        .ok_or(FsError::Unsupported)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u32(out: &mut [u8], offset: usize, value: u32) -> Result<(), FsError> {
    let dst = out
        .get_mut(offset..offset.saturating_add(4))
        .ok_or(FsError::Unsupported)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn put_u64(out: &mut [u8], offset: usize, value: u64) -> Result<(), FsError> {
    let dst = out
        .get_mut(offset..offset.saturating_add(8))
        .ok_or(FsError::Unsupported)?;
    dst.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

pub const fn book_size_sectors(superblock: &QfsSuperblock) -> u64 {
    superblock.page_sectors as u64 * superblock.book_pages as u64
}

pub const fn book_start_sector(superblock: &QfsSuperblock, book_id: u32) -> u64 {
    QFS_FIRST_BOOK_SECTOR + book_id as u64 * book_size_sectors(superblock)
}

pub const fn page_location_sector(
    superblock: &QfsSuperblock,
    location: QfsPageLocation,
) -> Option<u64> {
    if location.book_id >= superblock.total_books || location.page >= superblock.book_pages {
        return None;
    }
    Some(
        book_start_sector(superblock, location.book_id)
            + location.page as u64 * superblock.page_sectors as u64,
    )
}

pub fn parse_superblock(sector: &[u8; QFS_SECTOR_SIZE]) -> Result<QfsSuperblock, FsError> {
    let cur = LeCursor::new(sector);
    let mut magic = [0u8; 8];
    magic.copy_from_slice(&sector[0..8]);
    if magic != QFS_MAGIC {
        return Err(FsError::InvalidArgument);
    }
    let version = cur.u16_at(8)?;
    let flags=cur.u16_at(46)?;
    if !matches!(version,QFS_VERSION|QFS_EXTENDED_VERSION|QFS_POSIX_VERSION|QFS_WIDE_INODE_VERSION|QFS_SCALABLE_VERSION)
        || (version!=QFS_VERSION)!=(flags&QFS_FULL_TABLE!=0)
        || (version>=QFS_POSIX_VERSION)!=(flags&QFS_POSIX_TIMES!=0)
        || (version>=QFS_POSIX_VERSION && flags&QFS_LARGE_TABLE==0) {
        return Err(FsError::Unsupported);
    }
    let sector_size = cur.u16_at(10)?;
    if sector_size as usize != QFS_SECTOR_SIZE {
        return Err(FsError::Unsupported);
    }
    let page_sectors = cur.u16_at(12)?;
    let book_pages = cur.u16_at(14)?;
    if page_sectors == 0 || book_pages == 0 {
        return Err(FsError::InvalidArgument);
    }

    let mut reserved = [0u8; QFS_SUPERBLOCK_RESERVED_BYTES];
    reserved.copy_from_slice(&sector[64..64 + QFS_SUPERBLOCK_RESERVED_BYTES]);
    Ok(QfsSuperblock {
        magic,
        version,
        sector_size,
        page_sectors,
        book_pages,
        total_books: cur.u32_at(16)?,
        root_inode: cur.u64_at(20)?,
        inode_table: QfsPageLocation::new(cur.u32_at(28)?, cur.u16_at(32)?),
        journal: QfsPageLocation::new(cur.u32_at(34)?, cur.u16_at(38)?),
        free_space_bitmap: QfsPageLocation::new(cur.u32_at(40)?, cur.u16_at(44)?),
        flags: cur.u16_at(46)?,
        total_sectors: cur.u64_at(48)?,
        free_sectors: cur.u64_at(56)?,
        reserved,
    })
}

pub fn serialize_superblock(
    superblock: &QfsSuperblock,
    sector: &mut [u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    sector.fill(0);
    sector[0..8].copy_from_slice(&superblock.magic);
    put_u16(sector, 8, superblock.version)?;
    put_u16(sector, 10, superblock.sector_size)?;
    put_u16(sector, 12, superblock.page_sectors)?;
    put_u16(sector, 14, superblock.book_pages)?;
    put_u32(sector, 16, superblock.total_books)?;
    put_u64(sector, 20, superblock.root_inode)?;
    put_u32(sector, 28, superblock.inode_table.book_id)?;
    put_u16(sector, 32, superblock.inode_table.page)?;
    put_u32(sector, 34, superblock.journal.book_id)?;
    put_u16(sector, 38, superblock.journal.page)?;
    put_u32(sector, 40, superblock.free_space_bitmap.book_id)?;
    put_u16(sector, 44, superblock.free_space_bitmap.page)?;
    put_u16(sector, 46, superblock.flags)?;
    put_u64(sector, 48, superblock.total_sectors)?;
    put_u64(sector, 56, superblock.free_sectors)?;
    sector[64..64 + QFS_SUPERBLOCK_RESERVED_BYTES].copy_from_slice(&superblock.reserved);
    Ok(())
}

pub fn parse_book_header(sector: &[u8; QFS_SECTOR_SIZE]) -> Result<QfsBookHeader, FsError> {
    let cur = LeCursor::new(sector);
    let mut reserved = [0u8; QFS_BOOK_HEADER_RESERVED_BYTES];
    reserved.copy_from_slice(&sector[16..16 + QFS_BOOK_HEADER_RESERVED_BYTES]);
    Ok(QfsBookHeader {
        book_id: cur.u32_at(0)?,
        chapter_count: cur.u16_at(4)?,
        index_entry_count: cur.u16_at(6)?,
        checksum: cur.u32_at(8)?,
        generation: cur.u32_at(12)?,
        reserved,
    })
}

pub fn serialize_book_header(
    header: &QfsBookHeader,
    sector: &mut [u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    sector.fill(0);
    put_u32(sector, 0, header.book_id)?;
    put_u16(sector, 4, header.chapter_count)?;
    put_u16(sector, 6, header.index_entry_count)?;
    put_u32(sector, 8, header.checksum)?;
    put_u32(sector, 12, header.generation)?;
    sector[16..16 + QFS_BOOK_HEADER_RESERVED_BYTES].copy_from_slice(&header.reserved);
    Ok(())
}

pub fn parse_book_index_entries(
    sector: &[u8; QFS_SECTOR_SIZE],
    entry_count: usize,
    entries: &mut [Option<QfsBookIndexEntry>],
) -> Result<(), FsError> {
    let mut idx = 0usize;
    let max_entries = min(
        min(entry_count, entries.len()),
        QFS_SECTOR_SIZE / QFS_BOOK_INDEX_ENTRY_BYTES,
    );
    while idx < max_entries {
        let offset = idx * QFS_BOOK_INDEX_ENTRY_BYTES;
        let entry = parse_book_index_entry(sector, offset)?;
        if entry.chapter_id != 0 || entry.page_count != 0 || entry.role != QfsBookRole::Free {
            entries[idx] = Some(entry);
        }
        idx += 1;
    }
    Ok(())
}

pub fn parse_book_index_entry(bytes: &[u8], offset: usize) -> Result<QfsBookIndexEntry, FsError> {
    let cur = LeCursor::new(bytes);
    let mut reserved = [0u8; 6];
    let reserved_src = bytes
        .get(offset.saturating_add(10)..offset.saturating_add(16))
        .ok_or(FsError::Unsupported)?;
    reserved.copy_from_slice(reserved_src);
    Ok(QfsBookIndexEntry {
        chapter_id: cur.u32_at(offset)?,
        first_page: cur.u16_at(offset + 4)?,
        page_count: cur.u16_at(offset + 6)?,
        role: QfsBookRole::from_u8(cur.u8_at(offset + 8)?),
        flags: cur.u8_at(offset + 9)?,
        reserved,
    })
}

pub fn serialize_book_index_entry(
    entry: &QfsBookIndexEntry,
    bytes: &mut [u8],
    offset: usize,
) -> Result<(), FsError> {
    put_u32(bytes, offset, entry.chapter_id)?;
    put_u16(bytes, offset + 4, entry.first_page)?;
    put_u16(bytes, offset + 6, entry.page_count)?;
    *bytes.get_mut(offset + 8).ok_or(FsError::Unsupported)? = entry.role as u8;
    *bytes.get_mut(offset + 9).ok_or(FsError::Unsupported)? = entry.flags;
    let reserved_dst = bytes
        .get_mut(offset.saturating_add(10)..offset.saturating_add(16))
        .ok_or(FsError::Unsupported)?;
    reserved_dst.copy_from_slice(&entry.reserved);
    Ok(())
}

/// V6 retains the legacy 256-byte prefix and extends its name in bytes
/// 256..479. One complete record per sector preserves journal atomicity.
pub fn parse_volume_inode_sector(sb:&QfsSuperblock,sector:&[u8;QFS_SECTOR_SIZE],out:&mut [Option<QfsInodeRecord>])->Result<(),FsError>{
    if sb.version!=QFS_SCALABLE_VERSION { return parse_inode_records(sector,out); }
    if out.len()!=1 { return Err(FsError::InvalidArgument); }
    let len=sector[33];
    let mut prefix=*sector;
    prefix[33]=len.min(QFS_LEGACY_NAME_BYTES as u8);
    parse_inode_records(&prefix,out)?;
    if let Some(r)=out[0].as_mut(){
        r.name_len=len;
        for (i,e) in r.extents.iter_mut().enumerate(){
            let off=480+i*2;
            e.page_count|=u32::from(u16::from_le_bytes([sector[off],sector[off+1]]))<<16;
        }
        r.name[QFS_LEGACY_NAME_BYTES..].copy_from_slice(&sector[256..256+QFS_NAME_BYTES-QFS_LEGACY_NAME_BYTES]);
    }
    Ok(())
}
pub fn serialize_volume_inode_sector(sb:&QfsSuperblock,records:&[Option<QfsInodeRecord>],sector:&mut [u8;QFS_SECTOR_SIZE])->Result<(),FsError>{
    if sb.version!=QFS_SCALABLE_VERSION { return serialize_inode_records(records,sector); }
    if records.len()!=1 { return Err(FsError::InvalidArgument); }
    let mut prefix=records[0];
    if let Some(r)=prefix.as_mut(){
        // Preserve the full pathname identity, not a truncated-name hash.
        if r.path_identity==0 && r.name_len!=0 { r.refresh_path_identity(); }
        r.name_len=r.name_len.min(QFS_LEGACY_NAME_BYTES as u8);
        for e in &mut r.extents {e.page_count &= 0xffff;}
    }
    serialize_inode_records(&[prefix],sector)?;
    if let Some(r)=records[0]{
        sector[33]=r.name_len;
        for (i,e) in r.extents.iter().enumerate(){
            let off=480+i*2;
            sector[off..off+2].copy_from_slice(&((e.page_count>>16) as u16).to_le_bytes());
        }
        sector[256..256+QFS_NAME_BYTES-QFS_LEGACY_NAME_BYTES].copy_from_slice(&r.name[QFS_LEGACY_NAME_BYTES..]);
    }
    Ok(())
}

pub fn parse_inode_records(
    sector: &[u8; QFS_SECTOR_SIZE],
    inodes: &mut [Option<QfsInodeRecord>],
) -> Result<(), FsError> {
    inodes.fill(None);
    let cur = LeCursor::new(sector);
    let mut idx = 0usize;
    let mut offset = 0usize;
    while idx < inodes.len() && offset + QFS_INODE_RECORD_BYTES <= QFS_SECTOR_SIZE {
        let inode = cur.u64_at(offset)?;
        if inode != 0 {
            let mut signature_ref = [0u8; QFS_SIGNATURE_REF_BYTES];
            signature_ref.copy_from_slice(&sector[offset + 72..offset + 88]);
            let mut capability_ref = [0u8; QFS_CAPABILITY_REF_BYTES];
            capability_ref.copy_from_slice(&sector[offset + 90..offset + 106]);
            let mut extents = [QfsExtentRecord::empty(); QFS_INLINE_EXTENT_RECORDS];
            let mut extent_idx = 0usize;
            while extent_idx < QFS_INLINE_EXTENT_RECORDS {
                let extent_offset = offset + 114 + extent_idx * 16;
                extents[extent_idx] = QfsExtentRecord {
                    logical_page: cur.u64_at(extent_offset)?,
                    book_id: cur.u32_at(extent_offset + 8)?,
                    first_page: cur.u16_at(extent_offset + 12)?,
                    page_count: u32::from(cur.u16_at(extent_offset + 14)?),
                };
                extent_idx += 1;
            }
            let mut name = [0u8; QFS_NAME_BYTES];
            name[..QFS_LEGACY_NAME_BYTES].copy_from_slice(&sector[offset + 146..offset + 178]);
            if cur.u8_at(offset+33)? as usize > QFS_LEGACY_NAME_BYTES { return Err(FsError::CorruptFilesystem); }
            let mut inline_data = [0u8; QFS_INLINE_DATA_BYTES];
            let inline_len = min(cur.u16_at(offset + 178)? as usize, QFS_INLINE_DATA_BYTES);
            inline_data[..inline_len]
                .copy_from_slice(&sector[offset + 180..offset + 180 + inline_len]);
            inodes[idx] = Some(QfsInodeRecord {
                inode,
                object_id: cur.u64_at(offset + 8)?,
                parent_inode: cur.u64_at(offset + 16)?,
                path_identity: cur.u64_at(offset + 24)?,
                kind: cur.u8_at(offset + 32)?,
                name_len: cur.u8_at(offset + 33)?,
                metadata_flags: cur.u16_at(offset + 34)?,
                mode: cur.u16_at(offset + 36)?,
                uid: cur.u16_at(offset + 38)?,
                gid: cur.u16_at(offset + 40)?,
                links: cur.u16_at(offset + 42)?,
                service_class: cur.u16_at(offset + 44)?,
                mutation_state: cur.u16_at(offset + 46)?,
                size: cur.u64_at(offset + 48)?,
                first_chapter: cur.u32_at(offset + 56)?,
                chapter_count: cur.u32_at(offset + 60)?,
                extent_map_version: cur.u32_at(offset + 64)?,
                extent_count: min(cur.u16_at(offset + 68)? as usize, QFS_INLINE_EXTENT_RECORDS)
                    as u16,
                signature_len: cur.u16_at(offset + 70)?,
                signature_ref,
                capability_len: cur.u16_at(offset + 88)?,
                capability_ref,
                last_transaction_id: cur.u64_at(offset + 106)?,
                extents,
                name,
                inline_data_len: inline_len as u16,
                inline_data,
            });
        }
        idx += 1;
        offset += QFS_INODE_RECORD_BYTES;
    }
    Ok(())
}

pub fn serialize_inode_records(
    inodes: &[Option<QfsInodeRecord>],
    sector: &mut [u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    sector.fill(0);
    let mut idx = 0usize;
    let mut offset = 0usize;
    while idx < inodes.len() && offset + QFS_INODE_RECORD_BYTES <= QFS_SECTOR_SIZE {
        if let Some(mut record) = inodes[idx] {
            if record.object_id == 0 {
                record.object_id = record.inode;
            }
            if record.path_identity == 0 && record.name_len != 0 {
                record.refresh_path_identity();
            }
            put_u64(sector, offset, record.inode)?;
            put_u64(sector, offset + 8, record.object_id)?;
            put_u64(sector, offset + 16, record.parent_inode)?;
            put_u64(sector, offset + 24, record.path_identity)?;
            sector[offset + 32] = record.kind;
            if record.name_len as usize > QFS_LEGACY_NAME_BYTES { return Err(FsError::NameTooLong); }
            sector[offset + 33] = record.name_len;
            put_u16(sector, offset + 34, record.metadata_flags)?;
            put_u16(sector, offset + 36, record.mode)?;
            put_u16(sector, offset + 38, record.uid)?;
            put_u16(sector, offset + 40, record.gid)?;
            put_u16(sector, offset + 42, record.links)?;
            put_u16(sector, offset + 44, record.service_class)?;
            put_u16(sector, offset + 46, record.mutation_state)?;
            put_u64(sector, offset + 48, record.size)?;
            put_u32(sector, offset + 56, record.first_chapter)?;
            put_u32(sector, offset + 60, record.chapter_count)?;
            put_u32(sector, offset + 64, record.extent_map_version)?;
            put_u16(
                sector,
                offset + 68,
                min(record.extent_count as usize, QFS_INLINE_EXTENT_RECORDS) as u16,
            )?;
            put_u16(sector, offset + 70, record.signature_len)?;
            sector[offset + 72..offset + 88].copy_from_slice(&record.signature_ref);
            put_u16(sector, offset + 88, record.capability_len)?;
            sector[offset + 90..offset + 106].copy_from_slice(&record.capability_ref);
            put_u64(sector, offset + 106, record.last_transaction_id)?;
            let mut extent_idx = 0usize;
            while extent_idx < QFS_INLINE_EXTENT_RECORDS {
                let extent_offset = offset + 114 + extent_idx * 16;
                let extent = record.extents[extent_idx];
                put_u64(sector, extent_offset, extent.logical_page)?;
                put_u32(sector, extent_offset + 8, extent.book_id)?;
                put_u16(sector, extent_offset + 12, extent.first_page)?;
                put_u16(sector, extent_offset + 14, u16::try_from(extent.page_count).map_err(|_|FsError::NoSpace)?)?;
                extent_idx += 1;
            }
            sector[offset + 146..offset + 178].copy_from_slice(&record.name[..QFS_LEGACY_NAME_BYTES]);
            let inline_len = min(record.inline_data_len as usize, QFS_INLINE_DATA_BYTES);
            put_u16(sector, offset + 178, inline_len as u16)?;
            sector[offset + 180..offset + 180 + inline_len]
                .copy_from_slice(&record.inline_data[..inline_len]);
        }
        idx += 1;
        offset += QFS_INODE_RECORD_BYTES;
    }
    Ok(())
}

pub fn parse_journal_record(
    sector: &[u8; QFS_SECTOR_SIZE],
) -> Result<Option<QfsJournalRecord>, FsError> {
    let cur = LeCursor::new(sector);
    if cur.u32_at(0)? != QFS_JOURNAL_RECORD_MAGIC {
        return Ok(None);
    }
    let record_type = cur.u16_at(12)?;
    if QfsJournalRecordKind::from_u16(record_type).is_none() {
        return Ok(None);
    }
    let record = QfsJournalRecord {
        sequence: cur.u64_at(4)?,
        record_type,
        sector_count: cur.u16_at(14)?,
        target_inode: cur.u64_at(16)?,
        sector: cur.u64_at(24)?,
        checksum: cur.u32_at(32)?,
        flags: cur.u32_at(36)?,
    };
    if record.sequence == 0 {
        Ok(None)
    } else {
        Ok(Some(record))
    }
}

pub fn serialize_journal_record(
    record: &QfsJournalRecord,
    sector: &mut [u8; QFS_SECTOR_SIZE],
) -> Result<(), FsError> {
    sector.fill(0);
    put_u32(sector, 0, QFS_JOURNAL_RECORD_MAGIC)?;
    put_u64(sector, 4, record.sequence)?;
    put_u16(sector, 12, record.record_type)?;
    put_u16(sector, 14, record.sector_count)?;
    put_u64(sector, 16, record.target_inode)?;
    put_u64(sector, 24, record.sector)?;
    put_u32(sector, 32, record.checksum)?;
    put_u32(sector, 36, record.flags)?;
    Ok(())
}

pub fn journal_slot_count(superblock: &QfsSuperblock) -> usize {
    if superblock.journal.page >= superblock.book_pages {
        return 0;
    }
    let sectors_from_journal_page =
        (superblock.book_pages - superblock.journal.page) as u64 * superblock.page_sectors as u64;
    min(
        if superblock.flags & QFS_FULL_TABLE == 0 { 16 }
        else if superblock.flags & QFS_LARGE_TABLE != 0 { QFS_MAX_JOURNAL_RECORDS }
        else { 32 },
        (sectors_from_journal_page / QFS_JOURNAL_SLOT_SECTORS) as usize,
    )
}

pub fn next_journal_slot(
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    slot_count: usize,
) -> usize {
    let mut idx = 0usize;
    let mut best_idx = 0usize;
    let mut best_sequence = 0u64;
    while idx < slot_count {
        match records[idx] {
            None => return idx,
            Some(record) if record.sequence >= best_sequence => {
                best_sequence = record.sequence;
                best_idx = idx;
            }
            _ => {}
        }
        idx += 1;
    }
    (best_idx + 1) % slot_count
}

pub fn transaction_has_begin(
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    transaction_id: QfsTransactionId,
) -> bool {
    transaction_has_kind(records, transaction_id, QfsJournalRecordKind::Begin)
}

pub fn transaction_has_abort(
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    transaction_id: QfsTransactionId,
) -> bool {
    transaction_has_kind(records, transaction_id, QfsJournalRecordKind::Abort)
}

pub fn transaction_has_kind(
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    transaction_id: QfsTransactionId,
    kind: QfsJournalRecordKind,
) -> bool {
    let mut idx = 0usize;
    while idx < records.len() {
        if let Some(record) = records[idx] {
            if record.sequence == transaction_id && record.kind() == Some(kind) {
                return true;
            }
        }
        idx += 1;
    }
    false
}

pub fn apply_transaction_records(
    device: &dyn BlockStorageDevice,
    journal_start: u64,
    records: &[Option<QfsJournalRecord>; QFS_MAX_JOURNAL_RECORDS],
    transaction_id: QfsTransactionId,
) -> Result<(), FsError> {
    let mut idx = 0usize;
    while idx < records.len() {
        if let Some(record) = records[idx] {
            let write_kind = record.kind() == Some(QfsJournalRecordKind::MetadataWrite)
                || record.kind() == Some(QfsJournalRecordKind::DataWrite);
            if record.sequence == transaction_id && write_kind {
                if record.sector_count != 1 || record.sector >= device.sector_count() {
                    return Err(FsError::NoSpace);
                }
                let mut payload = [0u8; QFS_SECTOR_SIZE];
                let payload_sector = journal_start
                    + idx as u64 * QFS_JOURNAL_SLOT_SECTORS
                    + QFS_JOURNAL_PAYLOAD_SECTOR_OFFSET;
                if payload_sector >= device.sector_count() {
                    return Err(FsError::NoSpace);
                }
                read_sector(device, payload_sector, &mut payload)?;
                if checksum_sector(&payload) != record.checksum {
                    return Err(FsError::Unsupported);
                }
                write_sector(device, record.sector, &payload)?;
            }
        }
        idx += 1;
    }
    Ok(())
}

pub fn checksum_sector(sector: &[u8; QFS_SECTOR_SIZE]) -> u32 {
    let mut checksum = 0u32;
    let mut idx = 0usize;
    while idx < sector.len() {
        checksum = checksum.wrapping_add(sector[idx] as u32);
        idx += 1;
    }
    checksum
}

pub const fn max_u16(left: u16, right: u16) -> u16 {
    if left >= right {
        left
    } else {
        right
    }
}

pub const fn max_u64(left: u64, right: u64) -> u64 {
    if left >= right {
        left
    } else {
        right
    }
}
