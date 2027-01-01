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
