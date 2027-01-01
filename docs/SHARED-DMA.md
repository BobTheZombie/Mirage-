# Shared DMA bring-up (Stage 6)

This branch is based on the bootable Aurora Stage 5 hardware/network branch.
It provides allocator-backed **CPU-owned staging**, a capability-checked
offline AMD-Vi mapping object and read-only remapping inventory. It does not
enable an IOMMU, change PCI bus mastering, upload firmware, or claim that any
device can access these frames.

## Common ownership

* `kernel::dma::Staging` owns individually verified 4 KiB allocator frames,
  zeroes them on acquisition, and scrubs/reclaims them on drop. It checks
  physical address-width limits without truncation. Frames need not be contiguous.
* Renoir's existing GART/GPUVM staging and pinned graphics objects use this
  common allocator. CPU addresses, IOVAs, and GPU memory-controller addresses
  are distinct address spaces; staging does not convert between them.
* The bounded offline AMD-Vi mapper uses actual allocator-backed 4 KiB page
  tables, with a three-level 39-bit IOVA walk, separate device read/write
  permissions, unmapped guard pages, checked frame addresses, verification
  and teardown. A mapping borrows its data allocation so it cannot outlive it.
  It is intentionally restricted to one leaf table, and does not publish a
  root pointer to hardware.
* The diagnostic requires an existing DMA control capability and checks
  Read, Write and Control on each table and data frame. Region capabilities
  now only match their own type, reject empty or overflowing ranges, and
  preserve the existing explicit DMA wildcard for privileged IO supervisors.
* The HDA identity-admission check now shares the read-only ACPI IVRS/DMAR
  discovery implementation. It retains the previous fail-closed behavior.
  Its active DMA allocation and stop/quarantine logic are not changed.

AMD IOMMU format reference: AMD publication 48882 Rev. 3.09, page translation
table formats. This is an original Mirage implementation, not imported Linux
driver code.

## Bare-metal checkpoints

After building and booting the full desktop image:

```sh
cat /proc/dma
amdgpu-init --dma-test
cat /proc/dma
amdgpu-init --test
amdgpu-init
amdgpu-init --psp-query
amdgpu-init --status
cat /proc/network
```

The new diagnostic is a test of software page-table construction on owned
physical frames. On success, the test prints 3 mapped frames and the pass
counter increments; allocated and released pages each increase by six with
no lasting allocation from the test. Other graphics clients can hold staging
pages concurrently. A denied capability or failed frame mapping produces
a nonzero exit; do not remove the authorization check.

The remapping inventory may report a verified disabled unit, no remapping
description (only after a complete ACPI catalog), or a fail-closed error.
If a unit is already enabled, preserve it. No DTE is installed. The number
of live domains and hardware mappings must remain zero. The existing ATOM
VRAM reservation gate for PSP is unchanged: do not use the new physical
staging addresses as PSP MC addresses. This branch does not solve the
`atom-no-driver-reservation` rejection by bypassing the gate.

## Next hardware milestones

1. Resolve IVRS requester IDs, aliases, IVMD exclusions and reserved unity
   mappings for every live device. Inventory USB boot storage, NVMe, HDA and
   GPU before attempting a translation transition.
2. Allocate persistent hardware-owned device/command/event tables, implement
   completion and invalidation, device-specific capabilities, address masks,
   and fail-closed teardown/quarantine. Verify translations with a controlled
   endpoint before enabling any new bus master. No global enable until every
   active requester has an appropriate mapping.
3. Prove a usable Renoir PSP address domain (VRAM reservation or supported
   GART/MC mapping); initialize/destroy a PSP ring only after that proof.
4. Reuse the DMA allocation and live-domain lifecycle for AX200 transport
   rings and firmware DMA. Wait for ALIVE before scanning, association and
   the WPA supplicant integration.

The source includes unit tests for AMD-Vi encodings and typed range checking.
The native diagnostic was compiled and checked as a static Mirage userspace
ELF. The kernel and new bare-metal path have not been built or run here.
