#!/usr/bin/env bash
# More programs wait on a watch group than it can serve, so it is replaced, again and again, while
# everybody saves. No close may be missed, or heard twice: the second time somebody else may be half-way
# through a save. SWARM_SHARDS=0 (one group for all) makes it happen with fewer programs.
# Usage: [B=binary] switch.sh <scratch dir> [rounds] [agents]
: "${1:?scratch dir}"; B=${B:-$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd}; H=${HAMMER:-$B}; mkdir -p "$1"; D=$(realpath "$1")/switch; N=${3:-1000}; bad=0; ulimit -n "$(ulimit -Hn)"
for i in $(seq "${2:-3}"); do for how in inplace mixed; do
  sudo rm -rf "$D" "$D.log"; mkdir -p "$D/.git"; "$H" seed "$D" 100 >/dev/null
  sudo env SWARM_SHARDS="${SWARM_SHARDS:-0}" SWARM_DEBUG=1 ${SWARM_TRACE:+SWARM_TRACE=1} "$B" watch "$D" >"$D.log" 2>&1 & for _ in $(seq 100); do grep -q "swarmd: watching" "$D.log" 2>/dev/null && break; sleep .1; done
  pgrep -f "^[^ ]*swarmd watch $D\$" >/dev/null || { echo "NOT RUN, no daemon: $(tail -1 "$D.log")"; exit 2; }
  o=$(PAUSE_MS=100 timeout 100 "$H" hammer "$D" "$N" 4 100 $how | grep "edits="); echo "$o, main groups $(grep -ao "^gate [0-9a-f]* group 0 fan [0-9]*" "$D.log" | cut -d" " -f6 | sort -u | wc -l), told twice $(grep -ac "^told twice" "$D.log"), empty saves $(grep -ac "^empty" "$D.log")"
  echo "$o" | grep -q "LOST=0 .*duplicated=0 markers=0 " || bad=1
  sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null; [ $bad = 1 ] && [ -n "${KEEP:-}" ] && exit 1
done; done; sudo rm -rf "$D" "$D.log"; exit $bad
