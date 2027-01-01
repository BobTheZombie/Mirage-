#!/usr/bin/env bash
# Run only the bounded IVRS parser's host-side tests; no kernel, boot or MMIO.
set -euo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
# Keep ivrs in its own module so its pub(super) visibility works unchanged.
# A symlink avoids escaping an absolute checkout path in Rust source.
ln -s "$root/src/arch/x86_64/dma_remap/ivrs.rs" "$tmp/ivrs.rs"
printf '#![allow(dead_code)]\nmod ivrs;\n' > "$tmp/check.rs"
"${RUSTC:-rustc}" --edition=2021 --test "$tmp/check.rs" -o "$tmp/ivrs-check"
"$tmp/ivrs-check"
