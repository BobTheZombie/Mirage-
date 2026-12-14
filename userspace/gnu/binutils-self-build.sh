#!/bin/sh
# Experimental native build: never install over the bootstrap tools.
set -eu
export PATH=/usr/bin:/bin LC_ALL=C
export CONFIG_SHELL=/bin/bash SHELL=/bin/bash
archive=/usr/src/binutils-2.41.tar.xz
work=${1:-/usr/src/native}
jobs=${JOBS:-2}
mkdir -p "$work"
cd "$work"
if [ ! -f .binutils-extracted ]; then
    test ! -e binutils-2.41 || { echo "Partial extraction: remove $work/binutils-2.41 before retrying" >&2; exit 1; }
    xz -t "$archive"
    tar -xJf "$archive"
    test -f binutils-2.41/configure
    touch .binutils-extracted
fi
src="$PWD/binutils-2.41"
# Source extraction is independent of configure tool availability.
for cmd in gcc as ld ar make grep sed awk; do
    command -v "$cmd" >/dev/null 2>&1 || { echo "Native configure prerequisite missing: $cmd" >&2; exit 1; }
done
export MAKEINFO=true
# Same narrowly scoped libiberty fallback as the cross-built native port.
file="$src/libiberty/lrealpath.c"
if ! grep -Fq 'Mirage: restore libiberty' "$file"; then
    sed '/^#endif *\/\/ *_WIN32/ a\  /* Mirage: restore libiberty portable filename fallback. */\n  return strdup (filename);' "$file" > "$file.new"
    grep -Fq 'Mirage: restore libiberty' "$file.new"
    mv "$file.new" "$file"
fi
mkdir -p build
cd build
export CC=gcc CXX=false
export AR=ar RANLIB=ranlib NM=nm AS=as LD=ld STRIP=strip
export OBJCOPY=objcopy OBJDUMP=objdump READELF=readelf
export CFLAGS="-O2"
if [ ! -f Makefile ]; then
    bash "$src/configure" --build=x86_64-unknown-elf --host=x86_64-unknown-elf \
      --target=x86_64-unknown-elf --prefix=/opt/binutils-native \
      --disable-nls --disable-werror --disable-shared --enable-static \
      --disable-gold --disable-plugins --disable-gprofng --disable-libctf \
      --without-zstd --without-debuginfod --disable-gdb --disable-sim \
      --disable-readline --disable-doc
fi
make -j"$jobs" all-binutils all-gas all-ld
gas/as-new --version
ld/ld-new --version
binutils/ar --version
printf '%s\n' 'Native Binutils build completed; new tools remain in the build tree.'
