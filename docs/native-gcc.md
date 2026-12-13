# Native GCC 14.2 bring-up

Experimental branch based on the boot-tested optimization revision. The goal is
a GCC executable running in Mirage, not merely Linux-host cross compilation.

## Build stages

1. `make gnu-cross-toolchain`: Linux-hosted cross Binutils and GCC, never staged.
2. `make gnu-binutils`: native static GNU assembler, linker and inspection tools.
3. `make gnu-gcc-math`: native static GMP 6.2.1, MPFR 4.1.0, MPC 1.2.1; verified
   GCC upstream prerequisite archives and native ELF link probe.
4. `make gnu-cxx-runtime`: separate cross compiler/target libstdc++ build and
   native C++ static link probe. The generic ELF configuration is an initial
   porting profile. Missing libc/ABI interfaces fail the build rather than
   using Linux libraries or returning dummy results.
5. `make gnu-gcc`: builds/stages the native C compiler and target C SDK after
   the prerequisites pass. The GCC compiler itself is C++, even with just the
   C frontend. C++ application compilation is a later acceptance milestone.

The runtime build requires host GCC/G++, GNU make, binutils, flex, bison,
texinfo and host development GMP/MPFR/MPC libraries. It does not execute
Mirage ELF on Linux. Explicit MIRAGE_GCC_CXX and MIRAGE_GCC_DEPS overrides
remain supported. Set MIRAGE_TOOLCHAIN_JOBS to limit host build concurrency.
The existing generic-ELF target triple is retained; no new upstream OS
target is asserted. All source inputs are pinned.

## Guest acceptance

`make qemu-smp-qfs-gcc` stages the SDK and native tools; it creates a new
QFS image, so preserve any existing disk. QFS v4 has a bounded inode table
and short names: only selected compiler-owned C headers are staged initially.
The default 128 MiB ISO root and QFS disk may need adjustment after measuring
the actual stripped compiler size. Increasing sectors does not increase
inode capacity. Do not enlarge the kernel/QFS format speculatively.

In the guest:

```sh
gcc --version
bash /usr/share/mirage/gcc-smoke.sh
```

The smoke script requires genuine preprocessing, compilation, assembly,
linking, and execution using Mirage libc. ELF checks on host are necessary
but not sufficient. Native GCC and the target C++ runtime are not yet
guest-verified. Keep the previously tested Bash/SMP branch unchanged.

## C++ ABI foundation

The separate C++ startup object initializes TLS and invokes ordered static constructor arrays. It registers reverse-order finalizers, and the libc exit registry implements C atexit plus bounded Itanium ABI __cxa_atexit/__cxa_finalize registration. The separate C++ link script preserves unwind metadata and rejects legacy constructor sections rather than silently skipping them. Ordinary C and Rust use their original link script and entry object. The C++ runtime probe must link actual libstdc++ with these objects before GCC can be attempted. This is not yet an exception/unwind, full libstdc++, or native compiler acceptance claim.

The C SDK now supplies missing ISO C declarations and implementations required by libstdc++'s cstdlib/cstdio wrappers: division result types, bsearch, llabs, atoll, _Exit, system via native fork/exec/wait, fpos_t, fgetpos/fsetpos, getc/putc symbols, and anonymous tmpfile via mkstemp/unlink. These are real operations, not link-only stubs. system retains the existing single-threaded fork restriction; tmpfile requires writable storage. Smoke coverage is added for the new numeric and file-position interfaces.

## Recommended first build

On the Linux build machine (Debian/Ubuntu package names):

```sh
sudo apt install build-essential binutils bison flex texinfo libgmp-dev libmpfr-dev libmpc-dev
make gnu-sysroot-check
make gnu-binutils
make gnu-gcc-math
make gnu-cxx-runtime
make gnu-gcc
```

Stop at the first failing stage and retain its configure/build diagnostics. Host compiler availability or successful native ELF linking alone does not establish execution. The native C compiler specs request the existing Mirage static executable layout and default target identity, and the guest test explicitly links non-PIE and inspects the resulting ELF before executing it. The full port remains pending until all stages and guest acceptance complete.

## Binutils process accounting prerequisite

The native LP64 SDK defines struct rusage (144 bytes) in sys/resource.h and exposes wait4/wait3. Wait4 now returns the already measured user CPU time, including reaped descendants, in seconds/microseconds; the unmetered system-time and other resource counters are zero, not independently measured statistics. The kernel preserves the zombie if copyout fails, and WNOHANG does not modify the usage record when there is no child report. Existing waitpid/wait callers pass NULL for usage. A host regression test checks the nanosecond conversion and a native POSIX smoke test requests the real record. This resolves the missing rusage definition encountered in Binutils libiberty pex-unix.c; the complete Binutils and native GCC builds still require acceptance.

## libstdc++ and GMP compatibility

The first hosted libstdc++ build reached libsupc++ and failed in cmath and the generic ELF/Newlib ctype configuration. libmirage now exports the Newlib-style mask constants and read-only 257-byte C-locale table, including the EOF slot, and difftime in the floating-point translation unit. The bootstrap libm adds real x87 transcendental implementations, including float/double/long-double wrappers, domain/range handling and basic regression cases. These are not correctly-rounded libm implementations; huge trigonometric arguments use limited-precision reduction. The legacy _STDIO_H marker is emitted only after FILE is defined, allowing GMP to detect its stdio prototypes. No Linux or Newlib binary library is substituted. Native compilation and guest tests remain required.

## Repeated missing C++ declarations after an SDK update

GCC can retain private target include and sys-include copies under the installed cross-runtime prefix even when its build directory is reconfigured. The runtime bootstrap now refreshes SDK-owned files in both directories before configure and after GCC installation, without removing unrelated compiler files. A syntax-only C++98 preflight invokes the newly built xgcc with the target include order used by libstdc++, checks the math/time/ctype declarations, and prints its actual header trace. If it fails, inspect that trace for a stale fixed header or an incorrect local SDK. No additional kernel or libc semantics are changed. The SDK fingerprint also includes this script, so the first build after this change can reconfigure the cross toolchain. Do not delete the GNU source tree or QFS disk.

## Native GCC endianness configure probe

The clean runtime build advanced to native GCC configure, which reported unknown endianness during cross compilation. The native GCC stage now checks predefined architecture and byte-order macros and verifies ELF64 little-endian EM_X86_64 object headers from both its C and C++ wrappers before providing the proven ac_cv_c_bigendian=no answer. This is scoped to native GCC and included in the configure fingerprint. After pulling the fix, existing successfully built math and C++ runtime prerequisites can be reused by invoking `python3 tools/gnu-toolchain.py gcc "$PWD/sources" "$PWD/build" --stage` directly. The native GCC build directory may be reconfigured; a full clean is unnecessary. The new native stage remains unverified until the build is run.

## GCC driver environment compatibility

After endianness configuration passed, gcc.cc and lto-wrapper.cc required putenv. libmirage now provides a weak POSIX putenv implementation that installs caller-owned strings without copying, supports replacing setenv-owned strings, and implements the GNU name-only removal extension. The existing single-threaded environment mutation contract and 64-entry capacity remain unchanged. GNU smoke tests cover pointer identity, mutable values, replacing borrowed strings, empty values and removal. Native GCC refreshes the installed runtime header copies before its C++ link probe, which now references putenv. Rebuild the SDK and directly resume the native GCC stage to retain the successfully built arithmetic and C++ runtime prerequisites. Native guest execution remains to be verified.

## Native GCC cc1 link prerequisite

The compiler backend compiled to libbackend.a, but linking cc1 exposed GMP's unresolved isascii reference. libmirage now provides the actual ASCII range predicate (0 through 127) as a C-linkage function, with declaration and exhaustive byte-range regression tests. The native compiler link must still be repeated. The separate crtend.o GNU-stack warning is not the cause of this failure and is not changed here. Rebuild the SDK and directly resume the native GCC stage; the native GCC fingerprint may reconfigure that stage, but the already-built arithmetic and C++ runtime prerequisites do not need a full clean.

## Automatically loaded native GCC specs

GCC's main installed specs file rejects %rename commands, even though an explicit -specs= supplemental file permits them. On GCC 14.2.0 on Linux, loading the previous file automatically via -B reproduced the guest's exact 'specs file malformed after 86 characters' diagnostic. The installed file now appends cpp and cc1 options using the + form and supplies an explicit empty endfile expansion. A host -B dry run accepted the corrected file and emitted the intended compiler flags, assembler and static Mirage link options. This is a packaging-only fix; the guest still needs native validation. Use -no-canonical-prefixes as a temporary workaround for the separate native path-canonicalization fault; the smoke script uses that option for every GCC invocation. Updating these two data files in the existing writable QFS image does not require recompiling GCC or changing the kernel.

## Native filename canonicalization return defect

The guest GCC driver and cc1 faulted reading low addresses (0x8000 and 0x40). GDB identified canonical_filename_eq calling strcmp with invalid pointers. The native libiberty config has neither HAVE_REALPATH nor HAVE_CANONICALIZE_FILE_NAME. GCC's 2023 Windows canonicalization change removed the portable final strdup return (see https://sourceware.org/pipermail/binutils-cvs/2023-June/062199.html), leaving undefined behavior on such systems. The version-specific, idempotent tools/patch-gcc-lrealpath.py restores that fallback before native GCC compilation. This copies the original name rather than resolving symlinks or dot components; full POSIX realpath remains future work. No scheduler or allocator changes are required for this defect. To reuse the existing configured native GCC objects, run the patch manually and invoke all-gcc in build/toolchain/native-gcc with the original cross-runtime PATH and native build tool assignments; then validate and stage the relinked executables. The ordinary native GCC driver path may invalidate its configuration fingerprint after the script change. Guest validation is still needed for the fix and the separate header-processing stall.

## Native Binutils canonicalization

After the exec string limit fix, native GCC smoke reached ld, which faulted
at RIP 0x4c6400 reading address 0x0a with both string argument registers
set to 0x0a. The June 2023 binutils libiberty synchronization imported
the missing lrealpath fallback as well (sourceware commit mail linked above).
The same guarded source patch now runs before native Binutils builds.
Confirm the faulting symbol using addr2line on native-binutils/ld/ld-new;
this change is based on the matching upstream defect and symptom, not a
confirmed guest backtrace. To avoid rebuilding GCC, apply the script to
sources/binutils-2.41 and rebuild all-binutils all-gas all-ld in the existing
native-binutils build directory, then stage the relinked tools with
stage_files. Recreate or update the guest root disk to actually install
those binaries; simply rebuilding the kernel will not update a reused disk.
