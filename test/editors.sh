#!/usr/bin/env bash
# editors.py, each case with a fresh folder and daemon. Usage: editors.sh <scratch dir> [cases...]
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; mkdir -p "$1"; S=$(realpath "$1"); shift
[ $# = 0 ] && set -- vim bak sed-bak unlink held-read held-read-rename rplus rplus-slow mmap append node patch rsync crlf noeol big renamed-dir
bad=0
for c in "$@"; do
  D=$S/editors-$c; sudo rm -rf "$D"; mkdir -p "$D/.git"
  sudo env SWARM_DEBUG=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.5
  python3 "$H/test/editors.py" "$D" "$c" || bad=1
  sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait
done
exit $bad
