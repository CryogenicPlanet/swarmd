#!/usr/bin/env bash
# Whole-file restyling under live edits, without and with the daemon.
# Usage: fmt.sh <prepared project> <scratch dir> [rounds]
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; P=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2")
one() { # daemon round
  D=$S/fmt-$1-$2; sudo rm -rf "$D"; mkdir -p "$D/lib" "$D/.git"; cp "$P"/lib/response.js "$P"/lib/application.js "$D/lib/"; ln -s "$P/node_modules" "$D/node_modules"
  if [ "$1" = 1 ]; then sudo env SWARM_TRACE=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.5; fi
  node "$H/test/fmt.js" "$D" "daemon=$1"
  if [ "$1" = 1 ]; then sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null; grep -h panicked -A1 "$D.log"; fi
}
for r in $(seq "${3:-2}"); do one 0 "$r"; one 1 "$r"; done
