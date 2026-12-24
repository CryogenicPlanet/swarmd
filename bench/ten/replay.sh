#!/usr/bin/env bash
# replay.sh <folder with the changes> <plain|swarmd> <window ms> <hold ms> <times>: prints how many of the ten changes are whole at the end, one line per time
set -euo pipefail; HERE=$(cd "$(dirname "$0")" && pwd); FROM=$1 MODE=$2 WIN=$3 HOLD=$4 N=$5; SWARMD=${SWARMD:-$(realpath "$HERE/../../target/release/swarmd")}; W=$(mktemp -d "$(dirname "$(realpath "$FROM")")/replay.XXXX"); trap 'rm -rf "$W"' EXIT
for i in $(seq "$N"); do
  D=$W/$i; cp -a --reflink=auto "$FROM/base" "$D"; git -C "$D" init -q
  if [ "$MODE" = swarmd ]; then sudo "$SWARMD" watch "$D" >"$W/log" 2>&1 & until grep -qs "^swarmd: watching" "$W/log"; do sleep .05; done; P=$(pgrep -f "^$SWARMD watch $D\$"); fi
  node "$HERE/replay.mjs" "$FROM" "$D" "$WIN" "$HOLD" "$i"
  if [ "$MODE" = swarmd ]; then sudo kill "$P"; while [ -d "/proc/$P" ]; do sleep .02; done; rm "$W/log"; fi
  echo "$MODE hold=$HOLD $(node "$HERE/kept.mjs" "$FROM" "$D") conflicts=$(cat "$D"/.git/swarmd/log 2>/dev/null | grep -c CONFLICT || true)"; [ -z "${KEEP:-}" ] || cp -r "$D" "$KEEP-$i"; rm -rf "$D"
done
