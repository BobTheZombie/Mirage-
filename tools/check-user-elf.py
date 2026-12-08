"""Reject incompatible static userspace ELF before boot packaging."""
import struct
import sys
from pathlib import Path

LIMIT = 0x0000800000000000

def validate(image):
    if len(image) < 64 or image[:6] != b"\x7fELF\x02\x01":
        raise ValueError("expected little-endian ELF64")
    kind, machine = struct.unpack_from("<HH", image, 16)
    if (kind, machine) != (2, 62):
        raise ValueError("expected x86-64 ET_EXEC")
    entry, phoff = struct.unpack_from("<QQ", image, 24)
    entsize, count = struct.unpack_from("<HH", image, 54)
    if not 0 < entry < LIMIT:
        raise ValueError(f"non-user entry {entry:#x}")
    if entsize != 56 or not count or phoff + count * entsize > len(image):
        raise ValueError("invalid program header table")
    ranges = []
    executable = False
    for i in range(count):
        typ, flags, off, addr, _, filesz, memsz, align = struct.unpack_from(
            "<IIQQQQQQ", image, phoff + i * entsize)
        if typ in (2, 3):
            raise ValueError("dynamic ELF or interpreter unsupported")
        if typ != 1:
            continue
        if (not memsz or addr < 4096 or addr + memsz > LIMIT or
                filesz > memsz or off + filesz > len(image) or
                (align > 1 and (align & (align - 1) or addr % align != off % align))):
            raise ValueError(f"invalid PT_LOAD {i}")
        if flags & 3 == 3:
            raise ValueError("writable executable segment")
        start, end = addr & ~4095, (addr + memsz + 4095) & ~4095
        if any(start < b and a < end for a, b in ranges):
            raise ValueError("overlapping PT_LOAD pages")
        ranges.append((start, end))
        executable |= bool(flags & 1 and addr <= entry < addr + memsz)
    if not ranges or len(ranges) > 8 or not executable:
        raise ValueError("entry not in executable PT_LOAD or invalid segment count")
    return entry

def main():
    if len(sys.argv) < 2:
        raise SystemExit("usage: check-user-elf.py ELF ...")
    for arg in sys.argv[1:]:
        try:
            entry = validate(Path(arg).read_bytes())
        except (ValueError, OSError) as error:
            raise SystemExit(f"{arg}: {error}")
        print(f"{arg}: static userspace ELF entry={entry:#x} OK")

if __name__ == "__main__":
    main()
