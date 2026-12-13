# Native QFS bring-up

QFS is the writable native filesystem. Ext4 remains the read-only ISO
recovery filesystem. New images use version 5. The driver still recognizes
versions 2 through 4 with their original fixed table sizes. To enable
growth on an older image, export its contents and repopulate a fresh
volume. Changing the version field alone would corrupt the layout.

## Build and boot

On the development host:

```sh
cargo test --features qfs-std --lib qfs
MIRAGE_QEMU_DEBUG_ARGS="-boot order=d" make qemu-smp-qfs-bash SMP_CPUS=6
```

This stages GNU userspace, creates a fresh QFS v5 image, imports the staging
tree through the QFS driver, checks it, and attaches it as NVMe. The explicit
`qfs-root-nvme` kernel feature mounts only `nvme0n1` as writable QFS before
considering ISO modules. A missing or invalid QFS disk is a boot failure,
not a silent Ext4 fallback. Preserve the disk across subsequent runs with
`make qemu-smp-qfs-reuse GNU_FULL_PORTS="coreutils bash"`.
Reuse rebuilds the ISO but does not populate the existing QFS root with updated binaries. See [Building from main](../building.md) for experimental profiles and BIOS boot troubleshooting.
The ordinary `qemu-smp-next` target still uses the Ext4 recovery module.
**Do not use the QFS root feature with a physical disk containing unrelated data.**

## Disk format

A v5 image starts with 256 inode and directory records, 160 journal slots,
512-byte sectors, 4 KiB pages and 64 pages per book. Book zero holds the
base metadata and journal. Page zero of every later book is reserved.
Logical data runs can cross books and skip their headers. Free space is
derived from live extents, counting hard-link aliases once.

When there are no reusable slots, QFS reserves five pages from the logical
tail for 64 more records and their timestamps. A live extent occupying
that tail prevents growth and returns ENOSPC. QFS checks the group count,
its complement and the volume bounds before allocating in-memory tables.
The metadata allocation is bounded and fallible. Growth journals all 40
new sectors and the new group count in a single transaction. Recovery
applies committed geometry before loading the expanded tables. The on-disk
record size and base record addresses remain stable.

## File pages and transaction ordering

Buffered reads, executable loads and private file mappings share a VM
cache on each mounted QFS or ext4 filesystem. It indexes clean pages by
inode and logical offset. Each index holds up to 32 runs totalling 1 MiB.
File writes, truncation, inode reuse, replay and mount refresh invalidate
affected entries. A fill racing invalidation cannot reinsert stale bytes.
A read-only private mapping pins immutable frames. The pin survives
descriptor close, eviction and fork. Writable private mappings and runs
larger than 256 KiB use private copies. The final partial page is
zero-filled. The current ABI supports page-aligned file offsets and
whole-region unmap. Shared writable mappings and demand faults remain
outside this implementation.

On an SMP-safe block device, up to eight independent writes may reserve
disjoint runs. Preparation copies or zeroes data and flushes it outside
the volume lock. Each commit rechecks the inode and merges against the
current metadata before journal publication. A failed preparation drops
its reservation. Same-inode writes, namespace operations, reads and sync
wait for conflicting preparation to drain. Journal publication and
checkpoint stay serialized. A pending barrier stops new reservations.

Regular files support native create/exclusive/append/truncate, sparse gaps
materialized as zeros, growing/relocated extents, inode-based hard-link
updates, and orphan lifetime until the final open description closes.
Metadata commits are journaled and checkpointed; data writes precede
metadata publication. In-place data overwrites are not atomic.
Read-only mounts refuse an outstanding committed journal that requires recovery.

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

The optional AP worker can prepare staged data concurrently with a
foreground write to another inode. The BSP retains syscall completion and
the journal has one publisher at a time.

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

The optional `nvme-msix` feature routes vector 0xe4 to an admitted xAPIC
destination. An interrupt epoch and waiter recheck allow a CPU to halt
safely during completion. Timer wakeups cover lost notifications. See the
[NVMe transport](../NVME_HW.md) for fallback paths and hardware limits.

Guest checks: run stdio-buffer-smoke and look for its positional-read
success line. Look for the one-shot QFS-MTSS storage wait completion,
joined kernel storage workers, and NVMe-MTSS MSI-X completion notification.
Routine storage requests and syscall entry/exit do not print by default.
QFS_SMP_TRACE=1 is retained for compatibility; use QFS_VERBOSE_TRACE=1
only for detailed per-operation debugging. Faults and sticky writeback
errors remain visible regardless of tracing.
A configured MSI-X mode without a positive interrupt epoch is not
evidence of delivered interrupts. No disk-format changes are made.

## QFS performance mode (experimental)

```sh
make qfs-perf-check
# Shut down the guest and back up the existing QFS disk first.
make qemu-smp-qfs-perf
# Only if debugging individual operations:
make qemu-smp-qfs-perf QFS_VERBOSE_TRACE=1
```

The new target preserves the existing image and enables qfs-performance,
nvme-parallel-io, NVMe multi-queue and MSI-X with MTSS workers. Test the
feature combinations independently with QFS_PERFORMANCE=1 or
NVME_PARALLEL_IO=1 on the existing qemu-smp-qfs-workers-irq target.

The optional lower-level device cache has 16 physical-sector-tagged 4 KiB
pages (64 KiB), sector-level validity, direct-map collision eviction and
write-through updates. It caches file extent sectors. Journal metadata and legacy inline data bypass it. Reads use cached ranges when completely
present; partial-sector misses populate the cache. Extent growth or
relocation, journal replay and refresh invalidate cached pages; writes
invalidate affected sectors before I/O and populate only successful data.
Exclusive ownership of the mounted disk is required; external raw writes
are not cache-coherent.

A bounded 64 KiB buffer admits contiguous EOF writes of 8–64 KiB to a
single linked regular file. Allocation feasibility is checked against
the committed inode map before admission. The older FIFO is drained
before staging; other writes, reads, namespace operations, close and
sync retain ordering. The buffer drains on capacity, 100 ms age or an
ordering barrier. Sequential chunks share one ordered-data transaction
instead of committing individually. Data and extent metadata remain
volatile until a successful barrier; failed writeback is sticky and
retains the staged data. Small or nonsequential writes use the previous
path. Journal descriptor/payload pairs use one transfer; checkpoint
clears commit descriptors and flushes before bulk clearing other
records. Disk format and crash-replay protocol are unchanged.

NVMe runtime queues are published only after successful initialization.
Each negotiated queue owns its SQ, CQ, CID and pinned DMA page behind
an independent lock. Callers claim available lanes without waiting
while holding other lanes, submit commands before joining, and scan
all claimed CQs for phase/identity/status-validated completions.
Completions can retire out of submission order. A namespace flush
excludes new transfers and waits for admitted transfers to finish.
Fatal errors reject new work, wait for all lane owners to leave, and
quiesce the controller without reusing DMA pages. The block driver exposes asynchronous
submission handles for multiple discontiguous extents. POSIX reads and
writes retain their synchronous return contract. A CPU can schedule other
admitted threads during eligible parked requests.

Host tests cover cache validity/eviction, repeated reads without block
I/O, write coherence, single-transaction sequential batching, sticky
writeback failure, remount persistence and CQ decoding. For guest
benchmarking, run each command individually to avoid terminal input
concatenation:

```sh
dd if=/dev/zero of=/tmp/qfs-perf-test bs=16384 count=64 conv=fsync
dd if=/tmp/qfs-perf-test of=/dev/null bs=16384
sha256sum /tmp/qfs-perf-test
```

A 1 MiB zero-filled file should hash to
30e14955ebf1352266dc2ff8067e68104607e750abb6b77b41e203f1e9d6e14e.
Compare elapsed time against the baseline using the same guest and
block size, including sync. Use a disposable disk for early testing.
