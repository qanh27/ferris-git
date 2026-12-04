#!/usr/bin/env bash
# A repository whose *.bin files go through an `lfs` filter, as git-lfs sets
# up: the index and commits hold pointer files, the work tree holds content.
# The filter is a stand-in for git-lfs (fixture-home/lfs-filter): `clean`
# stores the content under fixture-home/lfs/ and prints the pointer, `smudge`
# turns a pointer back into the content. It is configured in .git/config so
# git run outside the fixture's isolated HOME sees it too. The driver is
# named lfs-standin, not lfs: a real git-lfs install (CI runners have one)
# sets filter.lfs.process, which would win over our clean/smudge.
source "$(dirname "$0")/lib.sh"

cat >"$HOME/lfs-filter" <<'SH'
#!/usr/bin/env bash
set -euo pipefail
store="$(dirname "$0")/lfs"
mkdir -p "$store"
case "$1" in
  clean)
    tmp=$(mktemp)
    cat >"$tmp"
    if head -c 40 "$tmp" | grep -q '^version https://git-lfs'; then cat "$tmp"; rm -f "$tmp"; exit 0; fi
    oid=$(shasum -a 256 "$tmp" | cut -d' ' -f1)
    size=$(wc -c <"$tmp" | tr -d ' ')
    mv "$tmp" "$store/$oid"
    printf 'version https://git-lfs.github.com/spec/v1\noid sha256:%s\nsize %s\n' "$oid" "$size"
    ;;
  smudge)
    pointer=$(cat)
    oid=$(printf '%s\n' "$pointer" | sed -n 's/^oid sha256://p')
    if [[ -n $oid && -f "$store/$oid" ]]; then cat "$store/$oid"; else printf '%s\n' "$pointer"; fi
    ;;
esac
SH
chmod +x "$HOME/lfs-filter"

fixture_init
git config filter.lfs-standin.clean "\"$HOME/lfs-filter\" clean"
git config filter.lfs-standin.smudge "\"$HOME/lfs-filter\" smudge"
git config filter.lfs-standin.required true
printf '*.bin filter=lfs-standin diff=lfs merge=lfs -text\n' >.gitattributes
git add .gitattributes
_tick
git commit -q -m "Track *.bin with LFS"
printf 'PNG\x00big binary v1\n' >big.bin
commit_file notes.txt "notes" "Notes"
git add big.bin
_tick
git commit -q -m "Add big.bin"
