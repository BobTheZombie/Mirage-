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

## MTSS-serviced writeback (opt-in)

`make qfs-mtss-check` runs the portable MTSS queue tests and QFS host
tests with writeback enabled. Shut down the existing guest cleanly, then
boot its existing disposable QFS root with:

```sh
make qemu-smp-qfs-mtss
# Optional syscall and writeback service trace:
make qemu-smp-qfs-mtss QFS_SMP_TRACE=1
```

The QFS writeback feature uses `mirage_mtss::deferred_work::DeferredWorkQueue`
to admit up to four copied 4 KiB overwrite requests (16 KiB total payload).
Only existing linked regular-file extents qualify. Adjacent tail requests
for the same inode coalesce; independent and overlapping requests retain
FIFO order. Full-queue admission synchronously retires the oldest request.
The oldest request becomes due after 100 ms, when the queue is full, or
when its payload fills. Existing MTSS safe-point hooks retire at most one
due item per invocation, outside active AP execution and interrupt context.
Reads, close, namespace/extent changes and sync barriers drain all accepted
work in order. Failed writes stay queued with a sticky error; a durability
barrier never reports success after that failure. A write accepted into
the volatile queue is not necessarily durable until a successful sync.

This is the first MTSS/QFS integration phase, not parallel filesystem
execution: the BSP still owns syscall completion and journal transactions,
and the block transport is polled. The volume operation lock protects
ordering and inode lifetime. AP workers, interrupt-driven completions,
scheduler-blocked I/O waiters, and finer-grained inode/allocator locking
remain separate future milestones. There is no QFS disk-format change.
