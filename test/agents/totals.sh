#!/usr/bin/env bash
# Everything one run of ways.sh uses, agents, tools, git and daemon together.
# The run gets a control group of its own, so the kernel does the counting.
# Usage: totals.sh <claude|codex> <solo|worktree|plain|swarmd> <run id>     Result: runs/<job>-.../totals.json
# RECORD=1 keeps every version of every file (see ways.sh). Leave swarm_dir_kb out of the disk it added then.
H=$(cd "$(dirname "$0")/../.." && pwd); W=$H/runs/${JOB:=shop}-$1-$2-$3; U=swarmd-total-$JOB-$1-$2-$3
if [ "$4" != inside ]; then exec sudo systemd-run -q --scope --unit="$U" --uid="$(id -u)" --gid="$(id -g)" -p MemoryAccounting=yes -p CPUAccounting=yes -p IOAccounting=yes \
  env HOME="$HOME" USER="$USER" LOGNAME="$USER" PATH="$PATH" MODEL="$MODEL" JOB="$JOB" EFFORT="${EFFORT:-}" RECORD="${RECORD:-0}" WAVES="${WAVES:-8}" "$0" "$1" "$2" "$3" inside; fi
C=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
cpu() { awk '/^usage_usec/{print $2}' "$C/cpu.stat"; }
wrote() { awk '{for(i=2;i<=NF;i++) if($i~/^wbytes=/){sub("wbytes=","",$i); s+=$i}} END{print s+0}' "$C/io.stat"; }
kb() { du -sk --total "$@" 2>/dev/null | tail -1 | cut -f1; }
# Memory the programs themselves hold. File cache is left out: the kernel can drop it.
( peak=0; procs=0; while sleep 0.25; do n=$(awk '$1=="anon"||$1=="shmem"{s+=$2} END{print s}' "$C/memory.stat"); p=$(cat "$C/pids.current")
  [ "$n" -gt $peak ] && peak=$n; [ "$p" -gt $procs ] && procs=$p; echo "$peak $procs" >"$H/runs/.$U"; done ) & m=$!
before=$(kb "$H/proj/$JOB"); c0=$(cpu); w0=$(wrote)
JOB=$JOB RECORD=${RECORD:-0} MODEL=$MODEL "$H/test/agents/ways.sh" "$1" "$2" "$3" & r=$!
sleep 4; d=$(pgrep -f "^[^ ]*swarmd watch $W/tree\$" | head -1); [ -n "$d" ] && dg=$(cut -d: -f3 "/proc/$d/cgroup")
[ "$2" = swarmd ] && [ "/sys/fs/cgroup$dg" != "$C" ] && echo "WARNING: the daemon is counted elsewhere: $dg"
wait $r; kill $m; c1=$(cpu); sync; sleep 1; w1=$(wrote); read -r peak procs <"$H/runs/.$U"; rm "$H/runs/.$U"
echo "{\"job\":\"$JOB\",\"tool\":\"$1\",\"way\":\"$2\",\"run\":\"$3\",\"cpu_s\":$(((c1-c0)/10000))e-2,\"ram_mb\":$((peak>>20)),\"tasks\":$procs,\"written_mb\":$(((w1-w0)>>20)),\"disk_added_kb\":$(($(kb "$W/tree" "$W/trees")-before)),\"swarm_dir_kb\":$(kb "$W/tree/.git/swarmd"),\"daemon\":\"$(cat "$W/cost.txt" 2>/dev/null)\"}" | tee "$W/totals.json"
