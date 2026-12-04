#!/usr/bin/env bash
# History that fails part way: 5,200 commits, with the commit 5,100 below the
# tip deleted, so the first 5,000-row page arrives before the walk fails.
source "$(dirname "$0")/lib.sh"
fixture_init
awk 'BEGIN {
  t = 1767225600
  for (i = 1; i <= 5200; i++) {
    t += 60
    printf "commit refs/heads/main\nmark :%d\ncommitter Fixture Author <author@fixture.invalid> %d +0000\n", i, t
    msg = "Commit " i
    printf "data %d\n%s\n", length(msg), msg
    if (i > 1) printf "from :%d\n", i - 1
  }
}' | git fast-import --quiet
git reset -q --hard main
# Unpack to loose objects so one file is one object.
mkdir -p ../.packs-$$ && mv .git/objects/pack/*.pack .git/objects/pack/*.idx ../.packs-$$/
git unpack-objects -q < ../.packs-$$/*.pack
rm -rf ../.packs-$$
victim=$(git rev-parse main~5100)
rm -f ".git/objects/${victim:0:2}/${victim:2}"
