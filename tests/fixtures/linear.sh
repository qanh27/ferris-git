#!/usr/bin/env bash
# Five commits on main, one file each. The simplest possible history.
source "$(dirname "$0")/lib.sh"
fixture_init
for i in 1 2 3 4 5; do
  commit_file "file$i.txt" "content $i" "Commit $i"
done
