# Mirage Configuration Utility

`mirageconfig` is the host-side configuration utility for GNU/Mirage kernel builds. It keeps build policy outside the kernel: the tool reads a declarative schema, validates a user configuration, and emits small build artifacts consumed by `make`, Cargo, and QEMU scripts.

## Source of truth

The schema lives at:

```text
config/MirageConfig.toml
```

Each `[[options]]` entry defines:

- `symbol` — Linux-style `CONFIG_...` symbol name.
- `prompt` — menu/list display text.
- `category` — one of the Mirage configuration categories such as Architecture, Boot, Hardware, Kernel Core, Memory, or Debug.
- `default` — default value used by standalone `--defconfig` and missing-option migration.
- `help` — human-readable explanation.
- `depends_on` — symbols that must be enabled before this symbol may be enabled.
- `selects` — symbols automatically enabled when this symbol is enabled.
- `visible_if` — menu visibility predicates.
- `type` — currently `bool`; the internal representation is prepared for future `tristate`, `string`, `int`, and `hex` values.
- `cargo_feature` — optional mapping from a configuration symbol to an existing Cargo feature.

The menu and generator load this schema at runtime. Configuration symbols are not hardcoded into the menu UI.

## Default accelerated kernel profile

The normal Make build now uses `configs/accelerated.mirage.conf` by
default. It is the single feature profile shared by `make kernel`,
`make iso`, `make usb-qfs-image`, `make usb-qfs-esp` and the ordinary
`make qemu-smp-qfs[-reuse]` targets.

The profile includes all normal kernel feature groups, including SMP,
XSAVE/AVX, x2APIC, NUMA, MTSS hardware clocks/sysret/PMU/kernel workers,
NVMe multiqueue/MSI-X/parallel/deep queues, QFS writeback/performance/
asynchronous writeback, CPUidle, AMD P-state, Ryzen/Renoir, ACPI, xHCI,
PS/2 and USB input, Intel Wi-Fi probe, the graphics subsystem and the
AMDGPU stage-3 hardware probe. CPU instruction acceleration and the
hardware RNG already use runtime capability checks; no additional
Cargo switch is required. Enabling a feature is **not** evidence that
hardware or firmware has admitted it. Several enabled performance
features are experimental, and stage-3 PSP operations still require
explicit privileged invocation. Verbose/raw tracing, emergency boot
and host-only test/tooling features are deliberately not selected.

USB and NVMe QFS root flags are mutually exclusive, so neither lives
in the common profile. The respective image target adds
`qfs-root-usb` or `qfs-root-nvme`; generic ISO builds keep the boot
module root. Conflicting manual root choices fail before image
creation. The USB stage-3 override remains available as
`AMDGPU_STAGE3=0` or `AMDGPU_STAGE3=1`; otherwise the profile controls it.

```sh
make config-check
make config-print
make config-print-usb
make config-print-nvme
make kernel
```

The last two print commands show the same resolved feature lists used
by the USB and NVMe image targets, including the root selector.

The build generates its resolved config under
`target/mirage/config/resolved.conf` without rewriting the tracked
input. To customize the profile without changing the checked-in file:

```sh
make defconfig CONFIG_FILE=mirage.local.conf
make menuconfig CONFIG_FILE=mirage.local.conf
make kernel CONFIG_FILE=mirage.local.conf
make usb-qfs-image CONFIG_FILE=mirage.local.conf
```

The old `mirage.conf` and other checked-in profiles are still available
with an explicit `CONFIG_FILE=...`. A missing explicit file is an
error; `make defconfig CONFIG_FILE=...` seeds it from the accelerated
profile. The standalone mirageconfig CLI continues to use
`mirage.conf` by default and its `--defconfig` writes schema defaults.

For the conservative hardware bring-up profile, use
`CONFIG_FILE=configs/usb-bringup.mirage.conf`. It retains USB/QFS,
ACPI/CPUidle, AMD P-state, SMP and GPU probe support but excludes the
new combined storage and scheduler experiments. A full feature-list
override is still possible through `MIRAGE_FEATURES`, `USB_FEATURES`
or `QFS_QEMU_FEATURES`. Named legacy QFS benchmark targets and explicit
legacy SMP/QFS/NVMe switches retain their staged feature baseline;
`QFS_QEMU_LEGACY=0` selects the configuration instead.

Firmware blobs are external, not compiled into the kernel. For a USB
image containing the locally installed Renoir firmware, keep
`AMDGPU_FIRMWARE=1` (optionally set `FIRMWARE_DIR`). GNU userspace
packages and the target USB disk capacity are also independent build
inputs, not kernel features.

```sh
make usb-qfs-image GNU_FULL_PORTS="coreutils bash" AMDGPU_FIRMWARE=1
make qfsflash
```

Set `USB_DISK_BYTES` to the capacity of the verified target USB if
building an image intended for a specific real disk.

## CLI usage

The host tool lives in:

```text
tools/mirageconfig/
```

It can be invoked directly through Cargo:

```sh
cargo run -q -p mirageconfig -- --list
cargo run -q -p mirageconfig -- --defconfig
cargo run -q -p mirageconfig -- --oldconfig
cargo run -q -p mirageconfig -- --check
```

Supported options:

- `--menu` — interactive bool menu. In non-interactive terminals, it falls back to oldconfig-style defaults.
- `--defconfig` — write a default `mirage.conf` from schema defaults and `selects`.
- `--oldconfig` — merge an existing config with schema defaults, apply `selects`, and rewrite it.
- `--savedefconfig` — write only values that differ from defaults. The default output is `mirage.defconfig` unless `--output` is supplied.
- `--list` — print all schema options grouped by category.
- `--check` — validate syntax and semantics.
- `--config <file>` — choose the input/output config file.
- `--output <file>` — choose the output file for write commands.

The Makefile also passes `--generate` for build integration, which emits generated artifacts under `target/mirage/config/`. Normal builds resolve selections into a separate scratch file.

## Validation and dependency handling

`mirageconfig` validates:

- malformed schema syntax in `config/MirageConfig.toml`;
- duplicate or unknown symbols;
- malformed `CONFIG_SYMBOL=value` lines;
- invalid values for the option type;
- missing required options during strict checks;
- unmet `depends_on` relationships;
- circular `selects` graphs.

Select relationships automatically enable implied symbols. Examples in the schema include:

- `CONFIG_MIRAGE_HW_RYZEN` selects `CONFIG_MIRAGE_HW_AMD64`.
- `CONFIG_MIRAGE_HW_AMD_CHIPSET` depends on `CONFIG_MIRAGE_HW_RYZEN` and selects `CONFIG_MIRAGE_HW_PCI`.
- `CONFIG_MIRAGE_HW_NVME`, `CONFIG_MIRAGE_HW_AHCI`, and `CONFIG_MIRAGE_HW_XHCI` depend on `CONFIG_MIRAGE_HW_PCI`.

Dependencies are intentionally explicit so Mirage remains capability- and service-oriented rather than accidentally growing monolithic hardware assumptions.

## Generated artifacts

Build artifacts are generated under:

```text
target/mirage/config/
```

Generated files:

- `generated.rs` — no-std-compatible Rust constants such as:

  ```rust
  pub const CONFIG_MIRAGE_HW_FRAMEBUFFER: bool = true;
  ```

  The file contains only constants and does not require heap allocation or `std` in kernel-side code.

- `cargo_features.env` — shell environment file with derived Cargo features:

  ```sh
  MIRAGE_FEATURES="full-boot hw-framebuffer"
  ```

- `build_flags.env` — shell environment file with derived QEMU/build metadata:

  ```sh
  MIRAGE_QEMU_GRAPHICAL=1
  MIRAGE_QEMU_SERIAL_ARGS="-serial stdio"
  MIRAGE_QEMU_DISPLAY_ARGS=""
  MIRAGE_QEMU_DEBUG_ARGS=""
  MIRAGE_KERNEL_CMDLINE="mirage.verbose=1"
  ```

## Cargo feature generation

The root `Cargo.toml` preserves the existing Mirage feature names. The schema maps configuration symbols to those feature names:

| Symbol | Cargo feature |
| --- | --- |
| `CONFIG_MIRAGE_HW_FRAMEBUFFER` | `hw-framebuffer` |
| `CONFIG_MIRAGE_FULL_BOOT` | `full-boot` |
| `CONFIG_MIRAGE_HW_PCI` | `hw-pci` |
| `CONFIG_MIRAGE_HW_AMD64` | `hw-amd64` |
| `CONFIG_MIRAGE_HW_RYZEN` | `hw-ryzen` |
| `CONFIG_MIRAGE_HW_AMD_CHIPSET` | `hw-amd-chipset` |
| `CONFIG_MIRAGE_HW_AMD_IOMMU` | `hw-amd-iommu` |
| `CONFIG_MIRAGE_HW_NVME` | `hw-nvme` |
| `CONFIG_MIRAGE_HW_AHCI` | `hw-ahci` |
| `CONFIG_MIRAGE_HW_XHCI` | `hw-xhci` |

If `MIRAGE_FEATURES` is set, Make uses it instead of the selected configuration and prints (for the default profile):

```text
Using manual MIRAGE_FEATURES override instead of configs/accelerated.mirage.conf
```

`KERNEL_FEATURES` and `QEMU_FEATURES` remain as backward-compatible fallbacks, but `CONFIG_FILE` is the primary path.

## Make targets

Configuration targets:

- `make mirageconfig` — open the menu and regenerate artifacts.
- `make defconfig CONFIG_FILE=mirage.local.conf` — seed a custom config from the accelerated profile. With no override, regenerate the default profile artifacts.
- `make oldconfig` — explicitly migrate/update the selected config and regenerate artifacts.
- `make savedefconfig` — write `mirage.defconfig` with non-default values.
- `make listconfig` — list all schema options.
- `make checkconfig` or `make config-check` — validate and regenerate artifacts.
- `make config-generate` — validate the selected config and emit resolved artifacts without modifying the input.
- `make config-print` — print derived Cargo and QEMU settings.
- `make config-print-usb` / `make config-print-nvme` — print effective native-root kernel feature lists.

Build targets that depend on validated/generated config artifacts include:

- `make build`
- `make kernel`
- `make qemu-kernel`
- `make image`
- `make qemu`
- `make qemu-headless`
- `make qemu-debug`
- `make usb-qfs-image` / `make usb-qfs-esp`
- `make qemu-smp-qfs` / `make qemu-smp-qfs-reuse`

## QEMU integration

The QEMU scripts source `target/mirage/config/build_flags.env` when present.

Configuration effects:

- `CONFIG_MIRAGE_HW_FRAMEBUFFER=y` selects graphical launch behavior by leaving display args empty.
- `CONFIG_MIRAGE_HW_FRAMEBUFFER=n` derives `-display none`.
- `CONFIG_MIRAGE_QEMU_DEBUG=y` derives `-S -s -d int,cpu_reset -D build/qemu.log`.
- `CONFIG_MIRAGE_SERIAL_CONSOLE=y` derives `-serial stdio`.
- `CONFIG_MIRAGE_VERBOSE_BOOT=y` derives `MIRAGE_KERNEL_CMDLINE="mirage.verbose=1"` for boot metadata consumers.

Integrated scripts:

- `tools/run-qemu.sh`
- `tools/run-qemu-headless.sh`
- `tools/run-qemu-debug.sh`
- `tools/build-qemu-image.sh`

`run-qemu-debug.sh` still forces debug launch flags for the explicit debug entry point, while normal QEMU launches follow the generated config.

## Sample configs

Sample complete configs live under `configs/`:

- `configs/accelerated.mirage.conf` — default all-enhancements development profile.
- `configs/usb-bringup.mirage.conf` — conservative USB-QFS fallback.
- `configs/qemu-minimal.mirage.conf` — minimal QEMU-oriented config with no framebuffer/full boot.
- `configs/qemu-framebuffer.mirage.conf` — QEMU framebuffer-only profile.
- `configs/ryzen-dev.mirage.conf` — Ryzen/PCI/storage/debug development config.
- `configs/full-boot.mirage.conf` — full boot with verbose debug intent.

Select a sample directly, or copy it first if you want to edit it:

```sh
make kernel CONFIG_FILE=configs/ryzen-dev.mirage.conf
```

## Clean behavior

`make clean` removes build and generated config artifacts, but preserves input profiles.

`make distclean` also preserves the selected config by default. The checked-in accelerated profile is protected even when CONFIG_CLEAN=1. To explicitly remove a custom configuration:

```sh
make distclean CONFIG_FILE=mirage.local.conf CONFIG_CLEAN=1
```

The build system must never silently delete user configuration.


## Verification

The default, USB-QFS and NVMe-QFS accelerated kernel ELFs have been
built with the native x86_64 Mirage target. Regression tests verify
feature coverage against Cargo.toml, root exclusivity, legacy switches,
config overrides and parallel config generation:

```sh
cargo test -p mirageconfig
python3 -m unittest discover -s tools/tests -p test_kernel_config.py
```

These are build/configuration checks, not evidence of a successful
combined-feature boot on real hardware. QEMU/image validation and
bare-metal storage/MTSS/graphics stress testing are still required.
