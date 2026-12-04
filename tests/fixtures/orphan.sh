#!/usr/bin/env bash
# Two unrelated histories: main and an orphan gh-pages branch.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file a.txt "a" "Main 1"
commit_file a.txt "b" "Main 2"
git checkout -q --orphan gh-pages
git rm -rq --cached .
rm -f a.txt
commit_file index.html "<h1>docs</h1>" "Docs 1"
commit_file index.html "<h1>docs v2</h1>" "Docs 2"
git checkout -q main
