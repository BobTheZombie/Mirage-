ROOT ?= $(abspath ../..)
BUILD ?= $(ROOT)/build
SOURCE_DIR ?= $(ROOT)/sources
CC ?= gcc
S := $(BUILD)/sysroot/usr
OUT := $(BUILD)/gnu
TARGET_OS_FLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1
CFLAGS := $(TARGET_OS_FLAGS) -std=gnu11 -O2 -m64 -mgeneral-regs-only -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -fno-asynchronous-unwind-tables -nostdinc -I$(S)/include -I$(CURDIR)/compat
LINK := -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld
.PHONY: all
EXTRA := echo printenv basename dirname
all: $(OUT)/bin/hello $(OUT)/bin/true $(OUT)/bin/false $(addprefix $(OUT)/bin/,$(EXTRA))
	python3 $(ROOT)/tools/check-user-elf.py $^ $(BUILD)/libmirage/gnu-smoke
$(OUT)/hello.c: $(SOURCE_DIR)/hello-2.10.tar.gz prepare.py
	mkdir -p $(OUT)
	python3 prepare.py hello $< $@
$(OUT)/true.c: $(SOURCE_DIR)/coreutils-8.32.tar.xz prepare.py
	mkdir -p $(OUT)
	python3 prepare.py true $< $@
$(OUT)/bin/hello: $(OUT)/hello.c $(S)/lib/libc.a $(S)/lib/crt0.o compat/port.h
	mkdir -p $(OUT)/bin
	$(CC) $(CFLAGS) $(LINK) $(S)/lib/crt0.o $< $(S)/lib/libc.a -o $@
$(OUT)/bin/true: $(OUT)/true.c $(S)/lib/libc.a $(S)/lib/crt0.o compat/port.h
	mkdir -p $(OUT)/bin
	$(CC) $(CFLAGS) -DEXIT_STATUS=0 $(LINK) $(S)/lib/crt0.o $< $(S)/lib/libc.a -o $@
$(OUT)/bin/false: $(OUT)/true.c $(S)/lib/libc.a $(S)/lib/crt0.o compat/port.h
	mkdir -p $(OUT)/bin
	$(CC) $(CFLAGS) -DEXIT_STATUS=1 $(LINK) $(S)/lib/crt0.o $< $(S)/lib/libc.a -o $@

$(addprefix $(OUT)/,$(addsuffix .c,$(EXTRA))): $(OUT)/%.c: $(SOURCE_DIR)/coreutils-8.32.tar.xz prepare.py
	mkdir -p $(OUT)
	python3 prepare.py $* $< $@
$(addprefix $(OUT)/bin/,$(EXTRA)): $(OUT)/bin/%: $(OUT)/%.c $(S)/lib/libc.a $(S)/lib/crt0.o compat/port.h
	mkdir -p $(OUT)/bin
	$(CC) $(CFLAGS) $(LINK) $(S)/lib/crt0.o $< $(S)/lib/libc.a -o $@
