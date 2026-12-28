#!/usr/bin/env python3
"""Stage user-installed Renoir firmware; never downloads or redistributes blobs."""
import argparse
import hashlib
import lzma
import pathlib
import struct
import subprocess
import tempfile

MAX_BLOB = 2 * 1024 * 1024
NAMES = tuple("renoir_" + n + ".bin" for n in (
    "asd", "sdma", "ce", "pfp", "me", "mec", "mec2", "rlc"
))

def container(data):
    if not 32 <= len(data) <= MAX_BLOB:
        raise ValueError("invalid firmware size")
    total, header, major, _, _, _, _, size, offset, _ = struct.unpack_from("<IIHHHHIIII", data)
    if (total != len(data) or not 32 <= header <= offset or not major
            or not size or offset % 4 or offset + size > total):
        raise ValueError("invalid AMD firmware container")

def bounded_read(path):
    if path.suffix == ".zst":
        with subprocess.Popen(["zstd", "-dc", "--", str(path)], stdout=subprocess.PIPE) as proc:
            data = proc.stdout.read(MAX_BLOB + 1)
            if len(data) > MAX_BLOB:
                proc.kill()
                raise ValueError("firmware exceeds size limit")
            if proc.wait():
                raise ValueError("zstd decompression failed")
    else:
        opener = lzma.open if path.suffix == ".xz" else open
        with opener(path, "rb") as stream:
            data = stream.read(MAX_BLOB + 1)
    container(data)
    return data

def stage(src, dst):
    blobs = {}
    # Validate every selected container before writing anything.
    for name in NAMES:
        candidates = [src / "amdgpu" / (name + suffix) for suffix in ("", ".xz", ".zst")]
        path = next((p for p in candidates if p.is_file()), None)
        if path is None:
            raise ValueError("missing Renoir firmware: " + name)
        blobs[name] = bounded_read(path)
    dst.mkdir(parents=True, exist_ok=True)
    for name, data in blobs.items():
        with tempfile.NamedTemporaryFile(dir=dst, delete=False) as stream:
            stream.write(data)
            temp = pathlib.Path(stream.name)
        temp.chmod(0o644)
        temp.replace(dst / name)
        print(name, len(data), hashlib.sha256(data).hexdigest())
    # Preserve the supplied license when available; not committed to Mirage.
    for name in ("LICENSE.amdgpu", "LICENCE.amdgpu", "LICENSE.amdgpu-firmware"):
        if (src / name).is_file():
            (dst / name).write_bytes((src / name).read_bytes())
            break

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=pathlib.Path)
    parser.add_argument("destination", type=pathlib.Path)
    args = parser.parse_args()
    try:
        stage(args.source, args.destination)
    except (OSError, ValueError, lzma.LZMAError) as exc:
        parser.exit(1, f"AMDGPU staging: {exc}\n")
