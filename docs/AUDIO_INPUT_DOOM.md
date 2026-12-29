# Native audio, raw keyboard events and DoomGeneric
## Current milestone
* Raw foreground input session: PS/2 and USB HID stable unshifted key IDs,
  explicit press/release events, bounded reads and overflow resynchronization.
  The terminal no longer consumes the game keyboard events during an active
  session. Ownership is released on exit, successful exec, foreground loss,
  explicit release or runtime restart. This is a keyboard ABI, not a mouse API.
* Native PCM v1: S16LE stereo at 48 kHz; single process-owned bounded 16 KiB
  ring with nonblocking, frame-aligned reads/writes and explicit backpressure.
  This is **software loopback only**. A physical open returns Unsupported.
  No synthesized success, HDA reset, codec route, DMA, IRQ or playback yet.
* PCI class audio inventory and optional HDA capability probe
  (`CONFIG_MIRAGE_HW_HDA_PROBE=y`, accelerated profile). A verified PCI BAR0
  is mapped supervisor-only read-only; GCAP, version, GCTL and STATESTS are
  reported. If firmware bus mastering is active or memory decode is disabled,
  BAR sizing is skipped. No codec commands or DMA are issued.
* Native DoomGeneric GPL engine adapter: static ELF, 640x400 BGRX8888 centered
  CPU framebuffer tile, monotonic time, foreground raw input and exit cleanup.
  Sound/music backend is **not active**. No OpenGL/SDL/X11, no game assets
  included. The port targets the engine; actual gameplay is unverified.
  Upstream source: https://github.com/ozkl/doomgeneric/tree/e257a09527062bfb986b6e5e0780839b6cbd5b71
  License GPL-2.0-or-later, upstream LICENSE staged with the executable.
  Native adapter source and build recipes are in userspace/doom.
## Build on Linux
```sh
make doom-source
make doom
# Build a new root image (ESP-only flashing cannot install userspace).
# Optional DOOM_WAD must be an authorized locally provided IWAD; never fetched.
make usb-qfs-image DOOM=1 GNU_FULL_PORTS="coreutils bash" \
  DOOM_WAD=/absolute/path/to/your-authorized.wad \
  USB_DISK_BYTES="$(sudo blockdev --getsize64 /dev/sda)"
make qfsflash
lsblk -o NAME,SIZE,MODEL,TRAN,RM,MOUNTPOINTS
# Verify /dev/sda is the intended USB and all partitions are unmounted.
# The following command overwrites the target.
sudo build/qfsflash --image build/mirage-usb.img --fast --device /dev/sda --verify
```
For a WAD-free system omit DOOM_WAD. A supplied WAD is staged at
`/usr/share/games/doom/game.wad`. The default build does not download any WAD.
## Bare-metal checks
```sh
cat /proc/input
cat /proc/audio
audio-smoke
input-smoke                # press and release A; Escape aborts
doom --mirage-smoke        # 300 ms original color tile; no WAD
doom -iwad /usr/share/games/doom/game.wad -nosound -nomusic -nogui
```
Arrow keys, Ctrl, Alt, Shift, Space and function keys use native events.
F10 opens the game's quit confirmation; Ctrl+Escape exits the adapter.
The native graphics interface currently requires root. If the framebuffer is
smaller than 640x400, the adapter rejects it rather than writing outside bounds.
Terminal graphics are a software overlay, not a hardware modeset.
`doom --mirage-smoke` does not prove playable WAD loading or game timing.
## Next physical audio milestone
1. Validate controller reset/handoff and query codec topology with bounded
   immediate verbs, confirm analog output pin and DAC route.
2. Allocate and validate coherent physical DMA pages, resolve IOMMU admission,
   configure stream BDL and format, observe LPIB progress and retirement.
3. Route audio interrupts, handle underruns and stop/quarantine DMA on timeout;
   test on QEMU HDA and AMD Renoir/Realtek bare metal.
4. Wire a sound-effects mixer to native PCM playback after the hardware backend
   is admitted. Never report playback from loopback.
