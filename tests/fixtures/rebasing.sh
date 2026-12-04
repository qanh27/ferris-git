#!/usr/bin/env bash
# A rebase of three commits stopped on a conflict at the second (2/3).
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file f.txt "base" "Base"
git checkout -q -b topic
commit_file a.txt "a" "Topic 1"
commit_file f.txt "topic" "Topic 2"
commit_file b.txt "b" "Topic 3"
git checkout -q main
commit_file f.txt "main" "Main"
git checkout -q topic
_tick; git rebase -q main >/dev/null 2>&1 || true
