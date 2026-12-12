# GNU/Mirage bootstrap C sysroot (x86_64)
 
This SDK is the source-level C/GNU/POSIX compatibility layer. It is built
separately from the existing kernel-linked Rust libc shims. It does not expose
Linux syscall numbers or identify as glibc. No host libc is linked.

From the repository root:

```sh
make gnu-sysroot
make gnu-sysroot-check
```

The sysroot is staged in `build/sysroot/usr/{include,lib}`, with
`libc.a` and `crt0.o`. The compile/link check builds a real static x86-64
ELF at `build/libmirage/gnu-smoke`. Use a host GCC targeting x86-64 ELF
(or set CC to a compatible cross compiler):

```sh
S="$PWD/build/sysroot"
gcc -m64 -mgeneral-regs-only -mno-red-zone -ffreestanding -fno-builtin \
    -fno-pie -fno-stack-protector -nostdinc -I"$S/usr/include" \
    -nostdlib -static -no-pie -Wl,-e,_start "$S/usr/lib/crt0.o" \
    hello.c "$S/usr/lib/libc.a" -o hello
```

`#include <stdio.h>` and `int main(void) { return puts("Hello GNU/Mirage") < 0; }`
is a starting program. The loader expects a static ELF, not a Linux binary.
Install the SDK separately from the boot image; `make gnu-sysroot-check`
does not execute ELF files on the Linux host (their syscall numbers differ).

## Coverage / limitations

- C compiler builtin type headers, integer types, LP64 POSIX types, errno,
  descriptor I/O, metadata, paths, directory streams, C-locale strings and
  character classification, allocation, environment lookup and basic stdio.
- Shared syscall constants and encoded-error translations are generated from
  the Rust ABI. Kernel CStat/CDirEntry/Timespec layout is checked in the smoke
  source. Directory iteration translates record counts rather than assuming a
  Linux getdents64 byte count.
- The allocator uses a bounded 128 KiB per-process arena, 256 live blocks,
  alignment at most 4096; no kernel backing pointers or TLS. It is not
  thread-safe. Stdio is unbuffered; printf supports only plain integer,
  pointer, string, character and percent conversions (l/ll/z/j); unsupported
  formatting fails with ENOTSUP. Only monotonic clock is exposed; kernel
  realtime semantics are not established. Kernel path/name bounds, read-only
  mounts, descriptor limits and creation-mode limitations still apply.
- No dynamic linker, glibc binary ABI, locale, floating point formatting,
  fork/exec/wait wrappers, signals, sockets, pthreads, mmap, full stdio,
  autotools target recognition or libm yet. _GNU_SOURCE is accepted but does
  not promise all GNU extensions; configure probes must detect actual support.
  Existing kernel syscall slots do not prove full userspace behavior.
- Host compile/link checks are not QEMU acceptance. The smoke executable
  must be installed in a fresh boot root and launched by an authorized
  supervisor to verify ring-3 execution; do not run it as a Linux program.


- GNU utility portability helpers: getopt/getopt_long (POSIX ordering, short
  clusters, long options and unique prefixes; no GNU argv permutation),
  endian/byteswap, alloca, stdalign, stdnoreturn, sys/param.
