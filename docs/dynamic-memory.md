# Dynamic memory: 128 GiB RAM target

The physical allocator maintains a boot-reserved byte state for each
tracked frame and an eight-way hierarchical free bitmap. Allocating the
lowest free 4 KiB frame descends the bitmap and updates ancestor bits;
normal free updates the same hierarchy. Search depth depends on address
width, not the size of an occupied run. For a dense 128 GiB physical
address space there are 33,554,432 frames and nine bitmap levels, with
about 36.6 MiB of frame metadata. Physical holes below the highest
tracked RAM address add overhead; high MMIO-only apertures do not.
Boot reservations are checked before publishing the region table.

The kernel heap reserves 256 GiB of virtual addresses. The per-process
anonymous mapping window also reserves 256 GiB. These are virtual limits,
not guaranteed committed memory. Actual allocations remain limited by
available RAM, allocation/mapping records and page-table overhead.

The ordinary heap commits frames on growth and reuses coalesced free
regions. It does not yet return unused backing pages to the physical
allocator: shared kernel aliases need safe SMP TLB invalidation and
deferred reclamation. Ordinary malloc, mapping, and fork still have
variable latency; fork is eager, not COW.

## Latency-sensitive kernel APIs

- memory::try_allocate_frame(): try the frame allocator lock once and
  return None on contention or exhaustion. Returned frame is not zeroed
  or mapped; release via the normal ownership path.
- memory::rt_pool::try_alloc_page(): acquire a zeroed 4 KiB page from a
  precommitted 64-page reserve. At most four CAS attempts, no heap lock
  or mapping operations on acquisition. An exclusive RtPage lease returns
  the slot on Drop. No fallback to the general allocator.
- Existing SMP small-allocation magazines remain available.

These APIs are groundwork for real-time clients, not a verified
hard-real-time guarantee or automatic migration of existing subsystems.

## Validation

    RUST_MIN_STACK=16777216 cargo test --lib --features qfs-std kernel::memory::

Tests cover bitmap geometry at 128 GiB, allocation above 4 GiB, exhaustion,
reservation handling and reuse. Boot a preserved QFS development image
with a RAM size that fits the host:

    MIRAGE_QEMU_MEMORY=4096M make qemu-smp-qfs-mtss-next SMP_CPUS=6 QFS_ROOT_IMAGE=build/qfs-binutils-v6.img

Inside the guest, inspect /proc/meminfo, including HeapReusable,
HeapLargestFree, HeapRecords, FrameMetadata, RtPoolPages and RtPoolMisses.
Repeat with 8G, 16G, 32G and larger guests as host memory permits. A
128G guest requires sufficient physical host RAM and headroom for QEMU.
No claim of physical 128 GiB boot, allocator latency benchmark, or full
self-hosted toolchain validation is made until those tests run.

Follow-up: user mapping metadata now grows fallibly in chunks, with
fork reserving child slots before installing PTEs. Kernel heap allocation
records and free-interval metadata keep the original inline reservation
and expand using independent physical metadata pages. The latter cannot
call the general heap allocator, which would recursively acquire its own
lock. Extension pages are retained for the kernel lifetime. HeapRecords
reports the current capacity, not the original 8192-slot reservation.

Mapping-granular COW and fenced heap tail decommit are implemented;
see cow-fork-reclamation.md. Remaining work includes sparse frame
metadata, indexed allocation lookup, per-page COW, interior heap
decommit, demand paging, NUMA frame locality and latency measurements.
The expandable record tables are not yet runtime stress-validated.

## Native configure troubleshooting

If Autoconf invokes /bin/bash, a separately staged /bash-vm alone
does not guarantee that nested scripts use the slab allocator. Test
the staged Bash, then replace each installed Bash/sh copy via a
temporary file and rename. Run config.sub directly with sun4 and the
desired target triple before rerunning configure. A failed user-mode
COW repair logs [COW-FAIL] with the failed backing or PTE operation;
a failed heap page commit logs [HEAP-FAIL].
