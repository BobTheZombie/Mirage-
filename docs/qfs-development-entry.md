# QFS development entry (Linux host and native Mirage)

Mirage's POSIX APIs are implemented over a **different syscall ABI** from
Linux. An x86-64 Mirage ELF binary is not a Linux program; Linux's ordinary
`chroot(8)` changes pathname lookup, not the active kernel or syscall ABI.
There are therefore three complementary mechanisms.

## Linux: mount the offline QFS volume

On Pop!_OS:

```sh
sudo apt install libfuse3-dev fuse3 pkg-config
make qfs-mount
sudo mkdir -p /mnt/mirage
sudo build/qfs-mount build/qfs-usb-root.img /mnt/mirage
```

The mount runs in the foreground, read-only by default. Use another terminal
to inspect files. For an offline writable **QFS partition or raw QFS image**
(not the full GPT disk), use:

```sh
lsblk -o NAME,SIZE,TRAN,MODEL,FSTYPE,MOUNTPOINTS
# Replace /dev/sdX2 ONLY after identifying the Mirage USB QFS partition.
sudo build/qfs-mount --rw /dev/sdX2 /mnt/mirage
# Another terminal:
sudo ls /mnt/mirage
sudo mkdir /mnt/mirage/src
sudo umount /mnt/mirage
```

Do not mount a drive currently used by a Mirage guest, a host mount, or
qfsflash/qfsprogs. The helper requires 512-byte logical sectors for block
devices, uses an exclusive block open and advisory lock, and validates the
QFS metadata using the same core implementation as Mirage. Regular
images require external coordination with other tools because not every
tool takes its advisory lock. Use a backup before experimental writes.
Unmount cleanly before disconnecting any USB drive or starting a VM.

For a full GPT file you can expose its second partition with
`sudo losetup --find --show --partscan build/mirage-usb.img`, then use
the returned loop device's `p2` partition. Unmount before detaching the
loop device with `sudo losetup -d /dev/loopN`.

The mounted filesystem supports ordinary filesystem operations using the
same QFS methods, including regular file I/O, directories, rename and
links, permissions, timestamps, and statfs. It is intentionally mounted
without Linux execution, device interpretation or setuid support.
Read/write mounting requires root, and no `allow_other` option is
accepted. Symlinks are interpreted by Linux on the host (including
absolute targets), so treat an untrusted image as untrusted data.
QFS's current UTF-8 name (32 bytes) and full-path (128 bytes) limits
still apply; unsupported operations return errors rather than succeeding
without effect.

## Linux: enter the actual Mirage kernel

```sh
sudo apt install qemu-system-x86 ovmf
make qfs-enter
# For KVM acceleration and durable changes to the regular image:
make qfs-enter QFS_ENTER_ARGS="--accel kvm --write --cpus 6 --memory 4096"
```

Uses the existing `build/mirage-usb.img` (override `USB_IMAGE`).
No rebuild is implied. QEMU runs the actual Mirage kernel and uses
an emulated xHCI USB disk, not Linux chroot. Default is a disposable
overlay, no network, TCG and a serial terminal; Ctrl+A then X exits.
`--write` persists changes; run `sync` in Mirage before quitting.
This command deliberately rejects physical block devices and raw root
partition images. Never run while the source image is mounted.
If your OVMF package uses other firmware paths, supply
`--ovmf-code ... --ovmf-vars ...`.

## Native Mirage: alternate root

The new ABI `Chroot` syscall (280) is QFS-only, requires effective
UID 0, and sets the process's root and cwd together. Absolute paths,
relative paths, directory descriptors, `getcwd`, fork/spawn/exec
follow the process root. An outside directory descriptor is rejected;
a root path that no longer identifies the recorded directory fails
instead of following a replacement. This is for trusted development,
**not** container/security isolation: existing descriptors, capabilities,
scheduler and other global kernel resources are not namespaced;
inodes can be reused; root and cwd are pathname snapshots, not
rename-stable handles. Virtual /proc and /dev are not remounted in
alternate roots. The new launcher closes inherited descriptors above 2.

After building and staging the new kernel and userspace, try:

```sh
mirage-chroot / /usr/bin/uname -a
mkdir -p /buildroot/usr/bin
cp /usr/bin/bash /buildroot/usr/bin/bash
cp /usr/bin/uname /buildroot/usr/bin/uname
mirage-chroot /buildroot /usr/bin/bash --noprofile --norc
pwd
cd ../../..
pwd
/usr/bin/uname -a
exit
```

Stage the needed native GCC/compiler tools, headers, shell, source and
utilities into the alternate root before attempting a native build.
GNU make and package-specific syscall/long-path compatibility remain
separate prerequisites. The chroot implementation does not enlarge
old fixed inode table images or migrate them in-place.

An EFI-only update is not enough to install the new `mirage-chroot`
executable: rebuild the root image or copy the freshly built binary
offline into `/usr/bin` using the host mount utility, and update the
kernel too.

## Verification

```sh
RUST_MIN_STACK=16777216 cargo test --lib chroot
RUST_MIN_STACK=16777216 cargo test --features qfs-std --lib host_mount_roundtrip
python3 -m unittest discover -s tools/tests -p test_qfs_enter.py
```

These tests cover native path/descriptor confinement, inherited roots,
stale root rejection, host QFS callback persistence and read-only
mount policy, and QEMU command construction. Full FUSE mount/unmount,
real QEMU interactive boot, and physical USB acceptance must still
be tested on a Linux machine with libfuse3 headers, /dev/fuse and QEMU.
