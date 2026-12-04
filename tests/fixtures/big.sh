#!/usr/bin/env bash
# ~12k commits on main with a short side branch merged back every 40 commits,
# built with fast-import so it takes about a second. For paging tests.
source "$(dirname "$0")/lib.sh"
fixture_init
awk 'BEGIN {
  t = 1767225600; mark = 0; main = 0
  for (i = 1; i <= 10000; i++) {
    t += 60; mark++
    printf "commit refs/heads/main\nmark :%d\ncommitter Main Author <main@fixture.invalid> %d +0000\n", mark, t
    msg = "Main commit " i
    printf "data %d\n%s\n", length(msg), msg
    if (main) printf "from :%d\n", main
    main = mark
    if (i % 40 == 0) {
      side = main
      for (s = 1; s <= 3; s++) {
        t += 60; mark++
        printf "commit refs/heads/side\nmark :%d\ncommitter Side Author %d <side@fixture.invalid> %d +0000\n", mark, i % 7, t
        msg = "Side " i "." s
        printf "data %d\n%s\nfrom :%d\n", length(msg), msg, side
        side = mark
      }
      t += 60; mark++
      printf "commit refs/heads/main\nmark :%d\ncommitter Main Author <main@fixture.invalid> %d +0000\n", mark, t
      msg = "Merge side " i
      printf "data %d\n%s\nfrom :%d\nmerge :%d\n", length(msg), msg, main, side
      main = mark
    }
  }
}' | git fast-import --quiet
git reset -q --hard main
