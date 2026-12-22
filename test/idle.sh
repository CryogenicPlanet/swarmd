#!/usr/bin/env bash
# What an idle project and idle agents cost the daemon.
# Usage: idle.sh <scratch dir> [files] [agents] [seconds]
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "$1"; D=$(realpath "$1")/idle
F=${2:-20000}; A=${3:-10000}; S=${4:-20}
# Run it under `flock -o`, so that the daemon does not hold the lock, and never leave one behind.
clean() { sudo pkill -f "watch $D\$" 2>/dev/null; sudo rm -rf "$D" "$D.log"; }
clean; trap clean EXIT; trap 'exit 1' INT TERM; mkdir -p "$D"
"$B" seed-scale "$D" "$A" "$F" || exit 1
sudo "${DAEMON_BIN:-$B}" watch "$D" >"$D.log" 2>&1 &
for _ in $(seq 240); do grep -q "swarmd: watching" "$D.log" 2>/dev/null && break; sleep 0.25; done
pid=$(pgrep -f "watch $D\$" | while read -r p; do [ "$(cat /proc/$p/comm 2>/dev/null)" = swarmd ] && echo "$p"; done | tail -1)
[ -n "$pid" ] || { echo "no daemon"; cat "$D.log"; exit 1; }
DAEMON_PID=$pid "$B" idle-cost "$D" "$A" "$F" "$S"
