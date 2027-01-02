ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/network
CC ?= cc
LIB := $(SYSROOT)/usr/lib
CFLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1 -std=c11 -O2 -Wall -Wextra -Werror -m64 -msse2 -mno-avx -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -nostdinc -I$(SYSROOT)/usr/include
LDFLAGS := -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,-T,$(ROOT)/linker/x86_64-user.ld
.PHONY: all host-check
HOSTAP := hostap/sha1.c hostap/sha1-internal.c hostap/sha1-pbkdf2.c
HOSTAP_HEADERS := $(wildcard hostap/*.h)
all: $(OBJDIR)/mirage-netcheck $(OBJDIR)/wpa_passphrase
$(OBJDIR)/mirage-netcheck: netproto.c netproto.h netcheck.c wifi_session.c wifi_session.h wpa2.c wpa2.h $(HOSTAP) $(HOSTAP_HEADERS) Makefile $(LIB)/crt0.o $(LIB)/libc.a
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) $(LDFLAGS) $(LIB)/crt0.o -DCONFIG_CRYPTO_INTERNAL netproto.c netcheck.c wifi_session.c wpa2.c $(HOSTAP) $(LIB)/libc.a -lgcc -o $@
	python3 $(ROOT)/tools/check-user-elf.py $@
$(OBJDIR)/wpa_passphrase: wpa_passphrase.c $(HOSTAP) $(HOSTAP_HEADERS) Makefile $(LIB)/crt0.o $(LIB)/libc.a
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -DCONFIG_CRYPTO_INTERNAL $(LDFLAGS) $(LIB)/crt0.o wpa_passphrase.c $(HOSTAP) $(LIB)/libc.a -lgcc -o $@
	python3 $(ROOT)/tools/check-user-elf.py $@
host-check:
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -O2 -Wall -Wextra -Werror netproto.c netcheck.c wifi_session.c -o "$$tmp/check"; "$$tmp/check"
	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -O2 -Wall -Wextra -Werror -DCONFIG_CRYPTO_INTERNAL wpa_passphrase.c $(HOSTAP) -o "$$tmp/psk"; \
	python3 test_passphrase.py "$$tmp/psk"

	@set -eu; tmp=$$(mktemp -d); trap 'rm -rf "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -O2 -Wall -Wextra -Werror -DCONFIG_CRYPTO_INTERNAL wpa2_test.c wpa2.c netproto.c $(HOSTAP) -o "$$tmp/wpa2"; "$$tmp/wpa2"
