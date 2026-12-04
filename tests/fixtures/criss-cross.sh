#!/usr/bin/env bash
# Criss-cross merge: two branches merge each other, then main merges both.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file base.txt "base" "Base"
git checkout -q -b left
commit_file left.txt "l1" "Left 1"
git checkout -q -b right main
commit_file right.txt "r1" "Right 1"
git checkout -q left;  merge_branch right "Merge right into left"
git checkout -q right; merge_branch left~1 "Merge left into right"
git checkout -q left;  commit_file left.txt "l2" "Left 2"
git checkout -q right; commit_file right.txt "r2" "Right 2"
git checkout -q main
merge_branch left "Merge left"
merge_branch right "Merge right"
