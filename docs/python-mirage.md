# Native CPython on GNU/Mirage

The initial port uses the pinned upstream CPython 3.12.10 source, built
with Mirage's freestanding C SDK and CRT for x86-64. It does not execute
a Linux interpreter, use Linux system calls or require a Linux chroot on
the target. CPython's source-generation steps require host CPython 3.12.
By default the build finds a usable installed interpreter or bootstraps
one from the same verified CPython source release. The generated host
interpreter is cached under `build/host-python-3.12.10` and is never
installed in the system or copied into QFS. A first bootstrap takes extra
time and requires the normal native C build tools, but does not require
a Python 3.12 distribution package, sudo, or a second source download.

## Build and install

```sh
make -j"$(nproc)" gnu-python
make python-port-check
```

The first build fetches the pinned source and verifies its configured
digest. Subsequent builds can use `GNU_OFFLINE=1` with the cached source.
To choose a particular existing interpreter, pass
`PYTHON_PORT_HOST=/absolute/path/to/python3.12`. Use
`PYTHON_PORT_HOST=bootstrap` to force selection of the cached or
source-built host interpreter even if an installed 3.12 is available.
The staged files are:

- `/usr/bin/python3`
- `/usr/bin/python-smoke.py`
- `/usr/lib/python312.zip`
- `/usr/lib/python3.12/lib-dynload/.mirage-static`
- `/usr/share/licenses/python/LICENSE`

The uncompressed standard-library ZIP avoids thousands of QFS inodes and
does not require zlib for startup. Static modules include math, JSON,
hashing, UTF-8 codecs and native POSIX file I/O. No additional copy of the
full source tree is installed.

The new kernel ABI includes clock_getres (281). A root-only update is
insufficient when running an older kernel; a userspace-only soft restart
does not update the kernel either.

To rebuild a whole bootable QFS USB image, identify the USB drive first.
**Flashing the whole image replaces the filesystem and its contents.**
Back up any previous QFS data and unmount all of the USB's partitions.
Replace /dev/sdX in the following commands with the verified whole USB disk,
never the machine's system drive.

```sh
lsblk -o NAME,SIZE,TRAN,MODEL,FSTYPE,MOUNTPOINTS
make -j"$(nproc)" usb-qfs-image GNU_FULL_PORTS="coreutils bash python" \
  USB_DISK_BYTES="$(sudo blockdev --getsize64 /dev/sdX)"
make qfsflash
sudo build/qfsflash --image build/mirage-usb.img --device /dev/sdX --fast --verify
```

Alternatively, use the offline QFS mount procedure in
[qfs-development-entry.md](qfs-development-entry.md) to copy the five
listed staged files from build/rootfs onto an existing QFS partition
(preserve the executable mode of python3). Check free inodes and space
first; the package is roughly 19 MiB and also needs its parent directories.
Unmount cleanly before replacing the kernel with the existing
`usb-qfs-esp` / `qfsflash --esp` workflow. This preserves the root volume.

## Test on the target

Boot the updated image. In Mirage Bash:

```sh
python3 --version
python3 -c 'import sys, math, json; print(sys.platform, math.sqrt(2), json.dumps([1,2,3]))'
python3 /usr/bin/python-smoke.py
python3
```

The smoke test checks the target OS identity, upstream version, arithmetic,
math, encoding, ZIP imports, hashing, entropy, monotonic resolution and
sleep, and a temporary QFS file including exclusive creation, buffered I/O,
seek, fsync and rename. It removes its own files. Expect `python-smoke: PASS`
only if all checks succeed. The optional QEMU cold-boot/USB acceptance
check is `make python-usb-qemu-check` after staging a whole image.

## Initial limits

This is the static base interpreter, not a complete Linux-compatible
Python distribution. Sockets, mmap, termios, shared extension loading,
pip/ensurepip, readline, advisory file locks and TLS are not enabled.
Do not assume all pure-Python standard-library imports work yet.
RDRAND-backed getentropy explicitly fails if unavailable or unsuccessful;
there is no weak entropy fallback. Native Python worker threads need the
existing experimental pthread opt-in and separate stress testing.
The ZIP includes target sysconfig data but is not a native extension
development SDK. CPython and all of its own build dependencies are
cross-built on the host, not yet self-hosted on Mirage.

Host-side ELF/module/archive validation and native kernel/libc builds
are separate from successful execution in QEMU or on bare metal.
