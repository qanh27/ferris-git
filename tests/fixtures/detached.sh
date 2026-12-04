#!/usr/bin/env bash
# HEAD detached at an older commit, with one stash.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file a.txt "1" "One"
commit_file a.txt "2" "Two"
commit_file a.txt "3" "Three"
printf 'wip\n' >> a.txt
_tick; git stash push -q -m "WIP on main"
git checkout -q --detach HEAD~1
