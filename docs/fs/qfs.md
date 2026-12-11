# Native QFS bring-up

QFS v3 is the writable native filesystem; Ext4 remains the read-only ISO
recovery filesystem. QFS consumes Mirage block devices rather than Linux
filesystem APIs. Legacy v2 images have a two-record persistent table and
must be exported/reformatted, not relabelled as v3.

## Build and boot

On the development host:

```sh
cargo test --features qfs-std --lib qfs
make qemu-smp-qfs GNU_FULL_PORTS="coreutils"
```

This stages GNU userspace, creates a fresh QFS v3 image, imports the staging
tree through the QFS driver, checks it, and attaches it as NVMe. The explicit
`qfs-root-nvme` kernel feature mounts only `nvme0n1` as writable QFS before
considering ISO modules. A missing or invalid QFS disk is a boot failure,
not a silent Ext4 fallback. Preserve the disk across subsequent runs with
`make qemu-smp-qfs-reuse GNU_FULL_PORTS="coreutils"`.
The ordinary `qemu-smp-next` target still uses the Ext4 recovery module.
**Do not use the QFS root feature with a physical disk containing unrelated data.**

## Disk format

New images use QFS version 3, 256 inode/dentry records, 160 journal slots,
512-byte sectors, 4 KiB pages and 64 pages per book. Book zero is reserved
for metadata/journal; page zero of every later book is reserved for its
header/index. One contiguous run in the logical data-page space can cross
book boundaries, skipping reserved pages. Free space is derived from live
extents (hard-link aliases count once); the superblock free count is updated
with metadata. Existing v3 small-table images are recognized separately.

Regular files support native create/exclusive/append/truncate, sparse gaps
materialized as zeros, growing/relocated extents, inode-based hard-link
updates, and orphan lifetime until the final open description closes.
Metadata commits are journaled and checkpointed; data writes precede
metadata publication. In-place data overwrites are not atomic.
Read-only mounts refuse a pending committed v3 journal rather than writing.

## Limits and validation

This is bounded bring-up, not a production filesystem. The 256 records are
a fixed ceiling, not a dynamic metadata tree. A single file's extent has at
most 65,535 pages, and allocation can fail because a contiguous run is
unavailable. No online resize, multi-extent fragmentation handling, full
fsck repair, complete symlink traversal, sticky bit, or general mount
namespace is implemented. Host import rejects unsupported paths and
special files; the VFS still limits components to 32 bytes and paths to
128 bytes. The importer does not preserve host ownership or hard-link
identity. Use a disposable QEMU disk; validate host tests and remount
behavior before using real data.

The NVMe root build enables bounded NVM Write and Flush commands through the
existing pinned DMA bounce buffer and serialized I/O queue. Other NVMe builds
remain read-only. SATA/AHCI writes are still disabled; the QFS boot target is
NVMe-only until the ATA write transport is separately validated.
