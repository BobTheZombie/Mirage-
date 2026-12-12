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
# Optional detailed syscall and writeback service trace:
make qemu-smp-qfs-mtss QFS_VERBOSE_TRACE=1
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

## MTSS AP storage workers and MSI-X (experimental)

Keep a backup of the disposable QFS image before hardware testing.
`make qfs-mtss-check` runs host checks for the deferred queue, QFS
ordering and inode gates, storage wait admission/cancellation, and NVMe
geometry/MSI-X table bounds. It does not exercise hardware interrupts.

```sh
# Build the updated guest smoke and a fresh disposable image:
make qemu-smp-qfs-binutils QFS_MTSS_WORKERS=1
# Reuse that image (after shutting down the guest):
make qemu-smp-qfs-workers
# Then enable MSI-X and multi-queue:
make qemu-smp-qfs-workers-irq
```

The first target recreates the root disk; the latter two preserve it.
The original qemu-smp-qfs-mtss target still enables only deferred writeback.

The qfs-mtss-workers feature adds separate scoped AP kernel-work
mailboxes to the existing MTSS executor loop. The BSP admits only idle,
online APs and joins every published job before resuming syscall/VM
mutation. A dedicated work role is not an independently preemptible
kernel TCB. Two disjoint 4 KiB extent transfers can execute on AP cores
with kernel-owned bounce buffers, subject to explicit SMP-safe device
admission. APs never dereference user pointers. Read/write inode lock
stripes use stable inode identity so hard-link aliases share the gate.
The volume gate continues to serialize namespace, allocation, and journal
updates; AP writes join before data flush and metadata publication.
Fallback to the ordinary path is mandatory if fewer than two APs are
available, the transfer is too small, or the device is not admitted.

A bounded nonempty positional read (at most 64 KiB) may put its calling
TCB into MTSS Blocked state during a user batch completion. At the joined
boundary the BSP validates the saved descriptor generation, address-space
identity and user pages, performs the read and publishes the result before
waking the TCB. Unmasked signals cancel pending reads with EINTR. Shared
cursor reads and write syscalls remain synchronously ordered. These
waiters do not yet overlap arbitrary user execution with an outstanding
DMA request.

The optional nvme-msix feature validates the PCI MSI-X capability and
table BAR extent, routes vector 0xe4 to an online xAPIC AP, enables CQ
interrupts, and uses a lock-free interrupt epoch. The controller owner
still validates CQ phase, SQID, CID and status, and retains pinned DMA
ownership through completion. Bounded CQ polling remains the fallback
for unsupported hardware, lost notifications and timeouts. x2APIC and
interrupt remapping are not enabled by this path. The controller's
existing global lock still serializes independent driver calls; the
multi-queue transport can issue multiple commands within a group.

Guest checks: run stdio-buffer-smoke and look for its positional-read
success line. Look for the one-shot QFS-MTSS storage wait completion,
joined kernel storage workers, and NVMe-MTSS MSI-X completion notification.
Routine storage requests and syscall entry/exit do not print by default.
QFS_SMP_TRACE=1 is retained for compatibility; use QFS_VERBOSE_TRACE=1
only for detailed per-operation debugging. Faults and sticky writeback
errors remain visible regardless of tracing.
A configured MSI-X mode without a positive interrupt epoch is not
evidence of delivered interrupts. No disk-format changes are made.
