"""Generate C syscall constants directly from the shared Rust ABI."""
import pathlib
import re
import sys
src = pathlib.Path(sys.argv[1]).read_text()
out = pathlib.Path(sys.argv[2])
def enum(name):
    body = re.search(r"pub enum " + name + r"\s*\{([^}]+)\}", src).group(1)
    return re.findall(r"^\s*(\w+)\s*=\s*(\d+),", body, re.M)
calls = dict(enum("SyscallNumber"))
errors = enum("SyscallErrorCode")
aliases = re.findall(r"pub const MIRAGE_SYSCALL_(\w+): u64 = SyscallNumber::(\w+)\.raw\(\);", src)
lines = ["/* Generated from crates/mirage-abi/src/syscall.rs. */",
         "#ifndef _MIRAGE_ABI_NUMBERS_H", "#define _MIRAGE_ABI_NUMBERS_H",
         "#define MIRAGE_SYSCALL_ERROR_BIT (1UL << 63)"]
open_max = re.search(r"pub const MIRAGE_OPEN_MAX: usize = (\d+);", src).group(1)
lines.append(f"#define MIRAGE_OPEN_MAX {open_max}UL")
page_size = re.search(r"pub const MIRAGE_PAGE_SIZE: usize = (\d+);", src).group(1)
lines.append(f"#define MIRAGE_PAGE_SIZE {page_size}UL")
max_exec_args = re.search(r"pub const MIRAGE_MAX_EXEC_ARGS: usize = (\d+);", src).group(1)
lines.append(f"#define MIRAGE_MAX_EXEC_ARGS {max_exec_args}UL")
hostname_max = re.search(r"pub const MIRAGE_HOST_NAME_MAX: usize = (\d+);", src).group(1)
lines.append(f"#define MIRAGE_HOST_NAME_MAX {hostname_max}UL")
for alias, name in aliases:
    lines.append(f"#define MIRAGE_SYS_{alias} {calls[name]}UL")
for name, val in errors:
    lines.append(f"#define MIRAGE_ERR_{name} {val}UL")
# Fail loudly if the Rust error enum grows without a corresponding translation.
mapping = re.search(r"pub const fn linux_errno.*?match self \{(.*?)\n        \}", src, re.S).group(1)
mapped = {}
for names, eno in re.findall(r"((?:Self::\w+\s*\|\s*)*Self::\w+)\s*=>\s*MIRAGE_(E\w+),", mapping):
    for name in re.findall(r"Self::(\w+)", names):
        mapped[name] = eno
assert set(mapped) == {name for name, _ in errors}, "incomplete error translation"
lines.append("#define MIRAGE_ERROR_CASES " + " ".join(f"case MIRAGE_ERR_{name}: return {mapped[name]};" for name, _ in errors))
lines.append("#endif")
out.parent.mkdir(parents=True, exist_ok=True)
out.write_text("\n".join(lines) + "\n")

