# Mirage graphics subsystem (native v1)

The standard QFS USB and SMP profiles include `hw-graphics`. It also
underlies the existing `hw-amdgpu` feature. The portable object/command
mechanism lives in `crates/mirage-gpu/src/runtime.rs`, while the kernel
bridge in `src/kernel/graphics.rs` provides actual backing storage and
uses the already mapped firmware framebuffer. The GPU driver service and
displayd remain the intended Wayland-only architecture; the initial
root-only native interface is **not** Linux DRM or a running Mesa port.

## Implemented mechanisms

- PCI display class discovery through the existing platform inventory.
  Reports device IDs and existing BAR bases; no BAR sizing writes, raw
  register mappings, firmware upload, bus-master changes or device claim.
- System buffer objects and **pinned physical scatter-gather staging**
  objects. Each pinned page comes from the real kernel frame allocator,
  has an independently validated writable supervisor HHDM mapping
  (including bootloader 2 MiB/1 GiB mappings), and is zeroed on allocation
  and before return to the allocator. No DMA address is exported to
  userspace or programmed into an engine.
- Process-owned monotonic object handles, no implicit transfer/fork
  inheritance, explicit release, close-on-exec and process-exit cleanup,
  runtime restart cleanup. Root authorization at the syscall boundary;
  cross-process object access is independently rejected.
- Bounds-checked upload/download and synchronous batches of byte-fill and
  byte-copy commands. All records, handles, ranges and total work are
  validated before execution. Overlapping self-copies are rejected; no
  user-supplied hardware packet stream or arbitrary DMA addresses.
  A returned monotonic fence identifies **completed CPU work**, not GPU
  interrupts. No outstanding jobs can survive object destruction.
- Display geometry and bounded BGRX8888 tile presentation through the
  existing boot framebuffer. Pixel conversion respects the boot format
  and pitch. The console's shadow/displayed tracking is updated, not
  bypassed. The terminal remains owner; this is a privileged software
  overlay, not modesetting, page flipping, or a compositor lease. Boot
  milestones, failure and debug screens cannot be overwritten by this
  operation.
- Read-only `/proc/graphics` status and counters for real allocations,
  releases, pinned bytes, CPU fill/copy, completed fences, presentations
  and discovered PCI devices. Hardware DMA and VRAM counters remain zero.

Bounds: 64 objects globally, max 16 MiB per object, 32 MiB charged per
owner, 64 MiB globally (rounded to 4 KiB), 1 MiB per read/write/present,
16 commands and 4 MiB of work per submission. Backend allocation uses
fallible reserve/physical allocation and rolls back partially allocated
frames on failure. Work is synchronous at existing joined BSP syscall
boundaries; no unbounded hardware waiting, no new ISR. Do not benchmark
these CPU transfers as GPU throughput.

## Userspace ABI (x86_64 native syscall 286)

`#include <mirage/graphics.h>` in the Mirage SDK.
All omitted arguments must be zero. Native errors use the existing
Mirage raw-result errno encoding. Only effective UID 0 can invoke the
experimental interface.

| Op | Arguments after opcode | Successful return |
|---|---|---|
| INFO 0 | pointer to four u64 (width,height,pitch,bpp) | 0 |
| CREATE 1 | bytes, domain (0 RAM / 1 pinned RAM) | object handle |
| DESTROY 2 | handle | 0 |
| UPLOAD 3 | handle, byte offset, input ptr, byte count | bytes |
| DOWNLOAD 4 | handle, byte offset, output ptr, byte count | bytes |
| SUBMIT 5 | pointer to array of commands, count | completed CPU fence |
| PRESENT 6 | handle, byte offset, packed x/y, packed w/h | 0 |

Coordinate pairs are two u32 in a u64, first coordinate in top 32 bits.
Presentation consumes tightly packed B,G,R,X bytes (X ignored) from the
object. Zero display geometry means no usable boot framebuffer. Large
images can be transferred and presented in tiles.

Commands use eight u64 fields:
`[opcode,dst,src,dst_offset,src_offset,bytes,value,reserved]`.
FILL (1) requires src, src_offset, reserved zero; value 0–255. COPY (2)
requires value/reserved zero. No raw GPU addresses, rings or doorbells
are accepted. The SDK exposes these wire structs and a native syscall
wrapper. Handles cannot be used by child processes or a new exec image.

## Bare-metal and QEMU acceptance

Rebuild the whole QFS USB image the first time because this change adds
`graphics-smoke` to the root filesystem. See [QFS USB](fs/qfs.md) for
the verified writer and explicit target selection. In Mirage:

```sh
cat /proc/graphics
cat /proc/meminfo
graphics-smoke
graphics-smoke --display
cat /proc/graphics
cat /proc/meminfo
smp-scale-smoke 6
```

The smoke program checks zeroed pinned pages; uploads a deterministic
pattern; validates fill/copy across page boundaries with nonaligned
offsets; rejects a malformed batch before any writes, destroys handles
and checks stale handle rejection. The optional display test shows a
colored tile in the upper right using the **actual** firmware
framebuffer. Success means the CPU backend and physical staging memory
worked; it does not establish GPU acceleration. Object count and pinned
bytes should return to zero; submission, copy and presentation telemetry
should increase. Normal keyboard/terminal operations and QFS should
continue working.

Host validation commands (kernel tests use `RUST_MIN_STACK=16777216`):
```sh
cargo test -p mirage-gpu
cargo test -p mirage-amdgpu --features hw-amdgpu
cargo test --lib --features hw-graphics graphics_
cargo test --lib procfs
make qemu-kernel MIRAGE_FEATURES='full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next qfs-root-usb hw-amd-pstate hw-acpi hw-cpuidle hw-graphics'
make -C userspace/libmirage check
```

No QEMU or VirtualBox runtime acceptance is implied by the kernel build.
Test the default emulator VGA and the actual AMD Renoir USB laptop
before enabling any new hardware path.

## Next hardware gates (not implemented)

A real AMD backend needs an exclusive supervisor capability grant,
validated PCI BAR lengths, ASIC/IP discovery, supported firmware,
IOMMU/GPU VM isolation (physical staging pages are not device IOVAs),
GART/VRAM allocator, SDMA and graphics ring initialization, DMA
coherency/ordering, IRQ/fence retirement and bounded reset/quarantine.
Only then bind pinned pages and submit trusted command streams. No
copy or graphics register programming is attempted here. Existing
offline packet encoders in mirage-amdgpu remain offline.

Display ownership, connectors/EDID, atomic modesetting, vblank/page flip,
and buffer sharing/DRM-compatible interfaces are further milestones.
For initial Mesa bring-up use software rendering and the native bounded
framebuffer tile ABI instead of claiming compatibility with Linux DRM.

## Renoir hardware staging

See [AMDGPU stage 2](AMDGPU-RENOIR.md) for native firmware ingestion, GPU page-table
construction, VRAM allocation primitives, SDMA4 copy packets and the gated
hardware ring/IRQ retirement boundary. The working CPU graphics path remains
the default; staging success does not mean hardware acceleration is online.
