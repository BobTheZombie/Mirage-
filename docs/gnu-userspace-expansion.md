# GNU userspace expansion
Bootstrap ISO builds upstream Coreutils 8.32 true, false, echo, printenv,
basename and dirname plus GNU Hello and gnu-smoke. The narrow adapter
does not provide GNU option permutation, NLS or all Gnulib semantics.
Terminator preserves case, supports quoted arguments, and supplies PATH,
HOME, PWD, LANG, TERM and SHELL. The 2x bitmap terminal keeps boot UI small.
Libc adds environment mutation, atexit, getline/getdelim and cooperative
wait/waitpid; the fork wrapper is experimental and unverified.

> Incremental development history. For current mainline commands, including Bash on native QFS and explicit guest acceptance checks, see [Building from main](building.md). Earlier paragraphs describe the state of their respective increments, not the full current ABI.

Full package ports are deliberately not enabled by default. The build fetches and SHA256-verifies the bootstrap archives automatically. Use `make gnu-sources-all` to fetch and safely extract all pinned packages; `GNU_OFFLINE=1` requires a verified local cache. Existing unmarked extracted trees must be moved aside. Pinned source trees under sources/: coreutils-8.32, grep-3.11, sed-4.9,
bash-5.2 and Python-3.12.10. Run
`make gnu-port-probe GNU_PORT=grep` (or coreutils, sed, bash, python).
Use `make gnu-port-build GNU_PORT=grep` to attempt compilation after configure.
This runs actual configure with an SDK-only compiler and generic freestanding
cross host. Inspect build/ports/<package>/config.log. It is not a successful
port, and does not install binaries. Python requires a matching build Python
3.12; the SDK still lacks floating-point ABI, dynamic VM, libm and many APIs.

Remaining shared prerequisites: regex/locale and Gnulib portability;
getopt permutation, large-file and filesystem mutation semantics; safe execve
with inherited credentials, verified fork/exec, terminal EOF/blocking and
signals/job control; real clocks, poll, mmap, scalable allocator; pthread/TLS,
setjmp, floating point/SSE context, libm and CPython platform integration.
Do not enable -msse or remove -mgeneral-regs-only until MTSS saves extended
register state. Do not claim full GNU support until built and tested on Mirage.

## Full configured Coreutils and experimental Bash profile

Run `make gnu-full-coreutils` then `make gnu-bash` separately to isolate
configure/build errors. `make qemu-gnu-full` rebuilds the working SMP-next
ISO with both actual upstream packages and fails if any selected executable
is missing or invalid. The installer queries Coreutils' configured
`bin_PROGRAMS`, requires the baseline inventory and optional arch/hostname/
kill/uptime, and stages every listed executable (ginstall becomes install).
stdbuf is explicitly excluded because Mirage has no dynamic loader.
Package manifests track owned files so switching back to the bootstrap ISO
does not retain stale full-port programs. Bash is installed as /usr/bin/bash,
/bin/bash, /usr/bin/sh and /bin/sh, with Readline, programmable completion,
and job control disabled for the initial native shell probe.

The full-port compiler now permits x87/SSE2 (no AVX), using only the SDK,
compiler-supplied headers and libgcc. The bootstrap SDK retains its original
general-register-only flags. This assumes the validated FXSAVE scheduler.
Floating-point libc formatting/conversion, libm, credentials, filesystem and
terminal APIs still require implementation and runtime validation. Do not
interpret the new targets as a successful upstream build. Inspect the first
configure error in build/ports/<package>/config.log or first compiler/linker
failure. Do not substitute a Linux binary for a native port.

### Socket type configure compatibility
The next Coreutils configure pass found statvfs/getmntent, then failed to find
socklen_t. The SDK exposes uint32_t socklen_t (matching native network IPC
lengths), sa_family_t, and the generic sockaddr/storage layouts. These are
source compatibility definitions only; socket operations are deliberately
not supplied as successful stubs, and networking remains subject to actual
function probes and native service completion. No host headers are used.

### Single-byte locale and Gnulib include ordering
The native C/POSIX locale exposes MB_CUR_MAX=1, matching MB_LEN_MAX.
The cross compiler now treats the SDK as a system include directory, so
upstream generated Gnulib wrappers take priority over the native headers.
Those wrappers can reach the SDK with include_next; host libc headers
remain excluded by -nostdinc. Reconfigure and discard old Coreutils objects
once after this change to avoid mixing objects compiled with different
header precedence. Floating point conversion and full Unicode locale support
remain separate implementation tasks; this change is not a full GNU build.

### Cross-configure locale execution guard
After calendar support was added, the Coreutils 8.32 traditional French
locale probe could link a native Mirage conftest. Older Gnulib locale
macros can run such programs on the build host despite cross-compilation.
Set gt_cv_locale_fr, gt_cv_locale_fr_utf8, gt_cv_locale_ja and
gt_cv_locale_zh_CN to none in the configure environment: libmirage accepts
only C/POSIX. No French/Japanese/Chinese locale is available on the target.
This avoids these specific native executions; other configure probes
remain subject to review. Interrupt the old configure process before
retrying. Do not run a Mirage conftest directly on Linux.

### Native stdio stream introspection
Coreutils 8.32 Gnulib supports the __freading family through configure
link probes. libmirage now tracks read/write permissions and the last
stream operation; stdio_ext.h exposes native introspection, pending-output
counts, one-byte pushback inspection/consumption, purge and error-setting.
There is no output/read-ahead buffering apart from ungetc. Seekable input
fflush restores the logical offset before discarding pushback; fseeko
discards pushback and clears EOF. The Gnulib 2020 fflush probe assumes
read-ahead buffering, so the cross profile selects native fflush/fseeko
based on these source semantics (not a guest runtime test). The smoke
program covers the stream hooks and seekable input flush. This does not
implement threaded stdio locking, full buffering, or floating formatting.

### Native account databases
libmirage reads the guest's /etc/passwd and /etc/group, with lookup by
name or numeric ID, reentrant lookup, and enumeration. Account records
are colon-delimited; group members are comma-delimited and exposed as a
null-terminated aligned pointer array. Unknown accounts are not invented;
missing files and I/O errors are reported. The ISO staging rule creates a
minimal root account/group only if the corresponding file is absent.
Existing staged files are preserved. These files are metadata, not an
authentication service; x is a password placeholder. The root home is /
and the shell is /bin/sh (provided by the full shell port). No host NSS,
shadow authentication, or supplementary-group mutation is introduced.
Non-reentrant calls and enumeration retain process-global state.

### Floating-point math foundation
A native math.h provides compiler-backed classification, comparisons,
NaN/infinity constants, and declarations for implemented primitives.
math.c implements absolute value, sign copying, integer rounding,
square root, binary exponent scaling, decomposition, and remainder
using x87/SSE2-compatible operations. These are in libc.a for the
existing static cross-linker. The floating-point object and its smoke
test opt into x87/SSE2 while leaving AVX disabled; other libc objects
keep their original flags. Gnulib supplies other selected replacements,
including its string-to-floating conversion where available. This is
not complete libm: transcendental functions, full fenv and floating
printf remain outstanding. The math smoke test is linked by SDK check
and must be executed in Mirage, never directly under Linux.

### Explicit stdio read buffering
setvbuf accepts _IONBF on unused streams and _IOFBF on read-only
streams, using caller-owned or allocated storage. Default streams
remain unbuffered. _IOLBF and buffered output/update streams fail with
ENOTSUP; setbuf is a void compatibility wrapper. Read-ahead is included
in native stdio_ext queries, seek/tell and input flush offsets; fclose
releases only libc-owned buffers. Coreutils randread uses a read-only
stream. Regression checks exercise both buffer ownership modes and
read-ahead/pushback interaction. Threaded stdio remains outstanding.

### Native target preprocessor identity
Linux-hosted GCC predefines __linux__, __linux, linux and __gnu_linux__
even for freestanding code. Native SDK, bootstrap GNU and full GNU port
compilation now undefine these OS macros and define __MIRAGE__. The
full-port wrapper verifies the resulting preprocessor macro set.
Generic Unix and ELF architecture macros are preserved. CC_FOR_BUILD
and BUILD_CC remain host compilers. sys/syscall.h exposes the explicit
Mirage raw syscall interface, not Linux SYS_* aliases or an unsafe
variadic syscall shim. Gnulib renameatu should select the portable
renameat path. The current kernel's RENAME_NOREPLACE check is not
advertised as an atomic Linux renameat2 interface. Reconfigure and
remove existing port objects once after the identity change.

### Timestamp compatibility headers
The SDK now exposes utime.h, sys/utime.h (the older Gnulib fallback),
sys/time.h, timeval, utimbuf, and UTIME_NOW/UTIME_OMIT. The kernel has
no filesystem timestamp mutation syscall, so utime explicitly fails
with ENOSYS; it does not modify a file or report success. Gnulib can
supply its higher-level utimensat/futimens fallbacks, but actual timestamp
writes remain unsupported. gettimeofday delegates to CLOCK_REALTIME
and currently fails with ENOTSUP, leaving the destination untouched.
There is no fabricated epoch or monotonic-as-wall-clock conversion.
Timestamp-preserving cp/install and touch still require native VFS
timestamp mutation and a realtime clock. Smoke tests assert these
failure semantics; no guest execution is implied.

### Local networking metadata
Native netinet/in.h, arpa/inet.h and netdb.h expose IPv4/IPv6 address
layouts, host/service records, byte-order functions and numeric address
conversion. Host lookups use numeric addresses, guest /etc/hosts and a
localhost fallback. Service lookups read guest /etc/services.
The ISO seeds minimal local tables only when absent. No DNS queries,
socket transport, remote resolution or host NSS access is implemented.
Gnulib still supplies getaddrinfo/getnameinfo; its older replacement has
limited flags and address selection. Legacy lookup return storage and
h_errno are process-global, not thread safe. Tests cover layouts,
numeric conversion and local database lookups, pending guest execution.

### Invalidate stale generated Gnulib headers
When the SDK gains a real header (such as netinet/in.h), Gnulib may
stop generating its old substitute but leave the previous file in
lib/. Because package include directories take precedence, that old
file can hide the new SDK types and declarations. The port probe now
fingerprints installed SDK headers, libc/crt0, linker script, configure
script, compiler/runtime and its own configuration code. A changed or
missing fingerprint resets only the dedicated generated package build
directory before configuring. Successful configure records the new
fingerprint. Downloaded source trees and the sibling installation
manifest remain untouched. Identical inputs keep compiled objects.

### Fixed descriptor resource limit
The shared Rust ABI now defines MIRAGE_OPEN_MAX=64, used by the kernel
process/global file table capacity and generated C ABI header.
getdtablesize and getrlimit(RLIMIT_NOFILE) report this fixed capacity,
not the number of currently available descriptors. setrlimit accepts
only an unchanged limit; decreases fail with ENOTSUP and increases
beyond capacity fail with EPERM. Other resource selectors are declared
but unsupported. No dynamic per-process resource accounting is
introduced. Kernel and SDK must be built from matching revisions.

### Descriptor readiness and monotonic sleep
sys/select.h supplies fd_set and FD_* helpers, bounded by the shared
native descriptor capacity. poll.h mirrors MiragePollFd. nanosleep
calls the existing native timer syscall. poll/select perform zero-timeout
native scans followed by scheduler-backed sleeps (10ms maximum between
scans with descriptors); no busy loop or realtime clock dependency.
Zero-descriptor finite waits use the remaining duration. Invalid fds
are reported as POLLNVAL by poll and EBADF by select. select leaves its
timeval unchanged. This is a bootstrap implementation, not atomic
multi-fd readiness or signal-mask-aware pselect. Kernel readiness
limitations and incomplete nanosleep signal interruption semantics
remain; device/socket readiness is not validated. Runtime smoke tests
are required. RTC/wall time remains a separate kernel subsystem.

### Hardware RTC and kernel clocks
On bare-metal x86_64 the PIT channel 0 is explicitly programmed in
mode 2 with reload 11932 (1193182 Hz oscillator, approximately 100 Hz).
The monotonic clock is derived from observed BSP timer IRQ counts,
not the number of scheduler invocations. Host tests retain the synthetic
clock. CMOS RTC reads are bounded, require stable samples and validate
BCD/binary, 12/24-hour and Gregorian fields. UTC is assumed; without a
trusted ACPI century register, the two-digit year uses 1970–2069.
A validated epoch anchors CLOCK_REALTIME to the monotonic source.
An unavailable RTC returns ENOTSUP, not a fake epoch. This is a low
resolution PIT clock, not a calibrated TSC/HPET; lost IRQs, oscillator
drift, NTP, timezone configuration and RTC writes remain outstanding.
File timestamp mutation is still unsupported.

### Kernel-backed /dev/null
The native descriptor layer provides a public null pseudo-device.
It does not go through the PCI/device capability API or write to the
underlying filesystem. Reads return EOF, writes discard validated
user ranges, seek returns zero, and access mode, dup/close, fcntl,
poll, FIONREAD, pread/pwrite and stat/fstat work through the existing
descriptor table. The ISO stages /dev as a directory; getdents on
that directory injects the character node, skipping a conflicting
on-disk null name. The node is fixed, not a general devfs mount.
Metadata-changing operations on the exact node are rejected.
No /dev/zero, /dev/rtc0, device hotplug or persistent mknod support
is claimed. The null path is also available on QFS; enumeration
requires a real /dev directory there.
