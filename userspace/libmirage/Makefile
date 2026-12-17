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
OBJECTS := $(addprefix $(OBJDIR)/,cxx-init.o syscall.o pthread.o setjmp.o locale.o wstring.o time.o accounts.o netdb.o math.o string.o libgen.o stdlib.o stdio.o dirent.o fnmatch.o glob.o mntent.o getopt.o regex/regcomp.o regex/regexec.o regex/regerror.o regex/tre-mem.o)
.PHONY: all headers check header-order-check
all: $(LIB)/libc.a $(LIB)/crt0.o $(LIB)/crt0-cxx.o
headers: $(INC)/mirage/abi-numbers.h $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS)))
$(INC)/%: include/%
	mkdir -p $(dir $@)
	cp $< $@
$(INC)/mirage/abi-numbers.h: gen-abi.py $(ABI)
	$(PYTHON) gen-abi.py $(ABI) $@
$(OBJDIR)/%.o: src/%.c $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -c $< -o $@
# Unicode data comes from the build Python, not the host libc.
.PHONY: unicode-data-check
unicode-data-check:
	$(PYTHON) gen-unicode.py $(OBJDIR)/unicode-data.h
$(OBJDIR)/unicode-data.h: gen-unicode.py
	$(PYTHON) gen-unicode.py $@
$(OBJDIR)/locale.o: src/locale.c $(OBJDIR)/unicode-data.h $(addprefix $(INC)/,$(patsubst include/%,%,$(HEADERS))) $(INC)/mirage/abi-numbers.h
	mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -I$(OBJDIR) -c $< -o $@
# Floating-point and variadic stdio use the x87/SSE2 userspace ABI.
# Kernel code and other bootstrap libc objects remain unchanged.
FP_CFLAGS = $(filter-out -mgeneral-regs-only,$(CFLAGS)) -msse2 -mno-avx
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
$(LIB)/crt0.o: src/crt0.S
	mkdir -p $(LIB)
	$(CC) -m64 -fno-pie -c $< -o $@
$(LIB)/crt0-cxx.o: src/crt0-cxx.S
	mkdir -p $(LIB)
	$(CC) -m64 -fno-pie -c $< -o $@
$(OBJDIR)/gnu-smoke: tests/smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/posix-process: tests/posix-process.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/cow-smoke: tests/cow-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/alloc-slab-smoke: tests/alloc-slab-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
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
$(OBJDIR)/kernel-restart: tools/kernel-restart.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
.PHONY: kernel-restart
kernel-restart: $(OBJDIR)/kernel-restart
# Model Gnulib's stdint -> time -> sys/types include interposition.
# Put the wrappers before the installed native headers, as the GNU port does.
header-order-check: headers
	$(CC) -Itests/gnulib-headers $(CFLAGS) -fsyntax-only tests/header-order.c
	$(CC) -Itests/gnulib-headers $(CFLAGS) -DMIRAGE_TIME_FIRST -fsyntax-only tests/header-order.c
	$(CC) -Itests/gnulib-headers $(CFLAGS) -DMIRAGE_STDINT_FIRST -fsyntax-only tests/header-order.c
check: $(OBJDIR)/locale $(OBJDIR)/locale-smoke $(OBJDIR)/sigwait-wctype-smoke $(OBJDIR)/glob-smoke all header-order-check $(OBJDIR)/kernel-restart $(OBJDIR)/gnu-smoke $(OBJDIR)/posix-process $(OBJDIR)/cow-smoke $(OBJDIR)/alloc-slab-smoke $(OBJDIR)/math-smoke $(OBJDIR)/pthread-smoke $(OBJDIR)/stdio-buffer-smoke $(OBJDIR)/smp-scale-smoke $(OBJDIR)/mtss-bench
	test -z "$($(NM) -u $(OBJDIR)/mtss-bench)"
	test -z "$($(NM) -u $(OBJDIR)/smp-scale-smoke)"
	test -z "$($(NM) -u $(OBJDIR)/stdio-buffer-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/pthread-smoke)"
	test -z "$$($(NM) -u $(OBJDIR)/math-smoke)"
	$(READELF) -h $(OBJDIR)/gnu-smoke | grep -E 'Type:.*EXEC'
	! $(READELF) -l $(OBJDIR)/gnu-smoke | grep -q INTERP
	test -z "$$($(NM) -u $(OBJDIR)/gnu-smoke)"
	@echo "Mirage C SDK compile/link checks passed (not a runtime test)"


$(OBJDIR)/glob-smoke: tests/glob-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@

$(OBJDIR)/sigwait-wctype-smoke: tests/sigwait-wctype-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@

$(OBJDIR)/locale-smoke: tests/locale-smoke.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
$(OBJDIR)/locale: tools/locale.c $(LIB)/libc.a $(LIB)/crt0.o
	$(CC) $(CFLAGS) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $< $(LIB)/libc.a -o $@
