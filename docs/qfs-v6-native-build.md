# QFS v6 development volumes

V6 is an opt-in, journaled evolution of the active QFS root backend, not
the separate experimental qfs_next checkpoint engine. Older v4/v5 records
remain 256 bytes on disk and retain their original inode and name limits.

- Choose inode capacity when formatting with qfsprogs mkfs --inodes N.
  Capacity is rounded up to 448 entries per metadata book. The current
  mount-memory policy permits up to 586 books (262,528 records).
- Each metadata book has 448 full-sector inode records and 56 timestamp
  sectors. The superblock's reserved prefix records the metadata book count.
  Ordinary allocation excludes book zero and every tail metadata book.
- V6 records retain the v5 prefix, add the remaining filename bytes and
  high bits of the extent page count. Names are up to 255 UTF-8 bytes;
  paths up to 4095 bytes plus NUL. The old 16-bit extent count limit is
  replaced by 32-bit page counts for v6 only. Allocation still uses one
  contiguous run per file, eagerly zeroes new pages and has no sparse
  file or online metadata growth support.
- Sector addresses and size arithmetic are 64-bit. The format accepts
  up to 4 TiB of books plus the standalone superblock; actual usable
  capacity is smaller due to book headers and metadata reservation.
  Large volume geometry and codec tests are included, not a claim that
  4 TiB physical hardware or full-size files have passed runtime testing.
- The new 280-byte directory ABI is negotiated through syscall argument
  3; zero or 56 retains the original 56-byte entry for old programs.
  Old programs get a visible error for long names, not truncated aliases.
  Rebuild native libc/tools for the new ABI.

## Host

    export MIRAGE_BASH_UTF8=1
    RUST_MIN_STACK=16777216 cargo test --lib --features qfs-std v6_
    make -j6 qfs-binutils-dev-image

The default development disk is approximately 4 GiB, with 131264 inode
records. Override QFS_DEV_SECTORS, QFS_DEV_INODES and QFS_DEV_IMAGE for
other sizes. The existing qfs-extended.img is not overwritten.

The stage-binutils-source target uses the existing pinned source fetcher
and copies the verified, compressed Binutils 2.41 archive into /usr/src.
It does not cross-compile the archive on the host.

    make qemu-smp-qfs-mtss-next SMP_CPUS=6 QFS_ROOT_IMAGE=build/qfs-binutils-v6.img

## Guest

    df -h
    df -i
    ls -l /usr/src/binutils-2.41.tar.xz
    JOBS=2 bash /usr/share/mirage/binutils-self-build.sh

The script extracts in the guest and builds into /usr/src/native/build,
leaving the installed bootstrap tools untouched. Native awk and other
configure prerequisites may still need porting; the script explicitly
reports a missing awk rather than substituting a host executable.
Full Binutils self-build, symlink traversal, large-volume allocation
performance, crash recovery under large workloads and NVMe high-LBA
operation remain acceptance work. There is no in-place upgrade from v5.
