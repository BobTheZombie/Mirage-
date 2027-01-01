#!/usr/bin/env bash
set -euo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for module in intel_wifi ax200_context ax200_hcmd; do
    ln -s "$root/src/kernel/services/network/$module.rs" "$tmp/$module.rs"
done
printf '#![allow(dead_code)]\nmod intel_wifi;\nmod ax200_context;\nmod ax200_hcmd;\n' > "$tmp/check.rs"
"${RUSTC:-rustc}" --edition=2021 --test "$tmp/check.rs" -o "$tmp/check"
"$tmp/check"
