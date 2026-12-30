# Native static build of pinned GPL DoomGeneric; host libc/SDL/X11 prohibited.
ROOT := $(abspath ../..)
SYSROOT ?= $(ROOT)/build/sysroot
OBJDIR ?= $(ROOT)/build/doom
DOOM_SOURCE ?= $(ROOT)/sources/doomgeneric
SRC := $(DOOM_SOURCE)/doomgeneric
CC ?= cc
CFLAGS := -U__linux__ -U__linux -Ulinux -U__gnu_linux__ -D__MIRAGE__=1 -DNORMALUNIX -D_DEFAULT_SOURCE -std=gnu11 -O2 -g -m64 -msse2 -mno-avx -mno-red-zone -ffreestanding -fno-builtin -fno-pie -fno-stack-protector -nostdinc -I$(SYSROOT)/usr/include -I$(SRC) -ffunction-sections -fdata-sections
LIB := $(SYSROOT)/usr/lib
OBJS := $(addprefix $(OBJDIR)/, dummy.o am_map.o doomdef.o doomstat.o dstrings.o d_event.o d_items.o d_iwad.o d_loop.o d_main.o d_mode.o d_net.o f_finale.o f_wipe.o g_game.o hu_lib.o hu_stuff.o info.o i_cdmus.o i_endoom.o i_joystick.o i_scale.o i_sound.o i_system.o i_timer.o memio.o m_argv.o m_bbox.o m_cheat.o m_config.o m_controls.o m_fixed.o m_menu.o m_misc.o m_random.o p_ceilng.o p_doors.o p_enemy.o p_floor.o p_inter.o p_lights.o p_map.o p_maputl.o p_mobj.o p_plats.o p_pspr.o p_saveg.o p_setup.o p_sight.o p_spec.o p_switch.o p_telept.o p_tick.o p_user.o r_bsp.o r_data.o r_draw.o r_main.o r_plane.o r_segs.o r_sky.o r_things.o sha1.o sounds.o statdump.o st_lib.o st_stuff.o s_sound.o tables.o v_video.o wi_stuff.o w_checksum.o w_file.o w_main.o w_wad.o z_zone.o w_file_stdc.o i_input.o i_video.o doomgeneric.o doomgeneric_mirage.o i_sound_mirage.o pcm_mixer.o)
.PHONY: all
all: $(OBJDIR)/doom
$(OBJDIR)/%.o: $(SRC)/%.c
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -MMD -MP -c $< -o $@
$(OBJDIR)/i_sound.mirage.c: $(SRC)/i_sound.c mirage-sound.patch
	@mkdir -p $(OBJDIR)
	patch --batch --forward -o "$@.tmp" "$<" mirage-sound.patch
	mv "$@.tmp" "$@"
$(OBJDIR)/i_sound.o: $(OBJDIR)/i_sound.mirage.c
	$(CC) $(CFLAGS) -MMD -MP -c $< -o $@
$(OBJDIR)/doomgeneric_mirage.o $(OBJDIR)/i_sound_mirage.o $(OBJDIR)/pcm_mixer.o: $(OBJDIR)/%.o: %.c
	@mkdir -p $(OBJDIR)
	$(CC) $(CFLAGS) -MMD -MP -c $< -o $@
$(OBJDIR)/doom: Makefile $(OBJS) $(LIB)/libc.a $(LIB)/crt0.o $(LIB)/libm.a
	$(CC) -nostdlib -static -no-pie -Wl,-e,_start -Wl,-z,noexecstack -Wl,--build-id=none -Wl,--gc-sections -Wl,--wrap=I_Quit -Wl,--wrap=I_GetEvent -Wl,-T,$(ROOT)/linker/x86_64-user.ld $(LIB)/crt0.o $(OBJS) $(LIB)/libc.a $(LIB)/libm.a -lgcc -o $@
	@test -z "$$(nm -u $@)"
	@! readelf -l $@ | grep -q INTERP
-include $(OBJS:.o=.d)

.PHONY: mouse-host-check
mouse-host-check:
	@set -eu; tmp=$$(mktemp); trap 'rm -f "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -Wall -Wextra -Werror mouse_bridge_test.c -o "$$tmp"; "$$tmp"; \
	echo "Mirage native mouse bridge: PASS"

.PHONY: audio-host-check
audio-host-check:
	@set -eu; tmp=$$(mktemp); trap 'rm -f "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -Wall -Wextra -Werror pcm_mixer.c pcm_mixer_test.c -o "$$tmp"; "$$tmp"

.PHONY: keymap-host-check
keymap-host-check:
	@set -eu; tmp=$$(mktemp); trap 'rm -f "$$tmp"' EXIT HUP INT TERM; \
	$(CC) -std=c11 -Wall -Wextra -Werror -I$(SRC) key_bridge_test.c -o "$$tmp"; "$$tmp"; \
	echo "Mirage Doom US key bridge: PASS"
