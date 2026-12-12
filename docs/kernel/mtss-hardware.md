# MTSS 1 kHz hardware execution profile

This profile extends the existing BSP-owned, joined SMP execution backend.
It does not replace that ownership model with a fully concurrent kernel.

- Reference PIT is programmed early at divisor 1193 (~1000.15 Hz).
- Each admitted AP calibrates its local APIC timer against sixteen PIT epochs
  and targets 1000 Hz periodic hardware preemption. BSP ring-3 preemption uses
  the PIT. The PIT is not reprogrammed by later timekeeping initialization.
- Scheduler first reserves local runnable queues, then steals surplus work.
  Last executor locality and two-record wakeup imbalance hysteresis preserve
  cache affinity. Explicit CPU affinity masks remain hard constraints.
- Wake vector 0xe5 signals published dispatch and scoped storage mailboxes.
  The periodic AP timer remains the fallback if IPI delivery fails. Workers
  cannot outlive borrowed work; the BSP joins each batch before VM edits.
- Immutable identity syscalls may resume on the same executor, bounded by 32
  local returns and a one-millisecond reference-clock budget. All stateful
  syscalls, signal delivery and VM mutations remain BSP-owned.
- Indexed fixed-capacity deadline heaps serve nanosleep, process timers and
  timed futexes. Deadline peek is O(1); cancellation, arm and expiry are
  O(log N). Slot admission remains a bounded table scan.
- Coalesced reference IRQ epochs advance scheduler wall time without replaying
  dispatches. Absolute deadlines and repeating timer phase are preserved.
- AP storage workers rotate eligible executors, publish completion and elapsed
  service telemetry, and remain scoped/joined (not arbitrary asynchronous
  preemptible kernel threads).
- BSP idle uses HLT only after observing reference IRQs; AP HLT accounting
  measures coarse elapsed parked time rather than synthetic idle cycles.

## Build

On a host with usable /dev/kvm, using an existing QFS image with Bash/coreutils:

    make qemu-smp-qfs-mtss-hw SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

The target selects hardware KVM, checked XSAVE/AVX with FXSAVE fallback,
native QFS workers, buffered writeback, NVMe multiqueue and MSI-X.
It does not recreate the QFS image. The existing workers-irq target uses the
same 1 kHz kernel changes without requiring AVX or KVM.

Host tests:

    cargo test -p mirage-mtss
    RUST_MIN_STACK=67108864 cargo test --lib --features qfs-std,qfs-mtss-workers,qfs-performance,nvme-msix deadline_tests
    RUST_MIN_STACK=67108864 cargo test --lib --features qfs-std,qfs-mtss-workers,qfs-performance,nvme-msix procfs

Guest smoke: capture /proc/mtss, /proc/interrupts and /proc/uptime, run CPU-bound
background tasks and GNU sort with multiple threads, then capture counters
again. Check independent CPU preemption, local syscall progress, IPI vector
0xe5, timer deadline cancellation, QFS integrity and runtime restart. Expect
a near 1000 Hz PIT reference; wall time depends on delivered interrupts and
QEMU scheduling. Use disposable disk images for stress.

Known limits: the scheduler still uses a joined batch barrier, not independent
per-CPU kernel scheduling; arbitrary kernel code is not preemptible. PIT
elapsed accounting is millisecond resolution, not a calibrated invariant TSC
or HPET clocksource. Full x2APIC/NUMA support remains opt-in, and MSI-X physical
routing currently uses xAPIC. Hardware target and timing require actual boot
validation.
