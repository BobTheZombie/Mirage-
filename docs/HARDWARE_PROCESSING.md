# Mirage hardware processing

The existing opt-in SSE2 memory path is complemented by the native
<mirage/accel.h> interface: AVX2/SSE2 bytewise XOR, BMI1 trailing-zero count,
BMI2 PDEP/PEXT, AES-NI AES-128 block encryption, SHA-NI SHA-256 compression,
and SSE4.2 CRC32C. The SHA message schedule remains scalar. CRC32C uses the
Castagnoli polynomial, not IEEE CRC32 or CRC64; do not replace QFS on-disk
checksums with an incompatible polynomial. AES returns unavailable rather
than silently using an unreviewed software cipher. Use an authenticated
encryption library for actual secure applications.

CPUID checks bound leaf access; AVX2 additionally requires OSXSAVE and XCR0
XMM/YMM state. MTSS SMP AP admission now rejects cores with different SSE2/AES/CRC32C/
BMI1/BMI2/SHA and enabled AVX2 capabilities from the BSP. A heterogeneous
feature intersection policy remains unimplemented. Hardware feature
bits are not proof of cross-core context integrity. Keep AVX disabled until
the MTSS XMM/YMM preemption tests pass. No AVX-512 instructions are enabled.

Build and boot native QFS with:
    make qemu-smp-qfs MIRAGE_HW_PROCESSING=1 SMP_AVX=1 SMP_CLOCK=1

Use existing GNU_FULL_PORTS, GNU_TOOLCHAIN and disk size settings as needed.
Run accel-smoke, gnu-smoke, smp-test and pthread-smoke in the guest.
The existing invariant TSC clocksource is enabled by SMP_CLOCK=1, requires
calibration and AP synchronization, and falls back to HPET/PIT if rejected.

AMDGPU remains a hardware-gated skeleton, not an operational compute/SDMA
driver. Do not program command registers or enable bus mastering solely
because CPU acceleration is available.

## AMDGPU packet bring-up

The `mirage-amdgpu::offload_packets` module constructs SDMA v4 linear-copy
and GFX9 direct-dispatch packets with checked ranges, lengths and grid bounds.
These are offline encoders only: callers do not acquire a DMA capability or
GPU VM mapping by constructing one. Before any hardware submission, implement
ASIC IP detection, signed firmware, GPU VM/IOMMU pinning, queue ownership,
fences, interrupts, timeout/reset, and supervisor authority checks. Do not
accept arbitrary client command streams. The packet layouts follow the AMD
Vega10 packet header and upstream SDMA v4/GFX9 driver hardware formats, with
no Linux DRM dependency.
