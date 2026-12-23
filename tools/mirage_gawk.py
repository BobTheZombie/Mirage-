"""Private Gawk 5.3.1 source adaptation for native Mirage."""
import pathlib
import re
import shutil

def adapt_io(source):
    # Include after awk.h (which establishes feature macros/config.h).
    # fd_set is used by timeout handling even without socket support.
    anchor = re.compile(r'(?m)^[ \t]*#[ \t]*include[ \t]+"awk\.h"[^\n]*$')
    if len(list(anchor.finditer(source))) != 1:
        raise ValueError("Gawk 5.3.1 io.c awk.h include anchor changed")
    return anchor.sub(lambda m: m.group(0) +
        '\n#if defined(__MIRAGE__)\n#include <sys/select.h>\n#endif', source, count=1)

def prepare_gawk(source, destination):
    source, destination = pathlib.Path(source), pathlib.Path(destination)
    if destination.is_symlink():
        raise ValueError("refusing symlinked Gawk source directory")
    if not destination.exists():
        shutil.copytree(source, destination, symlinks=True)
    target = destination / "io.c"
    if target.is_symlink():
        raise ValueError("refusing symlinked Gawk io.c")
    updated = adapt_io((source / "io.c").read_text())
    if target.read_text() != updated:
        target.write_text(updated)
    return destination
