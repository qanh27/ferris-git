#!/usr/bin/env bash
# An octopus merge of three branches.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file base.txt "base" "Base"
for b in one two three; do
  git checkout -q -b "$b" main
  commit_file "$b.txt" "$b" "Work on $b"
done
git checkout -q main
_tick; git merge -q -m "Octopus merge" one two three
