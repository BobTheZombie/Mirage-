# QFS v5 experimental engine

This branch preserves the working v4 root and native GCC branch. The new
`kernel::fs::qfs_next` module operates on the existing BlockStorageDevice
interface; no Linux filesystem calls are needed in the engine. **It is not
yet wired into the FileSystem trait or boot mount selection.** Never use
experimental images for important data.

## Implemented mechanisms

- 255-byte binary-safe component names (except NUL, slash, dot and dot-dot);
  4096-byte absolute lookup paths, stable 64-bit inode IDs, dynamically
  allocated in-memory B-tree catalog and extent indexes.
- 64-bit logical and physical page positions, counts and file lengths.
  Sparse extension and reads of holes return zero without reserving pages.
  Page-level COW updates split runs and merge physically/logically adjacent
  runs. Allocation uses free-run intervals and locality hints with 64 MiB
  allocation bands (HPFS-inspired), not a disk-sized in-memory bitmap.
- Two checksummed metadata checkpoints, ordered data/catalog flush before
  header publication and a second flush after it. Both live generations'
  data are excluded from allocation; failed publication poisons the mounted
  writer until remount. CRC32C detects accidental metadata damage; not a
  cryptographic integrity mechanism. Serialized writer; caller owns the
  device exclusively.
- Batch transactions amortize catalog publication. Metadata indexing is
  inspired by HFS+ catalog/overflow extent trees; APFS-inspired sparse
  mapping and alternate COW checkpoint publication. No APFS compatibility.

## Wire format (experimental, little endian)

4096-byte pages, 512-byte sectors. Two fixed metadata regions of 8192 pages
each (32 MiB each), then data. Header at the start of each slot; catalog body
starts at the next page. Header bytes: magic MIRQFS5 NUL (0..8), version u32
(8..12), reserved (12..16), generation u64 (16..24), volume pages u64
(24..32), catalog byte length u64 (32..40), body CRC32C (40..44), header
CRC32C of bytes 0..44 (44..48). Remaining header bytes reserved. Catalog
contains next inode ID, inode count and name count (all u64), then each
inode: ID u64, kind byte (0 file / 1 dir), size u64, extent count u64,
and sorted triples of logical page / physical page / page count (u64).
Then directory entries: parent ID u64, inode ID u64, name length u8 and
name bytes. Root ID 1. Validate bounds, references, cycles, extent
overlaps and checksums on mount. Old v4 images are not relabelled or
automatically upgraded.

This is a full-catalog checkpoint implementation, not a persistent
page-granular B+ tree. Catalog size is bounded by the metadata slot and
heap availability. It eliminates the fixed 256-inode table, not every
metadata limit. It does not yet implement open-handle lifetime, links,
permissions, POSIX timestamps, directory enumeration, snapshots, clones,
metadata journaling separate from COW, persistent free-space tree, true
on-disk indexed lookup, read-ahead, asynchronous MTSS I/O or root boot.
These must be added before production use. Whole-catalog rewrites remain a scalability bottleneck. Aligned contiguous
read/write runs and full checkpoint pages coalesce up to 64 KiB; partial
pages use COW read-modify-write. CRC32C uses a lookup table. No performance
improvement is claimed without benchmarks. Do not claim crash safety without power-loss
tests on the intended transport.

## Test

```sh
cargo test --features qfs-std --lib qfs_next
```

Sparse mock device tests cover 255-byte names, 4096-byte paths, data
crossing the 5 GiB boundary and page boundaries, 1 TiB logical extension,
100,000 entries, rename, remount, extent coalescing, corrupt newest
checkpoint fallback, and a failed flush. They do not write 5 GiB of
physical data or verify a physical NVMe transport. Build and run before
merging. Existing qfs tests and native GCC root stay on v4.

## Design sources

- Microsoft HPFS overview: https://learn.microsoft.com/en-us/troubleshoot/windows-client/backup-and-storage/fat-hpfs-and-ntfs-file-systems
- Apple HFS Plus TN1150: https://developer.apple.com/library/archive/technotes/tn/tn1150.html
- Apple APFS overview: https://developer.apple.com/documentation/Foundation/about-apple-file-system

## Hosted image exerciser

The separate binary never modifies a v4 image and mkfs refuses an existing
path. Example with a sparse 8 GiB host image (not the QFS root image):

```sh
cargo build --features qfs-std --bin qfs-next
Q=target/debug/qfs-next
$Q mkfs qfs-next-test.img 8589934592
$Q touch qfs-next-test.img /large
printf 'Mirage' > /tmp/qfs-next-payload
$Q write qfs-next-test.img /large 5368709120 /tmp/qfs-next-payload
$Q extend qfs-next-test.img /large 1099511627776
$Q stat qfs-next-test.img /large
$Q read qfs-next-test.img /large 5368709120 6
$Q check qfs-next-test.img
```

Expected: size 1099511627776, allocated_pages=1, read returns Mirage.
The check command validates mountable catalog/checkpoint metadata, not
file data checksums or a full offline repair. Run one tool process at a
time; no interprocess image locking yet. Host file errors during write
abort publication. Existing native GCC QFS v4 volume is unaffected.

## Space reclamation

The experimental transaction API also supports removing files/empty directories,
shrinking and extending files. Partial-page truncation clears the hidden tail
using COW, and the free-run allocator does not reclaim data until neither of
the two checkpoint catalogs references it. The parent index makes ancestor
checks on directory rename proportional to depth instead of catalog size.
The hosted tool exposes `truncate` and `remove`. A sparse mock test explicitly
checks a data page at a physical byte address above 4 GiB, truncation and
regrowth, and reclamation after advancing both checkpoint generations.
No open descriptors or hard-link semantics are exposed by this API yet.

## Experimental VFS adapter

`ReadOnlyVfs` implements the existing kernel FileSystem trait for mounted v5
checkpoints. It supports lookup, inode metadata, open, positional reads,
directory iteration and read-only superblock reporting. It can be registered
in the existing MountTable in tests. Writes and create/truncate opens are
rejected. The live root selection is unchanged. Legacy VFS names/paths and
C dirent ABI still constrain it to 32/128 bytes; enumeration rejects larger
names instead of silently truncating. Metadata mode is synthetic read-only
and no executable mode is fabricated. Persisted POSIX metadata, writable
handles, root selection and a versioned long-name ABI remain required.

## Writable VFS milestone (experimental)

WritableVfs serializes operations and checkpoint publication under the existing
kernel SpinLock. It supports create, open, read/write, sparse truncate, append,
rename without replacement, mkdir/rmdir, unlink of closed files, chmod, fsync,
and directory iteration. A tagged Q5MODE01 catalog trailer stores mode/uid/gid
in inode-ID order. Updated readers accept older v5 catalogs with root-owned
0755 directories and 0644 files. Old v5 readers cannot interpret the extension;
use separate fresh test images and the matching tools. No v4 changes.

Stable inode-based reads/writes survive rename. Deletion of an open inode is
rejected with Busy until descriptor lifetime/orphan semantics are integrated.
Search permissions are enforced for credential-bearing path operations; lookup
and directory iteration do not carry credentials in the legacy trait. Hard
links, symlinks, timestamps, replacement rename, fchmod/chown, credential-aware
lookup and complete POSIX semantics are not implemented. SpinLock serializes
I/O but is not a scalable or validated blocking-I/O policy. Do not install as
live root yet. The old path/dirent ABI and root selection are unchanged.

Run cargo test --features qfs-std --lib qfs_next on Linux. Tests cover
persistent modes, offsets beyond 4 GiB, stable handles across rename, append,
search permissions and refusal to delete open files. No kernel/guest validation
has been performed by the patch author.

## Hosted root-tree import

The hosted qfs-next CLI now supports `populate IMAGE DIRECTORY` for an empty
v5 volume. It imports regular files and directories in one COW transaction,
retains ordinary mode bits, sets guest ownership to 0:0 and rejects symlinks,
special files and out-of-range paths rather than silently losing them. It
copies hardlinked regular files independently, not as shared inodes. Only
use a quiescent, trusted input directory and a disposable image. The import
does not mount the kernel root or extend the legacy path ABI.

Example with the separate native C++ staging tree:

    cargo build --features qfs-std --bin qfs-next
    target/debug/qfs-next mkfs build/qfs5-cxx-test.img 2147483648
    target/debug/qfs-next populate build/qfs5-cxx-test.img build/native-cxx-stage/rootfs
    target/debug/qfs-next check build/qfs5-cxx-test.img

The CLI check validates mount/catalog structure, not file contents. Compare
selected file bytes with the read command before attempting boot integration.
The C++ payload alone is not a complete bootable root.
