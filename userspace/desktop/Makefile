ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/desktop
CC ?= cc
LIB := $(SYSROOT)/usr/lib
CFLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1 -std=gnu11 -O2 -Wall -Wextra -Werror -m64 -msse2 -mno-avx -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -nostdinc -I$(SYSROOT)/usr/include -ffunction-sections -fdata-sections
LDFLAGS := -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,--gc-sections -Wl,-T,$(ROOT)/linker/x86_64-user.ld
COMMON := $(addprefix $(OBJDIR)/,wm.o canvas.o display.o keys.o)
DM := $(COMMON) $(OBJDIR)/mirage-dm.o
WM := $(COMMON) $(OBJDIR)/apps.o $(OBJDIR)/doom_peer.o $(OBJDIR)/peer.o $(OBJDIR)/wayland.o $(OBJDIR)/mirage-wm.o
.PHONY: all host-check
all: $(OBJDIR)/mirage-dm $(OBJDIR)/mirage-wm $(OBJDIR)/mirage-wayland-demo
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
$(OBJDIR)/mirage-wayland-demo: $(OBJDIR)/wayland-demo.o $(OBJDIR)/wayland.o $(LIB)/crt0.o $(LIB)/libc.a
	$(CC) $(LDFLAGS) $(LIB)/crt0.o $(OBJDIR)/wayland-demo.o $(OBJDIR)/wayland.o $(LIB)/libc.a -lgcc -o $@
	@test -z "$$(nm -u $@)"
	@! readelf -l $@ | grep -q INTERP
host-check:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -Wall -Wextra -Werror wayland.c wayland-demo.c -o "$$tmp/demo"; \
	$(CC) -std=c11 -Wall -Wextra -Werror wm.c canvas.c keys.c apps.c doom_peer.c peer.c wayland.c desktop_test.c -o "$$tmp/test"; "$$tmp/test" "$$tmp/demo"; \
	$(CC) -std=c11 -Wall -Wextra -Werror doom_peer.c doom_peer_test.c -o "$$tmp/doom-peer"; "$$tmp/doom-peer"; \
	$(CC) -std=c11 -D_POSIX_C_SOURCE=200809L -DAURORA_DISPLAY_TEST -Wall -Wextra -Werror wm.c canvas.c display.c display_test.c -o "$$tmp/display"; "$$tmp/display"
-include $(sort $(DM:.o=.d) $(WM:.o=.d) $(OBJDIR)/wayland-demo.d)
