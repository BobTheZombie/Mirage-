# Renoir hardware bring-up: Stage 3, first hardware checkpoint

Target: AMD Renoir 1002:1636 (Ryzen 4500U). This is experimental, opt-in
hardware probing, not a working accelerated display driver. The existing
CPU-transfer framebuffer/QFS/USB configuration remains the default. No
GPU reset, modeset, firmware upload, GPU-side allocation, DMA or MSI
configuration is performed at this checkpoint.

## Test on the existing bootable USB

Identify the **whole removable device** with `lsblk -o NAME,PATH,SIZE,MODEL,TRAN,MOUNTPOINTS`.
Do not assume the USB is /dev/sda. Unmount its mounted partitions and
back up the boot partition before trying this experimental build. The
kernel-only update preserves QFS and the installed firmware on the USB.
It assumes the existing local USB QFS root image is still available.

```sh
make usb-qfs-esp AMDGPU_STAGE3=1
make qfsflash
# Set USB to the verified whole removable disk, not a partition:
sudo build/qfsflash --esp build/usb-esp.img --device "$USB" --verify
```

After booting the Dell:

```sh
cat /proc/graphics
graphics-smoke --display
```

Look for `amdgpu_stage3_probe: bar5-read-only-verified`, the BAR size
and the boot-time register snapshot. Capture all PSP, MMHUB, GFXHUB,
SDMA0 and IH values, plus the UMA candidate and reservation result.
These are observations, not proof of exclusive ownership or readiness.
All-ones values are interpreted per block: e.g. the Dell reports
C2PMSG_35 (bootloader) as all ones while the secure OS sign-of-life and
C2PMSG_64 are readable. This is not an aperture-wide failure. The
probe prints independent PSP admission, NBIO memory size, decoded
SDMA/IH and VM0 enable bits, and the overlapping boot memory records.
No GPU submission is attempted. A BAR restore failure may require a
cold boot; normal builds do not probe this BAR. Firmware may retain
ownership even when Mirage has not bound a GPU driver.

## Explicit PSP mailbox challenge

The new `amdgpu-init --psp-query` command needs the updated userspace
utility on QFS, not just an ESP update. Build a fresh image with the
usual firmware directory and GNU port options plus `AMDGPU_STAGE3=1`,
or install the rebuilt native utility into the existing QFS root.
After the read-only checkpoint succeeds, run once as root:

```sh
amdgpu-init --psp-query
cat /proc/graphics
```

This tests the documented CAN_INIT_RINGS mailbox command only. It
requires a nonzero, readable secure OS sign-of-life, ready command
mailbox status, and empty ring configuration. C2PMSG_35 is diagnostic
only on this already-booted PSP path. It accepts a response only if it carries the command
identity, ready bit and zero status. Some PSP versions may not echo
the command; this conservative policy then reports inconsistency
rather than success. There is a finite polling budget and one attempt
per boot. Busy/unsupported/error/timeout results leave DMA disabled.
The last observed status appears in /proc/graphics. This is not
firmware authentication, a PSP ring, or a GPU DMA transfer.

## Dell hardware checkpoint: empty PSP ring

On the Dell Renoir (1002:1636), the BAR5 aperture was verified and the
PSP CAN_INIT_RINGS response was 0x80040000. Both hubs and NBIO agreed
on 512 MiB, with the CPU physical UMA range 0x410000000–0x430000000
covered by a firmware Reserved boot-map region. This establishes CPU
allocator exclusion, not general VRAM availability.

The next opt-in root operation, `amdgpu-init --psp-ring-test`, attempts
one empty GPCOM ring create/destroy lifecycle per boot. A validated,
unique ACPI VFCT PCI-matched ATOM ROM must explicitly designate a
driver reservation of sufficient size, disjoint from firmware memory
and the actual boot framebuffer. The entire UMA remains quarantined.
The kernel verifies the local page mapping, clears one 4 KiB page,
flushes CPU cache if needed, and requires inactive SDMA/IH/VM0 and an
empty PSP ring. It publishes only that page's GPU MC address and size.
No ring write pointer increment or command frame submission occurs.
Both create and destroy need matching ready/zero-status responses.
On uncertainty the operation fails closed; no automatic retry or DMA.
If VFCT/ATOM admission fails, send the new diagnostic fields rather
than bypassing the gate.

Rebuild the full USB image for this change because the kernel and
`amdgpu-init` userspace command both changed. Select the removable
whole device using lsblk, unmount its partitions, and confirm the path
before writing (this erases that USB):

```sh
make usb-qfs-image GNU_FULL_PORTS="coreutils bash" AMDGPU_FIRMWARE=1 AMDGPU_STAGE3=1 USB_DISK_BYTES="$(sudo blockdev --getsize64 "$USB")"
make qfsflash
sudo build/qfsflash --image build/mirage-usb.img --device "$USB" --fast --verify
```

After reboot:

```sh
amdgpu-init
amdgpu-init --psp-query
amdgpu-init --psp-ring-test
cat /proc/graphics
```

Expected admission is `driver-page-verified`. Retired means the
hardware acknowledged both control commands, not that firmware was
uploaded or a GPU DMA transfer was verified. A missing or unsupported
VFCT/ATOM driver reservation prevents the test. Capture
`amdgpu_psp_ring_admission` and `amdgpu_psp_ring_result`.

## Implementation and boundaries

- Reads the PCI identity and standalone BAR5 format, disables BAR
  decoding for a bounded sizing transaction, verifies that the original
  BAR and command are restored before access. If BAR restore fails,
  decoding stays disabled rather than activating an unknown range.
  No PCI bus-master enabling. Verify the aperture's size, alignment,
  address bounds, and non-overlap with RAM, boot structures or framebuffer.
- Maps BAR5 as a supervisor-only, non-writable, NX, cache-disabled range
  through the kernel MMIO mapper, verifies every PTE including the physical
  address, and reads only an allowlist of Renoir registers. A private
  writable mapping of just the mailbox page permits the single root query.
- Derives a candidate memory-controller aperture and physical UMA range
  independently from both hubs. Only a wholly firmware-reserved range whose size agrees with
  NBIO RCC_CONFIG_MEMSIZE is quarantined in the VRAM allocator.
  The 512 MiB Dell hub aperture is a candidate, not proof of a
  physical reservation. No claimed available VRAM until the
  physical carveout, scanout and PSP reservations are independently proven.
- IH v4 decoding filters the SDMA0 trap client/source, ring and VMID;
  ring geometry rejects overflow or misalignment. An unrelated interrupt
  cannot retire a pending SDMA fence. A sequence and patterned byte
  verifier rejects mismatched or incomplete copied data. These helpers
  are tested on the host but not connected to a live GPU IRQ route.

The next hardware checkpoint requires an established PSP ownership and
authenticated firmware upload path, PCI/IOMMU bus address ownership,
verified physical VRAM carveout, exclusive GMC/GART and GPUVM
programming including invalidation acknowledgements, SDMA halted-ring
configuration and GPU IH DMA ring/MSI routing. Only a real interrupt
plus matching writeback sequence and byte-correct destination may
produce SDMA COPY TEST [PASS]. No CPU-copy fallback is permitted for
that test. Until those pieces are bound, the existing unbound/disabled
fields in /proc/graphics are intentional.

## Register/interface references

Independently written using public register/interface definitions,
not copied Linux driver routines:

- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/renoir_ip_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/mp/mp_12_0_0_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/nbio_v7_0.c.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/nbio/nbio_7_0_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/sdma0/sdma0_4_0_sh_mask.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/oss/osssys_4_0_sh_mask.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/psp_v12_0.c.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/atomfirmware.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/atombios.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/amdgpu_bios.c.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/psp_gfx_if.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/mmhub/mmhub_1_0_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/gc/gc_9_1_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/gmc_v9_0.c.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/sdma0/sdma0_4_0_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/include/asic_reg/oss/osssys_4_0_offset.h.html
- https://codebrowser.dev/linux/linux/drivers/gpu/drm/amd/amdgpu/ih_v4_0.c.html

Host verification:
```sh
cargo test -p mirage-amdgpu --features hw-amdgpu
cargo test --lib --features hw-amdgpu-stage3 graphics_
make qemu-kernel MIRAGE_FEATURES='full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next qfs-root-usb hw-amd-pstate hw-acpi hw-cpuidle hw-amdgpu-stage3'
```

## Experimental PSP command transport checkpoint

The empty-ring lifecycle is still a separate test and must be checked
first on a fresh cold boot. Once that succeeds, cold boot again and run:

```sh
amdgpu-init --psp-query
amdgpu-init --psp-command-test
amdgpu-init --status
```

The command test requires three distinct 4 KiB pages wholly inside the
ATOM driver reservation and outside firmware/scanout memory. Only those
pages can be written; the rest of UMA remains quarantined. The test
publishes one fixed, read-only GET_FW_ATTESTATION request (GPCOM command
0x0f) in a 64-byte frame, with a 1024-byte command buffer and dedicated
fence. It discards the returned attestation address, never dereferences
it, and does not load firmware. Interface reference: AMD's published
PSP GFX interface layout in `psp_gfx_if.h` and the Renoir PSP v12 access
protocol in `psp_v12_0.c` (links above; Linux `amdgpu_psp.c` provides the
DWORD-pointer convention). The implementation is original Mirage code.

Completion requires the device-written unique fence and consumed read
pointer (16 DWORDs); PASS also requires zero response status and the
acknowledged ring destroy. A rejected or unsupported query can still
prove transport if the fence and consumption are observed. Unknown
completion, rejection during ring creation, or timeout never authorizes
another attempt, reuse of the pages, VM programming or engine startup.
Both lifecycle and command modes share the same once-per-boot guard.

`--status` filters the existing procfs report without requiring grep.
Keep the existing framebuffer path: no SDMA, firmware upload, GPU IRQ,
GPUVM enable, rendering acceleration or general VRAM allocation is
claimed. Rebuild the full USB image or separately deploy BOTH the new
kernel and userspace utility; an ESP-only update will not install the
new utility. Keep a known-good USB or image available. Back up QFS and
verify the removable device before a full-image flash.

New host tests cover page-span bounds, command/frame encoding, alias
rejection, stale fence, completion timeout, nonzero response status and
ring retirement. The C utility built with Mirage's freestanding flags
and existing SDK and passed `check-user-elf.py` (static ELF at 0x400000).
Rust tests, fresh image boot and physical-device verification remain
pending: the editing environment lacks the Rust toolchain and target
hardware. No hardware-ready claim is made.
