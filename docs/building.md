# Building GNU/Mirage from main

The default branch, `main`, is the integration baseline for the development-priorities work. This is a development OS, not a production release. A source sync is not proof of a successful hardware or QEMU boot.

## Host setup

On Debian/Ubuntu-like Linux:

```sh
sudo apt-get install build-essential git curl ca-certificates xz-utils \
  python3 xorriso qemu-system-x86 ovmf e2fsprogs binutils bison flex texinfo
rustup component add rust-src
```

Install Rust through rustup first if it is not already available. Keep Cargo and rustc from the same toolchain. Full upstream GNU ports can need additional host build tools; inspect the first configure/build error.

For a fresh checkout:

```sh
git clone --branch main https://github.com/BobTheZombie/Mirage-.git Mirage
cd Mirage
```

For an existing checkout (commit or stash local work first):

```sh
git fetch origin
git switch main
git pull --ff-only origin main
git status --short --branch
```

## Build targets and artifacts

| Component | Source target / build command | Output |
| --- | --- | --- |
| Freestanding kernel | `targets/x86_64-mirage.json` / `make kernel` | `target/x86_64-mirage/release/mirage-kernel` |
| Ring-3 Rust userspace | `targets/x86_64-mirage-user.json` / `make userspace-spider-rs` | `target/x86_64-mirage-user/release/` |
| Native C/GNU SDK | `make gnu-sysroot-check` | `build/sysroot`, `build/libmirage` |
| Boot ISO | `make image` | `build/mirage.iso` |
| Writable native root | `make qfs-root-image GNU_FULL_PORTS="coreutils bash"` | `build/qfs-root.img` |

Both Rust target specs use LLVM `x86_64-unknown-none`, static relocation and no red zone. The kernel uses the kernel code model and `linker/x86_64.ld`; userspace uses the small code model and `linker/x86_64-user.ld`. Do not substitute Linux executables or use the kernel linker script for userspace. `make target-json` generates compiler-compatible specs under `build/targets/`.

Use Make for cross-target builds. The userspace recipes set `CARGO_ENCODED_RUSTFLAGS` to prevent duplicate linker arguments inherited from parent Cargo configuration. Kernel recipes retain their original Cargo target configuration; host tools are unaffected.

## First boot: native QFS and GNU Bash

Stop any running VM first. **This target replaces the existing QFS root disk.** Copy important guest data or back up the image before running it.

```sh
MIRAGE_QEMU_DEBUG_ARGS="-boot order=d" \
make qemu-smp-qfs-bash SMP_CPUS=6
```

This selects the upstream Coreutils and Bash ports, creates and checks a new writable QFS image, builds the full-boot SMP kernel with native NVMe root selection and starts QEMU. The boot ISO contains an Ext4 recovery module and immutable Spider runtime; the explicit QFS kernel feature mounts the NVMe QFS disk as the normal root instead of silently falling back to Ext4.

The explicit boot order prioritizes the ISO over the NVMe data disk. It is a diagnostic precaution for BIOS boots, not evidence that the current boot issue has been resolved. Upstream port build failures are fatal; no host binaries should be substituted.

## Experimental MTSS / QFS profile

Use the baseline above first. To reproduce the six-vCPU experimental profile on a fresh QFS disk:

```sh
MIRAGE_QEMU_DEBUG_ARGS="-boot order=d" \
make qemu-smp-qfs-bash \
  SMP_CPUS=6 \
  SMP_CLOCK=1 \
  SMP_SYSRET=1 \
  SMP_PMU=1 \
  SMP_LOCAL_WINDOW=1 \
  SMP_NUMA=1 \
  QFS_LARGE_STAGING=1 \
  QFS_ASYNC_WRITEBACK=1 \
  NVME_MSIX=1 \
  NVME_DEEP_QUEUES=1
```

These are opt-in experimental features, not a validated production profile. For the broader next-generation KVM profile, after creating a QFS image with Bash and Coreutils:

```sh
MIRAGE_QEMU_DEBUG_ARGS="-boot order=d" \
make qemu-smp-qfs-mtss-next SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"
```

The latter inherits the hardware KVM, AVX/XSAVE capability gate, kernel-worker, QFS writeback/performance and NVMe options from the lower-level targets. It requires accessible /dev/kvm and preserves the disk. See [MTSS hardware](kernel/mtss-hardware.md).

## Rebuild without replacing guest data

```sh
MIRAGE_QEMU_DEBUG_ARGS="-boot order=d" \
make qemu-smp-qfs-reuse SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"
```

Pass the same experimental flags as the previous run if you want the same profile. This rebuilds the ISO/kernel but does not repopulate the existing QFS disk with newly built userspace. Updating the root disk requires an explicit offline install or a new image. Never modify a mounted guest image from the host.

## Verification and troubleshooting

Run the following independently to isolate failures:

```sh
make userspace-spider-rs
make gnu-sysroot-check
make smoke-x86_64-boot
make posix-host-check
make qfs-perf-check
make qfs-mtss-check
make kernel-restart-check
```

These commands build or run host-side checks; their success is not a guest boot test. Inspect the staged kernel using `tools/verify-seed-rs-elf.sh` after an ISO build. Inspect BIOS/UEFI boot entries with:

```sh
xorriso -indev build/mirage.iso -report_el_torito plain
```

If SeaBIOS stops at "Booting from Hard Disk..." without a Mirage serial marker, close that QEMU instance and try the existing ISO and disk without rebuilding:

```sh
MIRAGE_REUSE_IMAGE=1 \
MIRAGE_QEMU_EXTRA_ARGS="-smp 6 -drive file=build/qfs-root.img,if=none,id=qfsroot,format=raw -device nvme,drive=qfsroot,serial=mirage-qfs-root" \
tools/run-qemu.sh -boot order=d
```

This tests boot-device selection without modifying the disk image from the host. If still stuck, test the ISO alone (`MIRAGE_REUSE_IMAGE=1 tools/run-qemu.sh -boot order=d`); a QFS-enabled kernel is expected to reject a missing QFS disk after entering the kernel. Capture the serial log and distinguish firmware, Limine, kernel entry, native root mount and PID 1 failures. See [QEMU guide](qemu.md).

At the guest Bash prompt, run `uname -a`, `cat /etc/mtab`, `cat /proc/mtss`, `/usr/bin/posix-process`, and `/usr/bin/mtss-bench`. Check return codes and actual preemption/storage diagnostics. The reported terminal `tcsetattr` assertion and the latest BIOS boot stall remain open runtime validation items; do not treat a successful ISO content check as end-to-end acceptance.

See also [GNU userspace](gnu-userspace-expansion.md), [QFS](fs/qfs.md), [job control](posix-job-control.md) and [runtime restart](boot/runtime-restart.md).
