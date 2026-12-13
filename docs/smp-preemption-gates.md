> This document records the initial bring-up gates. See the [current per-CPU scheduler](kernel/mtss-hardware.md) for the implemented execution protocol.

# Hardware MTSS execution gate
The assembly trap return RSP and user trap identity are per-CPU GS slots;
Rust saves a user trap frame only to the matching core/thread context pointer.
Global legacy telemetry symbols remain for compatibility but are no longer
used by trap entry. Secondary logical slots no longer pretend to be online
outside tests. No AP dispatch is enabled.
Private GDT/TSS/IST backing now exists for each logical core; the BSP uses
slot zero. DispatchClaims rejects simultaneous ownership of a CPU or thread
ID, with concurrent host contention tests. It is a guard, not an SMP queue.
Remaining hardware gates: Limine/ACPI AP enumeration and startup handshake,
AP table installation and LAPIC calibrated timers, cross-core reschedule IPI,
scheduler ownership and lock ordering, VM pinning and TLB shootdown, XSTATE
save/restore, per-CPU time/accounting, AP idle/stop protocol and hardware tests.
The existing BSP timer path remains unchanged. Do not mark MTSS ONLINE on
the basis of these source changes. Networkd currently has request-only IPC
(no completion protocol or service implementation); complete socket blocking
cannot be provided without response correlation, buffer ownership, cancellation
and readiness notifications. Device Busy now maps to EAGAIN and can wait in
MTSS with timer retry. Device/socket poll fails explicitly rather than falsely
advertising readiness. Existing driver operations are otherwise unchanged.
Host regression target: make posix-host-check. Run fresh image and native
tests on QEMU and VirtualBox, then physical Inspiron hardware; SMP race
validation requires actual concurrent AP dispatch and is not established.

Native posix-process now exercises nested alternate-stack signals and a
CPU-bound child. The latter needs an external watchdog and is only meaningful
if the child actually enters its busy loop before the parent kills it.

Experimental hardware AP probe: make inspiron5505-smp-probe-iso or
make qemu-smp-probe. A Limine MP request releases up to seven physical APs
onto private stacks, installs their GDT/TSS/IST, verifies APIC identity, and
runs a shared atomic counter across BSP and APs. The log reports actual
acknowledgements and completions, then APs remain parked with interrupts
disabled. This is NOT parallel user execution. CPU slots increased to eight
for the six-core Renoir profile. The opt-in request changes bootloader APIC
setup; do not use it as the default image until validated on QEMU, VBox and
real hardware. The explicit user-timer trap counter now counts vector 32
returns, not unrelated global timer epochs.

The main loop reports the first actual ring-3 timer trap, separately from
SMP-probe success and MTSS ONLINE. It is evidence of BSP preemption only.

## Experimental AP worker scheduler
The opt-in hw-smp-probe path now maps xAPIC MMIO before AP release, calibrates
AP-local periodic timers against a full BSP PIT IRQ interval, and switches two
independent ring-0 worker contexts per acknowledged AP using complete GPR and
IRETQ frames on private stacks. Timer vector 0xe0 and reschedule IPI vector 0xe1
acknowledge the local APIC directly; vector 0xff returns without EOI. The BSP
legacy timer and PID1 dispatch path are unchanged. The workers run CPU-bound
until the BSP has observed both progress counters, at least two timer ticks
and switches, and a delivered IPI, then remain in interrupt-driven idle loops.
A calibration failure or missing IPI is reported as FAIL; no AP is promoted
into the general process scheduler. The AP probe's bounded spin waits remain
iteration-based; a calibrated LAPIC quantum is one quarter of a measured PIT
interval, not a fixed wall-clock millisecond value.

Run make qemu-smp-probe and require [SMP-WORKER] PASS for every AP and the
aggregate. Test 1, 2, 4, 6, and 8 vCPUs on TCG and KVM; 1 CPU has no AP and
is not a worker PASS. These assembly-only workers do not use SIMD or userspace
VMs. Full MTSS AP user dispatch, XSTATE save/restore, TLB shootdown, scheduler
ownership and IRQ-safe shared kernel state remain separate gates. No general
MTSS ONLINE claim is justified by this test.

## Experimental parallel MTSS process execution (hw-smp-mtss)
Use make qemu-smp-mtss; make qemu-smp-probe retains the isolated worker test.
The BSP is the sole owner of scheduler state, run queue and Kernel. The MTSS
facade reserves a selected Running thread on a physical CPU, then selects
additional runnable threads without requeuing the already-reserved threads.
One user address-space root and one process per batch prevent shared-VM
siblings from executing simultaneously in this initial implementation.
The BSP validates security, delivers signals, revalidates lifetimes, and
copies GPR and FXSAVE images into owned per-CPU mailboxes. All selected APs
arm, a release/acquire barrier starts their slices, and the BSP executes its
own selected slice if present. Each AP returns on syscall or LAPIC preemption,
reloads kernel CR3 and acknowledges completion. The BSP joins all slices
before any VM mutation or syscall, copies every completed image back before
servicing the first syscall, then attaches each MTSS reservation for existing
lifecycle processing with the matching user root loaded. Round-robin starting
CPU permits migration between slices. The single-owner run queue never has
multiple mutators; the reservation/dispatch claim mechanisms prevent duplicate
admission. No user CR3 is retained by an AP across batches. This is a
quiescent-barrier VM protocol, not a general concurrent TLB shootdown
implementation. Kernel syscall execution is serialized; shared-VM threads
are not parallel yet; AP failure after release stalls the batch rather than
risking use-after-free. x87/SSE FXSAVE64 is preserved; AVX/XSAVE and FP signal
frames are not implemented.

Runtime acceptance: [MTSS-SMP] executor CPUs=6 requested=6; first real ring3
slice on CPUs 0 through 5; a workload of six independent CPU-bound processes
must show overlapping_dispatch_windows approaching 6, actual per-core timer
preemptions, and correct results while repeatedly migrating. The overlap
counter measures dispatch windows, not individual instruction timing.
Verify fork/exec/wait, terminal input, and repeated map/unmap/exit. Existing
MTSS boot readiness remains degraded until the full production gate is met.
Host tests cover reservation independence, cancellation and FPU reset
image. No runtime success is inferred merely from a GitHub commit.

### In-guest stress workload
At the Terminator-rs prompt execute `smp-test`. The program starts six real
independent processes, each of which repeatedly performs a long CPU-bound
loop while keeping a PID-specific value in XMM15, yields by SYSCALL, and
checks that the value survived. The parent waits for every exit status.
`SMP-TEST PASS (6/6 workers)` validates workload completion and XMM15
preservation, not by itself simultaneous execution; also require kernel
telemetry for per-CPU hardware user timer preemption, migration, and an
overlapping_dispatch_windows value above 1 (ideally 6 with six busy CPUs).

## Next experimental backend (hw-smp-next)

Keep the known-good qemu-smp-mtss target as the recovery path. Build with
`make qemu-smp-next` or `make inspiron5505-smp-mtss-iso` for the Dell
Inspiron 5505/Ryzen 5 4500U. These targets are experimental, not native
hardware certification.

- Runnable records are partitioned into CPU-local FIFO queues. Admission
  is round robin, requeue prefers the last CPU, and an empty CPU steals
  from the busiest enabled queue. Queue transitions still have the single
  BSP scheduler owner, not independent concurrent queue mutators.
- Distinct threads of the same process/root may run in a single batch.
  All are quiescent before kernel memory or lifecycle mutation. The existing
  SYS_EXIT still exits the entire task, not only the calling thread.
- Vector 0xe3 delivers acknowledged AP TLB invalidation after mapping changes
  at the quiescent boundary, before the next user dispatch. APs reload
  kernel CR3 with PCID/PGE off; BSP also flushes globals. This is not a
  shootdown while CPUs continue executing a modified user address space.
- Standard-format 832-byte XSAVE area with XCR0=7 when CPUID supports the
  expected YMM layout; otherwise FXSAVE fallback. Incompatible APs do not
  join. Full AVX-512, other xfeatures, and FP signal-frame semantics remain
  unsupported.
- GetPid is serviced on the executor from the immutable dispatch identity.
  Other syscalls, including VM, I/O and process mutations, remain BSP-owned.
  This is limited local syscall execution, not a general concurrent kernel.
- `smp-test` validates XMM and (when OS AVX is enabled) upper YMM15 across
  preemption/yield/migration. `smp-test shared` clones six same-process threads
  with separate aligned stacks and checks 1,200,000 atomic increments.

### Native acceptance checklist

On the Linux host collect `lscpu` and `lscpu -e`, confirm six logical CPUs.
Build the ISO and boot it on the physical machine from removable media;
do not overwrite the installed OS or assume QEMU results prove native
execution. The early xAPIC/PIT calibration still requires compatible
firmware/interrupt routing (x2APIC-only MP responses are not supported).
Record the boot image revision and serial output where available. Require:

1. Executor count six; user timer preemption on all six CPUs.
2. MTSS-XSTATE mask 0x7 and all six YMM15 worker PASS lines.
3. MTSS-TLB acknowledgement mask 0x3f.
4. Work stealing observed and overlapping dispatch windows above one;
   shared-root batch admitted and SMP-SHARED PASS.
5. Repeat both stress commands, then exercise interactive I/O and normal
   process spawn/exit. No exceptions, hang or silent fallback.

A PASS from these tests is not proof of asynchronous shootdowns, independent
kernel scheduler ownership or concurrent state-mutating syscalls. Native
Ryzen testing requires an actual physical boot and captured evidence.

### Reset regression isolation
The first AVX-enabled build reset the BSP during early boot under KVM; the
exact exception is not established. The `hw-smp-next` profile now keeps the
FXSAVE layout and disables OSXSAVE, while `hw-smp-avx` separately enables
832-byte XSAVE/XRSTOR. Use `make qemu-smp-next` first, then
`MIRAGE_QEMU_ACCEL=tcg make qemu-smp-avx` with serial and exception logging.
A successful FXSAVE boot would isolate the failure to the AVX-enabled
configuration, not prove the precise failing instruction. Native AVX ISO:
`make inspiron5505-smp-avx-iso`. The next non-AVX ISO intentionally skips
YMM tests. Trap entry records its actual save format using CPU-local CR4.
