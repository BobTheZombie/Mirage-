# Fork copy-on-write and physical heap reclamation

Mirage now shares the backing for inherited user mappings at fork.
Writable mappings become read-only in both roots while retaining their
logical write permission. Immutable mappings remain read-only. The
kernel's mapping table holds the backing collectively, independent of
which process exits first. Fork still allocates child page tables.

The current COW granularity is an entire original mapping, not a 4 KiB
page. This preserves the existing contiguous kernel alias ABI for user
buffers and loaders. On the first write, a shared mapping is copied and
its existing user PTEs are replaced. A sole-owner mapping is promoted
in place. Kernel copyout and writable translated slices use the same
privatization path before returning a mutable alias.

The hardware trap records CPU-local CR2 and the fault error code. MTSS
returns the fault to the BSP after all selected user executors have
joined. A successful COW repair retries the faulting instruction; other
faults retain existing isolation handling. No allocation is attempted
inside the AP interrupt handler. Fork rollback releases child mappings;
parent read-only COW entries can safely promote on a later write.

Physical reclamation is bounded tail decommit on the hw-smp-next MTSS
batch path. A pass retains a 1 MiB warm suffix and can decommit at most
4 MiB, provided at least 1 MiB is reclaimable beyond the warm suffix.
The manager stays locked while retiring the kernel aliases. Every
admitted CPU must acknowledge the existing TLB shootdown before any
retired physical frame is returned to the frame allocator. Reclamation
is skipped if asynchronous QFS work is active.

## Validation

On the host, keep the existing QFS development disk:

    RUST_MIN_STACK=16777216 cargo test --lib --features qfs-std kernel::memory::
    MIRAGE_QEMU_MEMORY=4096M make qemu-smp-qfs-mtss-next SMP_CPUS=6 QFS_ROOT_IMAGE=build/qfs-binutils-v6.img

The source of the guest smoke test is userspace/libmirage/tests/cow-smoke.c.
It is included in newly built GNU root images as /usr/bin/cow-smoke.
For an existing guest disk, stop QEMU and stage the source once:

    make qfs-stage-cow-smoke QFS_ROOT_IMAGE=build/qfs-binutils-v6.img

The exclusive /cow-smoke.c path is added to a temporary disk copy, checked
with fsck, then atomically published. If it already exists, the staging
operation fails without replacing the disk. In the guest, compile it with
`gcc -O2 /cow-smoke.c -o /tmp/cow-smoke` and run `/tmp/cow-smoke` instead
of the prebuilt binary.

In the guest:

    cat /proc/meminfo
    /usr/bin/cow-smoke
    cat /proc/meminfo
    /usr/bin/posix-process
    /usr/bin/pthread-smoke

CowForks, CowSharedBytes, CowCopies, CowCopiedBytes and CowPromotions
are cumulative counters since boot, not current resident memory.
HeapReclaimed and HeapReclaimPasses track actual frame return after TLB
acknowledgment. Interior holes may be reusable without being reclaimed;
a passing reuse smoke does not prove physical reclamation occurred.

Remaining work: per-page COW, fragmented interior heap decommit,
demand paging, allocation failure signal semantics, shared-address-space
POSIX completeness, bounded latency measurements and SMP/runtime testing.
