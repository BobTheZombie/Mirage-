# Renoir hardware bring-up: Stage 3, first hardware checkpoint

Target: AMD Renoir 1002:1636 (Ryzen 4500U). The initial probe below is
read-only. The new experimental local-VRAM PSP/SDMA startup and desktop
scanout path is documented under Renoir local-VRAM hardware acceleration.
CPU transfer remains the fallback until the hardware copy is proven.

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

## Renoir local-VRAM hardware acceleration

Renoir 1002:1636 on the Dell reported BAR5 read-only verified, a live
PSP with CAN_INIT_RINGS response 0x80040000, 512 MiB of UMA reserved
by firmware, and disabled SDMA0/IH/VM0. The earlier gate incorrectly
required an ATOM v2.1 driver scratch reservation. The driver now
admits a 12 MiB private arena only inside independently verified
firmware-reserved UMA. It excludes the first and last 16 MiB, actual
boot scanout, and ATOM firmware/driver extents; each byte must be in
a Reserved boot-map entry. CPU physical and GPU MC addresses are
derived separately from the agreeing MMHUB/GFXHUB and NBIO geometry.
Mappings must be supervisor-only and cache-consistent.

The privileged startup path, `amdgpu-init --accelerate`, stages the
Renoir SDMA container, performs the PSP GPCOM ring create, publishes
SETUP_TMR (4 MiB naturally aligned) and LOAD_IP_FW (SDMA0, type 9)
commands with distinct hardware fences, then retires the command
ring. This is a real PSP firmware request, not a CPU microcode loader.
An unknown or rejected PSP response or timeout permanently retains
the arena and prevents another attempt until a cold boot.

After PSP completion, configure a private halted SDMA0 graphics
queue for local VRAM (VMID0, direct MMIO WPTR, no doorbell, no IB or
interrupt delivery). A 4096-byte patterned copy must complete with a
device-written fence, read pointer advancement and exact destination
readback before the scanout path is enabled. There is no CPU copy
fallback in this test. Unlike the older IRQ-specific proof target,
this specific path intentionally uses bounded polling; it does NOT
claim GPU IH/MSI or general GPUVM readiness.

The normal desktop session starts the accelerator automatically if
stage3 and the Renoir SDMA firmware are available, in a child process
before obtaining the display/input lease. Foreground presentation
uses only validated tiles, converted to the actual framebuffer format
in the arena, and SDMA local copies into the existing GOP scanout.
The terminal shadow and CPU/SSE2 compositor remain intact. The top
bar reports SDMA / SSE2 only after the hardware copy proof; on a
transfer fault the queue is halted and acceleration cleared. No
arbitrary submissions or addresses are accepted from userspace. No
system-RAM DMA, IOMMU, AX200, display modeset or 3D/compute engine
programming is included. This is 2D scanout acceleration, with CPU
rasterization and composition retained.

On a cold boot the desktop attempts the accelerator itself.
Use `amdgpu-init --status` to inspect the actual outcome. If not
using the desktop, run `amdgpu-init --accelerate` once, then status.
Do not run the empty-ring diagnostic first: it shares the one-attempt
guard. A successful hardware run reports `sdma-copy-verified`,
`sdma0-psp-accepted`, `amdgpu_sdma_polled_ready: true`,
and positive `physical_dma_submissions`. After desktop presentation,
`amdgpu_sdma_present_count` and `amdgpu_sdma_present_bytes` must grow.
A failure retains the CPU backend and reports the actual live phase,
PSP status, and fence / SDMA pointers.

Build the entire USB QFS image, including the desktop, utility,
firmware and kernel, not just the ESP. Keep a working boot device
and confirm the flash destination. Host C desktop regressions and
native ELF verification passed in the editing environment. Rust
compilation and bare-metal startup have not been verified there:
the environment lacks rustc/cargo and Renoir hardware.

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
- https://github.com/torvalds/linux/blob/v6.6/drivers/gpu/drm/amd/amdgpu/amdgpu_atomfirmware.c
- https://github.com/torvalds/linux/blob/v6.6/drivers/gpu/drm/amd/amdgpu/amdgpu_gmc.c
- https://github.com/torvalds/linux/blob/v6.6/drivers/gpu/drm/amd/amdgpu/amdgpu_psp.c
- https://github.com/torvalds/linux/blob/v6.6/drivers/gpu/drm/amd/amdgpu/sdma_v4_0.c

Host verification:
```sh
cargo test -p mirage-amdgpu --features hw-amdgpu
cargo test --lib --features hw-amdgpu-stage3 graphics_
make qemu-kernel MIRAGE_FEATURES='full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next qfs-root-usb hw-amd-pstate hw-acpi hw-cpuidle hw-amdgpu-stage3'
```
