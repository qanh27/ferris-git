#!/usr/bin/env bash
# main with two feature branches, one merged (no-ff), one still open, plus tags.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file README.md "hello" "Initial commit"
commit_file src/a.txt "a1" "Add a"
git checkout -q -b feature/graph-lanes
commit_file src/graph.txt "g1" "Lane assignment"
commit_file src/graph.txt "g2" "Lane colours"
git checkout -q main
commit_file src/a.txt "a2" "Tweak a"
merge_branch feature/graph-lanes "Merge branch 'feature/graph-lanes'"
_tick; git tag -a v0.1.0 -m "Release 0.1.0"
git checkout -q -b feature/line-staging
commit_file src/patch.txt "p1" "Build patch from selection"
commit_file src/patch.txt "p2" "Invert rule when unstaging"
git checkout -q main
commit_file src/a.txt "a3" "Add askpass helper"
git tag v0.1.1
