#!/usr/bin/env bash
# File-level edge cases: rename, binary, mode change, symlink, CRLF,
# unicode (NFC and NFD) names, an empty file, and a long path.
source "$(dirname "$0")/lib.sh"
fixture_init
commit_file old_name.txt "$(printf 'line %s\n' $(seq 1 20))" "Add file to rename"
printf '\x00\x01\x02binary\xff' > image.bin; git add image.bin
printf '#!/bin/sh\necho hi\n' > run.sh; git add run.sh
printf 'a\r\nb\r\n' > crlf.txt; git add crlf.txt
: > empty.txt; git add empty.txt
ln -s old_name.txt link.txt; git add link.txt
nfc=$(printf 'caf\xc3\xa9.txt'); nfd=$(printf 'cafe\xcc\x81-nfd.txt')
printf 'nfc\n' > "$nfc"; printf 'nfd\n' > "$nfd"; git add -- "$nfc" "$nfd"
long="deep/$(printf 'segment%02d/' $(seq 1 12))file.txt"
mkdir -p "$(dirname "$long")"; printf 'deep\n' > "$long"; git add -- "$long"
_tick; git commit -q -m "Add edge-case files"
git mv old_name.txt new_name.txt
printf '\x00\x01\x02binary2\xff' > image.bin
chmod +x run.sh
printf 'a\r\nb changed\r\n' > crlf.txt
git add -A; _tick; git commit -q -m "Rename, binary edit, mode change, CRLF edit"
