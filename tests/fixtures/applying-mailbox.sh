#!/usr/bin/env bash
# `git am` stopped on a patch that does not apply.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file f.txt "base" "Base"
git checkout -q -b side
commit_file f.txt "side" "Side"
git format-patch -q -1 -o "$FIXTURE_DIR/.fixture-home/patches"
git checkout -q main
commit_file f.txt "main" "Main"
_tick; git am -q "$FIXTURE_DIR"/.fixture-home/patches/*.patch >/dev/null 2>&1 || true
