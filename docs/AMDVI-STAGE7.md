# Stage 7: AMD-Vi requester, device-table and queue bring-up

Base: the bare-metal-confirmed Stage 6 shared DMA branch (86d1ade).
This is an experimental bring-up branch, not a production IOMMU driver.

## Implemented

- Parse checksum-validated IVRS, IVHD 10h/11h/40h fixed entries, select,
  ranges, alias selects/ranges, extended entries and special I/O APIC/HPET
  sources. Prefer the newest alternate block for the same unit. Detect
  overlapping claims, unresolved or cyclic aliases and cross-unit aliases.
  Report IVMD device/all/range memory requirements, including flags.
  ACPI HID entries and nonzero PCI segments remain unsupported and block
  complete-topology admission.
- Record bridge-aware segment-zero PCI inventory and bus-master bits before
  runtime driver takeover. These observations do **not** prove runtime
  quiescence or PCIe isolation groups (ACS, multifunction, hotplug, ATS).
- Atomically allocate aligned contiguous physical runs, with address limits,
  verified writable aliases, zero initialization and scrub-on-release.
- Allocate a 2 MiB contiguous, 65,536-entry AMD-Vi device table, separate
  4 KiB command/event queues and completion page. All unbound DTEs use a
  valid blocked translation entry rather than V=0 passthrough. For a
  specific resolved Renoir or AX200 requester, construct a candidate DTE,
  root, unique domain ID and alias entry. Do not activate the candidate.
- Encode DTE invalidation, single-page and full-domain IOMMU cache
  invalidation, remote ATS IOTLB command format, and completion store.
  Check 16-byte queue entries, wrap, full/empty handling, event format,
  and bounded completion polling. Do not submit remote ATS invalidations
  until actual ATS capability/queue state is admitted.
- Renoir: three PSP scratch pages and five GART/GPUVM table pages,
  serialized/read back using candidate IOVAs (not CPU physical pointers).
  This **does not** bind the GPU MC address domain. Existing PSP ring
  admission is unchanged.
- AX200: snapshot the firmware file, structurally validate its TLVs,
  extract SEC_RT/SEC_INIT payloads (skip CPU/paging separators), verify
  allocator-backed payload readback, and map four zeroed host queue arenas
  with device-read/device-write permissions. No TFD/RFH descriptor
  format, firmware DMA engine programming or ALIVE handshake yet.
- Root plus explicit PCI and DMA supervisor capabilities are required,
  with per-frame checks. The explicit register test also requires MMIO
  Read/Write/Control. Device capability IDs are not fabricated from RIDs.

## Register test (optional, explicit)

The ordinary candidate tests never write IOMMU MMIO. The optional register
test requires complete parsed segment-zero topology, one AMD unit, no
competing DMAR, verified writable first MMIO page and read-only status page,
disabled translation/queues and known passive control bits. It saves the
three base registers, writes the verified physical device/command/event
bases, reads them back together, restores firmware values and confirms the
restore. It never writes control, head/tail, event status or PCI command
registers. On unconfirmed restore it quarantines all reachable pages until
cold boot, denies new identity admissions, and blocks repeat register tests.

The IOMMU specification explicitly prevents command processing with
IommuEn=0. Therefore register readback is not hardware execution,
invalidation completion, or proof of DMA reachability.

## Bare-metal sequence

Keep the Stage 6 USB image as a fallback. First run read-only/candidate tests:

```sh
cat /proc/dma
amdgpu-init --iommu-test
mirage-netcheck --dma-test
amdgpu-init --dma-status
```

If the topology is successfully parsed and the ordinary candidate test has
passed, optionally run the explicit disabled-engine register diagnostic once
on a fresh boot:

```sh
amdgpu-init --iommu-register-test
amdgpu-init --dma-status
```

Stop on any register error (especially `quarantined-unconfirmed-restore`);
cold boot the known-good image instead of retrying. Expected success reports
`register-test-passed-disabled`, `base-registers-readback-restored` and
zero hardware completions, live device domains and live IOMMU mappings.
The non-live tests should release all their pages, including the large
contiguous device table; other graphics applications may hold allocations.
Actual firmware payload size varies with the installed ucode.

## Activation still blocked

A global translation transition requires current requester/alias/ACS and
ATS ownership, complete firmware IVMD and interrupt handling, preservation
of existing USB/NVMe/HDA allocations and firmware/scanout traffic, device
quiescence, persistent DTE/command/event storage, bounded hardware
invalidation completion, and retirement/quarantine. Current candidate DTE
tables deny all other devices and must **never** be installed with IommuEn
set on the running system. Do not turn the IOMMU on merely because the base
registers read back correctly. For Renoir, independently prove the PSP MC
address domain before its ring initialization. For AX200, implement the
actual TFD/RFH transport, firmware section destination validation and
upload/ALIVE before scanning or connecting.

## Reference and verification

Original Mirage implementation based on AMD IOMMU specification 48882,
Rev 3.09 (Device Table Figure 7, command formats Figures 44–47, event
formats, MMIO register definitions, IVRS/IVHD/IVMD).
AX200 section-format provenance: Campana and Iooss, *Ghost in the Wireless,
iwlwifi edition*, SSTIC 2022, section 2.3 and firmware TLV analysis.
No external driver code was imported.

Native amdgpu-init and mirage-netcheck were built and static ELF checked;
the network host regression passed. Rust kernel unit tests and a fresh
QEMU/bare-metal image have not been run here (toolchain unavailable).
