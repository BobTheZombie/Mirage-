# POSIX runtime bring-up
TRE from musl 1.2.5 is integrated into libc with ASCII C locale only. The
SDK exposes regex.h regcomp/regexec/regfree/regerror. GNU-specific regex
extensions and full Grep/Sed builds are not yet supported.
Anonymous private mmap/munmap use a dedicated lower-half mapping ABI (260/261);
only read or read/write, exact whole mapping unmap, no fixed/file/shared maps,
no mprotect, no SMP mutation synchronization. Small malloc allocations stay in
the bootstrap arena and larger allocations use anonymous mappings. Available
memory remains bounded by the kernel heap and mapping tables.
Fork eagerly copies mappings, including dynamic allocations. Exec uses the
caller credentials and resets caught signal dispositions. Signal handlers
use a kernel-saved context and executable user restorer; nested handlers,
SA flags, stop/continue, job-control stop status, canonical line discipline,
termios, PTYs and async preemption are not implemented. kill is constrained
to same-session matching credentials (or self), PID1 protected. Terminal
foreground transfer supports same-session groups, a controller reclaim path,
getpgid/getpgrp and framebuffer TIOCGWINSZ; automatic Terminator launch retains
its single-child foreground policy.
Run fresh ISO with MIRAGE_REUSE_IMAGE=0 and run gnu-smoke and posix-process.
Expected: both exit 0, posix-process proves handler return, fork private data,
exec environment and exit status. No runtime verification is claimed until
these execute in QEMU. Build failure or runtime assertion must be investigated
before enabling full GNU package ports.
