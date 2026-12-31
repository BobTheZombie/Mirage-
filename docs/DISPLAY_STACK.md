# Mirage Display Stack

Mirage native graphics are Wayland-only. X11 is not part of the base
architecture, and the native display path must not depend on Linux framebuffer,
Linux DRM/KMS userspace ABI, or X server assumptions.

The intended direction is:

```text
GPU driver service or signed module
    -> displayd
    -> Wayland compositor
    -> Wayland clients
```

## Layer responsibilities

### GPU driver service or module

The GPU layer owns hardware-facing mechanisms:

* device initialization after capability checks;
* MMIO access through granted mappings;
* DMA and GPU memory objects through granted memory authority;
* IRQ handling through granted interrupt authority;
* command queue or ring mechanics;
* display-output inventory surfaced to `displayd`;
* framebuffer or scanout buffer objects;
* crash/fault reporting to the supervisor.

It must not own compositor policy, session policy, X11 policy, or unrestricted
process access.

### `displayd`

`displayd` is the supervised display authority above GPU drivers. It should own:

* output registration;
* mode choice policy;
* scanout ownership;
* buffer-handle mediation;
* handoff to the compositor;
* recovery coordination when a GPU service crashes;
* display capability grants to trusted graphics components.

`displayd` communicates with GPU services through Mirage IPC and capabilities.

### Wayland compositor

The Wayland compositor is the native graphics server for user sessions. It owns:

* client surface policy;
* input/display composition policy;
* window management policy;
* presentation timing policy;
* protocol-level Wayland behavior.

The compositor should receive only the display and buffer capabilities it needs.

### Wayland clients

Native graphical applications are Wayland clients. POSIX/GNU programs may see
familiar userspace libraries, but the native Mirage graphics path remains
Wayland over Mirage services.

## X11 policy

X11 must not be part of the base architecture. Mirage should not require an X
server to boot a graphical session, run native graphical applications, or expose
GPU/display functionality.

XWayland may be added later as an optional compatibility layer for legacy X11
applications. If added, it should run above the Wayland compositor and must not
become a base dependency or a kernel/display-driver dependency.

## No Linux framebuffer API dependency

Mirage's framebuffer abstraction is an internal pixel-memory mechanism for boot,
mocking, and simple scanout buffers. Native graphics must not rely on Linux
`fbdev`, `/dev/fb*`, Linux framebuffer ioctls, or Linux kernel framebuffer
structures.

A Linux framebuffer compatibility shim, if ever implemented, belongs above the
native display stack and should translate to Mirage display services rather than
constraining driver design.

## No Linux DRM/KMS ABI dependency

Mirage may eventually provide compatibility for selected software, but native
GPU/display services should not expose Linux DRM/KMS as their foundational ABI.
The native objects are Mirage capabilities, IPC endpoints, memory handles,
framebuffer or scanout buffers, GPU resources, and Wayland-facing display
services.

## Capability requirements

Graphics components must receive only explicit authority:

| Component | Example capabilities |
| --- | --- |
| GPU service | PCI claim, MMIO mappings, DMA/IOMMU region, IRQ/MSI vectors, VRAM objects, firmware objects, service registration endpoint |
| `displayd` | GPU service endpoint, output-control authority, scanout-buffer authority, compositor handoff endpoint |
| Wayland compositor | display session authority, buffer allocation/import handles, input service endpoint, presentation endpoint |
| Wayland client | Wayland connection endpoint and client buffer handles granted by the compositor |

The supervisor remains responsible for policy, grants, revocation, restart, and
session ownership. The kernel enforces low-level capability validity and IPC
transport; it does not become a monolithic graphics stack.
## Experimental local desktop (M1.1)

This is an opt-in userspace milestone, **not** the completed `displayd` or
Wayland compositor described above. The native Wayland architecture remains the
target. The two static executables use Mirage's existing foreground input and
graphics syscalls directly, and use CPU-rendered damage strips to present on the
firmware framebuffer. They require the existing root graphics authority and a
32-bit 640x400 through 4096x2160 display. No KMS, Linux fbdev, X11, Mesa, or GPU
hardware acceleration is needed.

* `mirage-dm`: a graphical session selector from an already authenticated root
  console. Start desktop or return to the console with mouse or Enter/Escape.
  Starting and exiting the desktop replaces the foreground process with the
  appropriate session executable so the login shell retains job ownership.
  `--start` bypasses the greeter and runs the desktop directly.
* `mirage-wm`: compositing window manager with a visible cursor, click-to-focus,
  drag, resize, minimize, maximize/restore, close, taskbar and Alt+Tab. Ctrl+Esc
  or Exit ends the desktop; a session started in the greeter returns to it.
* Built-in windows: up to six command consoles, file browsers or system views
  in any combination. The command console uses bounded output capture and
  executes real Bash commands; it is not an interactive terminal emulator
  (no PTY, full-screen programs, shell completion or persistent shell state).
  The file browser is read-only with bounded listings and previews. The system
  view samples uptime, memory and QFS information when those proc nodes exist.
* Optional Doom launcher hands off the display/input lease to the installed
  executable and existing local IWAD at
  `/usr/share/games/doom/game.wad`. On exit it reacquires the lease and redraws
  the desktop. No game files are provided by the desktop.

The desktop is not an authentication service, multiuser login, external GUI
client protocol, or GPU-accelerated compositor. It does not change PID1, default
boot target, or existing console ownership. Any writing done by a shell command
is executed with the current root user's privileges. Closing a running command
requests termination of its tracked process group; detached background tasks
are not managed as desktop services.

### Build and test

```sh
make desktop-host-check
make desktop
# When building the QFS USB image, include:
make usb-qfs-image DESKTOP=1 GNU_FULL_PORTS="coreutils bash" \
  USB_DISK_BYTES="$USB_DISK_BYTES"
```

Set `USB_DISK_BYTES` to the intended USB device's actual byte capacity, as for
the standard QFS USB build. An existing flash needs a full rootfs update for
these new executables; updating the ESP alone does not install them. Keep the
usual full kernel configuration and optional firmware/Doom flags.

On a booted Mirage root console:

```sh
mirage-wm --smoke
mirage-dm
```

The smoke test acquires the real graphics/input lease, creates and composites
three windows, reads the raw event queue, presents briefly, then restores the
console. It does not establish physical mouse movement. For bare-metal acceptance
move the USB mouse, open a second window, drag and resize it, minimize/restore
via the taskbar, type `uname -a` in Terminal, open `/proc` in Files, and exit
back to the greeter and console. Launch Doom if installed and confirm that
quitting returns to the desktop. Test keyboard and QFS after returning to the
console. The host regression checks window geometry, clipping, cursor bounds,
key translation, shell output capture and bounded file enumeration. Both
executables are checked for native static ELF layout. Physical input/scanout,
foreground handoff and QEMU boot require runtime testing on a real Mirage
system; host regression does not establish those behaviors.

## Aurora — Stage 2 (experimental)

Stage 2 upgrades the opt-in local desktop in userspace; the kernel, default
Bash boot and existing USB/QFS and Doom paths are unchanged. The Stage 1
commit is still available as a known bare-metal recovery point. There are now
three native static executables: `mirage-dm`, `mirage-wm`, and
`mirage-wayland-demo`.

### Visual and application changes

* Inter UI and DM Mono terminal fonts are TrueType-derived antialiased coverage
  atlases, not bitmap console glyphs. See `userspace/desktop/assets/README.md`.
  No runtime font parser, arbitrary sizes, shaping, or full Unicode is claimed.
* Original resolution-independent raster primitives draw rounded corners,
  alpha-composited chrome, layered soft shadows, vector-style icons, and
  three procedural aurora wallpapers. Click Aurora at the top left to open
  the application launcher; Wallpaper cycles between the themes.
* The file window provides icon rows, selection, path navigation, regular-file
  previews, folder creation, rename, explicitly confirmed deletion of files
  or empty directories, and incremental file copy/paste. Copies are capped at
  64 MiB, use exclusive destination creation, and are synchronized on
  completion. Esc cancels an in-progress copy; incomplete outputs are removed
  when still identifiable as the file the job created. Rename checks whether
  the destination exists, but atomic no-replace rename across concurrent
  mutators is not available. No recursive deletion, recursive copy, or
  cross-window clipboard is implemented. Operations use the existing root
  user's authority; test writes in a disposable directory.
* The System window plots up to 48 samples of **user CPU time** and physical
  memory usage, once per second. CPU utilization is calculated from deltas of
  the per-core `user_ns` counters in /proc/mtss divided by elapsed monotonic
  wall time times the admitted CPU count; it is not total CPU busy time.
  Memory uses MemTotal and MemAvailable. Missing, incomplete, reset or invalid
  telemetry is displayed as unavailable, not guessed. QFS allocation and
  uptime are read from the actual proc nodes.
* Two complete software frame buffers (maximum 16 MiB each) maintain the
  previous and next image. Damage strips are packed into the existing bounded
  256 KiB staging object only after composition. Unchanged strips skip
  upload/present; previous damage is synchronized before the next frame.
  Allocation failure or a larger display falls back to the original bounded
  strip renderer. This is software double buffering, **not** vblank-synchronized
  hardware page flipping or GPU acceleration.
* The Power menu has confirmed logout and soft reboot. Logout closes tracked
  desktop work and restores the greeter (or console for a direct WM launch).
  Soft reboot invokes the existing `kernel-restart --yes` utility, whose
  privileged syscall preflights and synchronizes the QFS root and rebuilds the
  same-image runtime. It is not firmware reset. Hardware ACPI S5 power-off
  remains disabled: current ACPI discovery describes _S5 without enabling
  register writes, and no safe quiesce-and-poweroff syscall is admitted.
  The shutdown control explicitly reports this rather than issuing unsafe
  direct I/O or claiming a sync-only operation powers off the machine.

### Native Wayland foundation

Aurora includes a working, restricted Wayland wire compositor for a **single
trusted bundled client per Wayland demo window**. The client is a separate
native process, launched with private inherited pipes (two directions).
The server validates message headers, sizes, object IDs and versions; advertises
`wl_compositor`, `xdg_wm_base` and the Mirage-specific
`mirage_buffer_factory_v1` through the actual `wl_registry`; supports the
`wl_display.sync` / delete_id flow, surface creation, a bounded
xdg_toplevel configure/ack handshake, pending attach/damage/commit, buffer
release after copying, and frame callbacks after the compositor actually
presents. The trusted demo renders a client-owned 96x64 pixel picture in an
ordinary movable window. It then exits after the frame callback, leaving the
compositor-owned copy visible until the window closes. Object count, message
size, outgoing events, buffer dimensions and callbacks are bounded. Invalid
protocol input fails closed; no external listening endpoint is exposed.

The protocol reference is the Wayland project documentation
(https://wayland.freedesktop.org/docs/html/apa.html) and xdg-shell's published
protocol definition. The C wire dispatch is original Mirage code; the
Mirage-only inline buffer extension is defined in
`userspace/desktop/protocol/mirage-buffer-v1.xml`.

**Compatibility boundaries:** this does not run arbitrary libwayland/GTK/Qt
clients yet. The version-1 object handlers implement the subset used by the
demo; popup, positioner, interactive xdg_toplevel actions, live input seat,
output globals and region behavior are not complete. The private transport
has no Unix socket listener and transfers no FDs. The current POSIX socket
header explicitly does not advertise usable socket operations; the existing
network syscall forwarding is not a synchronous AF_UNIX stream backend.
The file-backed shared mapping and SCM_RIGHTS import semantics required by
standard wl_shm are also missing. The custom inline-buffer extension is
not a drop-in wl_shm or a fake FD transfer mechanism.

Production Wayland still requires kernel/service support for local stream
endpoints (bind/listen/connect/accept, readiness, nonblocking I/O, lifecycle),
capability-checked descriptor transfer with close-on-exec and cleanup,
file-backed MAP_SHARED or a compatible shared-memory bridge, and a supervised
display authority. Then add proper wl_shm, seat/input, output, complete
xdg-shell and normal libwayland client discovery. None of these should be
reported as online solely because the demo passes.

### Verification and bare-metal acceptance

Host tests: `make desktop-host-check`. Covers Stage 1 window/input tests,
antialiased glyph and rounded/alpha clipping checks, wallpaper variants,
telemetry deltas and missing counters, real temporary-directory file
operations (including exclusive copy and cancelled removal), fragmented and
malformed Wayland messages, an actual separate demo subprocess exchanging
registry/xdg-surface/commit/frame callback traffic, and a mocked scanout
backend verifying software front/back synchronization, unchanged strip
skipping and release cleanup.

`make desktop` builds and validates all three static Mirage ELFs. Rebuild
the full QFS USB image with `DESKTOP=1`, not just its ESP. On Mirage run:

```sh
mirage-wm --smoke
mirage-wm --wayland-smoke
mirage-dm
```

The Wayland smoke runs the actual native child and requires committed pixels
and a scanout frame callback before accepting the child's successful exit.
In the desktop, open Aurora > Wayland, move and resize that window, and
check the client image stays visible. Open System, wait for two samples and
run a bounded CPU workload in Terminal. Use Files in a disposable directory
to test creation, copy, rename and confirmed deletion; check results from
Bash. Cycle wallpapers, launch/quit the already installed Doom, log out,
and verify the framebuffer is restored. Test soft reboot only after saving
work. Confirm the unavailable shutdown action does not power off unexpectedly.

The development executor checked the host tests, AddressSanitizer and
UndefinedBehaviorSanitizer (leak checking unavailable in the restricted
executor), static native ELF layout and host-rendered desktop layouts at
640x400 and 1024x768. It lacks QEMU and a Rust kernel toolchain. These are not
claims of a new clean boot or successful bare-metal Stage 2 execution.


## Experimental native-platform integration

The initial Stage 2 description above records the original pipe demo and
unavailable hardware power. On the native platform development branch see
[native IPC, ACPI power and Wayland integration](platform/native-ipc-power-wayland.md)
for the socketpair transport, pointer/output subset, power confirmation,
new smoke test and remaining compatibility limitations.

## Aurora floating dock refresh

The normal desktop now starts at an empty workspace (smoke modes still open
their fixture windows). Its original Aurora shell has a compact Applications
panel, a date/time display in **UTC** (Mirage libc currently has no timezone
database), a floating centered dock and a separate power button. Five dock
shortcuts launch Terminal, Files, System, Wayland demo and an existing Doom
installation. Running windows have separate tiles with active/minimized
indicators; select a tile to raise/restore it, or minimize the active window.
The Applications menu includes a case-insensitive search: type to filter,
Enter launches the first result; Escape dismisses it. Ctrl+Space opens or
closes the menu. Existing confirmation paths for logout, soft reboot, ACPI
restart and shutdown are retained. This is Mirage's own shell, not a copy
of another operating system.

Only actual changed pixels in each bounded damage strip are now uploaded
and presented, with the full-frame fallback retained for first paint or
recovery after a failed present. The CPU compositor remains in use; reducing
framebuffer copies does not imply GPU DMA or hardware rendering.

Host validation: desktop-host-check passed, including dock geometry at
640x400, action hit tests, launcher filtering, one 100-byte upload for a
changed 5x5 tile despite whole-screen invalidation and recovery after a failed
present. All three native desktop ELF files and amdgpu-init passed static
ELF entry/layout checks using the Mirage SDK. Full clean-image boot,
physical scanout/pointer/clock and ACPI tests remain pending on target hardware.
