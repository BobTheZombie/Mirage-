# Native QFS bring-up

QFS is the writable native filesystem; the driver recognizes formats v2, v3, v4 (POSIX timestamps), and v5 (expandable inode groups). Ext4 remains the read-only ISO
recovery filesystem. QFS consumes Mirage block devices rather than Linux
filesystem APIs. Legacy v2 images have a two-record persistent table and
must be exported/reformatted, not relabelled as v3.

## Build and boot

On the development host:

```sh
cargo test --features qfs-std --lib qfs
make qemu-smp-qfs-bash SMP_CPUS=6
```

This stages GNU userspace, creates a fresh QFS image, imports the staging
tree through the QFS driver, checks it, and attaches it as NVMe. The explicit
`qfs-root-nvme` kernel feature mounts only `nvme0n1` as writable QFS before
considering ISO modules. A missing or invalid QFS disk is a boot failure,
not a silent Ext4 fallback. Preserve the disk across subsequent runs with
`make qemu-smp-qfs-reuse GNU_FULL_PORTS="coreutils bash"`. Reuse does not repopulate the disk. Existing v4 disks remain readable and writable with their original fixed inode capacity; use the offline copy upgrade below to enable v5 growth.
The ordinary `qemu-smp-next` target still uses the Ext4 recovery module.
**Do not use the QFS root feature with a physical disk containing unrelated data.**

## Disk format

The initializer writes QFS version 5. The initial metadata layout uses 256 inode/dentry records, 160 journal slots,
512-byte sectors, 4 KiB pages and 64 pages per book. Book zero is reserved
for metadata/journal; page zero of every later book is reserved for its
header/index. One contiguous run in the logical data-page space can cross
book boundaries, skipping reserved pages. Free space is derived from live
extents (hard-link aliases count once); the superblock free count is updated
with metadata. Existing v3 small-table images are recognized separately.

Regular files support native create/exclusive/append/truncate, sparse gaps
materialized as zeros, growing/relocated extents, inode-based hard-link
updates, and orphan lifetime until the final open description closes.
Metadata commits are journaled and checkpointed; data writes precede
metadata publication. In-place data overwrites are not atomic.
Read-only mounts refuse a pending committed v3 journal rather than writing.

## Limits and validation

This is bounded bring-up, not a production filesystem. Version 5 grows its inode table in journaled groups of 64 records, allocating metadata from the tail of the volume as needed, with a 16 MiB metadata budget. The older formats retain their fixed ceiling. The v5 table is not an unbounded, demand-paged metadata tree. A single file's extent has at
most 65,535 pages, and allocation can fail because a contiguous run is
unavailable. No online resize, multi-extent fragmentation handling, full
fsck repair, complete symlink traversal, sticky bit, or general mount
namespace is implemented. Host import rejects unsupported paths and
special files; the VFS still limits components to 32 bytes and paths to
128 bytes. The importer does not preserve host ownership or hard-link
identity. Use a disposable QEMU disk; validate host tests and remount
behavior before using real data.

The NVMe root build enables bounded NVM Write and Flush commands through the
existing pinned DMA bounce buffer and serialized I/O queue. Other NVMe builds
remain read-only. SATA/AHCI writes are still disabled. The opt-in USB root target below adds a separate, bounded USB mass-storage partition; it does not enable arbitrary writes to internal disks.

## Offline v4 to v5 upgrade

Stop the guest first. Keep the original image; the upgrade command creates a
separate copy, checks it and changes the format on the copy only.

```sh
cargo run --features qfs-std --bin qfsprogs -- upgrade-copy build/qfs-root.img build/qfs-root-v5.img
cargo run --features qfs-std --bin qfsprogs -- fsck build/qfs-root-v5.img
```

Use the actual QFS image path for your build. Test the upgraded copy before
replacing an active root; never upgrade a mounted image. The v5 driver and
host tools must be used together.

## Bootable QFS USB (experimental, UEFI)

The QEMU QFS ISO is not itself the root disk: the VM attaches a separate
NVMe QFS volume. For real hardware, build a complete disk image with a GPT,
FAT32 EFI system partition, and dedicated writable QFS root partition.
The experimental `qfs-root-usb` kernel selects only `usb0p2` and does not
fall back to an internal NVMe disk if mounting fails.

On a Linux build host, install the normal Mirage build dependencies plus
`dosfstools`, `mtools` and `xorriso`. Identify a disposable USB stick (8 GB
or larger for the default root size); unmount all of its partitions.

```sh
lsblk -o NAME,SIZE,MODEL,TRAN,RM,MOUNTPOINTS
# Substitute the whole USB disk, not a partition or system disk.
USB=/dev/sdX
make usb-qfs-image GNU_FULL_PORTS="coreutils bash" USB_DISK_BYTES="$(sudo blockdev --getsize64 "$USB")"
make qfsflash
sudo build/qfsflash --image build/mirage-usb.img --device "$USB" --fast --verify
```

The last command **replaces the chosen USB stick's existing partitions**
only after validating the image, disk geometry, removable USB identity, and
an exact-path confirmation. Fast mode processes both GPT copies and the
complete EFI and QFS partitions, including zero-filled sectors inside them.
It skips writes to matching blocks, flushes the device, and compares every
byte of the selected regions. Unpartitioned space is not erased or verified;
omit `--fast` to write and verify the entire disk byte-for-byte (not a
hardware secure erase). Do not flash the intermediate
`mirage-usb-boot.iso`. Boot the stick in UEFI mode.

### Rapid kernel-only hardware testing

After a successful initial USB installation, keep the QFS root on the stick.
If only the kernel, bootloader or boot runtime changed, rebuild the existing
256 MiB boot partition and flash it independently:

```sh
make usb-qfs-esp GNU_FULL_PORTS="coreutils bash"
make qfsflash
sudo build/qfsflash --esp build/usb-esp.img --device "$USB" --verify
```

This requires the original local `build/qfs-usb-root.img` for the normal
build validation, but does not regenerate or write it to the USB. The
writer verifies the existing Mirage GPT, QFS superblock and ESP size before
touching the drive, preserves GPT and every QFS byte, skips unchanged EFI
blocks, and independently verifies the entire EFI partition after flushing.
Do not use this path when the userspace/QFS root contents or format need to
change; use a new complete image instead. Unmount both partitions first.
Physical USB throughput depends on the stick; fast-mode tests use disposable
regular files, not a real USB drive.
Use a directly attached USB 2.0 full/high-speed or USB 3.x SuperSpeed
BOT (bulk-only transport) mass-storage device with 512-byte logical sectors.
The early root discovery scans PCI xHCI controllers AMD-first, powers their
root ports, parses Supported Protocol capabilities (including custom speed IDs
and slot types), and enumerates each connected root port. SuperSpeed supports
1024-byte bulk packets with validated endpoint companion burst sizes.
Every candidate BOT disk is inspected read-only, including the protective MBR,
both GPT header CRCs, both complete entry tables, the EFI partition and the
QFS superblock. Exactly one valid Mirage root must be found across the scanned
controllers. The selected controller is restarted and the same disk and
partition GUIDs and geometry are revalidated before its QFS partition is
published. Every enumeration resets the connected USB device to its default
address, even if its SuperSpeed port is already enabled after controller
restart. The driver clears old reset-change bits and waits for fresh PRC,
PR clear, connected/enabled U0 (and WRC for a warm reset), then waits a
bounded recovery interval. One additional re-enumeration attempt is allowed
for transient address/link failures; a changed disk identity is rejected.
Disconnect other Mirage root sticks before booting.

USB sticks differ in their SCSI cache commands. The root driver probes
SYNCHRONIZE CACHE(10), requests sense after a valid SCSI command rejection,
tries SYNCHRONIZE CACHE(16) for unsupported commands, and checks current
MODE SENSE(6/10) caching pages. It uses a successful sync command, explicitly
reported write-through (WCE=0), or advertised FUA on every write. Flush
and write completions have longer bounded polling deadlines. It does not
assume an unsupported flush means the cache is disabled. During read-only
capability probes, a matching bulk-IN STALL is handled with Reset Endpoint,
ClearFeature(ENDPOINT_HALT) and Set TR Dequeue Pointer, followed by the CSW
(one retry if the CSW itself stalls). CSW tag, signature, status and residue
still have to validate; probe padding is accepted only when all declared
relevant bytes really arrived. No write or runtime flush is retried this way.
If a probe causes an unrecoverable transport error, the controller is safely
stopped and the same root
identity is revalidated before trying the next capability. If no durable
write policy can be verified, QFS is mounted read-only on clean media;
a dirty journal still requires writable recovery. A failed runtime flush
disables the disk rather than changing the write policy after writes.

This remains an early, polling transport: directly connected devices only,
up to 32 root ports and slots per controller, SCSI LUN 0, 512-byte sectors
and READ/WRITE(10) capacity below 2 TiB. USB hubs, UAS-only devices, hotplug,
and programming non-identity IOMMU DMA mappings are not yet supported.
The USB-root profile activates directly attached boot-protocol keyboards on
the selected storage controller only after root identity and cache negotiation.
A single shared event consumer routes port changes, HID interrupt completions
and synchronous BOT transfer completions by slot and endpoint. A failed optional
keyboard endpoint does not disable the root disk. Plug the keyboard in before
boot; hubs, hotplug, composite BOT/HID storage, separate-controller USB keyboard
support and non-boot report protocols are not yet supported. PS/2 initialization
runs after xHCI firmware handoff, uses the read-back translation mode and drains
raw bytes without stopping on prefixes or bad bytes. The serial fallback
probes COM1's scratch register and filters floating/error line status so a
machine without a UART cannot flood terminal input with phantom bytes. A
real serial console remains available.

The early framebuffer uses a bounded optional RAM shadow and last-presented
pixel buffer (up to 4K, approximately 16 MiB total at 1080p). Glyphs use packed
32-bit pixels, scrolling moves RAM rather than reading VRAM, and the boot
milestone display and each terminal write are presented as batches with
unchanged pixels skipped. Allocation failure falls back to direct aligned
pixel access; no PAT/MTRR changes are required. Secure Boot
may need to be disabled for unsigned development builds. The transport is
compiled and host-tested, but real-hardware USB 2/3 boot and durability still
require validation.

These fixes address the Dell/AMD boot report where the QFS superblock was
validated, both sync commands were unsupported, MODE SENSE(6) failed and
the next controller initialization failed at Address Device. The log did
not reveal the exact BOT completion code. References: [Intel xHCI
specification](https://www.intel.com/content/dam/www/public/us/en/documents/technical-specifications/extensible-host-controler-interface-usb-xhci.pdf)
§4.19.5/4.19.5.1 (port reset) and §4.10.2 (halt recovery);
[USB MSC BOT 1.0](https://www.usb.org/sites/default/files/usbmassbulk_10.pdf)
§6.7.1–6.7.2 (data/CSW stalls and residue). No claim of physical hardware
acceptance until a fresh Dell test.

The boot diagnostics distinguish enumeration ([usb scan]), BOT endpoint
setup and SCSI readiness/capacity/read ([usb bot 01]–06), GPT/QFS
signature and cache durability negotiation ([usb qfs 01]–04 and
[usb cache]), and actual
native root mount ([usb qfs 05]–06). No fallback to an internal disk
is allowed. If boot fails, capture the last such line and the error.

```sh
make usb-qfs-check
cargo test --features qfs-std,qfs-root-usb --lib qfs
```

### USB-root QEMU regression (before flashing hardware)

On a Linux host with Python 3.11+, QEMU and OVMF, build a regular GPT image
without specifying a physical device or its capacity. Use a separate checkout
if you want to preserve an existing local root image.

```sh
make usb-qfs-image GNU_FULL_PORTS="coreutils bash" USB_ROOT_SECTORS=1049089
make usb-qfs-qemu-check
# Also test discovery past a non-Mirage disk on a separate xHCI controller:
make usb-qfs-qemu-check USB_QEMU_CHECK_ARGS="--profile multi"
```

The check uses separate sparse regular-file copies of the existing image, not
the NVMe QEMU profile. It tests USB2 high-speed (512-byte bulk packets) and
USB3 SuperSpeed (1024-byte bulk packets), with no internal disk. Each run
requires USB storage online, writable `usb0p2`, native Bash, successful
`sync`, and identical file SHA-256 after a cold VM reboot, followed by offline
QFS fsck. The multi-controller profile puts a non-Mirage BOT disk on the
first controller and the root disk on the second; it verifies the decoy is
rejected and unmodified. The original image is not opened writable by QEMU.
Serial and fsck logs remain under `build/usb-qemu-check/`.

Validation on 2026-12-27 (QEMU 10.0.13, OVMF, TCG, 2 vCPUs): USB2,
USB3 and the two-controller decoy profile passed all six cold boots,
matching synced-file hashes and clean offline fsck. The current cache
negotiation selected SYNCHRONIZE CACHE(10) for the virtual disk. These
results are for the tested virtual transport, not physical AMD hardware.

Override distro-specific OVMF paths with
`USB_QEMU_CHECK_ARGS="--ovmf-code /path/to/OVMF_CODE.fd --ovmf-vars /path/to/OVMF_VARS.fd"`;
use matching firmware files. Virtual USB tests do not prove Dell/AMD hardware
compatibility or throughput. The bootable EFI-only update remains the faster
physical test path after an initial installation.

## Fork and memory regression checks

The scheduler retains its bounded process/address-space tables. A full table
now reports EAGAIN rather than ENOMEM; failed process admission rolls back
address-space roots, inherited descriptors, and scheduler records. The
kernel heap reuses page-alignment padding and coalesces freed runs. This
does not yet implement copy-on-write fork or an unbounded process table.

In Mirage, use shell builtins rather than spawning a `seq` subprocess per
worker when reproducing the stress case:

```bash
for ((cpu=0; cpu<6; cpu++)); do
    ( for ((i=0; i<100; i++)); do accel-smoke || exit 1; done ) &
    jobs[$cpu]=$!
done
failed=0
for pid in "${jobs[@]}"; do wait "$pid" || failed=1; done
echo "stress result: $failed"
cat /proc/mtss
cat /proc/qfs
df -i
```

## MTSS-serviced writeback (opt-in)

`make qfs-mtss-check` runs the portable MTSS queue tests and QFS host
tests with writeback enabled. Shut down the existing guest cleanly, then
boot its existing disposable QFS root with:

```sh
make qemu-smp-qfs-mtss
# Optional detailed syscall and writeback service trace:
make qemu-smp-qfs-mtss QFS_VERBOSE_TRACE=1
```

The QFS writeback feature uses `mirage_mtss::deferred_work::DeferredWorkQueue`
to admit up to four copied 4 KiB overwrite requests (16 KiB total payload).
Only existing linked regular-file extents qualify. Adjacent tail requests
for the same inode coalesce; independent and overlapping requests retain
FIFO order. Full-queue admission synchronously retires the oldest request.
The oldest request becomes due after 100 ms, when the queue is full, or
when its payload fills. Existing MTSS safe-point hooks retire at most one
due item per invocation, outside active AP execution and interrupt context.
Reads, close, namespace/extent changes and sync barriers drain all accepted
work in order. Failed writes stay queued with a sticky error; a durability
barrier never reports success after that failure. A write accepted into
the volatile queue is not necessarily durable until a successful sync.

This is the first MTSS/QFS integration phase, not parallel filesystem
execution: the BSP still owns syscall completion and journal transactions,
and the block transport is polled. The volume operation lock protects
ordering and inode lifetime. AP workers, interrupt-driven completions,
scheduler-blocked I/O waiters, and finer-grained inode/allocator locking
remain separate future milestones. There is no QFS disk-format change.

## MTSS AP storage workers and MSI-X (experimental)

Keep a backup of the disposable QFS image before hardware testing.
`make qfs-mtss-check` runs host checks for the deferred queue, QFS
ordering and inode gates, storage wait admission/cancellation, and NVMe
geometry/MSI-X table bounds. It does not exercise hardware interrupts.

```sh
# Build the updated guest smoke and a fresh disposable image:
make qemu-smp-qfs-binutils QFS_MTSS_WORKERS=1
# Reuse that image (after shutting down the guest):
make qemu-smp-qfs-workers
# Then enable MSI-X and multi-queue:
make qemu-smp-qfs-workers-irq
```

The first target recreates the root disk; the latter two preserve it.
The original qemu-smp-qfs-mtss target still enables only deferred writeback.

The qfs-mtss-workers feature adds separate scoped AP kernel-work
mailboxes to the existing MTSS executor loop. The BSP admits only idle,
online APs and joins every published job before resuming syscall/VM
mutation. A dedicated work role is not an independently preemptible
kernel TCB. Two disjoint 4 KiB extent transfers can execute on AP cores
with kernel-owned bounce buffers, subject to explicit SMP-safe device
admission. APs never dereference user pointers. Read/write inode lock
stripes use stable inode identity so hard-link aliases share the gate.
The volume gate continues to serialize namespace, allocation, and journal
updates; AP writes join before data flush and metadata publication.
Fallback to the ordinary path is mandatory if fewer than two APs are
available, the transfer is too small, or the device is not admitted.

A bounded nonempty positional read (at most 64 KiB) may put its calling
TCB into MTSS Blocked state during a user batch completion. At the joined
boundary the BSP validates the saved descriptor generation, address-space
identity and user pages, performs the read and publishes the result before
waking the TCB. Unmasked signals cancel pending reads with EINTR. Shared
cursor reads and write syscalls remain synchronously ordered. These
waiters do not yet overlap arbitrary user execution with an outstanding
DMA request.

The optional nvme-msix feature validates the PCI MSI-X capability and
table BAR extent, routes vector 0xe4 to an online xAPIC AP, enables CQ
interrupts, and uses a lock-free interrupt epoch. The controller owner
still validates CQ phase, SQID, CID and status, and retains pinned DMA
ownership through completion. Bounded CQ polling remains the fallback
for unsupported hardware, lost notifications and timeouts. x2APIC and
interrupt remapping are not enabled by this path. The controller's
existing global lock still serializes independent driver calls; the
multi-queue transport can issue multiple commands within a group.

Guest checks: run stdio-buffer-smoke and look for its positional-read
success line. Look for the one-shot QFS-MTSS storage wait completion,
joined kernel storage workers, and NVMe-MTSS MSI-X completion notification.
Routine storage requests and syscall entry/exit do not print by default.
QFS_SMP_TRACE=1 is retained for compatibility; use QFS_VERBOSE_TRACE=1
only for detailed per-operation debugging. Faults and sticky writeback
errors remain visible regardless of tracing.
A configured MSI-X mode without a positive interrupt epoch is not
evidence of delivered interrupts. No disk-format changes are made.

## QFS performance mode (experimental)

```sh
make qfs-perf-check
# Shut down the guest and back up the existing QFS disk first.
make qemu-smp-qfs-perf
# Only if debugging individual operations:
make qemu-smp-qfs-perf QFS_VERBOSE_TRACE=1
```

The new target preserves the existing image and enables qfs-performance,
nvme-parallel-io, NVMe multi-queue and MSI-X with MTSS workers. Test the
feature combinations independently with QFS_PERFORMANCE=1 or
NVME_PARALLEL_IO=1 on the existing qemu-smp-qfs-workers-irq target.

The per-volume clean page cache has 16 physical-sector-tagged 4 KiB
pages (64 KiB), sector-level validity, direct-map collision eviction and
write-through updates. It caches only V3/V4 file extents, not journal
metadata or legacy inline data. Reads use cached ranges when completely
present; partial-sector misses populate the cache. Extent growth or
relocation, journal replay and refresh invalidate cached pages; writes
invalidate affected sectors before I/O and populate only successful data.
Exclusive ownership of the mounted disk is required; external raw writes
are not cache-coherent.

A bounded 64 KiB buffer admits contiguous EOF writes of 8–64 KiB to a
single linked regular file. Allocation feasibility is checked against
the committed inode map before admission. The older FIFO is drained
before staging; other writes, reads, namespace operations, close and
sync retain ordering. The buffer drains on capacity, 100 ms age or an
ordering barrier. Sequential chunks share one ordered-data transaction
instead of committing individually. Data and extent metadata remain
volatile until a successful barrier; failed writeback is sticky and
retains the staged data. Small or nonsequential writes use the previous
path. Journal descriptor/payload pairs use one transfer; checkpoint
clears commit descriptors and flushes before bulk clearing other
records. Disk format and crash-replay protocol are unchanged.

NVMe runtime queues are published only after successful initialization.
Each negotiated queue owns its SQ, CQ, CID and pinned DMA page behind
an independent lock. Callers claim available lanes without waiting
while holding other lanes, submit commands before joining, and scan
all claimed CQs for phase/identity/status-validated completions.
Completions can retire out of submission order. A namespace flush
excludes new transfers and waits for admitted transfers to finish.
Fatal errors reject new work, wait for all lane owners to leave, and
quiesce the controller without reusing DMA pages. MSI-X remains a
notification hint with bounded CQ polling fallback.

This is asynchronous submission and independently progressing hardware
queues, not an asynchronous POSIX block API: the current caller still
joins its DMA requests before returning. The IRQ handler does not
retire CQs, and MTSS does not yet schedule unrelated userspace work
while a storage request is outstanding. QFS allocation and metadata
commit remain serialized under the volume gate. No performance target
is guaranteed until guest testing.

Host tests cover cache validity/eviction, repeated reads without block
I/O, write coherence, single-transaction sequential batching, sticky
writeback failure, remount persistence and CQ decoding. For guest
benchmarking, run each command individually to avoid terminal input
concatenation:

```sh
dd if=/dev/zero of=/tmp/qfs-perf-test bs=16384 count=64 conv=fsync
dd if=/tmp/qfs-perf-test of=/dev/null bs=16384
sha256sum /tmp/qfs-perf-test
```

A 1 MiB zero-filled file should hash to
30e14955ebf1352266dc2ff8067e68104607e750abb6b77b41e203f1e9d6e14e.
Compare elapsed time against the baseline using the same guest and
block size, including sync. Use a disposable disk for early testing.
