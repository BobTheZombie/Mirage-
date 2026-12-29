# Native audio, raw keyboard events and DoomGeneric
## Current milestone
* Raw foreground input session: PS/2 and USB HID stable unshifted key IDs,
  explicit press/release events, bounded reads and overflow resynchronization.
  The terminal no longer consumes the game keyboard events during an active
  session. Ownership is released on exit, successful exec, foreground loss,
  explicit release or runtime restart. This is a keyboard ABI, not a mouse API.
* Native PCM v1: S16LE stereo at 48 kHz; single process-owned bounded
  16 KiB software queue and explicit backpressure. Loopback remains separate.
  PCM operation 0 mode 0 opens physical HDA (root only); operation 4 polls
  outstanding link-retirement bytes and starts short buffers; operation 3
  stops playback and releases ownership. No automatic loopback fallback.
* Optional physical HDA (`CONFIG_MIRAGE_HW_HDA_PLAYBACK=y`, accelerated
  profile): verified BAR0, PCI D0/idle takeover, bounded global/stream reset,
  immediate codec verbs, analog stereo DAC/widget path selection, conservative
  amplification, 4 x 4096-byte DMA periods and 16-byte BDL entries. DMA uses
  validated supervisor HHDM frames, cache flushes, and verified PCI bus
  mastering. A complete ACPI catalog and disabled AMD/Intel remapping units
  are required; active/unknown IOMMU state rejects the physical open.
  HDA interrupt sources are masked; BSP scheduler polling retires link
  positions and fills completed periods. Playback stops on errors or missed
  deadlines; an unconfirmed stop quarantines DMA buffers. No audio engine
  initialization is required for boot. This is a hardware candidate and
  has not yet been verified on physical silicon.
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
audio-smoke                # software loopback
audio-smoke --physical     # 1 second low-amplitude stereo test tone; root
cat /proc/audio           # check link retirement counters and errors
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
## Physical audio verification
The physical test must complete 192000 bytes of 48 kHz S16LE stereo and return
zero outstanding bytes. An audible tone on a real speaker/headphone is a
separate check. `/proc/audio` retains the last selected BDF, codec vendor,
DAC/pin, last error and lifetime hardware-completed bytes after close.
If the selected route cannot be discovered or IOMMU translation is active,
the test returns an error rather than issuing unverified DMA.

Optional QEMU/OVMF regression (disposable disk copies, no audio emitted by the
host):

```sh
make usb-qfs-qemu-check USB_QEMU_CHECK_ARGS="--profile usb3 --hda-smoke"
```

Attaches an ICH9 HDA controller and analog output codec; the regression
requires the test to report hardware link retirement of exactly 192000 bytes.
QEMU and VirtualBox are not installed in the development executor, so this
test target is provided but not yet executed. Real AMD/Realtek codec routing,
vendor-specific amplifier/GPIO quirks, CORB/RIRB fallback for controllers
without working immediate verbs, MSI/interrupt-driven completion, and a
Doom sound-effects mixer remain future hardware validation/extension work.
The engine is still built with sound and music disabled.

## Register provenance
* Intel High Definition Audio Specification, rev. 1.0a, chapters 3 and 7:
  https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf
* AMD I/O Virtualization Technology (IOMMU) Specification, publication 48882:
  IVRS/IVHD and IOMMU control register; implementation validates the table
  address and checks IommuEn without changing firmware-owned remapping.
* Intel VT-d Architecture Specification, global status register GSTS/TES:
  https://cdrdv2-public.intel.com/774206/vt-directed-io-spec%20.pdf
