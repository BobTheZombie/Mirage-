# AX200 passive discovery (experimental)

The preceding firmware boot commit was demonstrated on a physical Dell
with AX200 PCI 8086:2723: ALIVE 0xcafe, three matched host responses,
INIT_COMPLETE, NVM version 4661, and 38 of 51 valid channels. The interface
was not associated. This change retains the opt-in initialization and
adds a separate opt-in passive scan. Scan results are not yet verified
on real hardware.

## Use

Build with `WIFI_FIRMWARE=1 NETWORK_TOOLS=1 DESKTOP=1`. On a fresh boot:

    mirage-wifi enable
    mirage-wifi scan
    mirage-wifi results
    mirage-wifi disable

The results show only received BSS records (channel, measured RSSI when
available, BSSID, escaped SSID and SSID hex, and advertised security
indicator). A zero count is not a failure if the firmware really
completed the scan. `mirage-wifi status` and `cat /proc/dma` provide
failure diagnostics. No passwords are needed for discovery.

The path reads the firmware TLV API/capability profile, admits only
supported reduced UMAC scan layouts, sets antenna configuration, obtains
the current LAR profile, and intersects it with valid NVM channels
1–11. It creates an unassociated MAC context and, for older supported
APIs, an auxiliary station. There are no active probes, data TX, key
installation or association commands. RX frames must pass descriptor,
CRC, length, management-frame and channel checks. BSS entries are
deduplicated by BSSID and bounded to 16; scan completion must be a
matching, successful firmware notification. SSIDs are untrusted octets,
never interpreted as commands or terminal escape sequences.

The DMA command path reuses an owned scratch page with one outstanding
command at a time. Capability checks and device identity admission
remain mandatory. A command/transport failure stops the session or
quarantines pages if quiescence cannot be proved. Unsupported firmware
metadata or RF-kill at preflight leaves the initialized session alone.
The current DMA mode is still identity/untranslated; this change does
not enable a translated IOMMU domain. No automatic startup, unbounded
scan, or IRQ handler is added.

The original Rust wire encoders use interface facts from Linux v6.12
iwlwifi fw/file.h and fw/api/{scan,rx,nvm-reg,mac,sta,context}.h and
pcie/tx-gen2.c. No Linux driver implementation is imported.

## Validation

- `make -C userspace/network host-check all`
- `make -C userspace/desktop host-check all`
- `bash tools/check-ax200.sh` (requires Rust; includes offline wire tests)
- Fresh bare-metal scan using the commands above.

Association, authentication, EAPOL data transport, key installation,
full wpa_supplicant driver binding, IP sockets, DHCP and DNS remain
separate tasks. The link is reported down, even after a successful scan.
