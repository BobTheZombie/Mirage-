"""Build small ports from actual upstream GNU release sources, never host binaries."""
import pathlib
import re
import sys
import tarfile
kind, archive, output = sys.argv[1:]
if kind not in ("hello", "true", "echo", "printenv", "basename", "dirname"):
    raise SystemExit("unsupported bootstrap port")
member = "hello-2.10/src/hello.c" if kind == "hello" else f"coreutils-8.32/src/{kind}.c"
with tarfile.open(archive) as tar:
    f = tar.extractfile(member)
    if f is None:
        raise SystemExit("missing upstream source")
    s = f.read().decode()
def replace(old,new):
    global s
    if s.count(old) != 1:
        raise SystemExit("upstream source mismatch: " + old)
    s = s.replace(old,new)
# Keep original GPL notices and source; substitute only unavailable Gnulib
# integration and wide-character output with the bootstrap C-locale adapter.
s = re.sub(r'^\s*#\s*include\s+[^\n]+', '', s, flags=re.M)
if kind == "hello":
    replace("  wchar_t *mb_greeting;\n  size_t len;", "")
    start = s.index("  len = mbsrtowcs(")
    end = s.index("  free(mb_greeting);", start) + len("  free(mb_greeting);")
    s = s[:start] + '  if (puts(greeting_msg) == EOF) return EXIT_FAILURE;' + s[end:]
    replace("  atexit (close_stdout);", "")
    # Avoid the upstream out-of-bounds argv[optind] on invalid options.
    replace('argv[optind]);','optind < argc ? argv[optind] : "invalid option");')
    replace("      print_help ();\n    }","      print_help ();\n      return EXIT_FAILURE;\n    }")
    prefix = '#define MIRAGE_GNU_HELLO 1\n'
else:
    if kind == "true":
        replace("      atexit (close_stdout);", "")
    else:
        replace("  atexit (close_stdout);", "")
    prefix = '#define MIRAGE_GNU_COREUTILS 1\n'
pathlib.Path(output).write_text(prefix + '#include "port.h"\n' + s)
