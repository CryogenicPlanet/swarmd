#!/usr/bin/env bash
# editors.py, each case with a fresh folder and daemon. Usage: editors.sh <scratch dir> [cases...]
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1"); shift
[ $# = 0 ] && set -- vim bak sed-bak unlink held-read held-read-rename rplus rplus-slow mmap append node patch rsync crlf noeol big huge sed perl renamed-dir git-apply git-stash git-restore git-reset git-switch git-rebase
bad=0
for c in "$@"; do
  D=$S/editors-$c; sudo rm -rf "$D"; mkdir -p "$D"; git init -q "$D"
  sudo env SWARM_DEBUG=1 "$B" watch "$D" >"$D.log" 2>&1 &
  # Not a fixed pause: on a busy machine the daemon can take longer to start.
  for i in $(seq 300); do grep -q "swarmd: watching" "$D.log" 2>/dev/null && break; sleep 0.1; done
  python3 "$H/test/editors.py" "$D" "$c" || bad=1
  sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait
done
exit $bad
