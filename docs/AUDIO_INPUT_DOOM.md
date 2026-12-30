# Native audio, raw keyboard and relative pointer events, and DoomGeneric
## Current milestone
* Raw foreground input session: PS/2 and USB HID stable unshifted key IDs,
  explicit press/release events, bounded reads and overflow resynchronization.
  The terminal no longer consumes the game keyboard events during an active
  session. Ownership is released on exit, successful exec, foreground loss,
  explicit release or runtime restart. Type 4 extends the same 16-byte input
  record with a full three-button mask and packed signed 16-bit X/Y deltas.
  Relative motion is coalesced only across unchanged button masks; the
  pointer queue cannot fill the keyboard queue. Overflow triggers the same
  foreground resync and current pointer snapshot. The BSP polls hardware even
  while the foreground application owns raw input, without consuming terminal
  bytes or depending on game frame rate.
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
  Native digital sound effects are registered through Mirage's physical PCM
  API, not SDL. The original userspace mixer parses bounded DMX SFX samples
  from the locally supplied WAD, precaches up to 256 unique samples / 8 MiB
  (or a smaller positive snd_cachesize), resamples to 48 kHz, and mixes
  up to 32 voices with stereo panning and saturated S16LE output. The
  nonblocking producer preserves short writes, bounds outstanding PCM to
  20 KiB (~107 ms of audio), and starts short buffers via DRAIN. A hardware
  open/stream failure disables effects without preventing gameplay. Music
  remains disabled; no OpenGL/SDL/X11 or game assets included. Bare-metal gameplay rendering was observed on the Dell; native
  mouse gameplay remains to be validated.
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
input-smoke --mouse        # move both axes, click/release left and right
cat /proc/input            # verify mouse report counters advanced
doom --mirage-smoke        # 300 ms original color tile; no WAD
doom -iwad /usr/share/games/doom/game.wad -nomusic -nogui
```
Arrow keys, Ctrl, Alt, Shift, Space and function keys use native events.
Mouse motion turns/moves the player through the engine's relative pointer
events; default left button fires, right button strafes, middle button moves
forward (the engine's bindings/config may differ). A click completed within
one engine tic is latched for one tic, and held buttons are released on resync.
The engine accepts -nomouse to disable this bridge.
F10 opens the game's quit confirmation; Ctrl+Escape exits the adapter.
The native graphics interface currently requires root. If the framebuffer is
smaller than 640x400, the adapter rejects it rather than writing outside bounds.
Terminal graphics are a software overlay, not a hardware modeset.
`doom --mirage-smoke` does not prove playable WAD loading or game timing.
## Relative mouse verification
Plug a wired USB mouse or wireless receiver into a root port before boot,
then repeat by plugging it in at the shell. The selected xHCI storage
controller retains exclusive BOT root ownership, while other admitted
xHCI controllers independently enumerate HID devices and first-tier hubs.
PS/2 uses the auxiliary channel of an admitted i8042 controller. The keyboard
initialization is preserved; the optional mouse command sequence disables
reporting, requests defaults/ID, enables reporting and restores the keyboard
clock. The driver handles synchronized 3-byte packets and IDs 3/4 with a
fourth byte consumed but no wheel/side-button ABI. IRQ12 stays masked; the
shared controller poll routes AUX-tagged bytes separately.

USB HID boot keyboard and mouse interfaces retain separate DMA rings, even
on the same device, with one SetConfiguration per admitted composite device.
The existing shared xHCI event consumer routes by exact slot/DCI and verifies
the completion report pointer and length. A disconnected or failed mouse
releases held buttons without resetting the storage controller. Non-boot HID
interfaces can now be admitted as relative mice by a bounded report-descriptor
parser (alternate setting zero, descriptor up to 512 bytes, interrupt report
up to 64 bytes, signed packed axes, three buttons, optional report ID).
The parser rejects absolute axes and unrelated reports; boot mice retain the
boot protocol path. This supports many composite wireless receivers but not
vendor-specific pairing/protocols, split-report mice, or all receiver models.
As before, the writable QFS root must not share a USB device with HID.
The bounded multi-controller implementation supports up to four controllers,
32 device admissions and four HID DMA endpoints per
controller generation, and up to four first-tier hubs with 15 downstream ports each.
Disconnected endpoint DMA is not recycled during a controller generation.
A failed secondary controller with no live HID or storage may be restarted
once per boot, from the BSP only and only after verified halt plus PCI bus
master disable. Bank zero is never restarted by hotplug recovery. A failed
quiesce leaves the peer quarantined. Composite receiver admission prioritizes
mouse interfaces and primes new inputs after sibling configuration. Commands
and EP0 controls have a bounded hardware-microframe deadline in addition to
a spin ceiling. Root-port changes
are polled/debounced; downstream hub status is polled round-robin. Nested
hubs, storage behind hubs, late writable USB storage, absolute touchpad/tablet,
wheel/side-button events and I2C HID remain unsupported. No controller reset
or slot disable is attempted on the protected primary BOT root port.

`/proc/input` now reports the retained xHCI BDF, enumerated USB VID:PID,
interface/endpoint candidates, report ID and length, live state, transfers and
ignored reports. If the receiver is absent, try another direct port or a first-tier hub;
if present but not live, record the full input diagnostics and boot messages.
A growing ignored count may indicate unsupported reports, not mouse movement.
For a Logitech receiver on a secondary controller, record both the
`xhci_command:` and `xhci_recovery:` lines, and `usb_iface:`/ `usb_hid:`
entries for its bank. The first contains the last command, completion code,
controller status and event pointer; the second records any bounded peer
restart and the most recent HID setup failure. The root port status line
also decodes connected and enabled flags.

In /proc/input expect usb_mouse_online or ps2_mouse_online to be true for the
admitted device, and its report count to increase during input-smoke --mouse.
The smoke requires both axes and left/right press/release pairs, then releases
the foreground grab. Test both transports separately; use a PS/2 relative
mouse on an available auxiliary port or a direct USB mouse/receiver. Unplug/replug the receiver after boot, without removing the QFS root disk.
Verify keyboard input and QFS I/O still work after each test. For Doom,
quit normally and with Ctrl+Escape; verify that the terminal shadow is
restored and no game pixels remain. Foreground graphics leases end on
input release, foreground loss, exec or process exit. The fallback without
a RAM shadow clears stale game pixels instead of recovering old text.

Host regression: `make -C userspace/doom mouse-host-check keymap-host-check`. Rust tests cover the
PS/2 parser, boot HID mouse reports, composite endpoint selection/event
routing, packed HID report IDs, rejected descriptors, signed ABI packing,
coalescing, button aggregation and resync.
For VM validation use QEMU's default PS/2 mouse (no USB mouse device) or
attach a USB mouse with -device qemu-xhci,id=xhci -device usb-mouse,bus=xhci.0
to an accelerated guest using the default PS/2 keyboard; when booting from
USB place the mouse on the same xHCI controller as the QFS disk. In each
guest run input-smoke --mouse and move/click inside the VM window. Use a
disposable disk copy. QEMU and VirtualBox are unavailable in the development
executor; neither VM nor physical mouse verification has been performed.

## US keyboard and terminal character map
PS/2 Set 1/Set 2 and USB boot keyboards use the same US ANSI/QWERTY
translation: alphabetic case, punctuation, both shifts, CapsLock, NumLock,
ASCII Ctrl sequences, keypad operators and digits. Terminal navigation and
function keys produce ANSI escape sequences, including on single-byte reads;
Alt prefixes a character with Escape. Raw input keeps stable unshifted key
identities and separate modifiers/press/release, including keypad identities.
The Doom port translates physical keys for actions and US shifted text for
menu fields. Existing custom game bindings remain supported. This is a built-in
ASCII subset of UTF-8, not a Unicode composition engine, configurable layout
loader, or keyboard LED synchronization implementation.

Run `cat /proc/input`, type punctuation and shifted numbers in Bash, toggle
CapsLock and NumLock, try both shifts, Ctrl+C, arrow keys and Delete, then run
`input-smoke`. Verify mouse movement and clicking independently before Doom.
The Rust tests can be run on a complete checkout with its Rust toolchain:

```sh
RUST_MIN_STACK=16777216 cargo test --lib --target x86_64-unknown-linux-gnu --features 'hw-ps2-keyboard hw-usb-hid' keymap_us
RUST_MIN_STACK=16777216 cargo test --lib --target x86_64-unknown-linux-gnu --features 'hw-ps2-keyboard hw-usb-hid' hid_relative
```

The native Doom static ELF and all three C host regression targets passed.
Rust compiler and VM testing were unavailable in the development executor;
the kernel changes and physical receiver still require validation.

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
without working immediate verbs, and MSI/interrupt-driven completion remain
future hardware validation/extension work.

## Doom sound effects
Run the physical tone test before launching the game. The startup message
`DOOM audio: native HDA PCM open` confirms the PCM session opened, and the
cache summary reports how many effects were admitted. Fire, open a door and
move near a sound source; listen for stereo positioning. Exit normally and
inspect `cat /proc/audio`: hardware-completed bytes should have increased
beyond the tone test, with no HDA error. The application's accepted-byte
counter is not proof of link retirement or audible output. A failed physical
open/stream is not silently redirected to loopback. `-nosfx` or `-nosound`
explicitly disables the effects module; `-nomusic` does not.
If the test reports a hardware error or silence, record `/proc/audio` and
whether speakers or wired headphones were used. The current driver is
poll-driven, so long game stalls may cause audible gaps; pending mixed
audio cannot be withdrawn on a channel stop. Close discards outstanding
data. This is not a general audio server or a music synthesizer.

Host regression: `make -C userspace/doom audio-host-check` tests synthetic
samples, malformed DMX bounds, resampling, pan, saturation, channel limits,
partial and zero writes, bounded queue lead and transport errors. The native
adapter and patched pinned engine were compiled/linked against libmirage,
and the static userspace ELF validator passed. No VM or physical playback
was performed in the development executor. No WAD or game audio was
downloaded or staged in the development executor.

## Register provenance
* Intel High Definition Audio Specification, rev. 1.0a, chapters 3 and 7:
  https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf
* AMD I/O Virtualization Technology (IOMMU) Specification, publication 48882:
  IVRS/IVHD and IOMMU control register; implementation validates the table
  address and checks IommuEn without changing firmware-owned remapping.
* Intel VT-d Architecture Specification, global status register GSTS/TES:
  https://cdrdv2-public.intel.com/774206/vt-directed-io-spec%20.pdf
