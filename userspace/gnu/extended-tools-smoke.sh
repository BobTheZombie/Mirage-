#!/bin/sh
# Guest acceptance only; never execute these native ELFs under host Linux.
set -eu
export PATH=/usr/bin:/bin
export LC_ALL=C
xz --version
bzip2 --version </dev/null >/dev/null
diff --version
patch --version
lzma-smoke
bz2-smoke
work=$(mktemp -d /tmp/mirage-extended.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/input/sub" "$work/xz" "$work/bz"
printf '%s\n' 'Mirage native archive' > "$work/input/sub/file"
xz -0 -c "$work/input/sub/file" > "$work/file.xz"
xz -t "$work/file.xz"
xz -dc "$work/file.xz" > "$work/xz-output"
cmp "$work/input/sub/file" "$work/xz-output"
bzip2 -1 -c "$work/input/sub/file" > "$work/file.bz2"
bzip2 -t "$work/file.bz2"
bzip2 -dc "$work/file.bz2" > "$work/bz-output"
cmp "$work/input/sub/file" "$work/bz-output"
# Keep peak memory bounded while exercising tar's external compressor path.
export XZ_OPT=-0
export BZIP2=-1
tar -cJf "$work/archive.tar.xz" -C "$work/input" sub
tar -xJf "$work/archive.tar.xz" -C "$work/xz"
cmp "$work/input/sub/file" "$work/xz/sub/file"
tar -cjf "$work/archive.tar.bz2" -C "$work/input" sub
tar -xjf "$work/archive.tar.bz2" -C "$work/bz"
cmp "$work/input/sub/file" "$work/bz/sub/file"
printf 'one\ntwo\n' > "$work/old"
printf 'one\nthree\n' > "$work/new"
# diff returns 1 for differences, not a failure.
rc=0
diff -u --label old --label new "$work/old" "$work/new" > "$work/change.patch" || rc=$?
test "$rc" -eq 1
cp "$work/old" "$work/target"
patch --batch "$work/target" < "$work/change.patch"
cmp "$work/new" "$work/target"
patch --batch -R "$work/target" < "$work/change.patch"
cmp "$work/old" "$work/target"
printf '%s\n' 'native XZ, bzip2, Diffutils and Patch smoke PASS'
