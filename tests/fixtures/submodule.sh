#!/usr/bin/env bash
# A superproject with one submodule at vendor/lib, checked out. The
# submodule's own repo lives in the fixture home as lib.git, reached by a
# relative URL so the SHAs don't depend on where the fixture is built.
source "$(dirname "$0")/lib.sh"
git config --global protocol.file.allow always

mkdir -p "$HOME/lib-src"
(
  cd "$HOME/lib-src"
  git init -q .
  commit_file lib.txt "lib v1" "Library v1"
  commit_file lib.txt "lib v2" "Library v2"
)
git clone -q --bare "$HOME/lib-src" "$HOME/lib.git"

fixture_init
commit_file app.txt "app" "Start the app"
git submodule add -q ./.fixture-home/lib.git vendor/lib 2>/dev/null
git -C vendor/lib checkout -q HEAD~1
git add vendor/lib
_tick
git commit -q -m "Add the lib submodule at v1"
commit_file app.txt "app 2" "Work on the app"
