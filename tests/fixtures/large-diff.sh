#!/usr/bin/env bash
# A 20,000-line Rust file added in one commit (a 20k-line diff), then every
# fifth line edited. For the diff view's size cap and responsiveness.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file README.md "large diff fixture" "Initial commit"
awk 'BEGIN { for (i = 1; i <= 20000; i++) printf "pub fn f%d() -> u32 { %d } // line %d\n", i, i, i }' > big.rs
git add big.rs; _tick; git commit -q -m "Add a 20,000-line file"
awk '{ if (NR % 5 == 0) sub(/u32/, "u64"); print }' big.rs > big.tmp && mv big.tmp big.rs
git add big.rs; _tick; git commit -q -m "Widen every fifth function"
