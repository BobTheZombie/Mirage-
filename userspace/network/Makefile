ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/network
CC ?= cc
LIB := $(SYSROOT)/usr/lib
CFLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1 -std=c11 -O2 -Wall -Wextra -Werror -m64 -msse2 -mno-avx -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -nostdinc -I$(SYSROOT)/usr/include
LDFLAGS := -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld
.PHONY: all host-check
all: $(OBJDIR)/mirage-netcheck
$(OBJDIR)/mirage-netcheck: netproto.c netproto.h netcheck.c Makefile $(LIB)/crt0.o $(LIB)/libc.a
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) $(LDFLAGS) $(LIB)/crt0.o netproto.c netcheck.c $(LIB)/libc.a -lgcc -o $@
	python3 $(ROOT)/tools/check-user-elf.py $@
host-check:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -O2 -Wall -Wextra -Werror netproto.c netcheck.c -o "$$tmp/check"; "$$tmp/check"
