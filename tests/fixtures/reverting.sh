#!/usr/bin/env bash
# A revert stopped on a conflict.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file f.txt "one" "One"
commit_file f.txt "two" "Two"
commit_file f.txt "three" "Three"
_tick; git revert --no-edit HEAD~1 >/dev/null 2>&1 || true
