#!/usr/bin/env bash
# extract.sh <finished worktrees run> <folder>: takes the ten changes out of a run, for replay.sh
set -euo pipefail; R=$1/marked OUT=$2; mkdir -p "$OUT/base"; git -C "$R" archive "$(git -C "$R" rev-list --max-parents=0 main)" | tar x -C "$OUT/base"
for b in $(ls "$R/.worktrees"); do mkdir -p "$OUT/$b"; git -C "$R" archive "$b" | tar x -C "$OUT/$b"
  git -C "$R" diff --name-only --diff-filter=AM "$(git -C "$R" rev-list --max-parents=0 main)" "$b" -- src test | jq -Rnc '[inputs]' >"$OUT/$b.files.json"; done
