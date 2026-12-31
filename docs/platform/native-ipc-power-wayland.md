# Native platform and Aurora transport — experimental integration

This branch extends the working Aurora milestone. It is intentionally an
integration candidate; no Rust kernel build, QEMU boot or physical power
transition was performed by the development executor. Keep the last verified
USB image and branch as recovery media.

## Power control

The existing privileged KernelRestart syscall (279) keeps its previous
confirmation magic and zero-argument same-image soft restart. Argument 1 is
now 1 for FADT reset, 2 for S5; argument 2 is 1 for a read-only admission check
or 0 for a requested transition. Remaining arguments must be zero.
Only euid 0 can submit or check these requests.

- `kernel-restart --yes` — unchanged same-image soft restart.
- `kernel-restart --check-hardware` — validate reset candidate, no writes.
- `kernel-restart --check-shutdown` — validate S5 and SCI_EN or an eligible enable command, no writes.
- `kernel-restart --hardware --yes` — physical firmware-described reset.
- `kernel-restart --shutdown --yes` — physical fixed-register S5 attempt.

The fixed-register path accepts only a unique validated FADT, nonoverlapping
16-bit System I/O PM1 control GAS and a statically resolvable root `\_S5`
with two valid 3-bit sleep types. Reset still accepts only an 8-bit System
I/O GAS from FADT with RESET_REG_SUP asserted. No guessed I/O ports, PCI or
MMIO GAS or arbitrary AML methods are executed. Hardware-reduced ACPI S5,
dynamic _S5, _PTS/_TTS and platform-specific EC sequencing remain unsupported.

Dell S5 follow-up: the verified physical reset is unchanged. The reported
PM1a (16-bit System I/O at 0x404) passes the original register checks;
this does not establish SCI_EN or a valid sleep type. AML discovery now
structurally recognizes FieldList and Create*Field declarations and
OperationRegion arithmetic operands, follows bounded static aliases, and decodes fixed/variable
packages with implicit uninitialized trailing entries. No raw AML signature
scanning or arbitrary expression evaluation is used. The first root parser
stop and the precise S5 admission reason appear near the top of /proc/acpi
(`head -n 11 /proc/acpi`).

If PM1 is responsive but SCI_EN is clear, a valid firmware-described
SMI_CMD/ACPI_ENABLE pair can now admit a shutdown candidate. The check is
still read-only. Only after joined runtime teardown and QFS sync, with
interrupts disabled, does the kernel issue the enable byte and poll SCI_EN
with a finite I/O budget. A timeout or unresponsive register returns to the
existing failed-transition halt path rather than programming SLP_EN.
No mode transition is performed during ordinary boot or checks.

Regression fixtures cover malformed S5 packages, duplicate declarations,
alias/VarPackage handling, root parse stops, recognized field/region
operands, and invalid or overlapping SMI command ports. These changes
require Rust compilation and a physical shutdown test; the development
environment has no Rust toolchain or complete repository checkout.
A platform needing AML hooks may fail even though its static register
candidate passes admission.

At the joined BSP boundary the kernel rechecks the plan, switches to its
kernel address space, closes open descriptions, synchronizes QFS, ends the
runtime, then writes the sleep or reset registers. If execution continues
after the bounded transition wait, report explicit failure and halt; do
not resume the partially torn-down runtime. The GUI offers confirmed
hardware restart/shutdown, with read-only admission before leaving the
desktop. The greeter retains its existing soft reboot.

Reference: ACPI Specification 6.5, sections 4.8.3.2.1 (PM1 control), 4.8.3.7
(hardware-reduced sleep register), 5.2.9 (FADT) and system sleep entry
description, https://uefi.org/sites/default/files/resources/ACPI_Spec_6_5_Aug29.pdf .
Original implementation, no copied operating-system driver code.

## Local IPC

The existing Socket syscall has an AF_UNIX stream backend independent of
networkd. It allows 16 endpoints and four pending accepts per listener;
connected pairs reuse two existing 4096-byte kernel pipe queues. Names are
abstract (leading NUL in sockaddr_un) and scoped by effective UID. Ordinary
pathname sockets, AF_INET, datagrams, shutdown/half-close and peer credential
queries are not implemented. accept currently accepts NULL address arguments.

socketpair uses the existing Socket number with arg3=1, arg4=validated output
int[2], arg5=0. A normal socket call keeps these arguments zero. Open-file-table
reference counts retain endpoints across dup/fork, and the last close releases
the peer and buffers. Read/write integrate existing nonblocking flags, MTSS I/O
waiters and poll; listen readiness reflects pending connects.

sendmsg/recvmsg accept one iovec, one 24-byte SCM_RIGHTS control record, one
already-open regular non-proc file descriptor at a time. The queued reference
becomes the receiver's open description, preserving cursor and access mode;
MSG_CMSG_CLOEXEC is supported. Same-euid delegation, no device, directory,
socket, console or privileged service capability transfer. Reading data without
a control buffer discards its pending right; close releases undelivered rights.
sendmsg is a bounded operation and may return EAGAIN; arbitrary ancillary
arrays, multi-iovec, MSG_PEEK and native supervisor capability-table delegation
remain unsupported.

## Shared anonymous memory

The existing UserMap syscall accepts arg2=1 for bounded (8 MiB per construction)
anonymous MAP_SHARED mappings. Child address spaces receive independent PTEs
that point at the same kernel-owned physical backing. The mapping table tracks
aliases; unmapping or destroying the last reference releases the backing.
Private anonymous mappings continue to be copied across fork. Shared mappings
cannot be imported from an fd; memfd_create, shm_open, file-backed MAP_SHARED,
partial unmap and arbitrary mapping offsets remain to implement.

## Aurora protocol

The trusted native demo now exchanges real Wayland wire messages through
AF_UNIX socketpair. It still uses the bounded Mirage inline pixel factory;
no claim of standard wl_shm or compatibility with external libwayland clients.
wl_output v1 geometry and mode are based on the live display dimensions
(physical size / refresh unknown). Surface enter/leave are emitted on map/unmap.
wl_seat v1 advertises pointer only; pointer enter/leave, movement and button
events are translated into scaled surface-local 24.8 coordinates with serials.
No touch, wheel, keyboard keymap-FD or cursor-surface role. No public Wayland
socket listener. xdg_toplevel title/app-id, min/max metadata, configure/ack
queue, maximize/minimize requests and close events are extended. Fullscreen
is denied by shell policy, and positioner, popup, popup grab, interactive
move/resize, window geometry and complete XDG state semantics remain partial.
This is not full XDG Shell conformance.

## Acceptance

Build the kernel and full QFS image, not just ESP. Preserve the previous
verified USB, and use a disposable QEMU image for initial power tests.

```sh
make -C userspace/libmirage ipc-host-check
make desktop-host-check
make gnu-sysroot-check
make desktop
# run on Mirage:
ipc-smoke
mirage-wm --wayland-smoke
cat /proc/acpi
kernel-restart --check-hardware
kernel-restart --check-shutdown
```

The host IPC checks passed socketpair, SCM_RIGHTS and fork shared/private data
semantics using the host OS, not the Mirage kernel. Named-socket creation
was blocked by the host sandbox and was skipped only in the host build.
Native ipc-smoke fails if that test does not work. Freestanding SDK and
desktop binaries compiled and static ELF validation passed. Desktop host
tests include geometry/pointer and XDG wire events, separate socketpair demo,
frame callback and mock scanout. Rust tests were authored but not executed
because no Rust toolchain or QEMU is available. Test actual hardware power
only after read-only admission, clean QEMU boot, IPC smoke and data backup.
