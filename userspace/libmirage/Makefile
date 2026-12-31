# Cross-build a freestanding x86_64 Mirage SDK. No host libc headers/libraries.
ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/libmirage
CC ?= cc
AR ?= ar
PYTHON ?= python3
READELF ?= readelf
NM ?= nm
INC := $(SYSROOT)/usr/include
LIB := $(SYSROOT)/usr/lib
ABI := $(ROOT)/crates/mirage-abi/src/syscall.rs
HEADERS := $(shell find include -type f)
TARGET_OS_FLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1
CFLAGS := $(TARGET_OS_FLAGS) -std=gnu11 -O2 -Wall -Wextra -Werror -m64 -mgeneral-regs-only -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -fno-asynchronous-unwind-tables -nostdinc -I$(INC)
OBJECTS := $(addprefix $(OBJDIR)/,cxx-init.o syscall.o pthread.o setjmp.o locale.o time.o entropy.o accounts.o netdb.o math.o string.o accel.o stdlib.o stdio.o dirent.o mntent.o getopt.o regex/regcomp.o regex/regexec.o regex/regerror.o regex/tre-mem.o)
.PHONY: all headers check header-order-check
all: $(LIB)/libc.a $(LIB)/libm.a $(LIB)/libpthread.a $(LIB)/crt0.o $(LIB)/crt0-cxx.o
headers: $(INC)/mirage/abi-numbers.h $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS)))
$(INC)/%: include/%
	mkdir -p $(dir $@)
	cp $< $@
$(INC)/mirage/abi-numbers.h: gen-abi.py $(ABI)
	$(PYTHON) gen-abi.py $(ABI) $@
$(OBJDIR)/%.o: src/%.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -c $< -o $@
# Floating-point and variadic stdio use the x87/SSE2 userspace ABI.
# Kernel code and other bootstrap libc objects remain unchanged.
FP_CFLAGS = $(filter-out -mgeneral-regs-only,$(CFLAGS)) -msse2 -mno-avx
# Separate configuration stamp forces string.o and libc.a to rebuild on
# either transition; keep the default general-register-only baseline.
MIRAGE_HW_PROCESSING ?= 0
ifeq ($(MIRAGE_HW_PROCESSING),1)
STRING_CFLAGS := $(FP_CFLAGS) -fno-tree-vectorize -DMIRAGE_HW_PROCESSING=1
else ifeq ($(MIRAGE_HW_PROCESSING),0)
STRING_CFLAGS := $(CFLAGS)
else
$(error MIRAGE_HW_PROCESSING must be 0 or 1)
endif
$(OBJDIR)/.hw-processing-$(MIRAGE_HW_PROCESSING):
	mkdir -p $(OBJDIR)
	rm -f $(OBJDIR)/.hw-processing-0 $(OBJDIR)/.hw-processing-1
	touch $@
$(OBJDIR)/string.o: src/string.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h $(OBJDIR)/.hw-processing-$(MIRAGE_HW_PROCESSING)
	mkdir -p $(OBJDIR)
	$(CC) $(STRING_CFLAGS) -c $< -o $@
$(OBJDIR)/accel.o: src/accel.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(FP_CFLAGS) -fno-tree-vectorize -c $< -o $@
$(OBJDIR)/accel-smoke: tests/accel-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/math.o: src/math.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(FP_CFLAGS) -c $< -o $@
$(OBJDIR)/stdio.o: src/stdio.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(FP_CFLAGS) -c $< -o $@
$(OBJDIR)/setjmp.o: src/setjmp.S
	mkdir -p $(OBJDIR)
	$(CC) -m64 -fno-pie -c $< -o $@
$(OBJDIR)/regex/%.o: src/regex/%.c src/regex/tre.h src/regex/locale-c.h $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(dir $@)
	$(CC) $(filter-out -Werror,$(CFLAGS)) -c $< -o $@
$(LIB)/libc.a: $(OBJECTS)
	mkdir -p $(LIB)
	$(AR) rcs $@ $^
$(LIB)/libm.a: $(OBJDIR)/math.o
	mkdir -p $(LIB)
	$(AR) rcs $@ $^
$(LIB)/libpthread.a: $(OBJDIR)/pthread.o
	mkdir -p $(LIB)
	$(AR) rcs $@ $^
$(LIB)/crt0-cxx.o: src/crt0-cxx.S
	mkdir -p $(LIB)
	$(CC) -m64 -fno-pie -c $< -o $@

$(LIB)/crt0.o: src/crt0.S
	mkdir -p $(LIB)
	$(CC) -m64 -fno-pie -c $< -o $@
$(OBJDIR)/gnu-smoke: tests/smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/posix-process: tests/posix-process.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/math-smoke: tests/math-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(FP_CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/pthread-smoke: tests/pthread-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/stdio-buffer-smoke: tests/stdio-buffer-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/smp-scale-smoke: tests/smp-scale-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/mtss-bench: tests/mtss-bench.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/mirage-chroot: tools/mirage-chroot.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
.PHONY: mirage-chroot
mirage-chroot: $(OBJDIR)/mirage-chroot
$(OBJDIR)/ipc-smoke: tests/ipc-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
.PHONY: ipc-smoke ipc-host-check
ipc-smoke: $(OBJDIR)/ipc-smoke
ipc-host-check:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; $(CC) -std=gnu11 -DIPC_HOST_CHECK -Wall -Wextra -Werror tests/ipc-smoke.c -o "$$tmp/smoke"; "$$tmp/smoke"
$(OBJDIR)/kernel-restart: tools/kernel-restart.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
.PHONY: kernel-restart
kernel-restart: $(OBJDIR)/kernel-restart
$(OBJDIR)/amd-pstate: tools/amd-pstate.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/cpufreq: tools/cpufreq.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/cpuidle: tools/cpuidle.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/graphics-smoke: tests/graphics-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/amdgpu-init: tools/amdgpu-init.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/rng-smoke: tests/rng-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
.PHONY: amd-pstate rng-smoke cpufreq cpuidle graphics-smoke
cpufreq: $(OBJDIR)/cpufreq
cpuidle: $(OBJDIR)/cpuidle
graphics-smoke: $(OBJDIR)/graphics-smoke
amd-pstate: $(OBJDIR)/amd-pstate
rng-smoke: $(OBJDIR)/rng-smoke
# Model Gnulib's stdint -> time -> sys/types include interposition.
# Put the wrappers before the installed native headers, as the GNU port does.
header-order-check: headers
	$(CC) -Itests/gnulib-headers $(CFLAGS) -fsyntax-only tests/header-order.c
	$(CC) -Itests/gnulib-headers $(CFLAGS) -DMIRAGE_TIME_FIRST -fsyntax-only tests/header-order.c
	$(CC) -Itests/gnulib-headers $(CFLAGS) -DMIRAGE_STDINT_FIRST -fsyntax-only tests/header-order.c
check: all header-order-check $(OBJDIR)/ipc-smoke $(OBJDIR)/audio-smoke $(OBJDIR)/input-smoke $(OBJDIR)/amdgpu-init $(OBJDIR)/cpufreq $(OBJDIR)/cpuidle $(OBJDIR)/graphics-smoke $(OBJDIR)/amd-pstate $(OBJDIR)/rng-smoke $(OBJDIR)/mirage-chroot $(OBJDIR)/accel-smoke $(OBJDIR)/kernel-restart $(OBJDIR)/gnu-smoke $(OBJDIR)/posix-process $(OBJDIR)/math-smoke $(OBJDIR)/pthread-smoke $(OBJDIR)/stdio-buffer-smoke $(OBJDIR)/smp-scale-smoke $(OBJDIR)/mtss-bench
	test -z "$($(NM) -u $(OBJDIR)/mtss-bench)"
	test -z "$($(NM) -u $(OBJDIR)/smp-scale-smoke)"
	test -z "$($(NM) -u $(OBJDIR)/stdio-buffer-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/pthread-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/math-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/amdgpu-init)"
	! $(READELF) -l $(OBJDIR)/amdgpu-init | grep -q INTERP
	test -z "$$($(NM) -u $(OBJDIR)/audio-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/input-smoke)"
	! $(READELF) -l $(OBJDIR)/audio-smoke | grep -q INTERP
	! $(READELF) -l $(OBJDIR)/input-smoke | grep -q INTERP
	test -z "$$($(NM) -u $(OBJDIR)/graphics-smoke)"
	! $(READELF) -l $(OBJDIR)/graphics-smoke | grep -q INTERP
	$(READELF) -h $(OBJDIR)/gnu-smoke | grep -E 'Type:.*EXEC'
	! $(READELF) -l $(OBJDIR)/gnu-smoke | grep -q INTERP
	test -z "$$($(NM) -u $(OBJDIR)/gnu-smoke)"
	@echo "Mirage C SDK compile/link checks passed (not a runtime test)"


# Run the actual accel source on the Linux build host using only its public
# header, never mixing the Mirage SDK's other headers with host libc.
HOSTCC ?= cc
.PHONY: accel-host-check
accel-host-check:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	mkdir -p "$$tmp/mirage"; cp include/mirage/accel.h "$$tmp/mirage/"; \
	for mode in native scalar; do \
	    flags=; if [ "$$mode" = scalar ]; then flags=-DMIRAGE_ACCEL_TEST_MASK=0; fi; \
	    $(HOSTCC) -std=gnu11 -O2 -Wall -Wextra -Werror -msse2 -mno-avx -fno-tree-vectorize -I"$$tmp" $$flags src/accel.c tests/accel-smoke.c -o "$$tmp/accel-smoke"; \
	    "$$tmp/accel-smoke"; \
	done

$(OBJDIR)/audio-smoke: tests/audio-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/input-smoke: tests/input-smoke.c include/mirage/input.h $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
