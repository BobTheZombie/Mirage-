# AX200 firmware startup (discrete Intel 8086:2723)

This change introduces an explicit, experimental **hardware firmware boot and
stop** operation. It is not a network interface, WPA supplicant port, or an
Internet connectivity claim. It does not write IOMMU translation registers,
associate with an AP, transmit packets, or leave the NIC running.

## Build and run

Use the accelerated configuration with desktop and both network packaging
options (WIFI_FIRMWARE=1 NETWORK_TOOLS=1). The packaged firmware is
iwlwifi-cc-a0-72.ucode. No proprietary firmware is included in this commit.

On an expendable test boot as a suitably authorized supervisor:

    mirage-netcheck --firmware
    mirage-netcheck --dma-test
    mirage-netcheck --start-firmware
    cat /proc/network
    cat /proc/dma

The offline test verifies the context and guarded candidate IOVA mappings
without exposing them to hardware. The new explicit start operation checks
a single exclusive IVRS requester/alias, no IVMD reservations, idle AMD-Vi
registers, PCI D0, endpoint/BAR identity, no active bus master or MSI/MSI-X,
supervisor PCI and DMA capability grants, BAR MMIO grants, and per-frame
capabilities. It submits physically contiguous allocator-owned pages below
4 GiB using **identity DMA only** while translation is disabled. Identity DMA
is not hardware isolation: do not use the experiment with an untrusted
device or firmware. Do not enable this automatically.

The context contains the dual CPU runtime and paging image addresses, 2048
free/used RFH descriptors, a bounded set of 32 posted 4 KiB RX buffers,
status memory, and an empty 32-entry long-TFD command queue. CPU/paging
separators are not firmware payloads. INIT firmware is not mixed into the
runtime image. Queue data is read with volatile access; an ALIVE interrupt
alone is insufficient to pass. Success requires a valid ALIVE notification
with status 0xcafe via the DMA RX buffer, then confirmed master stop and PCI
bus-master disable, context clear, reset and PCI command restore. If stop or
restore is uncertain, all exposed pages are permanently pinned until reboot.
No blind BME enable or global remapping transition occurs at boot.

The desktop displays a start command and reports the observed outcome.
If the start fails, return the complete proc/network and proc/dma output,
including ax200_csr_probe, ax200_start_stage and ax200_last_registers. Reboot
before retrying a quarantined device. The polling path intentionally does not
bind an interrupt handler or issue any host MAC commands.

## Limits and validation

The AX200 transport is not yet persistent. NVM, firmware INIT/calibration,
runtime command negotiation, TX, MAC contexts, scanning, authentication,
EAPOL key installation, the supplicant backend and sockets still need real
implementations. AMD-Vi translation and Renoir acceleration are unchanged.
The PCI configuration mechanism uses local IRQ exclusion as in existing
Mirage hardware bring-up; no cross-driver global CF8 lock is introduced.
The hardware path is not validated yet. The C network and desktop host
regressions and static userspace builds passed; Rust kernel compilation and
QEMU/VirtualBox and bare-metal tests were unavailable in this workspace.

Hardware interface references: Intel's BSD-3-Clause/GPL-2.0 dual-licensed
interface definitions in Linux v6.12 drivers/net/wireless/intel/iwlwifi:
iwl-context-info.h, iwl-csr.h, iwl-fh.h, fw/file.h, fw/api/alive.h, and
pcie/ctxt-info.c, trans.c, trans-gen2.c, rx.c. Mirage uses original Rust
byte layouts, ownership and bounded polling instead of importing a Linux
driver implementation.

## Dell IVRS overlap compatibility

The Dell bare-metal run reported `ivhd-overlapping-scope`, with the AX200
CSR probe verified, IOMMU translation disabled and zero allocated staging
pages. The old parser discarded the entire topology for any nonidentical
overlapping IVHD record. This prevented even entering the firmware-start
operation.

The new parser selects the highest supported alternate IVHD type per
IOMMU identity before parsing its device entries; equivalent overlapping
coverage is accepted, and an unambiguous contained specific record can
override a broader direct range. Conflicting exact/crossing entries and
inconsistent alias routes remain requester-specific errors. An unresolved
observed peer that might alias into the target still blocks admission.
ACPI HID entries are length-checked and their explicit source IDs are
reserved against PCI grants; this does not implement ACPI HID driver
binding and does not grant the separate global register-write diagnostic.
Nonzero segments, conflicting IOMMU units, IVMD reservations for the
requester or alias chain, active translation, active boot bus masters,
and missing capabilities still block the applicable operations. This is
a conservative compatibility policy, not a new claim about specification
precedence for overlapping firmware records.

Run `bash tools/check-ivrs.sh` on a Rust-equipped host to exercise the
parser independently of the rest of the kernel. The regression fixtures
cover equivalent overlaps, contained selectors, incompatible overlaps,
ambiguous alias peers, alternate IVHD formats and HID source reservation.
The actual Dell table bytes were not available in this workspace. The
fixtures are synthetic, and Rust execution and bare-metal confirmation
remain pending.

`mirage-netcheck --start-firmware` now prints the compact AX200 admission
and hardware status automatically on syscall failure or success. It can
also be viewed using `mirage-netcheck --status` without another DMA attempt.
