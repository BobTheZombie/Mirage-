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
