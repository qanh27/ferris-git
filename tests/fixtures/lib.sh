#!/usr/bin/env bash
# Shared helpers for fixture repo scripts. Each fixture script is run with the
# target directory as $1 and must build the same repository (same SHAs) every time.
set -euo pipefail

FIXTURE_DIR="${1:?usage: <fixture>.sh <target-dir>}"
mkdir -p "$FIXTURE_DIR"
cd "$FIXTURE_DIR"

# Isolate from the user's git config and make every object deterministic.
export HOME="$FIXTURE_DIR/.fixture-home"
mkdir -p "$HOME"
export GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL="$HOME/.gitconfig"
export LC_ALL=C TZ=UTC
git config --global user.name "Fixture Author"
git config --global user.email "author@fixture.invalid"
git config --global init.defaultBranch main
git config --global commit.gpgsign false
git config --global tag.gpgsign false
git config --global core.autocrlf false

_FIXTURE_TICK=0
# Advance the fake clock by one minute per commit.
_tick() {
  _FIXTURE_TICK=$((_FIXTURE_TICK + 1))
  local t=$((1767225600 + _FIXTURE_TICK * 60)) # 2026-01-01T00:00:00Z + n minutes
  export GIT_AUTHOR_DATE="@$t +0000" GIT_COMMITTER_DATE="@$t +0000"
}

# fixture_init: create an empty repo in the current directory.
# The isolated HOME lives in the work tree; keep it out of every commit.
fixture_init() { git init -q . && echo '/.fixture-home/' >>.git/info/exclude; }

# commit_file <path> <content> <message>: write a file and commit it.
commit_file() {
  mkdir -p "$(dirname "$1")"
  printf '%s\n' "$2" >"$1"
  git add -- "$1"
  _tick
  git commit -q -m "$3"
}

# merge_branch <branch> <message>: no-ff merge of <branch> into HEAD.
merge_branch() {
  _tick
  git merge -q --no-ff -m "$2" "$1"
}
