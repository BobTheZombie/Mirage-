# GNU/Mirage

GNU/Mirage is a freestanding, Rust-based 64-bit operating system project with native GNU userspace, a mechanism/policy-separated kernel, MTSS scheduling and the QFS filesystem. The project targets x86-64 and boots through Limine on BIOS/UEFI systems.

**Build from `main`.** Main uses the boot-confirmed `bringup/native-storage-pid1` source baseline at `3ef17a585ce0535643faa5f10dd457ec00a6a6ad`. Subsequent experimental development remains separate. This is an actively developed system, not a production-ready distribution.

## Architecture

| Layer | Responsibility |
| --- | --- |
| seed-rs | Early entry, BSS initialization, Limine handoff and BootInfo |
| Kernel core | Memory, paging, interrupts, syscall mechanisms, devices and VFS |
| Mirage-dispatch-rs | Kernel component registration, dependencies and startup |
| Supervisor / subkernel | Policy, recovery, isolation, capabilities and authorization |
| MTSS | Task/thread lifecycle, process execution, IPC and scheduling; opt-in per-CPU hardware execution |
| QFS | Writable native indexed-object filesystem; Ext4 is the read-only recovery path for the ISO |
| RuntimeVfs | Immutable memory-resident `/spider-rt` runtime |
| Spider-rs | Ring-3 PID 1 and userspace service management |
| libmirage / GNU ports | Native C/POSIX ABI, Coreutils and Bash cross-builds |

```text
Limine -> seed-rs -> kernel core -> Mirage-dispatch-rs
       -> Supervisor -> RuntimeVfs -> userspace ELF loader
       -> MTSS PID 1 -> Spider-rs -> dispatcher -> console / GNU Bash
```

QFS on NVMe is selected explicitly by the native-root QEMU profile. The recovery ISO and its immutable runtime are distinct from the writable normal root. See [architecture ownership](docs/architecture.md) and [boot flow](docs/boot-flow.md).

## Current development scope

- Native x86-64 ELF boot and ring-3 process execution, static Rust and C userspace targets.
- MTSS hardware timer preemption, CPU-local execution queues, affinity and selected local syscall returns. The BSP owns shared kernel mutations and joins execution batches before unsafe shared operations.
- Native QFS with bounded metadata tables, journaled metadata, caching and experimental asynchronous writeback; NVMe multiqueue/MSI-X and deep queues. Supports QFS formats v2–v5; new roots use expandable v5 inode groups. See [QFS USB and migration instructions](docs/fs/qfs.md).
- POSIX-oriented process, signal, terminal, descriptor and pthread functionality, with ongoing runtime conformance testing.
- Verified-source GNU package fetching, a native C SDK, full upstream Coreutils and Bash build targets, and experimental additional ports/toolchain staging, including the static CPython 3.12.10 cross-build (runtime acceptance pending).
- Experimental same-image runtime restart: preserves initialized hardware and mounted QFS, but restarts userspace. It does not load a replacement kernel.

Feature availability does not imply complete POSIX compliance, full device support or successful boot of every profile. Python, broader GNU tooling and hardware support remain development work. See subsystem documents for limits and acceptance tests.

## Quick start on Linux

```sh
cd "$HOME"
git clone --branch main https://github.com/BobTheZombie/Mirage-.git Mirage-main
cd Mirage-main
rustup component add rust-src
```

Install build tools (Debian/Ubuntu example):

```sh
sudo apt-get install build-essential git curl ca-certificates xz-utils \
  python3 xorriso qemu-system-x86 ovmf e2fsprogs binutils bison flex texinfo
```

For an existing checkout, commit or stash local work, then `git fetch origin`, `git switch main` and `git pull --ff-only origin main`.

**Full GNU/Mirage with Bash on native QFS** (creates a fresh root disk):

```sh
make qemu-smp-qfs-bash SMP_CPUS=6
```

To preserve an existing root disk while rebuilding the kernel/ISO:

```sh
make qemu-smp-qfs-reuse SMP_CPUS=6 GNU_FULL_PORTS="coreutils bash"
```

The reuse target does not install updated binaries onto the existing QFS disk. Back up guest data before recreating a root image. Use a clean checkout outside any parent Mirage repository to avoid inherited Cargo flags.

For the experimental SMP, NUMA, SYSRET, PMU, QFS writeback and NVMe queue profiles, see the [main-branch build guide](docs/building.md).

## Build targets

| Command | Purpose |
| --- | --- |
| `make target-json` | Generate both compiler-compatible target specs |
| `make kernel` | Freestanding kernel ELF |
| `make userspace-spider-rs` | Native Rust userspace ELFs and validation |
| `make gnu-sysroot-check` | Native C SDK and ELF checks |
| `make image` / `make qemu` | Build ISO / build and launch standard QEMU configuration |
| `make qemu-smp-qfs-bash` | Fresh QFS disk with upstream Coreutils and Bash |
| `make qemu-smp-qfs-reuse` | Rebuild ISO and boot existing QFS disk |
| `make qemu-smp-qfs-mtss-next` | Experimental KVM MTSS/QFS profile on existing disk |
| `make posix-host-check` | Host-side POSIX and MTSS checks |
| `make qfs-perf-check` / `make qfs-mtss-check` | Storage and MTSS integration checks |
| `make kernel-restart-check` | Runtime restart tests/build |
| `make smoke-x86_64-boot` | Static kernel boot artifact checks |

Kernel: `target/x86_64-mirage/release/mirage-kernel`; native Rust userspace: `target/x86_64-mirage-user/release/`; ISO: `build/mirage.iso`; QFS disk: `build/qfs-root.img`.

Use the Make recipes rather than mixing host Cargo flags with cross-target builds. The kernel and userspace use different linker scripts and code models. The pinned Limine version is v12.3.2; the Makefile downloads/builds its host tool.

## Documentation

- [Build and troubleshooting from main](docs/building.md) · [QEMU](docs/qemu.md) · [Configuration](docs/mirageconfig.md)
- [Architecture](docs/architecture.md) · [Boot flow](docs/boot-flow.md) · [Spider runtime](docs/spider-runtime.md)
- [MTSS hardware](docs/kernel/mtss-hardware.md) · [Native QFS](docs/fs/qfs.md) · [NVMe](docs/NVME_HW.md)
- [GNU userspace](docs/gnu-userspace-expansion.md) · [Native CPython](docs/python-mirage.md) · [POSIX runtime](docs/posix-runtime-bringup.md) · [Job control](docs/posix-job-control.md)
- [Runtime restart](docs/boot/runtime-restart.md) · [Inspiron 5505 bring-up](docs/inspiron-5505.md) · [Intel Wi-Fi bring-up](docs/intel-wifi-bringup.md)

## Validation status

On December 13, 2026, the maintainer reported successful boot after a fresh clone and rebuild of PID1 commit `3ef17a5`. Main restores that exact non-documentation tree. This establishes a boot-confirmed source baseline, not independent validation of every subsystem or full POSIX conformance. Retest the main checkout and preserve the working ISO/QFS artifacts before changing build or kernel code. Historical milestone/audit documents describe earlier increments.
