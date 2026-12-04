#!/usr/bin/env bash
# A fresh repo: unborn main, nothing committed, one untracked file.
source "$(dirname "$0")/lib.sh"
fixture_init
printf 'draft\n' > notes.txt
