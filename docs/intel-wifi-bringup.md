# Intel AX200 and dual-stack networking: initial bring-up

This change adds PCI bridge discovery, AX200 identification, Intel TLV ucode
parsing and firmware staging, and independent IPv4/IPv6/UDP packet codecs.
It does not perform firmware DMA, start the device, associate, or transmit.
No fake network-online state is produced. Boot does not depend on Wi-Fi.

```sh
make install-intel-firmware FIRMWARE_DIR=/lib/firmware
export MIRAGE_FEATURES="$MIRAGE_FEATURES hw-intel-wifi"
make iso
```

Firmware is supplied locally by the operator, not committed. Check the Intel
redistribution license before distributing an ISO. Compressed host firmware
requires xz or zstd. The API-72 filename is an initial AX200 candidate, not
proof that any particular firmware build or board revision is compatible.

Tests: cargo test --lib kernel::services::network (host target). Packet
codecs validate lengths and checksums; IPv4 fragments, IPv6 extensions and
jumbograms are not supported. No DHCP, ARP, NDP, TCP, routing, WPA or DNS.
The existing socket IPC uses client virtual pointers and needs a validated
copy/shared-memory request/reply protocol before a real netd is enabled.
Next hardware work: capability-scoped MMIO, DMA and IRQ, AX200 transport
reset, firmware section upload, ALIVE notification, command queues, scan,
association and authentication. QEMU does not emulate AX200; use physical
hardware or appropriately isolated PCI passthrough for device tests.
