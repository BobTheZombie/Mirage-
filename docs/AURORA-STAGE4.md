# Aurora: embedded Doom, terminal, networking bring-up

This development branch extends the existing Aurora desktop, not just the
kernel. Use the accelerated configuration and the desktop/QFS image target.

## Build the complete USB image

Supply your own Doom WAD and locally installed Intel and AMD firmware.
The accelerated configuration already enables HW_INTEL_WIFI.

    make -j"$(nproc)" usb-qfs-image \
      CONFIG_FILE=configs/accelerated.mirage.conf \
      GNU_FULL_PORTS="coreutils bash" \
      DESKTOP=1 AMDGPU_FIRMWARE=1 AMDGPU_STAGE3=1 \
      WIFI_FIRMWARE=1 FIRMWARE_DIR=/lib/firmware \
      DOOM=1 DOOM_WAD=/path/to/DOOM.WAD \
      USB_DISK_BYTES="$(sudo blockdev --getsize64 /dev/sdX)"

Replace /dev/sdX with the verified USB disk, never the system disk.
WIFI_FIRMWARE=1 requires iwlwifi-cc-a0-72.ucode (plain, xz, or zstd);
the optional matching cc-a0 PNVM is staged when available. Files may
reside directly under FIRMWARE_DIR or its intel/iwlwifi directory.
Do not treat firmware installation as a successful device upload.

## Desktop controls

- Applications > Doom: choose Windowed or Fullscreen. Resize the window
  using its edges/corners. F11 toggles composited fullscreen; F12 releases
  game mouse capture. Click the game to capture again. The original
  standalone Doom launch remains available outside the compositor.
- Terminal: prompt, command and output occupy the full client area.
  Arrow keys, Home/End, Delete, command history and PgUp/PgDn scrollback
  are supported. A running command can read line-based stdin; Ctrl+C
  interrupts it and Ctrl+D sends EOF. Commands use separate shell
  processes and pipes; this is not a persistent PTY/VT terminal.
- Click the Wi-Fi icon in the top bar or open Network from Applications
  to inspect PCI network devices, firmware availability and supplicant
  status. The same kernel status is available via cat /proc/network.

## Validation and remaining work

Host regression: make -C userspace/desktop host-check.
The Doom peer regression exercises a synthetic separate child, split
frames, input and reaping without a WAD. On a booted Mirage system with
no competing compositor, run mirage-wm --doom-window-smoke for the
native transport smoke test. Run actual gameplay with the supplied WAD
to confirm frame timing, input and HDA audio on hardware.

Intel AX200 PCI detection and local firmware validation are not yet a
working network interface. Firmware DMA/loading, ALIVE, scan and
association, security key commands, network socket data plane, DHCP,
DNS and a native wpa_supplicant port/driver backend are still needed.
No network connection, access-point scan or password entry is simulated.
See intel-wifi-bringup.md.

Native desktop and Doom static userspace ELFs and host regressions were
checked during development. Full Rust kernel compilation, fresh QFS
boot, native desktop smoke, gameplay and live radio tests remain required
before merging.
