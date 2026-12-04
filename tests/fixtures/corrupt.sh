#!/usr/bin/env bash
# Unreadable history: the commit object for "Commit 3" is deleted, so a walk
# from main fails part way. Objects stay loose (no gc), so one file is one object.
source "$(dirname "$0")/lib.sh"
fixture_init
for i in 1 2 3 4 5; do commit_file a.txt "$i" "Commit $i"; done
victim=$(git rev-parse HEAD~2)
rm -f ".git/objects/${victim:0:2}/${victim:2}"
