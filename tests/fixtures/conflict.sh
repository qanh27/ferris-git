#!/usr/bin/env bash
# A merge stopped on conflicts: both modified, both added, and deleted by
# them / by us, plus one file the merge staged cleanly.
source "$(dirname "$0")/lib.sh"
fixture_init
printf 'base\n' > both_modified.txt
printf 'base\n' > deleted_by_them.txt
printf 'base\n' > deleted_by_us.txt
printf 'base\n' > clean.txt
git add -A; _tick; git commit -q -m "Base"
git checkout -q -b side
printf 'side\n' > both_modified.txt
printf 'side\n' > both_added.txt
git rm -q deleted_by_them.txt
printf 'side\n' > deleted_by_us.txt
printf 'side\n' > clean.txt
git add -A; _tick; git commit -q -m "Side"
git checkout -q main
printf 'main\n' > both_modified.txt
printf 'main\n' > both_added.txt
printf 'main\n' > deleted_by_them.txt
git rm -q deleted_by_us.txt
git add -A; _tick; git commit -q -m "Main"
_tick; git merge -q side >/dev/null 2>&1 || true
