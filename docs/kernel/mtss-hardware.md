# MTSS 1 kHz hardware execution profile

## Per-CPU userspace scheduling

With `hw-smp-next`, MTSS leases up to eight runnable images to each
online CPU after affinity, isolation and pending signal checks. A lease
removes a thread from global selection and reserves its return slot.
Local placement precedes stealing. The older `hw-smp-mtss` profile keeps
its original batch executor.

Each CPU owns the user frame and floating-point state of the thread it
selects. Timer preemption, yield and the local query budget rotate that
CPU's FIFO without a global scheduling round. A syscall parks the caller.
The executor can immediately run a ready peer. A parked image cannot
re-enter userspace until it receives a reply.

The BSP owns the process registry, signals and file tables. It can service
selected queries and ordinary file operations for a parked, single-threaded
process with an exclusive user root while other CPUs run. It returns the
image to its home FIFO and wakes the CPU if it went idle. PID 1, shared
roots, unhandled traps, VM edits, signals and lifecycle operations use a
recall boundary. Pending overflow work and due deadlines can also request
recall. All CPUs restore the kernel root and save frames before any shared
operation may revoke leases or reclaim pages. This leaves cross-process
kernel work serialized. Arbitrary kernel code remains nonpreemptible.

Inspect `hw_local_thread_switches` and `hw_parked_replies` in `/proc/mtss`.
The first counts changes between two different runnable threads on one
executor. The second counts service replies without a global recall.
A time slice continuing the same thread does not count as a switch.

## Hardware mechanisms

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

The PIT fallback has millisecond resolution. Full x2APIC and NUMA support
remain opt-in. MSI-X physical routing currently uses xAPIC. Native clock
and PMU behavior require testing on the intended hardware.

## Low-latency follow-up

Spider-rs and spider-rsd previously polled wait4(WNOHANG) and yield in tight
loops. They now block on child-state wakeups and retry the native QueueEmpty
result after waking. Terminal supervisor failure paths sleep instead of
spinning. Hardware trap telemetry reports a syscall histogram, per-CPU
WNOHANG/yield counts and last polling PID.

CPU-local FIFO queues use a fixed linked pool (constant-time head removal and
tail insertion). Executor wake IPIs are conditional on parked-state publication
and mailbox recheck, with a short warm polling window after actual work.
APs begin their published slices without an all-CPU start rendezvous; a recall
remains required for VM, security, signal and lifecycle changes.

Test the baseline first:
    make qemu-smp-qfs-workers-irq SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

Then opt into the experimental clock profile:
    make qemu-smp-qfs-mtss-lowlatency SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

The optional invariant TSC source is calibrated against the early PIT and
synchronized with each admitted AP using bounded request/ack samples. Reject
the source if capability, rate or synchronization checks fail. Monotonic time
uses nanosecond units and retains the RTC anchor. On each AP, the hardware timer runs
one-shot slices: TSC deadline when supported and calibrated, otherwise
LAPIC countdown. Parked APs use a 20 ms one-shot watchdog as a lost-IPI safety
net, not a 1 kHz periodic tick. The BSP retains PIT tick and polling fallback.
This is partial tickless idle, not a globally tickless kernel.

Verify /proc/mtss clocksource, tsc_frequency_hz, timer arm counters,
hardware_wake_suppressed, hardware_batches, queued_runnable and syscall
histogram, then repeat the existing restart and QFS checksum checks.
The independently owned ring-0 worker scheduler is described below. No
legacy shared mutable kernel state is allowed to cross the existing userspace
completion boundary.

I/O readiness and positional storage waits now maintain bounded active-slot
bitsets, avoiding full TCB scans in the scheduler hot path. Terminal input IRQ
epochs use the indexed waiters; periodic reference ticks still cover polling
hardware and timeouts. TCB records and descriptor generations remain the
source of truth. These changes do not make arbitrary kernel code preemptible.

## Independent ring-0 worker bring-up

The experimental `hw-mtss-kthreads` profile adds CPU-pinned stackful
ring-0 jobs on independently owned per-AP run queues, fair IRQ-safe ticket
locks for short queue metadata, FXSAVE/XSAVE preservation, timer-driven
context suspension and resumption, and ring-0-only completion vector 0xe6.
Eight statically backed 16 KiB stacks are reserved. Admission/reaping is BSP
only, and each AP controls its own runnable jobs. The boot probe submits two
non-yielding jobs to one AP; both must observe one another and at least one
hardware preemption for PASS. No running stack is reused on timeout.

Build using an existing disposable QFS image and KVM:

    make qemu-smp-qfs-mtss-kthreads SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

Watch `[MTSS-KTHREAD]` and `/proc/mtss` per-CPU kernel worker counters.
Ordinary boot targets do not admit ring-0 jobs. Jobs cannot use the legacy
mutable Kernel, allocator, process address spaces, or borrowed QFS requests.
Runtime restart rejects admission while a job remains live. The worker queues are separate from userspace scheduling.

TLB invalidation now publishes a generation, notifies APs, permits each AP
to acknowledge locally and start independently, and fences all targets
before the next mutable kernel operation. The IPI handler samples the request
before reloading CR3 and handles both CPL0 and CPL3 GS state. The BSP remains
the sole VM publisher; overlapping address-space destruction and live-user
execution is not permitted. Hardware monotonic timestamps now use nanoseconds
with the existing synchronized invariant TSC and PIT fallback. Nanosecond
units do not imply nanosecond accuracy. HPET is not implemented.

The hardware dispatch claim table now uses 32 thread-ID metadata shards and
per-CPU atomic ownership. Distinct thread IDs can acquire different executors
without a global claim lock; duplicate IDs and simultaneous claims for a CPU
are excluded. The normal SLOTS >= CPUS path needs no global active-counter
RMW. This is a real synchronization change in the existing ring-3 path, not
just a new worker API. Ring-0 admission, completion and generation-checked
reaping are exposed internally through kthreads; admission is still BSP-only.

TSC startup calibration now takes the median of three bounded 32-reference-tick
measurements and rejects a spread greater than five percent. This reduces
single-window jitter sensitivity; it is not a guarantee of clock accuracy.

## Benchmark follow-up

Native waitpid no longer forces WNOHANG/yield; the kernel parks the waiting thread and wakes matching child waiters. wait4 with non-null rusage remains unsupported. Rebuild statically linked GNU binaries and create a NEW QFS image (reuse alone does not install the new libc). The port build fingerprint automatically detects libc changes.

    make qfs-root-image QFS_ROOT_IMAGE=build/qfs-bench.img GNU_FULL_PORTS="coreutils bash"
    make qemu-smp-qfs-mtss-bench QFS_ROOT_IMAGE=build/qfs-bench.img SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

The combined target enables the existing QFS performance path, 4 KiB append coalescing into 64 KiB transactions, bulk zero runs bounded at book headers, larger contiguous device requests and native NVMe multiqueue two-page PRP commands. Durability barriers and sticky errors remain. Read-ahead grows from 4 KiB to 8 KiB on sequential reads. `/proc/qfs` exposes lifetime append staging counters. The new `/usr/bin/mtss-bench` uses identical total work for each thread count, three repetitions, integer nanosecond timing and cross-run checksums; setup time is separate. `getpid` measures end-to-end syscall loop time.

HPET is selected if invariant TSC cannot initialize and a checked 64-bit ACPI HPET counter is available. PIT remains the last fallback. Private user mappings use local INVLPG/current-root CR3 reload and no global generation; shared kernel mappings still require full acknowledgement. This relies on the recall fence before VM changes. The narrower ring-3 entry/return accounting includes trap overhead; BSP syscall service is reported separately and is not yet POSIX per-process system time. The optional QFS worker owns background data preparation. Address-space mutation stays serialized.

The non-native-multiqueue QFS AP pair path now submits two owned block requests, with static payloads and generation-checked completion rather than borrowed closures. APs independently service requests; QFS joins at the existing ordered-data fence. The native parallel-NVMe performance path sends large contiguous transfers directly to its own lane scheduler. No AP holds a pointer to a movable filesystem or user buffer. Runtime restart rejects outstanding owned requests. Full detached journal/writeback execution remains outstanding.

Child exit publishes the matching wait wake before SIGCHLD delivery. Owned I/O handles are consuming, non-Copy completion tokens. These changes require native boot and POSIX/QFS regression testing; no runtime validation is claimed here.

### Late HPET ACPI mapping regression

After the bootloader page tables are replaced, the BIOS RSDP can lie outside the HHDM (QEMU observed physical `0xf59e0`). HPET discovery now uses verified supervisor-only read-only NX firmware aliases for the RSDP, root SDT, and each candidate HPET SDT, with bounded lengths and checksum validation. Unreadable mappings or invalid tables return to the clocksource fallback path rather than dereferencing an absent direct-map PTE. The host parser tests cover the BIOS address, cross-page table headers, unavailable spans, and a corrupt checksum. This does not change the early MADT discovery path.


## Next performance profile (experimental)

    make qemu-smp-qfs-mtss-next QFS_ROOT_IMAGE=build/qfs-bench.img SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"

The measured mtss-bench profile remains available. Individual opt-ins:
SMP_SYSRET, SMP_PMU, NVME_DEEP_QUEUES,
QFS_LARGE_STAGING, QFS_ASYNC_WRITEBACK, SMP_NUMA.

* With SMP_SYSRET enabled, native `getpid`, `gettid` and `sched_getcpu` share a budget of 64 SYSRETQ returns per full user context entry. Each returns the admitted identity on the current executor. The fast path rejects PID 1, an inactive dispatch, invalid flags or addresses outside the lower canonical half. Slow exits retain the complete syscall number and arguments. The syscall histogram includes fast calls. Common IDT trap counters exclude them.
* The per-CPU scheduling path is enabled by `hw-smp-next`. The older `SMP_LOCAL_WINDOW` flag still enables the hardware clock. Local rotation continues across reference ticks until a service event requires recall.
* Private-root read/write leases protect page-table edits against executing readers. Hashed collisions conservatively serialize. Frame lifetime, cross-process signals and global kernel mappings still depend on the joined mutation boundary.
* CPU-local identity retry checks use a PIT epoch rather than HPET MMIO each time. Timekeeping and measured execution time remain high-resolution.
* NVMe deep queues use pinned per-command payloads, up to 16 data pages per PRP list (MDTS limited), four slots per queue (depth-1 limited), and CID-matched completion. First-wave commands are striped across lanes. Namespace flush still waits for all admitted commands. Allocation failure falls back to fewer/smaller buffers.
* QFS supports 256 KiB append staging and AP background transaction execution. The background job owns a reference-counted mounted root and dedicated stack, uses only an SMP-admitted device, and finishes before remount/restart. Filesystem visibility, journal commit, full-buffer backpressure and fsync still serialize through the volume gate. This is not a fully lock-free or multi-transaction writeback engine.
* NUMA admission prefers the previous CPU/domain until queue pressure warrants migration. Existing SRAT discovery and node-local stealing remain; remote steals are exposed separately.
* SMP_PMU records raw TSC reference ticks. Intel uses architectural fixed counters where available. On native AMD Zen 2 CPUs with extended core PMCs, `amd-zen2-core` counts retired instructions and unhalted core cycles in user mode. The implementation follows the AMD64 Architecture Programmer’s Manual, Volume 2, Performance Monitoring, and AMD Family 17h PPR events 0C0h and 076h. The opt-in reserves extended selectors 0 and 1 for the lifetime of each executor, without PMIs, and masks deltas to 48 bits. Both selectors must be unused and read back correctly. AMD guests, unrecognized models, busy selectors and absent extended counters retain the TSC-only fallback.

Inspect /proc/mtss for fast_getpid, fast_gettid, fast_sched_getcpu, local quantum continuations, root waits, NUMA domains and perf counters; /proc/qfs for per-queue completion/depth/PRP-list counters, staged bytes and background jobs. See the [NVMe boot and validation recipe](../NVME_HW.md) for a fresh disposable disk.

## Validation on the native-storage branch

The validation build used the following manual feature set, QEMU 10.0.13
TCG, q35, CPU max, four vCPUs, 512 MiB RAM and a disposable raw NVMe disk.

    full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next
    qfs-root-nvme hw-mtss-clock hw-mtss-sysret hw-mtss-pmu
    hw-mtss-local-window hw-numa qfs-large-staging qfs-async-writeback
    nvme-msix nvme-deep-queues

The ISO was rebuilt with `MIRAGE_REUSE_IMAGE=0`. Both the staged runtime
and the ISO passed the boot validator. The serial log recorded the writable
QFS mount, PID 1 entering ring 3, dispatcher startup, m1-terminal exiting
with status zero and the Terminator prompt. The minimal root did not include
Bash, so the dispatcher used its recovery console.

* The guest passed `posix-process`, `gnu-smoke`, `smp-scale-smoke 40`
  and `mtss-bench 5000`. The scheduler observed four overlapping dispatch
  windows. All four executors reported local thread changes and parked
  replies. The SYSRET counters for getpid, gettid and sched_getcpu advanced.
* The driver reported an MSI-X completion epoch and actual halted waits.
  All outstanding queue counts returned to zero. The stopped guest's QFS
  image passed `qfsprogs fsck`.
* A second fresh boot used one vCPU and an NVMe controller with
  `max_ioqpairs=1,mdts=1`. Without an AP interrupt target the driver
  selected bounded polling. The guest read the last of 361 imported files,
  passed both process and GNU smoke tests and ran 12 scheduler workers.
  The queue reached four outstanding commands and completed all 688.
  Offline fsck found 399 records in 448 slots and a clean journal.
* Additional console runs exercised a Ctrl-Z stop, jobs, bg, fg, Ctrl-C,
  background launch, pipelines, output redirection and `pthread-smoke`.
  A same-image runtime restart preserved the redirected file.
* MTSS host tests cover stalled-peer rotation, lease revocation and capacity,
  affinity changes and wraparound with parked records. Kernel tests cover
  SYSRET fallback, PMU selection, terminal timing, stopped jobs, NVMe
  completion order, conflicting preparations, inode growth and recovery,
  and private map invalidation. Run `make posix-host-check`, then
  `RUST_MIN_STACK=67108864 cargo test --lib --features "$MIRAGE_FEATURES"`
  with the feature set above.

These checks establish functional behavior under emulation. Native Zen 2
event selection has mock register tests only. VirtualBox, physical PMU
counts, DMA isolation and physical interrupt routing remain unverified.
