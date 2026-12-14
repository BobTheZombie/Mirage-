# Native development bring-up

Verified native C source baseline: milestone/native-c-verified, commit
447edb7bd66e50218cb312dacb58273a33196d06. The guest GCC smoke passed twice.
This branch is experimental; do not replace the saved v4 disk with v5.

## Build order

1. `make gnu-sysroot-check` builds the component-wise realpath and regression
   test. Existing VFS limits still apply; this does not make kernel stat/open
   follow symlinks. The path walk uses lstat/readlink and validates each
   preceding directory; realpath(NULL) allocation, dot/dot-dot, links and
   loops are covered. Full POSIX conformance remains a guest validation task.
2. `make gnu-make` builds GNU Make 4.4.1 from the pinned archive against the
   native static SDK and stages make plus its smoke script into build/rootfs.
   Rebuild a **new** v4 root only after backing up the old disk. The existing
   GCC and Binutils staged binaries need not be rebuilt. Run
   `bash /usr/share/mirage/make-smoke.sh` inside the guest. Only serial make
   is the initial acceptance target; jobserver/parallel support is not proven.
3. `make gnu-gcc-cxx` builds GCC's native C/C++ front ends in a separate
   directory and stages C++ startup files, compiler-owned SDK headers and
   static libstdc++ into build/native-cxx-stage/rootfs. It uses the existing
   cross-runtime and arithmetic libraries. If the preflight rejects stale or
   absent runtime files, build those prerequisites explicitly. The full
   header tree does not fit the v4 inode table. It must not be blindly
   copied into the old root. C++ smoke uses explicit cxx.specs and exercises
   std::string, std::vector and constructor initialization. Exceptions and
   RTTI are not acceptance targets yet.
4. `cargo test --features qfs-std --lib qfs_next` includes a read-only
   FileSystem/MountTable integration test. Live root remains v4. Writable v5
   integration, permissions, executable bits, long-path and dirent ABI,
   open handles and boot migration are separate required milestones.
5. `cargo test --lib elf::dynamic` exercises the restricted, checked
   R_X86_64_RELATIVE relocator. This is not a dynamic loader. PT_INTERP,
   auxv, library search, symbol lookup, dependency graphs, TLS, RELRO,
   mmap/mprotect and dlopen/dlsym require actual ABI and loader work.
   No shared objects or dynamic executables are admitted by these changes.
6. `MIRAGE_BUILD_PYTHON=/path/to/python3.12 make gnu-python-probe` configures
   pinned CPython 3.12.10 with a Mirage-specific platform identity in a private
   source copy, static modules and dynamic-loading stub. A matching build-host
   interpreter is required. `make gnu-python-build` attempts a native static
   interpreter build and only stages validated ELF and an uncompressed
   stdlib zip to build/native-python-stage/rootfs after successful link.
   This is not a completed Python port. Missing libc/POSIX APIs, configure
   probes and optional module dependencies must be addressed from build logs.

No Rust/kernel/guest tests were run by the patch author. Validate locally.
Do not execute Mirage ELF directly on Linux; it uses a distinct syscall ABI.

## GNU Make 4.4.1 first compile correction

The first native build exposed a legacy getcwd(void) declaration in
src/makeint.h and missing ar.h. The private Make source copy now excludes
that obsolete prototype block for __MIRAGE__, without globally defining
_POSIX_VERSION or claiming full POSIX conformance. The native SDK supplies
the standard 60-byte ASCII archive member header; header-order tests check
its size and field offsets. The Make build fingerprint includes the patched
header, so the dedicated native-make build is reconfigured automatically.
No kernel or other toolchain build changes are required.

## GNU Make output synchronization

Native fcntl currently supports descriptor duplication and descriptor/status
flags, not advisory byte-range locks. GNU Make 4.4.1's osync_acquire and
osync_release require struct flock, F_SETLKW, F_WRLCK and F_UNLCK. The Make
port now compiles with its existing NO_OUTPUT_SYNC feature guard via target
CPPFLAGS, leaving other GNU ports unchanged. The smoke test checks that
output-sync is absent from .FEATURES. Serial builds remain the acceptance
target; parallel jobserver operation is not yet validated. Implement real
process-owned record locks and interruptible waiters before enabling
output synchronization; do not provide success-returning lock stubs.

## GNU Make account lookup

GNU Make and its Gnulib glob implementation link against getlogin().
Libmirage now supplies getlogin and getlogin_r using getpwuid_r(getuid())
on the guest /etc/passwd database. This is a documented bootstrap
compatibility fallback, not full POSIX login-session identity: Mirage
has no authenticated login/utmp record yet. The real UID is used rather
than the effective UID or environment. getlogin_r returns an error
number, preserves errno, and rejects too-small buffers without copying;
getlogin returns static storage or NULL with errno. The guest GNU smoke
covers successful lookup and insufficient buffer handling. Rebuild the
SDK and native Make; no kernel, GCC or Binutils changes are necessary.

## Native C++ staging correction

The native GCC 14.2.0 C/C++ front ends completed compilation, but staging
required a separate libgcc_eh.a that the static target did not install.
The staging code now mirrors the existing cross-runtime C++ wrapper:
include that archive only if provided inside the target toolchain prefix.
The installed C++ specs are generated from a template to match the staged
archives. No dummy archive or claims of exception support are made.
Run `make gnu-gcc-cxx-stage` after a successful compiler build to reuse its
existing binaries and matching SDK/runtime without triggering configure
fingerprint invalidation. Existing ELF/undefined-symbol/CRT checks still
apply. The C++ payload remains isolated from the verified QFS v4 root.
