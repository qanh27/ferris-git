#!/usr/bin/env bash
# A bisect in progress between the first and last of five commits.
source "$(dirname "$0")/lib.sh"
fixture_init
for i in 1 2 3 4 5; do commit_file f.txt "$i" "Commit $i"; done
git bisect start -q HEAD HEAD~4 >/dev/null 2>&1 || git bisect start HEAD HEAD~4 >/dev/null
