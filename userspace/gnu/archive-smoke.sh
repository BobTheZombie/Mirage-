#!/bin/sh
# Run on a disposable writable QFS root, never on the Linux build host.
set -eu
export PATH=/usr/bin:/bin
tar --version
gzip --version
zlib-smoke
work=$(mktemp -d /tmp/mirage-archive.XXXXXX)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/input/sub" "$work/plain" "$work/gz"
printf '%s\n' 'Mirage archive smoke' > "$work/input/sub/file"
tar -cf "$work/plain.tar" -C "$work/input" sub
tar -tf "$work/plain.tar"
tar -xf "$work/plain.tar" -C "$work/plain"
test "$(cat "$work/plain/sub/file")" = 'Mirage archive smoke'
tar -czf "$work/compressed.tar.gz" -C "$work/input" sub
gzip -t "$work/compressed.tar.gz"
tar -tzf "$work/compressed.tar.gz"
tar -xzf "$work/compressed.tar.gz" -C "$work/gz"
test "$(cat "$work/gz/sub/file")" = 'Mirage archive smoke'
printf '%s\n' 'native tar, gzip and zlib smoke PASS'
