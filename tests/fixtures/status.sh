#!/usr/bin/env bash
# A dirty working copy with one file per status case: staged, unstaged and
# both; added, deleted, renamed, type changes, mode changes, intent-to-add;
# a file whose deletion is staged while it stays on disk (untracked again);
# untracked files (also nested), an ignored file, CRLF, unicode and spaces.
source "$(dirname "$0")/lib.sh"
fixture_init
printf '*.log\n' > .gitignore
for f in keep mod_staged mod_unstaged mod_both del_staged del_unstaged added_then_kept untracked_again; do
  printf '%s\n' "$f" > "$f.txt"
done
printf 'line %s\n' $(seq 1 20) > rename_me.txt
printf 'type\n' > type_worktree.txt; printf 'type\n' > type_staged.txt
printf 'a\r\nb\r\n' > crlf.txt
printf '#!/bin/sh\n' > exec.sh
nfc=$(printf 'caf\xc3\xa9.txt'); printf 'cafe\n' > "$nfc"
mkdir -p dir; printf 'nested\n' > dir/nested.txt
printf 'space\n' > "space name.txt"
git add -A; _tick; git commit -q -m "Base"

echo staged >> mod_staged.txt; git add mod_staged.txt
echo unstaged >> mod_unstaged.txt
echo one >> mod_both.txt; git add mod_both.txt; echo two >> mod_both.txt
git rm -q del_staged.txt
git rm -q --cached untracked_again.txt
rm del_unstaged.txt
git mv rename_me.txt renamed.txt; echo more >> renamed.txt
rm type_worktree.txt; ln -s keep.txt type_worktree.txt
rm type_staged.txt; ln -s keep.txt type_staged.txt; git add type_staged.txt
printf 'a\r\nb changed\r\n' > crlf.txt
chmod +x exec.sh
echo more >> "$nfc"
echo more >> dir/nested.txt
echo more >> "space name.txt"
printf 'added\n' > added.txt; git add added.txt
printf 'gone\n' > added_then_deleted.txt; git add added_then_deleted.txt; rm added_then_deleted.txt
printf 'ita\n' > intent.txt; git add -N intent.txt
printf 'new\n' > untracked.txt
mkdir -p new_dir/sub; printf 'a\n' > new_dir/a.txt; printf 'b\n' > new_dir/sub/b.txt
printf 'nfd\n' > "$(printf 'cafe\xcc\x81-new.txt')"
printf 'log\n' > build.log
