#!/usr/bin/env python3
"""Enter a real GNU/Mirage userspace from Linux using a bootable QFS disk.

Linux chroot changes path lookup, not syscall ABI. A Mirage kernel is required
for Mirage's ELF runtime. By default QEMU writes only a temporary overlay.
"""
import argparse
import os
from pathlib import Path
import shutil
import stat
import struct
import subprocess
import tempfile


def regular_file(value):
    path = Path(value).resolve(strict=True)
    if not stat.S_ISREG(path.stat().st_mode):
        raise ValueError(f"expected regular disk/firmware image, not device: {path}")
    return path


def validate_disk(image):
    # Reject raw root partitions, ISO files, and wrong GPT partition types.
    length = image.stat().st_size
    with image.open("rb") as stream:
        stream.seek(512)
        head = stream.read(512)
        if len(head) != 512 or head[:8] != b"EFI PART":
            raise ValueError("expected a Mirage USB GPT image")
        table, count, size = struct.unpack_from("<QII", head, 72)
        if count < 2 or size != 128 or (table + 1) * 512 > length:
            raise ValueError("invalid GPT entry geometry")
        stream.seek(table * 512 + size)
        part = stream.read(size)
        if len(part) != size or part[:16] != bytes.fromhex("5152494d5346524d89524f4f54000001"):
            raise ValueError("second GPT partition is not Mirage QFS")
        first, last = struct.unpack_from("<QQ", part, 32)
        if first < 2 or last < first or (last + 1) * 512 > length:
            raise ValueError("invalid QFS partition range")
        stream.seek(first * 512)
        if stream.read(8) != b"MIRQFS\0\0":
            raise ValueError("QFS superblock magic is missing")


def option_path(path):
    # QemuOpts uses a doubled comma to escape a path's literal comma.
    return str(path).replace(",", ",,")


def command(args, image, code, nvram):
    cmd = [
        args.qemu, "-machine", "q35", "-accel", args.accel,
        "-cpu", "host" if args.accel == "kvm" else "max",
        "-m", str(args.memory), "-smp", str(args.cpus),
        "-drive", f"if=pflash,format=raw,readonly=on,file={option_path(code)}",
        "-drive", f"if=pflash,format=raw,file={option_path(nvram)}",
        "-device", "qemu-xhci,id=xhci,p2=0,p3=4",
        "-drive", f"if=none,id=stick,format=raw,file={option_path(image)}",
        "-device", "usb-storage,bus=xhci.0,drive=stick,bootindex=1",
        "-nic", "none", "-display", "none", "-serial", "mon:stdio", "-no-reboot",
    ]
    if not args.write:
        cmd += ["-snapshot"]
    return cmd


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", help="offline regular Mirage USB GPT image (not /dev/sdX)")
    parser.add_argument("--write", action="store_true", help="persist guest changes to the image")
    parser.add_argument("--accel", choices=["tcg", "kvm"], default="tcg")
    parser.add_argument("--memory", type=int, default=2048, metavar="MIB")
    parser.add_argument("--cpus", type=int, default=4)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--ovmf-code", default="/usr/share/OVMF/OVMF_CODE_4M.fd")
    parser.add_argument("--ovmf-vars", default="/usr/share/OVMF/OVMF_VARS_4M.fd")
    args = parser.parse_args()
    if args.memory <= 0 or args.cpus <= 0:
        parser.error("memory and cpus must be positive")
    try:
        image = regular_file(args.image)
        validate_disk(image)
        code = regular_file(args.ovmf_code)
        vars_template = regular_file(args.ovmf_vars)
        if args.accel == "kvm" and not os.access("/dev/kvm", os.R_OK | os.W_OK):
            raise ValueError("KVM not accessible; omit --accel kvm for TCG")
        if args.write and not os.access(image, os.W_OK):
            raise ValueError("image is not writable")
        print("Entering GNU/Mirage (QEMU). Ctrl+A then X exits.", flush=True)
        print("Persistent image writes enabled." if args.write else "Temporary overlay; guest changes discarded on exit.", flush=True)
        if args.write:
            print("Run sync inside Mirage before exiting.", flush=True)
        with tempfile.TemporaryDirectory(prefix="mirage-enter-") as temp:
            nvram = Path(temp) / "vars.fd"
            shutil.copyfile(vars_template, nvram)
            return subprocess.call(command(args, image, code, nvram))
    except (OSError, ValueError) as error:
        parser.exit(1, f"qfs-enter: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
