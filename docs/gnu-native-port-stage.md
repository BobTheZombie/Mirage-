# Native GNU port increment

> Historical native-port increment. Later implementations are described in [GNU userspace expansion](gnu-userspace-expansion.md), [console job control](posix-job-control.md) and [Building from main](building.md). The limitation list below is specific to this earlier increment.

Build: `make gnu-sysroot-check`. To attempt the full upstream source
build and installation, unpack verified releases as described in
gnu-userspace-expansion.md and run:

    make gnu-port-install GNU_PORT=grep
    make inspiron5505-iso GNU_FULL_PORTS="coreutils grep sed bash"

The opt-in list is strict: configure, make, and static ELF checks must all
succeed. The manifest stages selected actual upstream executables, not host
binaries; the default bootstrap remains available. Use a clean rootfs staging
directory when changing the opt-in list. No package build or runtime success
is asserted by adding these targets.

Implemented in this increment: C/POSIX locale selection and collation,
Gnulib string primitives, filesystem wrappers (renameat/linkat/symlinkat/
readlinkat/truncate), limited fcntl, ERE backreferences and case-insensitive
backreference matching, byte-oriented TRE matching, integer SysV setjmp and
longjmp, cooperative pipe/console I/O, and smoke cases.

Limitations: locale is C/POSIX only; GNU re_* API and binary NUL matching
are not complete. Filesystem wrappers depend on underlying filesystem
support; symlink resolution, ownership, temporary-file safety, open mode,
and metadata preservation need independent acceptance. F_SETFL/O_NONBLOCK,
SIGPIPE, interruptible waits, canonical terminal line discipline, termios,
and stopped/continued child reporting are not complete. The native console now supports a bounded opt-in canonical line discipline, echo/edit, VEOF, CR translation, immediate termios get/set, and foreground SIGINT/SIGQUIT. Unsupported settings (including VSUSP and timed reads) fail rather than pretending to work.
The libc read/write retries yield rather than registering scheduler waiters.
READ argument 3 = 1 selects waitable console input (EAGAIN when empty, zero on actual EOF); legacy raw console read remains a polling API. Nonlocal jumps do not unwind a
kernel signal frame; sigsetjmp/siglongjmp remain pending. No SSE/TLS claim.
Full Coreutils/Grep/Sed/Bash are not considered ported until actual build
and native ring-3 acceptance pass.
