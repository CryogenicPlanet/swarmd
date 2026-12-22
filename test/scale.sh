#!/usr/bin/env bash
# Climb through simulated agent counts, stopping at the first step that fails.
# Usage: scale.sh <scratch dir> [agents...]
# Env: SECS=120 CADENCE=1 DAEMON=1 MODE=normal|hot|solo STYLE=mixed|rename|inplace
#      FILES=<override> BURST=3 THINK_MS=50 CROSS_THREAD=1 TOOL_PER_MILLE=10
#      NOOP_PCT=0 MERGE_THREADS=<n> MIN_FREE_MB=1536 DAEMON_BIN=<path>
#      WORKERS=<threads per process> PROCS=<processes that play the agents, default 1>
set -u
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd
DAEMON_BIN=${DAEMON_BIN:-$B}
[ -x "$B" ] || { echo "build $B first"; exit 1; }
[ -x "$DAEMON_BIN" ] || { echo "build $DAEMON_BIN first"; exit 1; }
mkdir -p "${1:?usage: scale.sh <scratch dir> [agents...]}"
S=$(realpath "$1"); shift
steps=("$@"); [ ${#steps[@]} = 0 ] && steps=(10000 50000 100000 200000 500000)

SECS=${SECS:-120}
CADENCE=${CADENCE:-1}
DAEMON=${DAEMON:-1}
MODE=${MODE:-normal}
MIN_FREE_MB=${MIN_FREE_MB:-1536}
D=$S/scale
dpid=""

cleanup() {
  if [ -n "$dpid" ] && [ "$dpid" != 0 ]; then sudo kill "$dpid" 2>/dev/null; wait "$dpid" 2>/dev/null; fi
  sudo pkill -f "watch $D\$" 2>/dev/null || true
  sudo rm -rf "$D" "$D.log"
}
trap cleanup EXIT

files_for() {
  local a=$1
  if [ -n "${FILES:-}" ]; then echo "$FILES"; return; fi
  if [ "$MODE" = solo ]; then echo "$a"; return; fi
  local f=$(( a / 20 ))
  [ "$f" -lt 250 ] && f=250
  [ "$f" -gt 20000 ] && f=20000
  echo "$f"
}

find_daemon_pid() {
  pgrep -f "watch $D\$" | while read -r p; do
    c=$(cat "/proc/$p/comm" 2>/dev/null || true)
    case "$c" in
      ""|sudo|systemd-run|bash|sh) ;;
      *) echo "$p" ;;
    esac
  done | tail -1
}

echo "scale.sh: daemon=$DAEMON mode=$MODE cadence=$CADENCE/min secs=$SECS style=${STYLE:-mixed} burst=${BURST:-3} think=${THINK_MS:-50}ms cross_thread=${CROSS_THREAD:-1} merge_threads=${MERGE_THREADS:-default}"

for a in "${steps[@]}"; do
  avail=$(awk '/MemAvailable:/{printf "%d",$2/1024}' /proc/meminfo)
  if [ "$avail" -lt "$MIN_FREE_MB" ]; then
    echo "STOP before agents=$a: free memory ${avail}MB < ${MIN_FREE_MB}MB"
    exit 1
  fi
  f=$(files_for "$a")
  sudo pkill -f "watch $D\$" 2>/dev/null || true
  sudo rm -rf "$D" "$D.log"
  mkdir -p "$D"
  MODE="$MODE" "$B" seed-scale "$D" "$a" "$f" || { echo "STOP at agents=$a: seed-scale failed"; exit 1; }

  dpid=0
  dcgroup=""
  if [ "$DAEMON" = 1 ]; then
    if command -v systemd-run >/dev/null 2>&1 && [ -d /run/systemd/system ]; then
      sudo systemd-run --quiet --scope --unit="swarmd-scale-$$-$a-$RANDOM" -p MemoryAccounting=yes \
        env ${MEMORY_MB:+MEMORY_MB=$MEMORY_MB} ${MERGE_THREADS:+MERGE_THREADS=$MERGE_THREADS} \
        ${SWARM_BATCH:+SWARM_BATCH=$SWARM_BATCH} ${SWARM_BATCH_MS:+SWARM_BATCH_MS=$SWARM_BATCH_MS} \
        ${SWARM_TRACE:+SWARM_TRACE=1} ${SWARM_PROFILE:+SWARM_PROFILE=1} ${BEHIND_MS:+BEHIND_MS=$BEHIND_MS} "$DAEMON_BIN" watch "$D" >"$D.log" 2>&1 &
    else
      sudo env ${MEMORY_MB:+MEMORY_MB=$MEMORY_MB} ${MERGE_THREADS:+MERGE_THREADS=$MERGE_THREADS} \
        ${SWARM_BATCH:+SWARM_BATCH=$SWARM_BATCH} ${SWARM_BATCH_MS:+SWARM_BATCH_MS=$SWARM_BATCH_MS} \
        ${SWARM_TRACE:+SWARM_TRACE=1} ${SWARM_PROFILE:+SWARM_PROFILE=1} ${BEHIND_MS:+BEHIND_MS=$BEHIND_MS} "$DAEMON_BIN" watch "$D" >"$D.log" 2>&1 &
    fi
    for _ in $(seq 120); do
      grep -q "swarmd: watching" "$D.log" 2>/dev/null && break
      sleep 0.25
    done
    dpid=$(find_daemon_pid)
    if [ -z "$dpid" ]; then
      echo "STOP at agents=$a: daemon failed to start"
      cat "$D.log"
      exit 1
    fi
    cgrel=$(awk -F: '$1==0{print $3}' "/proc/$dpid/cgroup" 2>/dev/null || true)
    if [ -n "$cgrel" ] && [ -r "/sys/fs/cgroup$cgrel/memory.current" ]; then
      dcgroup="/sys/fs/cgroup$cgrel"
    fi
  fi

  DAEMON_PID="$dpid" DAEMON_CGROUP="$dcgroup" MODE="$MODE" MIN_FREE_MB="$MIN_FREE_MB" \
    "$B" scale "$D" "$a" "$f" "$SECS" "$CADENCE"
  rc=$?

  crashed=0
  if [ "$DAEMON" = 1 ]; then
    dfds=$(sudo ls "/proc/$dpid/fd" 2>/dev/null | wc -l | tr -d ' ')
    echo "  daemon_fds_end=$dfds"
    if ! sudo kill -0 "$dpid" 2>/dev/null; then crashed=1; fi
    if grep -q "panicked" "$D.log" 2>/dev/null; then crashed=1; fi
    sudo kill "$dpid" 2>/dev/null; wait "$dpid" 2>/dev/null
    sudo pkill -f "watch $D\$" 2>/dev/null || true
    dpid=""
  fi

  if [ "$crashed" = 1 ]; then
    echo "STOP at agents=$a: daemon crashed"
    grep -A3 panicked "$D.log" 2>/dev/null || tail -n 10 "$D.log"
    exit 1
  fi
  if [ "$rc" = 3 ]; then
    echo "STOP at agents=$a: free memory dropped below ${MIN_FREE_MB}MB"
    exit 1
  fi
  if [ "$rc" != 0 ]; then
    echo "STOP at agents=$a: verification failed (exit $rc: lost/doubled/io error)"
    exit 1
  fi
done
echo "ALL STEPS PASSED"
