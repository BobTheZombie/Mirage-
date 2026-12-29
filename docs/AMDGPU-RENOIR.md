# Renoir AMDGPU hardware bring-up, stage 2

Target: the Dell Ryzen 4500U system's PCI 1002:1636 Renoir graphics function.
The existing firmware framebuffer, USB/QFS and CPU graphics commands remain
independent. The USB build enables `hw-amdgpu`; no PCI bus-master bit, GPU
register, doorbell, IOMMU or display mode is changed during boot.

## Native implementation and boundaries

* Firmware: `AMDGPU_FIRMWARE=1` stages eight locally installed Renoir
  containers (ASD, SDMA, CE, PFP, ME, MEC, MEC2, RLC), including compressed
  .xz/.zst firmware. No network fetch, blobs committed, or blind firmware
  execution. Host validation and SHA-256 logging; native `amdgpu-init`
  reads QFS and transfers private bounded copies to the root-only kernel
  service. The common header is checked before retaining bytes. Reported CRC
  is a comparison of the header field with IEEE CRC32 of the payload, not
  signature verification; actual PSP authentication and generation-specific
  header/payload parsing remain mandatory before any firmware upload.
  This list is a staging set, NOT a complete graphics/PSP firmware dependency
  manifest. The staged bytes disappear on kernel reset.
* GART: checked 4 KiB PTE construction, 512 entries (2 MiB window), map/unmap
  with all-or-nothing validation and explicit access permissions.
* GPUVM: four-level GFX9-format tree for one aligned 2 MiB window in a 48-bit
  virtual address space. Native staging test uses five individually verified
  allocator-owned physical frames for actual page table contents and three
  backing frames; serialization is little endian and readback is checked.
  No hardware table install or TLB flush yet; CPU physical addresses in this
  test are **not** a verified GPU DMA mapping. The tables are released when
  the test exits. Heap-backed metadata avoids the 16 KiB kernel stack limit.
* VRAM: first-fit aligned extent allocator constrained to an explicit GPU
  memory-controller range, minus protected extents, with exact allocation
  ownership and double-free rejection. Native test uses a synthetic range:
  Renoir UMA carveout, firmware reservations, scanout and GPU MC address
  translation are not established. Actual VRAM allocated remains zero.
* SDMA: SDMA4 linear-copy + fence + trap packet sequence, bounded ring with
  one outstanding submission, byte-count write pointer, monotonic 32-bit
  sequence, wrap-safe ring indexing and interrupt-side writeback validation.
  Timeout/fault quarantine retains in-flight ownership pending engine halt.
  Kernel-private volatile DMA/64-bit doorbell adapter requires verified and
  exclusive preconfigured hardware. It is deliberately unbound; there is
  no live IH/MSI registration or SDMA DMA execution in this milestone.
  No CPU copy is counted as a hardware transfer.

`/proc/graphics` reports each stage accurately; the CPU graphics backend
continues as before. Only PCI identity 1002:1636 admits the new root-only
operations (graphics control op 7 stage firmware, 8 staging selftest, 9
firmware mask). There is no userspace raw GPU address or command ring API.
The existing CPU graphics ABI is unchanged.

## Build and test

On the Linux build host (install the distro's AMD linux-firmware package;
install zstd if firmware is .zst compressed):

```sh
make usb-qfs-image GNU_FULL_PORTS="coreutils bash" AMDGPU_FIRMWARE=1 \
  USB_DISK_BYTES="$(sudo blockdev --getsize64 "$USB")"
make qfsflash
sudo build/qfsflash --image build/mirage-usb.img --device "$USB" --fast --verify
```

Set USB to the verified whole removable disk using lsblk first. This
overwrites it; never specify the internal disk. Rebuild full QFS once to
include firmware and amdgpu-init; subsequent kernel-only changes may use
the documented ESP-only update. Without AMDGPU_FIRMWARE=1 the staging
selftest can still run; local firmware files from previous staging runs
are preserved by rootfs-stage.

On Mirage:

```sh
cat /proc/graphics
amdgpu-init --test
amdgpu-init
cat /proc/graphics
graphics-smoke --display
```

Expect `AMDGPU staging: PASS`, eight staged firmware containers after
amdgpu-init, and `amdgpu_staging_tests` incrementing. Hardware acceleration
must still say disabled: `amdgpu_sdma: unbound`, `amdgpu_ih: unbound`,
`physical_dma_submissions: 0`. The test is not an SDMA benchmark.

Host tests:
```sh
cargo test -p mirage-amdgpu --features hw-amdgpu
cargo test --lib --features hw-amdgpu graphics_
python3 -m unittest discover -s tools/tests -p test_stage_amdgpu_firmware.py
make gnu-sysroot-check
```

## Hardware admission work remaining

See [Stage 3 hardware checkpoint](AMDGPU-STAGE3.md) for the opt-in BAR5
probe, register snapshot and explicit PSP mailbox query.

Before publishing even one doorbell: validate BAR extents and exclusive
ownership; establish Renoir PSP/SMU initialization and authenticated SDMA
firmware loading; discover protected UMA/MC ranges without touching live
scanout; establish IOMMU translation and lifetime; program and invalidate
GMC/GART and GPUVM; configure SDMA ring base, size, VM context and coherent
writeback; configure interrupt-handler ring and APIC/MSI routing, decode
the correct SDMA trap source, and acknowledge interrupts. On failure halt
and quarantine DMA memory until reset is confirmed. Only then run a
byte-verified DMA round-trip and report hardware acceleration online.
No magic register sequences or assumed firmware state.

## Format references

Independently implemented against public interface definitions, without
embedding Linux driver code or firmware. Factual layout references:
- AMDGPU driver architecture: https://docs.kernel.org/gpu/amdgpu/driver-core.html
- Common firmware container: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_ucode.h
- GFX9 PTE flags: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/amdgpu_vm.h
- SDMA4 ring/fence semantics: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/sdma_v4_0.c
- Renoir PSP path: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/amd/amdgpu/psp_v12_0.c
