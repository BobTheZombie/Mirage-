#!/usr/bin/env python3
"""Boot a disposable copy of a Mirage USB GPT image and check persistence.

This is a QEMU/OVMF regression, not a physical hardware or throughput test.
The input image is never writable by QEMU; only regular temporary files are used.
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import selectors
import shutil
import struct
import subprocess
import tempfile
import time

PROFILES = {
    "usb2": (4, 0, b"3", b"512/512"),
    "usb3": (0, 4, b"4", b"1024/1024"),
    "multi": (0, 4, b"4", b"1024/1024"),
}
FAIL = re.compile(rb"kernel page fault is fatal|\[QFS\] USB root partition missing")


class Serial:
    def __init__(self, args, log, timeout):
        self.proc = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, bufsize=0)
        self.log = log
        self.timeout = timeout
        self.pending = b""
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.proc.stdout, selectors.EVENT_READ)

    def expect(self, pattern):
        deadline = time.monotonic() + self.timeout
        regex = re.compile(pattern)
        while True:
            if FAIL.search(self.pending):
                raise RuntimeError("guest reported a fatal fault or missing root")
            match = regex.search(self.pending)
            if match:
                self.pending = self.pending[match.end():]
                return
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not self.selector.select(remaining):
                raise RuntimeError(f"timed out waiting for {pattern!r}")
            data = os.read(self.proc.stdout.fileno(), 65536)
            if not data:
                raise RuntimeError(f"QEMU exited while waiting for {pattern!r}")
            self.log.write(data)
            self.log.flush()
            self.pending += data

    def command(self, line):
        self.proc.stdin.write(line.encode("ascii") + b"\n")
        self.proc.stdin.flush()

    def close(self):
        self.selector.close()
        if self.proc.poll() is None:
            # Terminate the VM after its guest sync completed. Start a fresh
            # process on the same disk to test persistence across a cold boot.
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.proc.stdin.close()
        self.proc.stdout.close()


def regular_file(path):
    path = Path(path).resolve(strict=True)
    if not path.is_file():
        raise ValueError(f"expected a regular file: {path}")
    return path


def root_range(image):
    """Read the second GPT entry from the actual Mirage disk image."""
    with image.open("rb") as stream:
        stream.seek(512)
        header = stream.read(512)
        if len(header) != 512 or header[:8] != b"EFI PART":
            raise ValueError("input is not a GPT disk image")
        table, count, entry_size = struct.unpack_from("<QII", header, 72)
        if count < 2 or entry_size != 128:
            raise ValueError("unexpected GPT entry geometry")
        stream.seek(table * 512 + entry_size)
        entry = stream.read(entry_size)
        if entry[:16] != bytes.fromhex("5152494d5346524d89524f4f54000001"):
            raise ValueError("second partition is not Mirage QFS")
        first, last = struct.unpack_from("<QQ", entry, 32)
        if first > last or (last + 1) * 512 > image.stat().st_size:
            raise ValueError("QFS partition exceeds disk image")
        return first * 512, (last - first + 1) * 512


def file_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run_profile(args, name, logdir):
    p2, p3, speed, packet = PROFILES[name]
    marker = f"mirage-usb-boot-check-{name}"
    digest = hashlib.sha256((marker + "\n").encode()).hexdigest()
    with tempfile.TemporaryDirectory(prefix=f"{name}-", dir=logdir) as temp:
        temp = Path(temp)
        image = temp / "stick.img"
        nvram = temp / "ovmf-vars.fd"
        subprocess.run(["cp", "--sparse=always", str(args.image), str(image)], check=True)
        shutil.copyfile(args.ovmf_vars, nvram)
        qemu = [args.qemu, "-machine", "q35,accel=tcg", "-cpu", "max", "-m", "1024",
                "-smp", "2", "-drive", f"if=pflash,format=raw,readonly=on,file={args.ovmf_code}",
                "-drive", f"if=pflash,format=raw,file={nvram}", "-nic", "none",
                "-display", "none", "-serial", "stdio", "-monitor", "none", "-no-reboot"]
        if args.hda_smoke:
            # Emulated physical HDA stream; the none backend consumes audio
            # without claiming host sound output.
            qemu += ["-audiodev", "none,id=hda-test", "-device", "ich9-intel-hda,id=hda",
                     "-device", "hda-output,bus=hda.0,audiodev=hda-test"]
        if args.qemu_data:
            qemu += ["-L", str(args.qemu_data)]
        if name == "multi":
            # Deliberately place a non-Mirage BOT disk on the first controller.
            decoy = temp / "decoy.img"
            with decoy.open("wb") as stream:
                stream.truncate(8 * 1024 * 1024)
            qemu += ["-device", "qemu-xhci,id=decoy,p2=4,p3=0,addr=0x2",
                     "-drive", f"if=none,id=decoydisk,format=raw,file={decoy}",
                     "-device", "usb-storage,bus=decoy.0,drive=decoydisk",
                     "-device", f"qemu-xhci,id=xhci,p2={p2},p3={p3},addr=0x3"]
            decoy_before = file_digest(decoy)
        else:
            qemu += ["-device", f"qemu-xhci,id=xhci,p2={p2},p3={p3}"]
        qemu += ["-drive", f"if=none,id=stick,format=raw,file={image}",
                 "-device", "usb-storage,bus=xhci.0,drive=stick,bootindex=1"]

        for boot in (1, 2):
            logpath = logdir / f"{name}-boot{boot}.log"
            try:
                with logpath.open("wb") as log:
                    serial = Serial(qemu, log, args.timeout)
                    try:
                        serial.expect(rb"mirage:/# ")
                        if args.hda_smoke and boot == 1:
                            serial.command("audio-smoke --physical; cat /proc/audio")
                            serial.expect(rb"audio-smoke: PASS \(physical PCM link retirement; confirm audible tone\)")
                            serial.expect(rb"hda_completed_bytes: 192000(?:\r|\n|\\n)")
                            serial.expect(rb"mirage:/# ")
                        if args.python_smoke and boot == 1:
                            serial.command("python3 /usr/bin/python-smoke.py; echo python_status=$?")
                            serial.expect(rb"python-smoke: PASS \(native CPython, stdlib ZIP, entropy, math, clock, QFS\)")
                            serial.expect(rb"(?:\r*\n|\\n)python_status=0\r*\n")
                            serial.expect(rb"mirage:/# ")
                        if boot == 1:
                            serial.command(f"printf '{marker}\\n' > /tmp/usb-boot-check; sync; "
                                           "echo sync_status=$?; sha256sum /tmp/usb-boot-check; "
                                           "cat /etc/mtab")
                            serial.expect(rb"(?:\r*\n|\\n)sync_status=0\r*\n")
                        else:
                            serial.command("cat /tmp/usb-boot-check; sha256sum /tmp/usb-boot-check; "
                                           "cat /etc/mtab")
                            serial.expect(rb"(?:\r*\n|\\n)" + marker.encode() + rb"\r*\n")
                        serial.expect(digest.encode() + rb" +/tmp/usb-boot-check")
                        serial.expect(rb"usb0p2 / qfs rw 0 0")
                        serial.expect(rb"mirage:/# ")
                    finally:
                        serial.close()
                data = logpath.read_bytes()
                for gate in (b"USB STORAGE [ONLINE]", b"[QFS] writable native root mounted on usb0p2",
                             b"BASH [SPAWNED]"):
                    if gate not in data:
                        raise RuntimeError(f"missing boot gate: {gate!r}")
                if not re.search(rb"\[usb bot\] port=\d+ speed=" + speed + rb" packet=" + packet, data):
                    raise RuntimeError("expected USB transport not observed")
                if name == "multi" and b"no valid QFS disk on this controller" not in data:
                    raise RuntimeError("decoy controller was not observed and rejected")
                print(f"{name}: cold boot {boot} PASS, SHA256={digest}", flush=True)
            except Exception as error:
                raise RuntimeError(f"{name} boot {boot}: {error}; see {logpath}") from error

        start, length = root_range(image)
        partition = temp / "qfs.img"
        subprocess.run(["dd", f"if={image}", f"of={partition}", "iflag=skip_bytes,count_bytes",
                        f"skip={start}", f"count={length}", "bs=4M", "conv=sparse",
                        "status=none"], check=True)
        result = subprocess.run([str(args.qfsprogs), "fsck", str(partition)],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        (logdir / f"{name}-fsck.log").write_bytes(result.stdout)
        if result.returncode or b"fsck: clean" not in result.stdout:
            raise RuntimeError(f"{name}: offline fsck failed")
        if name == "multi" and file_digest(decoy) != decoy_before:
            raise RuntimeError("decoy disk was modified")
        print(f"{name}: offline fsck PASS", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=Path("build/mirage-usb.img"))
    parser.add_argument("--qfsprogs", type=Path, default=Path("target/debug/qfsprogs"))
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--qemu-data", type=Path, help="optional QEMU firmware data directory")
    parser.add_argument("--ovmf-code", type=Path, default=Path("/usr/share/OVMF/OVMF_CODE_4M.fd"))
    parser.add_argument("--ovmf-vars", type=Path, default=Path("/usr/share/OVMF/OVMF_VARS_4M.fd"))
    parser.add_argument("--log-dir", type=Path, default=Path("build/usb-qemu-check"))
    parser.add_argument("--profile", choices=PROFILES, action="append",
                        help="repeat for multiple profiles (default: usb2 and usb3)")
    parser.add_argument("--hda-smoke", action="store_true", help="attach emulated HDA and require physical PCM link retirement")
    parser.add_argument("--python-smoke", action="store_true", help="require native CPython smoke success before persistence test")
    parser.add_argument("--timeout", type=float, default=120, help="seconds per serial gate")
    args = parser.parse_args()
    args.image = regular_file(args.image)
    args.ovmf_code = regular_file(args.ovmf_code)
    args.ovmf_vars = regular_file(args.ovmf_vars)
    args.qfsprogs = regular_file(args.qfsprogs)
    root_range(args.image)
    if args.timeout <= 0:
        parser.error("timeout must be positive")
    args.log_dir.mkdir(parents=True, exist_ok=True)
    logs = Path(tempfile.mkdtemp(prefix="run-", dir=args.log_dir.resolve()))
    print(f"USB boot logs: {logs}", flush=True)
    initial = file_digest(args.image)
    for name in dict.fromkeys(args.profile or ["usb2", "usb3"]):
        run_profile(args, name, logs)
    if file_digest(args.image) != initial:
        raise RuntimeError("source image changed during tests")
    print("USB boot regression PASS; source image unchanged", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"USB boot regression FAILED: {error}")
