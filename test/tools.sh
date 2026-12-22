#!/usr/bin/env bash
# tools.js without and with the daemon. Usage: tools.sh <prepared project> <scratch dir> [rounds]
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; P=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2"); D=$S/tools
one() { sudo rm -rf "$D" "$D.want"; cp -a --reflink=auto "$P" "$D"
  [ "$1" = 1 ] && { sudo env ${TRACE:+SWARM_TRACE=1 SWARM_DEBUG=1} "$B" watch "$D" >"$S/tools.log" 2>&1 & sleep 0.7; }
  SEED=$2 node "$H/test/tools.js" "$D" "daemon=$1"; sudo pkill -f "^[^ ]*swarmd watch $D\$"; sleep 0.3; }
[ "${DAEMON:-0}" = 1 ] || one 0 1
for i in $(seq "${3:-3}"); do one 1 "$i"; done
