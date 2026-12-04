#!/usr/bin/env bash
# Remote-tracking refs without a network: origin/main is one commit behind
# main, origin/remote-only has commits no local branch has, and main merges a
# side branch (so first-parent differs). Filters are checked against `git log`.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file a.txt "a" "Initial commit"
commit_file a.txt "a2" "Second on main"
git checkout -q -b tmp
commit_file r.txt "r" "Only on origin: remote work"
commit_file r.txt "r2" "Only on origin: more remote work"
git update-ref refs/remotes/origin/remote-only HEAD
git checkout -q main
git branch -q -D tmp
git checkout -q -b side
commit_file s.txt "s" "Side branch work"
git checkout -q main
commit_file a.txt "a3" "Third on main"
_tick; git merge -q --no-ff -m "Merge branch 'side'" side
git update-ref refs/remotes/origin/main main~1
git update-ref refs/remotes/origin/side side
git config remote.origin.url https://example.invalid/repo.git
git config remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'
git config branch.main.remote origin
git config branch.main.merge refs/heads/main
