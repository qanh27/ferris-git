#!/usr/bin/env bash
# A cherry-pick stopped on a conflict.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file f.txt "base" "Base"
git checkout -q -b side
commit_file f.txt "side" "Side"
git checkout -q main
commit_file f.txt "main" "Main"
_tick; git cherry-pick side >/dev/null 2>&1 || true
