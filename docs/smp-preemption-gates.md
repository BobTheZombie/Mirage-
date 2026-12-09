# Hardware MTSS execution gate
The assembly trap return RSP and user trap identity are per-CPU GS slots;
Rust saves a user trap frame only to the matching core/thread context pointer.
Global legacy telemetry symbols remain for compatibility but are no longer
used by trap entry. Secondary logical slots no longer pretend to be online
outside tests. No AP dispatch is enabled.
Remaining hardware gates: Limine/ACPI AP enumeration and startup handshake,
per-CPU GDT/TSS/IST and LAPIC calibrated timers, cross-core reschedule IPI,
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
