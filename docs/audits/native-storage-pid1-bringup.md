# Native storage / PID1 bring-up (unvalidated)
The x86_64 hw-nvme path now implements physical PCI BAR mapping, pinned page
DMA, controller reset/enable, Identify Controller and active Namespace list,
Identify Namespace, polled admin and I/O queues, and one-sector NVM READ commands.
It is deliberately read-only and registers nvme0n1 with the existing device
manager only after the controller completes a read. A completion is not a
known-pattern integrity test. There is no IOMMU domain setup; use only an
isolated QEMU scratch image with identity DMA. No write, discard, MSI-X,
multi-controller discovery, teardown or recovery claim is made. DMA pages are
intentionally not reused following failure; bus mastering is disabled on fatal
command errors. Timeouts are bounded polling iterations, not calibrated time.

The xHCI fixes correct ERST size, event dequeue/cycle tracking, Link TRB encoding,
ERDP EHB placement, control-transfer setup/status flags, HID endpoint context
index and doorbell target. Bulk-only transport, USB block registration,
multi-device/event routing and transfer-ring wrap/recovery remain incomplete.

PID1 uses the top of its reserved kernel stack instead of the base. The complete
Supervisor/MTSS PID assignment, actual ring-3 execution, dispatcher spawn, and
root selection remain unverified. Do not interpret runnable as running.

Validation required: fresh full-boot image, QEMU scratch NVMe with known LBA
contents, USB keyboard and mass-storage enumeration; validate serial output and
real userspace syscalls. No QEMU or compiler run was performed for this patch.
