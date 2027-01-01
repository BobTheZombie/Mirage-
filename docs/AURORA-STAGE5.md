# Aurora Stage 5: hardware and networking checkpoint

This branch is based on the bare-metal-tested Aurora Stage 4 commit.
The changes are deliberately opt-in where appropriate. Do not discard
a known-good USB image.

## Native desktop

The new Sound & Power window (speaker in the top bar or Applications)
reads the new PCM master state and requests existing CPU frequency
policies. Master gain/mute affects physical HDA S16LE DMA periods before
submission; already submitted periods may still play briefly. It does
not acquire the existing single PCM lease or alter explicit byte-exact
loopback. Set operations require the existing root authority; volume
persists over a stream close but is not stored across cold boot. This
is not a concurrent multi-stream mixer, codec amplifier gain, or audio
device selector.

CPU frequency policy buttons request firmware, balanced, performance,
powersave or dynamic. They display the requested policy from
/proc/cpufreq, not proof that every CPU accepted the request. Check
per-CPU application status and counter telemetry there. No forced CPPC
activation, unverified MSR write, thermal override or suspend/resume
is introduced.

SSE2 alpha compositing computes two RGB pixels at a time, retaining the
same /256 approximation, scalar tail, clip behavior and opaque paths.
This is CPU acceleration, not Radeon rendering.

## AMDGPU Renoir

The existing explicit PSP query and empty-ring lifecycle remain the
hardware gates. New read-only three-page span admission checks the
ATOM driver reservation, active scanout exclusion, GPU address width
and complete coverage by a reserved boot-memory-map record. It does
not map, clear, or write those additional pages or submit PSP commands.
The compact status report includes the candidate and other gate fields.

On a fresh cold boot, run:

    amdgpu-init --status
    amdgpu-init --psp-query
    amdgpu-init --status

Only if query succeeds and ring admission is driver-page-verified,
run amdgpu-init --psp-ring-test once on that boot. Capture status
afterward. Do not bypass a failed admission or retry an ambiguous
hardware operation. A retired empty ring is not SDMA, authenticated
firmware upload, GPUVM or GPU compositing. Those remain pending.

## AX200, IP and WPA

The native userspace network protocol library implements Ethernet/IPv4 ARP framing, DHCPv4
DISCOVER/REQUEST encoding and bounded OFFER/ACK/NAK parsing, DNS
A/AAAA question and answer validation (including compressed-name
bounds), TCP segment checksum and header/option framing for IPv4/IPv6,
and EAPOL/RSN key framing. It does not create sockets, maintain TCP state,
install routes/leases, resolve real names or verify WPA key material.
It is available for supervised netd integration, not linked into an
interrupt path. See RFC 2131, RFC 1035, RFC 9293 and IEEE 802.1X for
protocol concepts; implementation is original Mirage code.

    mirage-netcheck
    mirage-netcheck --firmware
    cat /proc/network

The first is a synthetic, offline regression, the second checks all
TLV records of the installed AX200 ucode against structural bounds.
Neither operates the AX200. Kernel diagnostics expose discovered PCI
BAR bases without claiming mapped or owned ranges.

A real wpa_supplicant port is still necessary. This branch adds a
strict optional packaging target for an operator-supplied, static
Mirage-ABI binary and license. Do not supply a Linux distro binary:
ELF validation checks layout, not syscall ABI correctness. There is
no autostart or fake access-point listing.

    make install-wpa-supplicant WPA_SUPPLICANT_BIN=/path/to/native/wpa_supplicant WPA_SUPPLICANT_LICENSE=/path/to/LICENSE

To include in the full image add WPA_SUPPLICANT=1 along with these
two paths. Omit the option until a native port exists. AX200 requires
exclusive MMIO/DMA/IRQ admission, firmware section upload and ALIVE,
TX/RX queues, networkd interface ownership, scan/association and a
Mirage-specific supplicant backend for EAPOL/key operations. A real
WPA2/WPA3 handshake and authenticated key installation must precede
network-online. DHCP/DNS transactions, TCP connection state and TLS
(OpenSSL or another vetted native library with entropy/time/trust
validation) need the live socket data plane first. No custom TLS or
credentials storage is introduced.

## Build and validation

    make -j"$(nproc)" usb-qfs-image CONFIG_FILE=configs/accelerated.mirage.conf GNU_FULL_PORTS="coreutils bash" DESKTOP=1 AMDGPU_FIRMWARE=1 AMDGPU_STAGE3=1 WIFI_FIRMWARE=1 NETWORK_TOOLS=1 DOOM=1 DOOM_WAD=/path/to/DOOM.WAD USB_DISK_BYTES="$(sudo blockdev --getsize64 /dev/sdX)"
    make qfsflash

Replace /dev/sdX with the verified removable whole disk. Flashing a full
image destroys existing data on that disk; back up and unmount first.

Development checks: make -C userspace/desktop host-check, make -C
userspace/network host-check, native static ELF builds of desktop,
Doom (unchanged), network check and amdgpu-init. Host tests exercised
all alpha values, odd spans, malformed DHCP, DNS names/pointers, TCP
checksum, ARP and EAPOL/RSN sizes, and valid/truncated synthetic Intel firmware.
Rust unit tests for PCM gain were added but not run here (no Cargo or
rustc installed). Fresh boot and actual audio gain, power behavior,
GPU preflight and Wi-Fi hardware are not verified on this branch.
