#!/usr/bin/env python3
"""Restore libiberty's pre-2023 fallback on GCC 14.2.0 and Binutils 2.41.

Without realpath, canonicalize_file_name or Windows support, the upstream
lrealpath function otherwise falls off its end with no return value.
"""
import argparse
import re
from pathlib import Path

MARKER = "/* Mirage: restore libiberty's portable filename fallback. */"
TAIL = re.compile(r"(?m)^#endif[ \t]+//[ \t]*_WIN32[ \t]*\n}[ \t]*\n?\Z")

def patch_lrealpath(source):
    path = Path(source) / "libiberty/lrealpath.c"
    text = path.read_text()
    if MARKER in text:
        if text.count(MARKER) != 1 or MARKER + "\n  return strdup (filename);" not in text:
            raise SystemExit("Malformed existing Mirage lrealpath patch: " + str(path))
        return False
    if not re.search(r"(?m)^lrealpath \(const char \*filename\)", text):
        raise SystemExit("Unexpected lrealpath signature: " + str(path))
    match = TAIL.search(text)
    if not match:
        raise SystemExit("Unexpected affected libiberty lrealpath tail: " + str(path))
    original = match.group()
    replacement = original.replace("}", "  " + MARKER + "\n  return strdup (filename);\n}", 1)
    path.write_text(text[:match.start()] + replacement + text[match.end():])
    print("Restored libiberty lrealpath fallback:", path, flush=True)
    return True

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    patch_lrealpath(parser.parse_args().source)
