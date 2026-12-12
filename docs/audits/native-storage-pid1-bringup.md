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
index and doorbell target. The early BOT transport now configures two bulk
endpoints, issues CBW/data/CSW transactions with tag/residue validation and
SCSI READ CAPACITY(10)/READ(10), and publishes usb0 after a successful read.
Scope: one direct-attached high-speed USB2 SCSI-transparent BOT disk, LUN0,
512/4096-byte sectors, read-only; no UAS, hubs, hotplug, write, stall/reset
recovery or USB3 mass storage. The stack is polling-only. General multi-device
routing and EP0 wrap remain incomplete.

PID1 uses the top of its reserved kernel stack instead of the base. The boot
path reserves PID1 before supervisor allocation and installs the actual user
address-space root before scheduler admission. Actual ring-3 execution,
dispatcher spawn and root selection remain unverified. Do not interpret runnable as running.

Validation required: fresh full-boot image, QEMU scratch NVMe with known LBA
contents, USB keyboard and mass-storage enumeration; validate serial output and
real userspace syscalls. No QEMU or compiler run was performed for this patch.

Follow-up: x86_64 scheduler return preserves callee-saved registers and kernel GS across ring-3 traps; PID1 gets a narrow immutable boot-runtime dispatcher spawn path and is dispatched once before waiting on timer ticks. USB HID polling is connected to idle, reset waits for CNR, and endpoint interval/slot state are corrected. These code changes remain uncompiled and unbooted. The dispatcher still requires valid unit files on a functioning root filesystem; no end-to-end boot success is claimed.
