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

