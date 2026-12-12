# Dell Inspiron 5505 bring-up

Target: Ryzen 5 4500U Renoir, optionally Intel AX200 (other WLAN cards exist).
Dell reference: https://www.dell.com/en-us/shop/laptops/inspiron-15-laptop/spd/inspiron-15-5505-laptop

Build: `make inspiron5505-iso`. Optional firmware: `make install-intel-firmware`
before the ISO build. Alternatively use `CONFIG_FILE=configs/inspiron-5505.mirage.conf`
with menuconfig. The profile does not verify SMBIOS identity, and PCI candidates
do not establish driver readiness.

| Hardware | Current scope |
|---|---|
| Ryzen 4500U / Renoir | CPU and platform discovery |
| AMD Radeon | PCI inventory, framebuffer console, no native modesetting |
| AX200 | PCI identification, firmware staging/parser only |
| NVMe | Existing experimental read path; opt in with hw-nvme |
| xHCI | Existing experimental transport; disabled pending mapping fix |
| Realtek ALC3204 | HDA controller candidate only; codec/PCM driver needed |
| Touchpad | I2C HID/ACPI enumeration and input driver needed |
| Bluetooth | USB HCI transport and firmware needed |
| Battery, lid, thermal, backlight | ACPI/AML and EC policy needed |
| Webcam, SD reader | Hardware IDs and class drivers needed |

No invented PCI IDs for vendor-dependent components. Capture on the actual host:
```sh
lspci -nnk
lsusb
lsblk -o NAME,TRAN,MODEL,SIZE
cat /sys/class/dmi/id/{sys_vendor,product_name}
cat /proc/asound/card*/codec* | grep -E 'Codec:|Vendor Id:'
```

Enable experimental features individually after baseline QEMU acceptance.
QEMU does not prove laptop peripheral operation. No hardware acceptance claimed.
