#!/usr/bin/env bash
set -euo pipefail
root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
for module in intel_wifi ax200_context ax200_hcmd ax200_scan ax200_peer ax200_connect; do
    ln -s "$root/src/kernel/services/network/$module.rs" "$tmp/$module.rs"
done
printf '#![allow(dead_code)]\nmod intel_wifi;\nmod ax200_context;\nmod ax200_hcmd;\nmod ax200_scan;\nmod ax200_peer;\nmod ax200_connect;\n' > "$tmp/check.rs"
"${RUSTC:-rustc}" --edition=2021 --test "$tmp/check.rs" -o "$tmp/check"
"$tmp/check"
