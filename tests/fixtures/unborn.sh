#!/usr/bin/env bash
# HEAD on a branch with no commits yet ("fresh"), while main has history.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file a.txt "a" "Main 1"
commit_file a.txt "b" "Main 2"
git checkout -q --orphan fresh
git rm -rq --cached .
rm -f a.txt
