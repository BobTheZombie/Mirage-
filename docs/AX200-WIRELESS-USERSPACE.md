# AX200 unified initialization and native wireless tools

The existing `mirage-netcheck --start-firmware` still tests ALIVE and
stops the NIC. The new opt-in operation `mirage-wifi enable` retains
a successful API 72 AX200 firmware session. It uses command queue 0,
checks responses against each submitted command, consumes/reposts RFH
buffers, waits for INIT_COMPLETE, and validates NVM_GET_INFO and the
MAC address. Unknown ALIVE/PNVM requirements fail closed. No command to
scan, associate, send data, or install keys is issued.

This is a hardware bring-up path, not yet a network interface. It requires
the same verified identity DMA admission and supervisor capabilities as
the ALIVE test. Pages are kernel-owned and stay pinned during the session.
There is no translated IOMMU domain. Poll the session explicitly with
`mirage-wifi poll` and stop it with `mirage-wifi disable`. Do not enable
other IOMMU test programming while the session is running. An unconfirmed
stop quarantines the frames until reboot. Neither startup nor polling is
automatic, and this implementation does not register an interrupt handler.

## Build and test

```sh
bash tools/check-ax200.sh
make -C userspace/network host-check
make -C userspace/desktop host-check
```

Include `NETWORK_TOOLS=1 WIFI_FIRMWARE=1 DESKTOP=1` in the existing
accelerated USB QFS build to stage the firmware, tools, and desktop.
The `wpa_passphrase` utility comes from the BSD-licensed hostap project:
the SHA1/HMAC/PBKDF2 implementation is vendored, and the CLI is adapted
for Mirage. It derives a real WPA2 PSK, hex-encodes the SSID, and does
not emit a cleartext passphrase comment. Its output is sensitive key
material; do not paste real keys into bug reports. Prefer reading the
password from a trusted terminal or pipe, not a command-line argument.
The desktop reports both firmware state and the distinction between
the key utility and the not-yet-bound supplicant.

```sh
mirage-wifi enable
mirage-wifi status
mirage-wifi poll
mirage-wifi disable
```

Expected success milestones (only hardware can establish them):
`ax200_host_commands: 3`, `ax200_host_responses: 3`,
`ax200_init_complete: true`, `ax200_nvm: ...`,
`wifi_transport: host-command-ready`. Link stays down.
On failure collect `mirage-wifi status` and `cat /proc/dma`.

## Remaining supplicant and wireless tool port work

Linux `iw` uses nl80211/genetlink and Wireless Tools uses WEXT ioctls.
Neither interface exists in Mirage. The full upstream wpa_supplicant
needs a Mirage-native driver backend (scan/results, association,
authentication, key install, event loop, EAPOL/send/receive), a
functional packet interface, socket support, and verified crypto.
AF_INET and DHCP integration are also required for Internet access.
No Linux binary is substituted for a native driver. The pre-existing
optional `WPA_SUPPLICANT=1` packaging still requires a supplied genuine
Mirage binary and license; leave it off until a real backend is available.

## Provenance

Intel protocol facts: Linux v6.12 iwlwifi fw/api/{alive,cmdhdr,nvm-reg}.h,
pcie/{rx,tx-gen2}.c, cfg/22000.c and mvm/fw.c. Mirage driver is original
Rust, not a copy of Linux driver source.
The vendored hostap source snapshot is from greearb/hostap-ct (master),
file blobs:
- src/crypto/sha1.c: 76d7a68f26109155318f3ef136a80170065dde67
- src/crypto/sha1-internal.c: ffa04df017e37817dbf506b45bd989c0c3c61ae8 (unused md5.h include removed)
- src/crypto/sha1-pbkdf2.c: d2bdc95e5c98fd98e5e322e242f2d2edf2488f0e
- wpa_supplicant/wpa_passphrase.c: ea2005c12ce5df2632a0273f3910cf6a34ebb69a (adapted CLI)
See userspace/network/hostap/README for original license.
