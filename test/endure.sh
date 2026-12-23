#!/usr/bin/env bash
# Hours of editing in the background, as two temporary systemd units. Files do not grow.
# Usage: endure.sh <scratch dir> <agents> <files> <minutes> <seconds between edits>
# Follow it: tail -f <scratch dir>/endure.out     Stop it: sudo systemctl stop swarmd-endure
# TRACE=1 records every version in .git/swarmd/trace.jsonl (about 5 KB per save).
# TOOLS=1 makes every edit in a process of its own, as programs and agents do. Otherwise one process is all of them.
# EACH=64 makes a program of every 64 agents, as Claude Code does. STYLE=claude makes them save the way it does.
# Those 64 have no file in common. TOGETHER=16 puts all 16 agents of a file (20,000 agents, 5,000 files) into one program.
# FORMATTER=1 leaves saving an unchanged file to a program of its own, as when an agent runs a formatter.
# PROFILE=1 writes times and memory to .git/swarmd/metrics once a second.
# DAEMON=0 leaves the daemon out, to see that the check finds losses.
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1"); D=$S/endure; U=swarmd-endure
systemctl is-active -q $U-load && { echo "already running"; exit 1; }
sudo systemctl stop $U 2>/dev/null; sudo systemctl reset-failed $U $U-load 2>/dev/null
sudo rm -rf "$D"; mkdir -p "$D"; cp "$B" "$S/endure.bin"; "$B" seed "$D" "$3" || exit 1; pid=0
if [ "${DAEMON:-1}" = 1 ]; then
  : >"$S/endure.daemon.log"
  sudo systemd-run -q --unit=$U ${TRACE:+-E SWARM_TRACE=1} ${PROFILE:+-E SWARM_PROFILE=1} -p Type=notify -p WatchdogSec=30 -p StandardError=append:"$S/endure.daemon.log" "$S/endure.bin" watch "$D" || exit 1
  pid=$(systemctl show -p MainPID --value $U); fi
: >"$S/endure.out"
sudo systemd-run -q --unit=$U-load ${TOOLS:+-E TOOLS=1} ${EACH:+-E EACH=$EACH} ${STYLE:+-E STYLE=$STYLE} ${TOGETHER:+-E TOGETHER=$TOGETHER} ${FORMATTER:+-E FORMATTER=1} -p LimitNOFILE=524288 -p TasksMax=infinity -p BindsTo="$([ $pid = 0 ] || echo $U.service)" \
  -p StandardOutput=append:"$S/endure.out" -p StandardError=append:"$S/endure.out" -E DAEMON_PID=$pid -E DAEMON_LOG="$S/endure.daemon.log" \
  systemd-inhibit --what=sleep:idle --why="swarmd endurance run" setpriv --reuid="$(id -u)" --regid="$(id -g)" --clear-groups "$S/endure.bin" endure "$D" "$2" "$3" "$4" "$5" && echo "started, see $S/endure.out"
