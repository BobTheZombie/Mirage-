# Mirage NVMe transport

The x86_64 driver in `src/arch/x86_64/nvme.rs` initializes the PCI controller,
admin queue and namespace. The runtime in `nvme_runtime.rs` uses hardware SQs,
CQs, PRPs and doorbells. The supervisor's mock service tests exercise a
separate capability and restart model. Emulated NVMe testing covers the
driver path. Physical DMA isolation, recovery after a controller hang,
hardware reset and service revocation during DMA still need hardware testing.
Use disposable media.

## Submission and ownership

With `nvme-parallel-io`, a block extent contains a starting logical sector
and byte count. The ordered extents pack into one caller buffer. Validation
checks alignment, bounds, total size and overlapping writes before submission.
QFS splits requests around reserved book headers. Deep queues can stripe
up to four slots per lane across four lanes, subject to queue depth, MDTS
and the pinned DMA budget.

`try_submit_read_extents` and `try_submit_write_extents` return a `PendingIo`
after posting the first wave. A busy device can reject admission. The handle
retains lane ownership and the caller buffer. Hardware sees only pinned DMA
storage. `wait()` joins outstanding commands, reuses retired slots for further
waves and reports errors. Drop also joins. CQ phase, SQID and CID identify
each command and its packed buffer offset, including out-of-order completions.
A command error still drains siblings. A fatal controller error disables
new transfers and prevents DMA reuse. Join all handles before namespace
flush, which takes exclusive admission.

## Interrupt and watchdog paths

`nvme-msix` enables parallel I/O. On supported xAPIC systems the ISR publishes
a completion epoch and wakes registered waiters. The submitting CPU checks
CQ state, publishes its waiter with interrupts masked and rechecks the epoch
before STI/HLT. A PIT or local APIC timer covers missed notifications. The
owner retires the CQ entries. Early boot, unsupported routing and ineligible
IRQ contexts use bounded polling. Admin commands retain their bounded polls.

To exercise this path on a fresh disposable QFS root, run

    MIRAGE_REUSE_IMAGE=0 make qemu-smp-qfs SMP_CPUS=4 SMP_CLOCK=1 SMP_SYSRET=1 SMP_PMU=1 SMP_NUMA=1 NVME_MSIX=1 NVME_DEEP_QUEUES=1 QFS_LARGE_STAGING=1 QFS_ASYNC_WRITEBACK=1

The target recreates the QFS image. Inspect the serial output for
`MSI-X completion notification observed` and `completion waiter halted`.
These independently report interrupt delivery and an actual halt. Run
`gnu-smoke`, `posix-process` and `smp-scale-smoke 40` in the guest. After
shutdown, inspect the disk with

    cargo run --features qfs-std --bin qfsprogs -- fsck build/qfs-root.img

See [QFS](fs/qfs.md) for transaction ordering, format compatibility and
cache visibility.
