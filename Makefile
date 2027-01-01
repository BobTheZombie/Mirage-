SMP_CPUS ?= 6
SMP_AVX ?= 0
SMP_CLOCK ?= 0
SMP_KTHREADS ?= 0
SMP_SYSRET ?= 0
SMP_PMU ?= 0
SMP_LOCAL_WINDOW ?= 0
NVME_DEEP_QUEUES ?= 0
QFS_LARGE_STAGING ?= 0
QFS_ASYNC_WRITEBACK ?= 0
RUSTUP ?= rustup
CARGO ?= $(shell $(RUSTUP) which cargo 2>/dev/null || which cargo)
RUSTC ?= $(shell $(RUSTUP) which rustc 2>/dev/null || which rustc)
RUSTC_BOOTSTRAP ?= 1
LIMINE_VERSION ?= v12.3.2
LIMINE_VERSION_NUMBER := $(patsubst v%,%,$(LIMINE_VERSION))
LIMINE_URL := https://github.com/limine-bootloader/limine/releases/download/$(LIMINE_VERSION)/limine-binary.tar.xz
BUILD_DIR := build
CONFIG_SCHEMA := config/MirageConfig.toml
DEFAULT_CONFIG_FILE := configs/accelerated.mirage.conf
CONFIG_FILE ?= $(DEFAULT_CONFIG_FILE)
export CONFIG_FILE
CONFIG_OUT_DIR := target/mirage/config
CONFIG_RS := $(CONFIG_OUT_DIR)/generated.rs
CONFIG_CARGO_ENV := $(CONFIG_OUT_DIR)/cargo_features.env
CONFIG_BUILD_ENV := $(CONFIG_OUT_DIR)/build_flags.env
CONFIG_RESOLVED := $(CONFIG_OUT_DIR)/resolved.conf
SELECT_KERNEL_FEATURES := python3 tools/select-kernel-features.py
MIRAGECONFIG := $(CARGO) run -q -p mirageconfig --
TARGET_JSON_SOURCE := targets/x86_64-mirage.json
TARGET_JSON = $(BUILD_DIR)/targets/x86_64-mirage.json
USER_TARGET_JSON := $(BUILD_DIR)/targets/x86_64-mirage-user.json
USER_TARGET_JSON_SOURCE := targets/x86_64-mirage-user.json
CARGO_JSON_TARGET_SPEC_FLAG := $(shell RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(CARGO) -Z help 2>/dev/null | sed -n "s/.*-Z json-target-spec.*/-Z json-target-spec/p")
UNSTABLE_OPTIONS_FLAG := -Z unstable-options
KERNEL_ELF := target/x86_64-mirage/release/mirage-kernel
SPIDER_RS_ELF := target/x86_64-mirage-user/release/spider-rs
SPIDER_RSD_ELF := target/x86_64-mirage-user/release/spider-rsd
M1_TERMINAL_ELF := target/x86_64-mirage-user/release/m1-terminal
TERMINATOR_RS_ELF := target/x86_64-mirage-user/release/terminator-rs
SMP_TEST_ELF := target/x86_64-mirage-user/release/smp-test
# Backward-compatible manual feature variables. Leave empty to use CONFIG_FILE.
KERNEL_FEATURES ?=
QEMU_FEATURES ?=
QEMU_MINIMAL_FEATURES ?= hw-framebuffer
ISO_ROOT := $(BUILD_DIR)/iso_root
ISO_IMAGE := $(BUILD_DIR)/mirage.iso
LIMINE_DIR := $(BUILD_DIR)/limine
LIMINE_BIN := $(LIMINE_DIR)/limine

.PHONY: all build kernel spider-rs spider-rs-clean spider-rs-check spider-rt-tree spider-rt-image validate-boot-runtime runtime-images userspace-spider-rs install-spider-rs qemu-spider qemu-kernel qemu-kernel-full seed-rs-kernel qemu-seed-image qemu-seed qemu-seed-debug image iso qemu qemu-headless qemu-debug qemu-emergency milestone-boot-screen qemu-check run-qemu run-qemu-headless run-qemu-debug smoke-x86_64-boot clean distclean limine rust-src check-rust-src target-json FORCE mirageconfig defconfig oldconfig savedefconfig listconfig checkconfig config-generate config-check config-print qemu-ahci-sata qemu-ahci-atapi qemu-ahci-gpt qemu-ahci-mbr qemu-bootrt qemu-spider-bootrt qemu-spider-rt menuconfig nconfig olddefconfig

all: iso

build: kernel

spider-rs: userspace-spider-rs
	mkdir -p $(BUILD_DIR)/userspace
	cp $(SPIDER_RS_ELF) $(BUILD_DIR)/userspace/spider-rs
	cp $(SPIDER_RSD_ELF) $(BUILD_DIR)/userspace/spider-rsd
	cp $(M1_TERMINAL_ELF) $(BUILD_DIR)/userspace/m1-terminal
	cp $(TERMINATOR_RS_ELF) $(BUILD_DIR)/userspace/terminator-rs
	cp $(SMP_TEST_ELF) $(BUILD_DIR)/userspace/smp-test

spider-rs-clean:
	rm -f $(BUILD_DIR)/userspace/spider-rs
	rm -rf $(BUILD_DIR)/spider-rt $(BUILD_DIR)/spider-rt.img

spider-rs-check: rust-src check-rust-src $(USER_TARGET_JSON)
	+RUSTC=$(RUSTC) RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(CARGO) check --release -p spider-rs --bins --no-default-features \
		--target $(USER_TARGET_JSON) \
		$(CARGO_JSON_TARGET_SPEC_FLAG) \
		$(UNSTABLE_OPTIONS_FLAG) \
		-Z build-std=core,alloc,compiler_builtins \
		-Z build-std-features=compiler-builtins-mem

userspace-spider-rs: rust-src check-rust-src $(USER_TARGET_JSON)
	+RUSTC=$(RUSTC) RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(CARGO) build --release -p spider-rs --bins --no-default-features \
		--target $(USER_TARGET_JSON) \
		$(CARGO_JSON_TARGET_SPEC_FLAG) \
		$(UNSTABLE_OPTIONS_FLAG) \
		-Z build-std=core,alloc,compiler_builtins \
		-Z build-std-features=compiler-builtins-mem
	python3 tools/check-user-elf.py $(SPIDER_RS_ELF) $(SPIDER_RSD_ELF) $(M1_TERMINAL_ELF) $(TERMINATOR_RS_ELF) $(SMP_TEST_ELF)

install-spider-rs: spider-rs
	rm -rf $(BUILD_DIR)/rootfs/spider-rt
	mkdir -p $(BUILD_DIR)/rootfs/usr/bin $(BUILD_DIR)/rootfs/etc/spider/units $(BUILD_DIR)/rootfs/usr/lib/spider/units
	cp $(BUILD_DIR)/userspace/m1-terminal $(BUILD_DIR)/rootfs/usr/bin/m1-terminal
	cp $(BUILD_DIR)/userspace/terminator-rs $(BUILD_DIR)/rootfs/usr/bin/terminator-rs
	cp $(BUILD_DIR)/userspace/smp-test $(BUILD_DIR)/rootfs/usr/bin/smp-test
	chmod 0755 $(BUILD_DIR)/rootfs/usr/bin/m1-terminal $(BUILD_DIR)/rootfs/usr/bin/terminator-rs $(BUILD_DIR)/rootfs/usr/bin/smp-test
	cp userspace/spider-rs/units/default.target userspace/spider-rs/units/basic.target userspace/spider-rs/units/m1-terminal.service userspace/spider-rs/units/terminator-rs.service $(BUILD_DIR)/rootfs/etc/spider/units/

.PHONY: rootfs-stage boot-rootfs-image
FIRMWARE_DIR ?= /lib/firmware
.PHONY: install-intel-firmware
install-intel-firmware:
	python3 tools/stage-intel-firmware.py "$(FIRMWARE_DIR)" "$(BUILD_DIR)/rootfs/usr/lib/firmware"

AMDGPU_FIRMWARE ?= 0
.PHONY: install-amdgpu-firmware
install-amdgpu-firmware:
	python3 tools/stage-amdgpu-firmware.py "$(FIRMWARE_DIR)" "$(BUILD_DIR)/rootfs/usr/lib/firmware/amdgpu"

WIFI_FIRMWARE ?= 0
NETWORK_TOOLS ?= 0
# Optional operator-built *Mirage ABI* WPA supplicant. A static Linux ELF
# is not sufficient; the operator must supply the native port and license.
WPA_SUPPLICANT ?= 0
WPA_SUPPLICANT_BIN ?=
WPA_SUPPLICANT_LICENSE ?=
.PHONY: network-tools install-network-tools install-wpa-supplicant
network-tools: gnu-sysroot
	+$(MAKE) -C userspace/network SYSROOT="$(abspath $(BUILD_DIR)/sysroot)" OBJDIR="$(abspath $(BUILD_DIR)/network)"
install-network-tools: network-tools
	install -Dm755 "$(BUILD_DIR)/network/mirage-netcheck" "$(BUILD_DIR)/rootfs/usr/bin/mirage-netcheck"
	install -Dm755 "$(BUILD_DIR)/network/mirage-netcheck" "$(BUILD_DIR)/rootfs/usr/bin/mirage-wifi"
	install -Dm755 "$(BUILD_DIR)/network/wpa_passphrase" "$(BUILD_DIR)/rootfs/usr/bin/wpa_passphrase"
	install -Dm644 userspace/network/hostap/README "$(BUILD_DIR)/rootfs/usr/share/doc/wpa_passphrase/LICENSE"
install-wpa-supplicant:
	@test -n "$(WPA_SUPPLICANT_BIN)" -a -f "$(WPA_SUPPLICANT_BIN)" -a -s "$(WPA_SUPPLICANT_LICENSE)" || { echo "Supply WPA_SUPPLICANT_BIN (native Mirage ABI) and WPA_SUPPLICANT_LICENSE" >&2; exit 1; }
	python3 tools/check-user-elf.py "$(WPA_SUPPLICANT_BIN)"
	install -Dm755 "$(WPA_SUPPLICANT_BIN)" "$(BUILD_DIR)/rootfs/usr/sbin/wpa_supplicant"
	install -Dm644 "$(WPA_SUPPLICANT_LICENSE)" "$(BUILD_DIR)/rootfs/usr/share/doc/wpa_supplicant/LICENSE"
	@echo "Supplicant binary staged only; no AX200 driver backend or autostart."
DESKTOP ?= 0
rootfs-stage: install-spider-rs install-gnu-programs
ifeq ($(DOOM),1)
	+$(MAKE) install-doom
endif
ifeq ($(DESKTOP),1)
	+$(MAKE) install-desktop
endif
ifeq ($(AMDGPU_FIRMWARE),1)
	+$(MAKE) install-amdgpu-firmware
endif
ifeq ($(WIFI_FIRMWARE),1)
	+$(MAKE) install-intel-firmware
endif
ifeq ($(NETWORK_TOOLS),1)
	+$(MAKE) install-network-tools
endif
ifeq ($(WPA_SUPPLICANT),1)
	+$(MAKE) install-wpa-supplicant
endif
	mkdir -p $(BUILD_DIR)/rootfs/etc $(BUILD_DIR)/rootfs/dev
	@test -e $(BUILD_DIR)/rootfs/etc/passwd || printf '%s\n' 'root:x:0:0:root:/:/bin/sh' > $(BUILD_DIR)/rootfs/etc/passwd
	@test -e $(BUILD_DIR)/rootfs/etc/group || printf '%s\n' 'root:x:0:' > $(BUILD_DIR)/rootfs/etc/group
	@test -e $(BUILD_DIR)/rootfs/etc/hosts || printf '%s\n' '127.0.0.1 localhost' '::1 localhost' > $(BUILD_DIR)/rootfs/etc/hosts
	@test -e $(BUILD_DIR)/rootfs/etc/services || printf '%s\n' 'ssh 22/tcp' 'domain 53/tcp' 'domain 53/udp' 'http 80/tcp' 'https 443/tcp' > $(BUILD_DIR)/rootfs/etc/services

boot-rootfs-image: rootfs-stage
	printf '%s\n' '# Mirage ISO: single read-only ext4 boot module' 'rootfs / ext4 ro 0 0' > $(BUILD_DIR)/rootfs/etc/mtab
	rm -f $(BUILD_DIR)/rootfs.img
	truncate -s $(GNU_ROOTFS_SIZE) $(BUILD_DIR)/rootfs.img
	mkfs.ext4 -q -F -b 4096 -O none,filetype,extent,sparse_super,large_file -d $(BUILD_DIR)/rootfs $(BUILD_DIR)/rootfs.img

spider-rt-tree: spider-rs
	rm -rf $(BUILD_DIR)/spider-rt
	mkdir -p $(BUILD_DIR)/spider-rt/spider-rt/sbin
	cp $(BUILD_DIR)/userspace/spider-rs $(BUILD_DIR)/spider-rt/spider-rt/sbin/spider-rs
	cp $(BUILD_DIR)/userspace/spider-rsd $(BUILD_DIR)/spider-rt/spider-rt/sbin/spider-rsd
	printf 'name=spider-rt\nentry=/spider-rt/sbin/spider-rs\n' > $(BUILD_DIR)/spider-rt/manifest

spider-rt-image: spider-rt-tree
	+$(CARGO) run -q -p mk-runtime-image -- $(BUILD_DIR)/spider-rt $(BUILD_DIR)/spider-rt.img --name spider-rt --entry /spider-rt/sbin/spider-rs

validate-boot-runtime: spider-rt-image install-spider-rs
	tools/validate-boot-runtime.sh

runtime-images: spider-rt-image

qemu-spider: install-spider-rs image
	@echo "Spider Runtime staged in $(BUILD_DIR)/spider-rt at /spider-rt/sbin/spider-rs; m1-terminal staged at /usr/bin/m1-terminal; PENDING: user-mode transition not implemented."
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu.sh

mirageconfig:
	$(MIRAGECONFIG) --menu --config $(CONFIG_FILE) --generate

menuconfig: mirageconfig

nconfig: mirageconfig

olddefconfig: oldconfig

defconfig:
	@mkdir -p "$(CONFIG_OUT_DIR)"
	@if [ "$(CONFIG_FILE)" = "$(DEFAULT_CONFIG_FILE)" ]; then \
		$(MIRAGECONFIG) --oldconfig --config "$(DEFAULT_CONFIG_FILE)" --output "$(CONFIG_RESOLVED)" --generate; \
	else \
		$(MIRAGECONFIG) --oldconfig --config "$(DEFAULT_CONFIG_FILE)" --output "$(CONFIG_FILE)" --generate; \
	fi

oldconfig:
	$(MIRAGECONFIG) --oldconfig --config $(CONFIG_FILE) --generate

savedefconfig:
	$(MIRAGECONFIG) --savedefconfig --config $(CONFIG_FILE) --output mirage.defconfig

listconfig:
	$(MIRAGECONFIG) --list

checkconfig: config-check

# Generate once per make invocation, without modifying a tracked input profile.
# oldconfig merges new schema defaults and resolves selections into a scratch copy.
config-generate:
	@set -eu; \
	mkdir -p "$(CONFIG_OUT_DIR)"; \
	test -f "$(CONFIG_FILE)" || { echo "Missing $(CONFIG_FILE); run make defconfig CONFIG_FILE=$(CONFIG_FILE)" >&2; exit 1; }; \
	$(MIRAGECONFIG) --oldconfig --config "$(CONFIG_FILE)" --output "$(CONFIG_RESOLVED)" --generate

# Keep direct artifact targets compatible with callers of the old rules.
$(CONFIG_RS) $(CONFIG_CARGO_ENV) $(CONFIG_BUILD_ENV) $(CONFIG_RESOLVED): config-generate
	@test -f "$@"

config-check: config-generate
	$(MIRAGECONFIG) --check --config "$(CONFIG_RESOLVED)"

config-print: config-generate
	@set -eu; \
	printf 'Config file: %s\n' "$(CONFIG_FILE)"; \
	printf 'Generated artifacts: %s\n' "$(CONFIG_OUT_DIR)"; \
	if [ -n "$${MIRAGE_FEATURES:-}" ]; then \
		echo "Using manual MIRAGE_FEATURES override instead of $(CONFIG_FILE)"; \
		printf 'Cargo features: %s\n' "$$MIRAGE_FEATURES"; \
	else \
		. "$(CONFIG_CARGO_ENV)"; \
		printf 'Cargo features: %s\n' "$$MIRAGE_FEATURES"; \
	fi; \
	. "$(CONFIG_BUILD_ENV)"; \
	printf 'QEMU display args: %s\n' "$${MIRAGE_QEMU_DISPLAY_ARGS:-}"; \
	printf 'QEMU serial args: %s\n' "$${MIRAGE_QEMU_SERIAL_ARGS:-}"; \
	printf 'QEMU debug args: %s\n' "$${MIRAGE_QEMU_DEBUG_ARGS:-}"; \
	printf 'Kernel cmdline: %s\n' "$${MIRAGE_KERNEL_CMDLINE:-}"

rust-src:
	@set -eu; \
	sysroot="$$($(RUSTC) --print sysroot)"; \
	src_lock="$$sysroot/lib/rustlib/src/rust/library/Cargo.lock"; \
	if [ -f "$$src_lock" ]; then \
		echo "rust-src already available for $(RUSTC) at $$src_lock"; \
	elif printf '%s\n' "$$sysroot" | grep -q '/toolchains/'; then \
		toolchain="$${sysroot##*/toolchains/}"; \
		$(RUSTUP) component add rust-src --toolchain "$$toolchain"; \
	else \
		echo "error: $(RUSTC) sysroot $$sysroot is not managed by rustup and lacks $$src_lock" >&2; \
		echo "error: install matching Rust source for that compiler, or use rustup-managed CARGO/RUSTC from the same toolchain" >&2; \
		exit 1; \
	fi

check-rust-src:
	@set -eu; \
	sysroot="$$($(RUSTC) --print sysroot)"; \
	src_lock="$$sysroot/lib/rustlib/src/rust/library/Cargo.lock"; \
	if [ ! -f "$$src_lock" ]; then \
		echo "error: rust-src is missing for $(RUSTC) (expected $$src_lock)" >&2; \
		echo "error: run 'make rust-src' or use matching rustup-managed CARGO/RUSTC tools before building with -Z build-std" >&2; \
		exit 1; \
	fi

target-json: $(TARGET_JSON) $(USER_TARGET_JSON)

FORCE:

$(TARGET_JSON): $(TARGET_JSON_SOURCE) FORCE
$(USER_TARGET_JSON): $(USER_TARGET_JSON_SOURCE) FORCE
$(TARGET_JSON) $(USER_TARGET_JSON):
	@set -eu; \
	mkdir -p "$(@D)"; \
	cp "$<" "$@.tmp.json"; \
	if RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(RUSTC) $(UNSTABLE_OPTIONS_FLAG) - --target "$@.tmp.json" --print cfg >/dev/null 2>&1 < /dev/null; then \
		mv "$@.tmp.json" "$@"; \
	else \
		sed 's/"target-pointer-width": "64"/"target-pointer-width": 64/' "$<" > "$@.tmp.json"; \
		RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(RUSTC) $(UNSTABLE_OPTIONS_FLAG) - --target "$@.tmp.json" --print cfg >/dev/null < /dev/null; \
		mv "$@.tmp.json" "$@"; \
	fi

kernel: config-generate rust-src check-rust-src $(TARGET_JSON)
	+@set -eu; \
	if [ -n "$${MIRAGE_FEATURES:-}" ]; then \
		echo "Using manual MIRAGE_FEATURES override instead of $(CONFIG_FILE)"; \
		features="$$MIRAGE_FEATURES"; \
	elif [ -n "$(KERNEL_FEATURES)" ]; then \
		echo "Using legacy KERNEL_FEATURES override instead of $(CONFIG_FILE)"; \
		features="$(KERNEL_FEATURES)"; \
	else \
		. "$(CONFIG_CARGO_ENV)"; \
		features="$$MIRAGE_FEATURES"; \
	fi; \
	features=$$($(SELECT_KERNEL_FEATURES) --features "$$features"); \
	printf 'Kernel features: %s\n' "$$features"; \
	RUSTC=$(RUSTC) RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(CARGO) build --release --no-default-features --features "$$features" --bin mirage-kernel \
		--target $(TARGET_JSON) \
		$(CARGO_JSON_TARGET_SPEC_FLAG) \
		$(UNSTABLE_OPTIONS_FLAG) \
		-Z build-std=core,alloc,compiler_builtins \
		-Z build-std-features=compiler-builtins-mem

qemu-kernel: config-generate rust-src check-rust-src $(TARGET_JSON)
	+@set -eu; \
	if [ "$${MIRAGE_FULL_BOOT:-0}" = "1" ]; then \
		features="$${MIRAGE_FEATURES:-full-boot hw-framebuffer hw-ahci hw-i8042 hw-ps2-keyboard bootdiag-serial}"; \
		echo "Using explicit full-boot QEMU feature mode: $$features"; \
	elif [ -n "$${MIRAGE_FEATURES:-}" ]; then \
		echo "Using manual MIRAGE_FEATURES override instead of $(CONFIG_FILE)"; \
		features="$$MIRAGE_FEATURES"; \
	elif [ -n "$(QEMU_FEATURES)" ]; then \
		echo "Using legacy QEMU_FEATURES override instead of $(CONFIG_FILE)"; \
		features="$(QEMU_FEATURES)"; \
	else \
		. "$(CONFIG_CARGO_ENV)"; \
		features="$$MIRAGE_FEATURES"; \
	fi; \
	features=$$($(SELECT_KERNEL_FEATURES) --features "$$features"); \
	printf 'Kernel features: %s\n' "$$features"; \
	RUSTC=$(RUSTC) RUSTC_BOOTSTRAP=$(RUSTC_BOOTSTRAP) $(CARGO) build --release --no-default-features --features "$$features" --bin mirage-kernel \
		--target $(TARGET_JSON) \
		$(CARGO_JSON_TARGET_SPEC_FLAG) \
		$(UNSTABLE_OPTIONS_FLAG) \
		-Z build-std=core,alloc,compiler_builtins \
		-Z build-std-features=compiler-builtins-mem

qemu-kernel-full:
	MIRAGE_FULL_BOOT=1 $(MAKE) qemu-kernel

seed-rs-kernel: qemu-kernel

limine: $(LIMINE_BIN)

$(LIMINE_BIN):
	rm -rf $(LIMINE_DIR) $(BUILD_DIR)/limine-binary.tar.xz
	mkdir -p $(LIMINE_DIR)
	curl -L --fail -o $(BUILD_DIR)/limine-binary.tar.xz $(LIMINE_URL)
	tar -xf $(BUILD_DIR)/limine-binary.tar.xz -C $(LIMINE_DIR) --strip-components=1
	$(MAKE) -C $(LIMINE_DIR)

image: config-generate iso

# Native QFS boots from the attached NVMe volume, not an ISO root module.
comma := ,
MIRAGE_ROOT_MODE ?= $(if $(filter qfs-root-nvme qfs-root-usb,$(subst $(comma), ,$(if $(MIRAGE_FEATURES),$(MIRAGE_FEATURES),$(QEMU_FEATURES)))),qfs,ext4)
export MIRAGE_ROOT_MODE
ifeq ($(MIRAGE_ROOT_MODE),qfs)
ISO_ROOTFS_DEP :=
else
ISO_ROOTFS_DEP := boot-rootfs-image
endif

iso: config-generate qemu-kernel runtime-images $(ISO_ROOTFS_DEP) limine
	rm -rf $(ISO_ROOT)
	mkdir -p $(ISO_ROOT)/boot/limine $(ISO_ROOT)/EFI/BOOT
	cp $(KERNEL_ELF) $(ISO_ROOT)/boot/mirage-kernel
	./tools/verify-seed-rs-elf.sh $(KERNEL_ELF) $(ISO_ROOT)/boot/mirage-kernel
	cp $(BUILD_DIR)/spider-rt.img $(ISO_ROOT)/spider-rt.img
ifeq ($(MIRAGE_ROOT_MODE),qfs)
	sed '/^[[:space:]]*module_path:.*\/rootfs\.img[[:space:]]*$$/d; /^[[:space:]]*module_cmdline:[[:space:]]*mirage\.module=rootfs[[:space:]]*$$/d' boot/limine/limine.conf > $(ISO_ROOT)/boot/limine/limine.conf
else
	cp boot/limine/limine.conf $(ISO_ROOT)/boot/limine/limine.conf
	cp $(BUILD_DIR)/rootfs.img $(ISO_ROOT)/rootfs.img
	cp -a $(BUILD_DIR)/rootfs/. $(ISO_ROOT)/
endif
	cp $(LIMINE_DIR)/limine-bios.sys $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/limine-bios-cd.bin $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/limine-uefi-cd.bin $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/BOOTX64.EFI $(ISO_ROOT)/EFI/BOOT/BOOTX64.EFI
	cp $(LIMINE_DIR)/BOOTIA32.EFI $(ISO_ROOT)/EFI/BOOT/BOOTIA32.EFI
	xorriso -as mkisofs -r -J -b boot/limine/limine-bios-cd.bin \
		-no-emul-boot -boot-load-size 4 -boot-info-table \
		--efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		-o $(ISO_IMAGE) $(ISO_ROOT)
	$(LIMINE_BIN) bios-install $(ISO_IMAGE)
	MIRAGE_ISO_IMAGE="$(ISO_IMAGE)" MIRAGE_ISO_ROOT="$(ISO_ROOT)" tools/validate-boot-runtime.sh

qemu-seed-image: seed-rs-kernel limine
	rm -rf $(ISO_ROOT)
	mkdir -p $(ISO_ROOT)/boot/limine $(ISO_ROOT)/EFI/BOOT
	cp $(KERNEL_ELF) $(ISO_ROOT)/boot/mirage-kernel
	cp boot/limine/limine.conf $(ISO_ROOT)/boot/limine/limine.conf
	cp $(LIMINE_DIR)/limine-bios.sys $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/limine-bios-cd.bin $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/limine-uefi-cd.bin $(ISO_ROOT)/boot/limine/
	cp $(LIMINE_DIR)/BOOTX64.EFI $(ISO_ROOT)/EFI/BOOT/BOOTX64.EFI
	cp $(LIMINE_DIR)/BOOTIA32.EFI $(ISO_ROOT)/EFI/BOOT/BOOTIA32.EFI
	xorriso -as mkisofs -r -J -b boot/limine/limine-bios-cd.bin \
		-no-emul-boot -boot-load-size 4 -boot-info-table \
		--efi-boot boot/limine/limine-uefi-cd.bin \
		-efi-boot-part --efi-boot-image --protective-msdos-label \
		-o $(ISO_IMAGE) $(ISO_ROOT)
	$(LIMINE_BIN) bios-install $(ISO_IMAGE)

qemu-seed: qemu-seed-image
	./tools/verify-seed-rs-elf.sh $(KERNEL_ELF) $(ISO_ROOT)/boot/mirage-kernel
	qemu-system-x86_64 -machine q35 -m 512M -serial stdio -display none -no-reboot -no-shutdown -d int,cpu_reset -D build/qemu.log -cdrom $(ISO_IMAGE)

qemu-seed-debug: qemu-seed-image
	./tools/verify-seed-rs-elf.sh $(KERNEL_ELF) $(ISO_ROOT)/boot/mirage-kernel
	qemu-system-x86_64 -machine q35 -m 512M -serial stdio -display none -no-reboot -no-shutdown -d int,cpu_reset -D build/qemu.log -S -s -cdrom $(ISO_IMAGE)

qemu: config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu.sh

qemu-headless: config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu-headless.sh

qemu-debug: config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu-debug.sh

qemu-emergency: override MIRAGE_FEATURES :=
qemu-emergency: override QEMU_FEATURES := emergency-boot
qemu-emergency: config-generate image
	QEMU_FEATURES=emergency-boot \
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh

# Mirage Boot Milestone 1.0: framebuffer status screen, serial stdio, QEMU log.
milestone-boot-screen: override QEMU_FEATURES := hw-framebuffer
milestone-boot-screen: config-generate image
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh


qemu-keyboard-ps2: override QEMU_FEATURES := hw-ps2-keyboard
qemu-keyboard-ps2: config-generate image
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh


qemu-usb-none: override QEMU_FEATURES := hw-usb-hid
qemu-usb-none: config-generate image
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh

qemu-usb-kbd: qemu-keyboard-usb

qemu-usb-xhci: override QEMU_FEATURES := hw-usb-hid
qemu-usb-xhci: config-generate image
	MIRAGE_QEMU_EXTRA_ARGS="-device qemu-xhci" \
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh

qemu-usb-keyboard: qemu-keyboard-usb

qemu-keyboard-usb: override QEMU_FEATURES := hw-usb-hid
qemu-keyboard-usb: config-generate image
	MIRAGE_QEMU_EXTRA_ARGS="-device qemu-xhci -device usb-kbd" \
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh

qemu-keyboard-all: override QEMU_FEATURES := hw-ps2-keyboard,hw-usb-hid,hw-laptop-hotkeys
qemu-keyboard-all: config-generate image
	MIRAGE_QEMU_EXTRA_ARGS="-device qemu-xhci -device usb-kbd" \
	MIRAGE_QEMU_SERIAL_ARGS="-serial stdio" \
	MIRAGE_QEMU_DEBUG_ARGS="-d int,cpu_reset -D build/qemu.log" \
	MIRAGE_REUSE_IMAGE=1 \
	MIRAGE_ISO_IMAGE=$(ISO_IMAGE) \
	tools/run-qemu.sh

qemu-check: tools/check-qemu-image.sh
	./tools/check-qemu-image.sh

run-qemu: qemu

run-qemu-headless: qemu-headless

run-qemu-debug: qemu-debug

smoke-x86_64-boot: scripts/x86_64-boot-smoke.sh
	BUILD_KERNEL=1 KERNEL_ELF=$(KERNEL_ELF) ./scripts/x86_64-boot-smoke.sh

clean:
	$(CARGO) clean
	rm -rf $(BUILD_DIR) $(CONFIG_OUT_DIR)

distclean: clean
	@if [ "$(abspath $(CONFIG_FILE))" = "$(abspath $(DEFAULT_CONFIG_FILE))" ]; then \
		echo "Preserved the checked-in default kernel profile $(CONFIG_FILE)"; \
	elif [ "$(CONFIG_CLEAN)" = "1" ]; then \
		rm -f "$(CONFIG_FILE)"; \
		echo "Removed $(CONFIG_FILE) because CONFIG_CLEAN=1"; \
	else \
		echo "Preserved $(CONFIG_FILE) (use CONFIG_CLEAN=1 to remove it)"; \
	fi

# Build a NEW native QFS root disk atomically, directly from userspace staging.
# The explicit qfs-root-nvme kernel feature selects only nvme0n1.
QFS_ROOT_SECTORS ?= 262657
QFS_ROOT_IMAGE ?= $(BUILD_DIR)/qfs-root.img
QFS_ROOT_DEVICE ?= nvme0n1
.PHONY: qfs-root-image qemu-smp-qfs qemu-smp-qfs-reuse
qfs-root-image: rootfs-stage
	rm -rf $(BUILD_DIR)/qfs-staging
	mkdir -p $(BUILD_DIR)/qfs-staging
	cp -a $(BUILD_DIR)/rootfs/. $(BUILD_DIR)/qfs-staging/
ifeq ($(DESKTOP),1)
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/mirage-wm
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/mirage-dm
endif
ifeq ($(DOOM),1)
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/doom
endif
ifeq ($(WIFI_FIRMWARE),1)
	test -s $(BUILD_DIR)/qfs-staging/usr/lib/firmware/iwlwifi-cc-a0-72.ucode
endif
ifeq ($(NETWORK_TOOLS),1)
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/mirage-netcheck
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/mirage-wifi
	test -x $(BUILD_DIR)/qfs-staging/usr/bin/wpa_passphrase
	test -s $(BUILD_DIR)/qfs-staging/usr/share/doc/wpa_passphrase/LICENSE
endif
ifeq ($(WPA_SUPPLICANT),1)
	test -x $(BUILD_DIR)/qfs-staging/usr/sbin/wpa_supplicant
	test -s $(BUILD_DIR)/qfs-staging/usr/share/doc/wpa_supplicant/LICENSE
endif
	mkdir -p $(BUILD_DIR)/qfs-staging/tmp
	chmod 0777 $(BUILD_DIR)/qfs-staging/tmp
	printf '%s\n' '# Mirage native QFS root' '$(QFS_ROOT_DEVICE) / qfs rw 0 0' > $(BUILD_DIR)/qfs-staging/etc/mtab
	rm -f $(QFS_ROOT_IMAGE).new
	+$(CARGO) run --features qfs-std --bin qfsprogs -- mkfs $(QFS_ROOT_IMAGE).new --sectors $(QFS_ROOT_SECTORS)
	+$(CARGO) run --features qfs-std --bin qfsprogs -- populate $(QFS_ROOT_IMAGE).new $(BUILD_DIR)/qfs-staging
	+$(CARGO) run --features qfs-std --bin qfsprogs -- fsck $(QFS_ROOT_IMAGE).new
	mv $(QFS_ROOT_IMAGE).new $(QFS_ROOT_IMAGE)

# Native removable-disk image. The existing runtime and QFS validators are
# run by the ISO recipe before the *same* staged files are copied to FAT32.
# Rebuild to the exact target byte capacity so the backup GPT is at its end.
USB_ROOT_SECTORS ?= 8388097
USB_DISK_BYTES ?=
USB_IMAGE ?= $(BUILD_DIR)/mirage-usb.img
USB_QFS_ROOT := $(BUILD_DIR)/qfs-usb-root.img
USB_ISO_ROOT := $(BUILD_DIR)/usb-iso_root
USB_BOOT_ISO := $(BUILD_DIR)/mirage-usb-boot.iso
# Empty overrides inherit the selected config, including AMDGPU stage 3.
# AMDGPU_STAGE3=0/1 remains available as an explicit USB-only override.
AMDGPU_STAGE3 ?=
USB_FEATURES ?=

# Shared by the actual image recipe and the print-only inspection target.
define resolve_usb_features
features="$(USB_FEATURES)"; \
if [ -z "$$features" ]; then features="$${MIRAGE_FEATURES:-}"; fi; \
if [ -z "$$features" ]; then . "$(CONFIG_CARGO_ENV)"; features="$$MIRAGE_FEATURES"; fi; \
features=$$($(SELECT_KERNEL_FEATURES) --features "$$features" --root usb --amdgpu-stage3 "$(AMDGPU_STAGE3)")
endef

.PHONY: config-print-usb config-print-nvme
config-print-usb: config-generate
	@set -eu; $(resolve_usb_features); printf '%s\n' "$$features"

HOST_CC ?= cc
.PHONY: usb-qfs-image usb-qfs-esp qfsflash usb-qfs-check
usb-qfs-image: config-generate
	@set -eu; $(resolve_usb_features); printf 'USB kernel features: %s\n' "$$features"
	+$(MAKE) qfs-root-image QFS_ROOT_IMAGE="$(USB_QFS_ROOT)" QFS_ROOT_SECTORS=$(USB_ROOT_SECTORS) QFS_ROOT_DEVICE=usb0p2
	+$(MAKE) usb-qfs-esp
	python3 tools/build-qfs-usb.py --esp $(BUILD_DIR)/usb-esp.img --root "$(USB_QFS_ROOT)" --output "$(USB_IMAGE)" $(if $(strip $(USB_DISK_BYTES)),--disk-bytes $(USB_DISK_BYTES))

# Rebuild only the boot partition for kernel/runtime iterations. The existing
# offline QFS image must still exist for the normal ISO/runtime validators.
usb-qfs-esp: config-generate
	command -v mkfs.fat
	command -v mcopy
	test -f "$(USB_QFS_ROOT)"
	+@set -eu; $(resolve_usb_features); \
	$(MAKE) iso MIRAGE_ROOT_MODE=qfs MIRAGE_QFS_ROOT_IMAGE="$(abspath $(USB_QFS_ROOT))" MIRAGE_FEATURES="$$features" ISO_ROOT="$(USB_ISO_ROOT)" ISO_IMAGE="$(USB_BOOT_ISO)"
	rm -f $(BUILD_DIR)/usb-esp.img.new
	truncate -s 256M $(BUILD_DIR)/usb-esp.img.new
	mkfs.fat -F 32 -n MIRAGEEFI $(BUILD_DIR)/usb-esp.img.new
	mcopy -s -i $(BUILD_DIR)/usb-esp.img.new $(USB_ISO_ROOT)/EFI $(USB_ISO_ROOT)/boot $(USB_ISO_ROOT)/spider-rt.img ::/
	mv $(BUILD_DIR)/usb-esp.img.new $(BUILD_DIR)/usb-esp.img

qfsflash: $(BUILD_DIR)/qfsflash
$(BUILD_DIR)/qfsflash: tools/qfsflash.c
	mkdir -p $(BUILD_DIR)
	$(HOST_CC) -std=c11 -O2 -Wall -Wextra -Werror $< -o $@
usb-qfs-check: qfsflash
	python3 -m unittest discover -s tools/tests -p test_qfs_usb.py

# Boot disposable file copies of a previously built USB GPT image.
# Never regenerates the image or opens a physical USB device.
USB_QEMU_CHECK_ARGS ?=
.PHONY: usb-qfs-qemu-check
usb-qfs-qemu-check:
	python3 tools/check-qfs-usb-boot.py --image "$(USB_IMAGE)" $(USB_QEMU_CHECK_ARGS)

qemu-smp-qfs: config-generate
	@set -eu; $(resolve_nvme_features); printf 'NVMe kernel features: %s\n' "$$features"
	+$(MAKE) qfs-root-image
	+$(MAKE) qemu-smp-qfs-reuse

# Build the real upstream Bash port together with GNU coreutils on QFS.
.PHONY: qemu-smp-qfs-bash
qemu-smp-qfs-bash:
	+$(MAKE) qemu-smp-qfs GNU_FULL_PORTS="coreutils bash"


# Legacy benchmark switches select the old, intentionally staged baseline.
# Without any such switch, NVMe QFS consumes the canonical CONFIG_FILE.
QFS_QEMU_FEATURES ?=
QFS_LEGACY_SWITCHES := SMP_AVX SMP_CLOCK SMP_KTHREADS SMP_SYSRET SMP_PMU SMP_LOCAL_WINDOW QFS_SMP_TRACE QFS_VERBOSE_TRACE QFS_WRITEBACK QFS_MTSS_WORKERS QFS_PERFORMANCE NVME_PARALLEL_IO NVME_DEEP_QUEUES QFS_LARGE_STAGING QFS_ASYNC_WRITEBACK NVME_MSIX SMP_X2APIC SMP_NUMA NVME_MULTIQUEUE
QFS_QEMU_LEGACY ?= $(if $(strip $(foreach v,$(QFS_LEGACY_SWITCHES),$(filter command line environment,$(origin $(v))))),1,0)
QFS_LEGACY_FEATURES = full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next hw-acpi hw-cpuidle hw-graphics $(if $(filter 1,$(SMP_AVX)),hw-smp-avx) $(if $(filter 1,$(SMP_CLOCK)),hw-mtss-clock) $(if $(filter 1,$(SMP_KTHREADS)),hw-mtss-kthreads) $(if $(filter 1,$(SMP_SYSRET)),hw-mtss-sysret) $(if $(filter 1,$(SMP_PMU)),hw-mtss-pmu) $(if $(filter 1,$(SMP_LOCAL_WINDOW)),hw-mtss-local-window) $(if $(filter 1,$(QFS_SMP_TRACE)),qfs-smp-trace) $(if $(filter 1,$(QFS_VERBOSE_TRACE)),qfs-verbose-trace) $(if $(filter 1,$(QFS_WRITEBACK)),qfs-writeback) $(if $(filter 1,$(QFS_MTSS_WORKERS)),qfs-mtss-workers) $(if $(filter 1,$(QFS_PERFORMANCE)),qfs-performance) $(if $(filter 1,$(NVME_PARALLEL_IO)),nvme-parallel-io) $(if $(filter 1,$(NVME_DEEP_QUEUES)),nvme-deep-queues) $(if $(filter 1,$(QFS_LARGE_STAGING)),qfs-large-staging) $(if $(filter 1,$(QFS_ASYNC_WRITEBACK)),qfs-async-writeback) $(if $(filter 1,$(NVME_MSIX)),nvme-msix) $(if $(filter 1,$(SMP_X2APIC)),hw-x2apic) $(if $(filter 1,$(SMP_NUMA)),hw-numa) $(if $(filter 1,$(NVME_MULTIQUEUE)),nvme-multiqueue)

define resolve_nvme_features
features="$(QFS_QEMU_FEATURES)"; \
if [ -z "$$features" ]; then features="$${MIRAGE_FEATURES:-}"; fi; \
if [ -z "$$features" ] && [ "$(QFS_QEMU_LEGACY)" = 1 ]; then features="$(QFS_LEGACY_FEATURES)"; fi; \
if [ -z "$$features" ]; then . "$(CONFIG_CARGO_ENV)"; features="$$MIRAGE_FEATURES"; fi; \
features=$$($(SELECT_KERNEL_FEATURES) --features "$$features" --root nvme)
endef

config-print-nvme: config-generate
	@set -eu; $(resolve_nvme_features); printf '%s\n' "$$features"

qemu-smp-qfs-reuse: config-generate
	test -f $(QFS_ROOT_IMAGE)
	@set -eu; $(resolve_nvme_features); \
	MIRAGE_ROOT_MODE=qfs MIRAGE_QFS_ROOT_IMAGE="$(abspath $(QFS_ROOT_IMAGE))" MIRAGE_REUSE_IMAGE=0 MIRAGE_FEATURES="$$features" MIRAGE_QEMU_EXTRA_ARGS="-smp $(SMP_CPUS) -drive file=$(QFS_ROOT_IMAGE),if=none,id=qfsroot,format=raw -device nvme,drive=qfsroot,serial=mirage-qfs-root" tools/run-qemu.sh

# Enable MTSS-serviced QFS writeback on an existing disposable root image.
# Preserve guest data; the ordinary qemu-smp-qfs target creates a new image.
.PHONY: qemu-smp-qfs-mtss qemu-smp-qfs-workers qemu-smp-qfs-workers-irq qfs-mtss-check
qemu-smp-qfs-mtss:
	+$(MAKE) qemu-smp-qfs-reuse QFS_WRITEBACK=1

# Stage hardware changes separately: first AP work, then MSI-X notification.
qemu-smp-qfs-workers:
	+$(MAKE) qemu-smp-qfs-reuse QFS_MTSS_WORKERS=1 QFS_WRITEBACK=1

qemu-smp-qfs-workers-irq:
	+$(MAKE) qemu-smp-qfs-reuse QFS_MTSS_WORKERS=1 QFS_WRITEBACK=1 NVME_MSIX=1 NVME_MULTIQUEUE=1

# Native hardware MTSS profile; keep the existing QFS image and require KVM.
# AVX uses the existing checked XSAVE capability gate and FXSAVE fallback.
.PHONY: qemu-smp-qfs-mtss-hw
qemu-smp-qfs-mtss-hw:
	+MIRAGE_QEMU_ACCEL=kvm $(MAKE) qemu-smp-qfs-reuse SMP_AVX=1 QFS_MTSS_WORKERS=1 QFS_WRITEBACK=1 NVME_MSIX=1 NVME_MULTIQUEUE=1

# Experimental hardware clock profile. Preserve the existing disk image.
.PHONY: qemu-smp-qfs-mtss-lowlatency
qemu-smp-qfs-mtss-lowlatency:
	+$(MAKE) qemu-smp-qfs-mtss-hw SMP_CLOCK=1

# Opt-in stackful kernel-worker execution and hardware-clock bring-up.
.PHONY: qemu-smp-qfs-mtss-kthreads
qemu-smp-qfs-mtss-kthreads:
	+$(MAKE) qemu-smp-qfs-mtss-lowlatency SMP_KTHREADS=1

# Combined benchmark profile: opt in to storage optimizations and kernel threads.
.PHONY: qemu-smp-qfs-mtss-bench
qemu-smp-qfs-mtss-bench:
	+$(MAKE) qemu-smp-qfs-mtss-kthreads QFS_PERFORMANCE=1 NVME_PARALLEL_IO=1

# Next-generation experimental profile; the measured bench target stays unchanged.
.PHONY: qemu-smp-qfs-mtss-next
qemu-smp-qfs-mtss-next:
	+$(MAKE) qemu-smp-qfs-mtss-bench SMP_SYSRET=1 SMP_PMU=1 SMP_LOCAL_WINDOW=1 NVME_DEEP_QUEUES=1 QFS_LARGE_STAGING=1 QFS_ASYNC_WRITEBACK=1 SMP_NUMA=1

# Experimental storage optimization: keep separate from the validated baseline.
.PHONY: qemu-smp-qfs-perf qfs-perf-check
qemu-smp-qfs-perf:
	+$(MAKE) qemu-smp-qfs-reuse QFS_MTSS_WORKERS=1 QFS_WRITEBACK=1 QFS_PERFORMANCE=1 NVME_PARALLEL_IO=1 NVME_MULTIQUEUE=1 NVME_MSIX=1

qfs-perf-check:
	+RUST_MIN_STACK=67108864 $(CARGO) test --features qfs-std,qfs-mtss-workers,qfs-performance,nvme-parallel-io,nvme-msix --lib qfs
	+RUST_MIN_STACK=67108864 $(CARGO) test --features qfs-std,nvme-parallel-io,nvme-msix --lib arch::x86_64::nvme::

# Offline installation into a copy of the existing QFS image. The guest
# must be stopped. Populate is exclusive and refuses an existing pathname.
.PHONY: qfs-install-kernel-restart kernel-restart-check
qfs-install-kernel-restart:
	+$(MAKE) -C userspace/libmirage SYSROOT=$(abspath $(BUILD_DIR)/sysroot) OBJDIR=$(abspath $(BUILD_DIR)/libmirage) kernel-restart
	test -f "$(QFS_ROOT_IMAGE)"
	@set -eu; stage=$$(mktemp -d "$(BUILD_DIR)/restart-stage.XXXXXX"); image=$$(mktemp "$(QFS_ROOT_IMAGE).restart.XXXXXX"); \
	trap 'rm -rf "$$stage"; rm -f "$$image"' EXIT; \
	install -m755 "$(BUILD_DIR)/libmirage/kernel-restart" "$$stage/kernel-restart"; \
	cp --reflink=auto --sparse=always "$(QFS_ROOT_IMAGE)" "$$image"; \
	$(CARGO) run --features qfs-std --bin qfsprogs -- populate "$$image" "$$stage"; \
	$(CARGO) run --features qfs-std --bin qfsprogs -- fsck "$$image"; \
	mv "$$image" "$(QFS_ROOT_IMAGE)"
kernel-restart-check:
	+RUST_MIN_STACK=67108864 $(CARGO) test --features full-boot --lib kernel::tests::runtime_restart_
	+$(MAKE) -C userspace/libmirage SYSROOT=$(abspath $(BUILD_DIR)/sysroot) OBJDIR=$(abspath $(BUILD_DIR)/libmirage) kernel-restart

qfs-mtss-check:
	+$(CARGO) test -p mirage-mtss deferred_work
	+$(CARGO) test --features qfs-std,qfs-mtss-workers,nvme-msix --lib qfs
	# Kernel integration tests are excluded by qfs-std; enable the real host kernel fixtures.
	# Large fixed-capacity Kernel fixtures need more than libtest's default stack.
	+RUST_MIN_STACK=67108864 $(CARGO) test --features qfs-mtss-workers,nvme-msix --lib kernel::tests::storage_wait_admission_and_signal_cancellation -- --exact
	+$(CARGO) test --features qfs-std,qfs-mtss-workers,nvme-msix --lib arch::x86_64::nvme::tests::

qfs-image:
	mkdir -p $(BUILD_DIR)
	+$(CARGO) run --features qfs-std --bin qfsprogs -- mkfs $(BUILD_DIR)/qfs.img
	+$(CARGO) run --features qfs-std --bin qfsprogs -- fsck $(BUILD_DIR)/qfs.img

$(BUILD_DIR)/sata-qfs.img:
	mkdir -p $(BUILD_DIR)
	+$(CARGO) run --features qfs-std --bin qfsprogs -- mkfs $@

$(BUILD_DIR)/nvme-qfs.img:
	mkdir -p $(BUILD_DIR)
	+$(CARGO) run --features qfs-std --bin qfsprogs -- mkfs $@


$(BUILD_DIR)/sata.img:
	mkdir -p $(BUILD_DIR)
	truncate -s 64M $@

qemu-ahci-disk: override QEMU_FEATURES := hw-ahci
qemu-ahci-disk: $(BUILD_DIR)/sata.img config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(BUILD_DIR)/sata.img,if=none,id=sata0,format=raw -device ich9-ahci,id=ahci -device ide-hd,drive=sata0,bus=ahci.0" tools/run-qemu.sh

qemu-ahci-qfs: $(BUILD_DIR)/sata-qfs.img image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_KERNEL_CMDLINE="root=sata0" MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(BUILD_DIR)/sata-qfs.img,if=none,id=sata0,format=raw -device ich9-ahci,id=ahci -device ide-hd,drive=sata0,bus=ahci.0" tools/run-qemu.sh

qemu-nvme-qfs: $(BUILD_DIR)/nvme-qfs.img image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_KERNEL_CMDLINE="root=nvme0n1" MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(BUILD_DIR)/nvme-qfs.img,if=none,id=nvme0,format=raw -device nvme,drive=nvme0,serial=mirage-nvme0" tools/run-qemu.sh

qemu-m2-qfs: qemu-nvme-qfs

EXT4_ROOT_IMAGE := $(BUILD_DIR)/ext4-root.img
EXT4_ROOT_SIZE ?= 128M

.PHONY: ext4-image qemu-ahci-disk qemu-ahci-ext4 qemu-nvme-ext4

ext4-image: spider-rs
	@set -eu; \
	mkdir -p $(BUILD_DIR)/ext4-staging/spider-rt/sbin $(BUILD_DIR)/ext4-staging/etc/spider/units $(BUILD_DIR)/ext4-staging/usr/lib/spider/units $(BUILD_DIR)/ext4-staging/usr/bin; \
	cp $(BUILD_DIR)/userspace/spider-rs $(BUILD_DIR)/ext4-staging/spider-rt/sbin/spider-rs; \
	cp $(BUILD_DIR)/userspace/spider-rsd $(BUILD_DIR)/ext4-staging/spider-rt/sbin/spider-rsd; \
	cp $(BUILD_DIR)/userspace/m1-terminal $(BUILD_DIR)/userspace/terminator-rs $(BUILD_DIR)/ext4-staging/usr/bin/; \
	chmod 0755 $(BUILD_DIR)/ext4-staging/usr/bin/m1-terminal $(BUILD_DIR)/ext4-staging/usr/bin/terminator-rs; \
	cp userspace/spider-rs/units/default.target userspace/spider-rs/units/basic.target userspace/spider-rs/units/m1-terminal.service userspace/spider-rs/units/terminator-rs.service $(BUILD_DIR)/ext4-staging/etc/spider/units/; \
	printf '#!/bin/sh\necho hello from GNU/Mirage ext4 rootfs\n' > $(BUILD_DIR)/ext4-staging/usr/bin/hello; \
	chmod +x $(BUILD_DIR)/ext4-staging/usr/bin/hello; \
	truncate -s $(EXT4_ROOT_SIZE) $(EXT4_ROOT_IMAGE); \
	if command -v mkfs.ext4 >/dev/null 2>&1; then mkfs.ext4 -F -O '^has_journal' -d $(BUILD_DIR)/ext4-staging $(EXT4_ROOT_IMAGE); \
	elif command -v mke2fs >/dev/null 2>&1; then mke2fs -t ext4 -F -O '^has_journal' -d $(BUILD_DIR)/ext4-staging $(EXT4_ROOT_IMAGE); \
	else echo 'mkfs.ext4 or mke2fs is required to create $(EXT4_ROOT_IMAGE)' >&2; exit 1; fi; \
	echo 'Created $(EXT4_ROOT_IMAGE) with /spider-rt/sbin/spider-rs, Spider units in /etc/spider/units, and /usr/bin/hello (non-journaled for Mirage-safe rw experiments).'

qemu-ahci-ext4: ext4-image image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_KERNEL_CMDLINE="root=ext4:sata0" MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(EXT4_ROOT_IMAGE),if=none,id=sata0,format=raw -device ich9-ahci,id=ahci -device ide-hd,drive=sata0,bus=ahci.0" tools/run-qemu.sh

qemu-nvme-ext4: ext4-image image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_KERNEL_CMDLINE="root=ext4:nvme0n1" MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(EXT4_ROOT_IMAGE),if=none,id=nvme0,format=raw -device nvme,drive=nvme0,serial=mirage-nvme0" tools/run-qemu.sh


qemu-ahci-sata: qemu-ahci-disk

$(BUILD_DIR)/atapi.iso:
	mkdir -p $(BUILD_DIR)/atapi-root
	printf '%s\n' 'Mirage ATAPI test media' > $(BUILD_DIR)/atapi-root/README.TXT
	if command -v xorriso >/dev/null 2>&1; then xorriso -as mkisofs -o $@ $(BUILD_DIR)/atapi-root; else echo 'xorriso is required for ATAPI media' >&2; exit 1; fi

qemu-ahci-atapi: override QEMU_FEATURES := hw-ahci
qemu-ahci-atapi: $(BUILD_DIR)/atapi.iso config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(BUILD_DIR)/atapi.iso,if=none,id=cd0,format=raw,media=cdrom -device ich9-ahci,id=ahci -device ide-cd,drive=cd0,bus=ahci.0" tools/run-qemu.sh

$(BUILD_DIR)/sata-mbr.img: $(BUILD_DIR)/sata.img
	cp $(BUILD_DIR)/sata.img $@
	printf '\200' | dd of=$@ bs=1 seek=446 conv=notrunc status=none
	printf '\203' | dd of=$@ bs=1 seek=450 conv=notrunc status=none
	printf '\001\000\000\000' | dd of=$@ bs=1 seek=454 conv=notrunc status=none
	printf '\377\007\000\000' | dd of=$@ bs=1 seek=458 conv=notrunc status=none
	printf '\125\252' | dd of=$@ bs=1 seek=510 conv=notrunc status=none

qemu-ahci-mbr: override QEMU_FEATURES := hw-ahci
qemu-ahci-mbr: $(BUILD_DIR)/sata-mbr.img config-generate image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) MIRAGE_KERNEL_CMDLINE="root=sata0p1" MIRAGE_QEMU_EXTRA_ARGS="-drive file=$(BUILD_DIR)/sata-mbr.img,if=none,id=sata0,format=raw -device ich9-ahci,id=ahci -device ide-hd,drive=sata0,bus=ahci.0" tools/run-qemu.sh

qemu-ahci-gpt: qemu-ahci-mbr

qemu-bootrt: image
	@echo "Boot Runtime image format is kernel-supported; stage a bootrt Limine module to exercise this target."
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu.sh

qemu-spider-bootrt: install-spider-rs image
	@echo "Expected: Spider Runtime module is staged, RuntimeVfs mounts /spider-rt, and Spider-rs reports PID1 [RUNNABLE] or PENDING: user-mode transition not implemented until ring-3 output is confirmed."
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu.sh

qemu-spider-rt: runtime-images image
	MIRAGE_REUSE_IMAGE=1 MIRAGE_ISO_IMAGE=$(ISO_IMAGE) tools/run-qemu.sh

# GNU/POSIX bootstrap C SDK (separate from the kernel Rust libc).
.PHONY: gnu-sysroot gnu-sysroot-check
gnu-sysroot:
	$(MAKE) -C userspace/libmirage SYSROOT=$(abspath $(BUILD_DIR)/sysroot) OBJDIR=$(abspath $(BUILD_DIR)/libmirage) all
gnu-sysroot-check:
	$(MAKE) -C userspace/libmirage SYSROOT=$(abspath $(BUILD_DIR)/sysroot) OBJDIR=$(abspath $(BUILD_DIR)/libmirage) check

# Safe starting profile: do not silently enable unverified MMIO/IRQ paths.
.PHONY: inspiron5505-iso
inspiron5505-iso:
	MIRAGE_FEATURES="full-boot hw-dell-inspiron-5505 bootdiag-serial" $(MAKE) iso

# Native GNU bootstrap ports; pinned release archives are fetched and verified.
GNU_SOURCE_DIR ?= $(CURDIR)/sources
GNU_ROOTFS_SIZE ?= 128M
GNU_OFFLINE ?= 0
.PHONY: gnu-sources gnu-sources-all gnu-port-source
gnu-sources:
	python3 tools/gnu-fetch.py --directory "$(abspath $(GNU_SOURCE_DIR))" --offline $(GNU_OFFLINE) hello coreutils
gnu-sources-all:
	python3 tools/gnu-fetch.py --directory "$(abspath $(GNU_SOURCE_DIR))" --offline $(GNU_OFFLINE) --extract hello coreutils grep sed bash gawk python binutils gcc
gnu-port-source:
	@test -n "$(strip $(GNU_PORT))" || { echo "error: GNU_PORT must name a package" >&2; exit 1; }
	python3 tools/gnu-fetch.py --directory "$(abspath $(GNU_SOURCE_DIR))" --offline $(GNU_OFFLINE) --extract "$(GNU_PORT)"
# Optional full upstream ports; failed configure/build/ELF validation aborts ISO creation.
GNU_FULL_PORTS ?=
# Optional native toolchain staging: binutils or gcc (which includes binutils).
GNU_TOOLCHAIN ?=
.PHONY: gnu-programs install-gnu-programs
gnu-programs: gnu-sysroot-check gnu-sources
	$(MAKE) -C userspace/gnu ROOT=$(CURDIR) BUILD=$(abspath $(BUILD_DIR)) SOURCE_DIR=$(abspath $(GNU_SOURCE_DIR)) all
install-gnu-programs: gnu-programs
	python3 tools/gnu-port-stage.py --clean "$(abspath $(BUILD_DIR))"
	mkdir -p $(BUILD_DIR)/rootfs/usr/bin
	install -m755 $(BUILD_DIR)/libmirage/gnu-smoke $(BUILD_DIR)/libmirage/accel-smoke $(BUILD_DIR)/libmirage/posix-process $(BUILD_DIR)/libmirage/pthread-smoke $(BUILD_DIR)/libmirage/math-smoke $(BUILD_DIR)/libmirage/stdio-buffer-smoke $(BUILD_DIR)/libmirage/smp-scale-smoke $(BUILD_DIR)/libmirage/mtss-bench $(BUILD_DIR)/libmirage/kernel-restart $(BUILD_DIR)/libmirage/ipc-smoke $(BUILD_DIR)/libmirage/mirage-chroot $(BUILD_DIR)/libmirage/amd-pstate $(BUILD_DIR)/libmirage/cpufreq $(BUILD_DIR)/libmirage/cpuidle $(BUILD_DIR)/libmirage/graphics-smoke $(BUILD_DIR)/libmirage/audio-smoke $(BUILD_DIR)/libmirage/input-smoke $(BUILD_DIR)/libmirage/amdgpu-init $(BUILD_DIR)/libmirage/rng-smoke $(BUILD_DIR)/gnu/bin/hello $(BUILD_DIR)/gnu/bin/true $(BUILD_DIR)/gnu/bin/false $(addprefix $(BUILD_DIR)/gnu/bin/,echo printenv basename dirname) $(BUILD_DIR)/rootfs/usr/bin/
	+@set -e; $(foreach port,$(GNU_FULL_PORTS),echo "Installing GNU port: $(port)"; $(MAKE) gnu-port-install GNU_PORT="$(port)";) :
	+@case "$(GNU_TOOLCHAIN)" in "" ) ;; binutils) $(MAKE) gnu-binutils ;; gcc) $(MAKE) gnu-gcc ;; *) echo "invalid GNU_TOOLCHAIN" >&2; exit 1 ;; esac

# Experimental cross-configure probe for upstream packages (not an ISO dependency).
GNU_PORT ?= coreutils
PYTHON_PORT_HOST ?= auto
.PHONY: gnu-port-probe
gnu-port-probe: gnu-sysroot gnu-port-source
ifeq ($(GNU_PORT),python)
	+python3 tools/mirage_python_host.py --host "$(PYTHON_PORT_HOST)" --sources "$(abspath $(GNU_SOURCE_DIR))" --build "$(abspath $(BUILD_DIR))" --make "$(MAKE)" --host-cc "$(HOST_CC)" --probe
else
	python3 tools/gnu-port-probe.py "$(GNU_PORT)" "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))"
endif

# Build the production port after configure. Coreutils 8.32's recursive
# all target also builds gnulib-tests (including CPU-accounting benchmarks).
# Keep the upstream all target and its generated-source prerequisites, but
# restrict its top-level SUBDIRS to the production directories. Staging
# still requires and validates every configured bin_PROGRAMS executable.
.PHONY: gnu-port-build
gnu-port-build: gnu-port-probe
ifeq ($(GNU_PORT),coreutils)
	$(MAKE) -C "$(BUILD_DIR)/ports/coreutils" all SUBDIRS="po ."
else ifeq ($(GNU_PORT),python)
	# Cross build the static interpreter, not upstream shared modules or host-run tests.
	$(MAKE) -C "$(BUILD_DIR)/ports/python" python platform
else ifeq ($(GNU_PORT),gawk)
	# Build the recursive Automake prerequisite before linking the native executable.
	$(MAKE) -C "$(BUILD_DIR)/ports/gawk/support" libsupport.a
	$(MAKE) -C "$(BUILD_DIR)/ports/gawk" gawk
else
	$(MAKE) -C "$(BUILD_DIR)/ports/$(GNU_PORT)" all
endif

# Explicit build-only target for upstream test/benchmark development.
# Do not run target tests under the build host's Linux ABI.
.PHONY: gnu-coreutils-test-build
gnu-coreutils-test-build:
	$(MAKE) gnu-port-build GNU_PORT=coreutils
	$(MAKE) -C "$(BUILD_DIR)/ports/coreutils/gnulib-tests" all

.PHONY: gnu-port-install
gnu-port-install: gnu-port-build
	python3 tools/gnu-port-stage.py "$(GNU_PORT)" "$(abspath $(BUILD_DIR))"

.PHONY: posix-host-check
posix-host-check: gnu-sysroot-check
	+$(CARGO) test -p mirage-mtss
	+$(CARGO) test -p mirage --lib
	python3 -m unittest discover -s tools/tests -p 'test_gnu_fetch.py'

.PHONY: inspiron5505-smp-probe-iso qemu-smp-probe
inspiron5505-smp-probe-iso:
	MIRAGE_FEATURES="full-boot hw-dell-inspiron-5505 bootdiag-serial hw-smp-probe" $(MAKE) iso
qemu-smp-probe:
	MIRAGE_REUSE_IMAGE=0 MIRAGE_FEATURES="full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-probe" MIRAGE_QEMU_EXTRA_ARGS="-smp $(SMP_CPUS)" tools/run-qemu.sh

.PHONY: qemu-smp-mtss
qemu-smp-mtss:
	MIRAGE_REUSE_IMAGE=0 MIRAGE_FEATURES="full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-mtss" MIRAGE_QEMU_EXTRA_ARGS="-smp $(SMP_CPUS)" tools/run-qemu.sh

.PHONY: qemu-smp-next inspiron5505-smp-mtss-iso
qemu-smp-next:
	MIRAGE_REUSE_IMAGE=0 MIRAGE_FEATURES="full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-next" MIRAGE_QEMU_EXTRA_ARGS="-smp $(SMP_CPUS)" tools/run-qemu.sh
inspiron5505-smp-mtss-iso:
	MIRAGE_FEATURES="full-boot hw-dell-inspiron-5505 bootdiag-serial hw-smp-next" $(MAKE) iso

.PHONY: qemu-smp-avx inspiron5505-smp-avx-iso
qemu-smp-avx:
	MIRAGE_REUSE_IMAGE=0 MIRAGE_FEATURES="full-boot hw-framebuffer hw-ps2-keyboard bootdiag-serial hw-smp-avx" MIRAGE_QEMU_EXTRA_ARGS="-smp $(SMP_CPUS)" tools/run-qemu.sh
inspiron5505-smp-avx-iso:
	MIRAGE_FEATURES="full-boot hw-dell-inspiron-5505 bootdiag-serial hw-smp-avx" $(MAKE) iso

# Real upstream ports. Fail on missing ABI or missing configured executables;
# no host ELF substitution, no partial-package success.
.PHONY: gnu-full-coreutils gnu-bash gnu-full-userspace qemu-gnu-full
gnu-full-coreutils:
	$(MAKE) gnu-port-install GNU_PORT=coreutils
gnu-bash:
	$(MAKE) gnu-port-install GNU_PORT=bash
gnu-full-userspace:
	$(MAKE) gnu-full-coreutils
	$(MAKE) gnu-bash
qemu-gnu-full:
	$(MAKE) qemu-smp-next GNU_FULL_PORTS="coreutils bash"

# Experimental GNU development tools. Keep build-host cross executables out
# of rootfs; the native staging script verifies Mirage CRT identity.
.PHONY: gnu-binutils-source gnu-toolchain-sources gnu-cross-toolchain gnu-binutils gnu-gcc qemu-smp-qfs-binutils qemu-smp-qfs-gcc
gnu-binutils-source:
	python3 tools/gnu-fetch.py --directory "$(abspath $(GNU_SOURCE_DIR))" --offline $(GNU_OFFLINE) --extract binutils
gnu-toolchain-sources:
	python3 tools/gnu-fetch.py --directory "$(abspath $(GNU_SOURCE_DIR))" --offline $(GNU_OFFLINE) --extract binutils gcc gmp mpfr mpc
gnu-cross-toolchain: gnu-sysroot gnu-toolchain-sources
	python3 tools/gnu-toolchain.py bootstrap "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))"
gnu-binutils: gnu-sysroot gnu-binutils-source
	python3 tools/gnu-toolchain.py binutils "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))" --stage
# Keep each native compiler prerequisite independently buildable.
.PHONY: gnu-gcc-math gnu-cxx-runtime
gnu-gcc-math: gnu-sysroot gnu-toolchain-sources
	python3 tools/gnu-toolchain.py math "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))"
gnu-cxx-runtime: gnu-sysroot gnu-toolchain-sources
	python3 tools/gnu-toolchain.py runtime "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))"
# Explicit environment overrides remain available for independently ported
# runtimes. Otherwise build the pinned prerequisites before native GCC.
gnu-gcc: gnu-binutils gnu-toolchain-sources $(if $(MIRAGE_GCC_DEPS),,gnu-gcc-math) $(if $(MIRAGE_GCC_CXX),gnu-cross-toolchain,gnu-cxx-runtime)
	python3 tools/gnu-toolchain.py gcc "$(abspath $(GNU_SOURCE_DIR))" "$(abspath $(BUILD_DIR))" --stage
qemu-smp-qfs-binutils:
	+$(MAKE) qemu-smp-qfs GNU_FULL_PORTS="coreutils bash" GNU_TOOLCHAIN=binutils
qemu-smp-qfs-gcc:
	+$(MAKE) qemu-smp-qfs GNU_FULL_PORTS="coreutils bash" GNU_TOOLCHAIN=gcc

# Host-side QFS tools. libfuse3 is a Linux-only optional dependency.
.PHONY: qfs-mount qfs-enter
qfs-mount:
	pkg-config --exists fuse3
	+$(CARGO) build --release --features qfs-std --lib
	mkdir -p $(BUILD_DIR)
	$(HOST_CC) -std=c11 -O2 -Wall -Wextra -Werror $$(pkg-config --cflags fuse3) tools/qfs-mount.c target/release/libmirage.a -Wl,--gc-sections $$(pkg-config --libs fuse3) -ldl -lpthread -lm -lrt -lutil -o $(BUILD_DIR)/qfs-mount

QFS_ENTER_ARGS ?=
qfs-enter:
	python3 tools/qfs-enter.py "$(USB_IMAGE)" $(QFS_ENTER_ARGS)

# CPython cross-build/stage; add python to GNU_FULL_PORTS for USB/QFS images.
.PHONY: gnu-python python-port-check python-usb-qemu-check
gnu-python:
	+$(MAKE) gnu-port-install GNU_PORT=python
python-port-check: gnu-python
	python3 -m unittest discover -s tools/tests -p 'test_python_*.py'
python-usb-qemu-check:
	python3 tools/check-qfs-usb-boot.py --image "$(USB_IMAGE)" --python-smoke $(USB_QEMU_CHECK_ARGS)


# Optional native GPL engine. No IWAD is downloaded, bundled or generated.
DOOM ?= 0
DOOM_SOURCE ?= $(CURDIR)/sources/doomgeneric
DOOM_REVISION := e257a09527062bfb986b6e5e0780839b6cbd5b71
DOOM_WAD ?=
.PHONY: doom-source doom install-doom
doom-source:
	@test -d "$(DOOM_SOURCE)/.git" || git clone --filter=blob:none --no-checkout https://github.com/ozkl/doomgeneric.git "$(DOOM_SOURCE)"
	git -C "$(DOOM_SOURCE)" sparse-checkout set --cone doomgeneric
	git -C "$(DOOM_SOURCE)" fetch --depth=1 origin $(DOOM_REVISION)
	git -C "$(DOOM_SOURCE)" checkout --detach $(DOOM_REVISION)
doom: gnu-sysroot
	@test "$$(git -C "$(DOOM_SOURCE)" rev-parse HEAD)" = "$(DOOM_REVISION)" || { echo "Run make doom-source (pinned engine required)" >&2; exit 1; }
	$(MAKE) -C userspace/doom DOOM_SOURCE="$(abspath $(DOOM_SOURCE))" SYSROOT="$(abspath $(BUILD_DIR)/sysroot)" OBJDIR="$(abspath $(BUILD_DIR)/doom)"
	python3 tools/check-user-elf.py "$(BUILD_DIR)/doom/doom"
install-doom: doom
	install -Dm755 "$(BUILD_DIR)/doom/doom" "$(BUILD_DIR)/rootfs/usr/bin/doom"
	@set -eu; license=$$(mktemp "$(BUILD_DIR)/doom/LICENSE.XXXXXX"); \
	trap 'rm -f "$$license"' EXIT HUP INT TERM; \
	git -C "$(DOOM_SOURCE)" show "$(DOOM_REVISION):LICENSE" > "$$license"; \
	test -s "$$license"; install -Dm644 "$$license" "$(BUILD_DIR)/rootfs/usr/share/doc/doom/LICENSE"
	@if test -n "$(DOOM_WAD)"; then install -Dm644 "$(DOOM_WAD)" "$(BUILD_DIR)/rootfs/usr/share/games/doom/game.wad"; fi


# Native userspace graphical session (opt-in; terminal boot remains default).
.PHONY: desktop desktop-host-check install-desktop
desktop: gnu-sysroot
	$(MAKE) -C userspace/desktop SYSROOT="$(abspath $(BUILD_DIR)/sysroot)" OBJDIR="$(abspath $(BUILD_DIR)/desktop)"
	python3 tools/check-user-elf.py "$(BUILD_DIR)/desktop/mirage-dm"
	python3 tools/check-user-elf.py "$(BUILD_DIR)/desktop/mirage-wm"
	python3 tools/check-user-elf.py "$(BUILD_DIR)/desktop/mirage-wayland-demo"
desktop-host-check:
	$(MAKE) -C userspace/desktop host-check
install-desktop: desktop
	install -Dm755 "$(BUILD_DIR)/desktop/mirage-dm" "$(BUILD_DIR)/rootfs/usr/bin/mirage-dm"
	install -Dm755 "$(BUILD_DIR)/desktop/mirage-wm" "$(BUILD_DIR)/rootfs/usr/bin/mirage-wm"
	install -Dm755 "$(BUILD_DIR)/desktop/mirage-wayland-demo" "$(BUILD_DIR)/rootfs/usr/bin/mirage-wayland-demo"
	mkdir -p "$(BUILD_DIR)/rootfs/usr/share/doc"
	cat userspace/desktop/assets/Inter.OFL.txt userspace/desktop/assets/DMMono.OFL.txt > "$(BUILD_DIR)/rootfs/usr/share/doc/mirage-desktop-fonts.LICENSE"
