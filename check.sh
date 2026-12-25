#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 fxd0h <weimaraner@gmail.com>
# Everything that must hold before a push: format, clippy, tests, examples, words.
#   ./check.sh          all but the test of the Metal bridge alone
#   ./check.sh --gpu    that one too
# CARGO names another cargo command. Made-up files go to target/check and are overwritten each time.
set -eu
cd "$(dirname "$0")"
cargo=${CARGO:-cargo}
root=$PWD
step() { printf '\n== %s\n' "$1"; }

step "words"
python3 -I tools/words.py

step "format"
cargo fmt -p binkr -p binkr-gpu-plan --check

step "clippy"
"$cargo" clippy --workspace --all-targets --quiet 2>&1 | grep -E -A6 '^error|^warning: .binkr. ' && { echo "clippy is not content"; exit 1; }
"$cargo" clippy --workspace --all-targets --quiet

step "tests"
"$cargo" test --workspace --release
"$cargo" test -p binkr-audio --release --features faults --test faults
if [ "${1:-}" = --gpu ]; then
  "$cargo" test --release --test metal -- --include-ignored
fi

step "examples"
mkdir -p "$root/target/check"
made=$root/target/check/made.bk2
"$cargo" run --release --example make_file "$made" 320 180 70
"$cargo" run --release --example decode_cpu "$made"
"$cargo" run --release --example metal4_pipelined "$made"
modes="cpu metal4 hybrid adaptive"
if [ -n "${BINKR_TEST_NO_METAL:-}" ]; then modes=cpu; fi
for mode in $modes; do
  for flight in 1 2; do
    "$cargo" run --release --example checksum "$made" "$mode" "$flight" > "$root/target/check/$mode-$flight.txt"
    [ "$(wc -l < "$root/target/check/$mode-$flight.txt")" -eq 70 ]
    cmp "$root/target/check/cpu-1.txt" "$root/target/check/$mode-$flight.txt"
  done
done

printf '\nall good\n'
