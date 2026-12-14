# Extended native development utilities

Opt in with `GNU_EXTENDED_TOOLS=1` when building the root image, or
build separately with `make gnu-extended-tools`. Individual targets are
`gnu-xz`, `gnu-bzip2`, `gnu-diffutils`, and `gnu-patch`.

Pinned upstream releases:
- XZ Utils 5.8.5, upstream GitHub release tarball
- bzip2 1.0.8, Sourceware release tarball
- GNU Diffutils 3.12 and GNU Patch 2.8.1, GNU release tarballs

The initial XZ build is static and single-threaded, without platform
sandbox support, translated messages, or auxiliary shell scripts.
This is not a claim of full upstream POSIX or threading conformance.
Bzip2 builds its original static library and both C executables directly;
upstream's host-executed Makefile tests must not run against Mirage ELFs.

The compression installer stages static archives, public headers and
pkg-config files to both the SDK and the root filesystem. Aliases are
separate ELF copies until symlink execution has independent acceptance.
The installer validates native ELF identity and links C library smoke
tests; it never executes Mirage programs on Linux.

The aggregate guest test is:

    bash /usr/share/mirage/extended-tools-smoke.sh

It checks in-memory compression, CLI integrity checks and decompression,
tar -J / -j extraction, and forward/reverse patching verified with cmp.
The test uses low compression presets to bound allocation requirements.

Use a new QFS v5 root image with sufficient data capacity and inode slots.
Compilation and guest testing of these newly integrated ports are required
before claiming runtime support. A clean build/rootfs is recommended when
changing optional package selections, since SDK and native toolchain
staging files can persist across builds.
