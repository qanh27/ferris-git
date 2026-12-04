#!/usr/bin/env bash
# Shallow-clone the exact GPUI sources we build against into vendor-ref/ (git-ignored),
# so humans and LLMs can read real, current examples instead of guessing the API.
# Keep these in step with the gpui-kit pin in Cargo.toml.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEST="$ROOT/vendor-ref"

# name | url | ref (commit or tag)
REFS=(
  "zed|https://github.com/zed-industries/zed|a36d485"          # gpui-pre 0.3.15 snapshot
  "gpui-kit|https://github.com/longbridge/gpui-kit|v0.12.0"    # gpui-kit / gpui-component 0.12.0
)

mkdir -p "$DEST"
for entry in "${REFS[@]}"; do
  IFS='|' read -r name url ref <<<"$entry"
  dir="$DEST/$name"
  if [[ ! -d "$dir/.git" ]]; then
    git init -q "$dir"
    git -C "$dir" remote add origin "$url"
  fi
  current="$(git -C "$dir" rev-parse --short=7 HEAD 2>/dev/null || true)"
  wanted_tag="$(git -C "$dir" rev-parse --short=7 "$ref^{commit}" 2>/dev/null || true)"
  if [[ -n "$current" && ( "$current" == "${ref:0:7}" || "$current" == "$wanted_tag" ) ]]; then
    echo "$name: already at $ref"
    continue
  fi
  echo "$name: fetching $ref"
  if [[ "$ref" =~ ^[0-9a-f]{7,40}$ ]]; then
    # Short SHAs can't be fetched directly; fetch history until it resolves.
    git -C "$dir" fetch -q --filter=blob:none origin main
    git -C "$dir" checkout -q --detach "$ref"
  else
    git -C "$dir" fetch -q --depth 1 origin "refs/tags/$ref:refs/tags/$ref"
    git -C "$dir" checkout -q --detach "$ref"
  fi
  echo "$name: now at $(git -C "$dir" rev-parse --short=7 HEAD)"
done
