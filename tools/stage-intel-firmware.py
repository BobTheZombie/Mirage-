"""Stage local AX200 firmware, never download or redistribute automatically."""
import hashlib
import pathlib
import shutil
import subprocess
import sys
import struct
src, dst = map(pathlib.Path, sys.argv[1:])
names = ("iwlwifi-cc-a0-72.ucode", "iwlwifi-cc-a0.pnvm")
dst.mkdir(parents=True, exist_ok=True)
for name in names:
    candidates = [src / folder / (name + suffix) for folder in ("", "intel/iwlwifi") for suffix in ("", ".zst", ".xz")]
    source = next((p for p in candidates if p.is_file()), None)
    if source is None:
        if name.endswith(".pnvm"):
            print("Optional PNVM absent:", name)
            (dst / name).unlink(missing_ok=True)
            continue
        raise SystemExit("Missing required firmware: " + name)
    if source.suffix in (".xz", ".zst"):
        data = subprocess.check_output(["xz" if source.suffix == ".xz" else "zstd", "-dc", str(source)])
    else:
        data = source.read_bytes()
    if not data or len(data) > 16 * 1024 * 1024:
        raise SystemExit("Invalid firmware size: " + name)
    if name.endswith(".ucode") and (len(data) < 88 or data[:8] != bytes.fromhex("0000000049574c0a")):
        raise SystemExit("Invalid Intel TLV firmware header")
    if name.endswith(".ucode"):
        offset = 88
        records = 0
        while offset < len(data):
            if len(data) - offset < 8:
                raise SystemExit("Truncated Intel TLV record header")
            _, size = struct.unpack_from("<II", data, offset)
            offset += 8 + ((size + 3) & ~3)
            if offset > len(data):
                raise SystemExit("Truncated Intel TLV record payload")
            records += 1
        if not records:
            raise SystemExit("Intel firmware has no TLV records")
    target = dst / name
    temp = target.with_suffix(target.suffix + ".new")
    temp.write_bytes(data)
    temp.replace(target)
    print(name, len(data), hashlib.sha256(data).hexdigest())
for name in ("LICENCE.iwlwifi_firmware", "LICENSE.iwlwifi_firmware"):
    if (src / name).is_file():
        shutil.copyfile(src / name, dst / name)
