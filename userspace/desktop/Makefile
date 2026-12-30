ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/desktop
CC ?= cc
LIB := $(SYSROOT)/usr/lib
CFLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1 -std=gnu11 -O2 -Wall -Wextra -Werror -m64 -msse2 -mno-avx -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -nostdinc -I$(SYSROOT)/usr/include -ffunction-sections -fdata-sections
LDFLAGS := -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,--gc-sections -Wl,-T,$(ROOT)/linker/x86_64-user.ld
COMMON := $(addprefix $(OBJDIR)/,wm.o canvas.o display.o keys.o)
DM := $(COMMON) $(OBJDIR)/mirage-dm.o
WM := $(COMMON) $(OBJDIR)/apps.o $(OBJDIR)/mirage-wm.o
.PHONY: all host-check
all: $(OBJDIR)/mirage-dm $(OBJDIR)/mirage-wm
$(OBJDIR)/%.o: %.c Makefile
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -MMD -MP -c $< -o $@
$(OBJDIR)/mirage-dm: $(DM) $(LIB)/crt0.o $(LIB)/libc.a
	$(CC) $(LDFLAGS) $(LIB)/crt0.o $(DM) $(LIB)/libc.a -lgcc -o $@
	@test -z "$$(nm -u $@)"
	@! readelf -l $@ | grep -q INTERP
$(OBJDIR)/mirage-wm: $(WM) $(LIB)/crt0.o $(LIB)/libc.a
	$(CC) $(LDFLAGS) $(LIB)/crt0.o $(WM) $(LIB)/libc.a -lgcc -o $@
	@test -z "$$(nm -u $@)"
	@! readelf -l $@ | grep -q INTERP
host-check:
	@set -eu; tmp=$$(mktemp); trap 'rm -f "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -Wall -Wextra -Werror wm.c canvas.c keys.c apps.c desktop_test.c -o "$$tmp"; "$$tmp"
-include $(sort $(DM:.o=.d) $(WM:.o=.d))
