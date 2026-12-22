#!/usr/bin/env bash
# Where the daemon's time goes with a very large crowd. Samples every 12 s.
# STYLE=inplace|mixed for other ways of saving.
# Usage: crowd.sh <scratch dir> <agents> <files> <pause ms> <edits each> <samples>
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "${1:?scratch folder}"; D=$(realpath "$1")/crowd
sudo rm -rf "$D" "$D.missing"; mkdir "$D"; "$B" seed "$D" "$3"; ulimit -n "$(ulimit -Hn)"
sudo env ${SWARM_TRACE:+SWARM_TRACE=1} ${MEMORY_MB:+MEMORY_MB=$MEMORY_MB} "$B" watch "$D" >"$D.log" 2>&1 & sleep 3
QUIET_MS=${QUIET_MS:-5000} PAUSE_MS=$4 "$B" hammer "$D" "$2" "$5" "$3" "${STYLE:-rename}" >"$D.out" 2>&1 & h=$!; sleep 1
p=$(pgrep -f "^[^ ]*swarmd watch $D\$" | head -1)
for i in $(seq "$6"); do sleep 12; kill -0 $h 2>/dev/null || break
echo "load $(cut -d" " -f1 /proc/loadavg) t=$((i*12)) agents: $(cat /proc/$h/task/*/stat 2>/dev/null | sed 's/.*) //' | cut -c1 | sort | uniq -c | tr -s '\n ' ' ') where: $(cat /proc/$h/task/*/wchan 2>/dev/null | sed 's/\(0\|[a-z_]*nanosleep\)//g' | cut -c1-60) daemon s: $(for t in /proc/$p/task/*; do sed 's/.*) //' $t/stat | awk '{printf "%.1fu+%.1fs ",$12/100,$13/100}'; done) $(awk '/VmRSS/{printf "%d MB",$2/1024}' /proc/$p/status)"
done
# Out of samples: stop a crowd that is stuck. Killing the daemon frees everybody.
if kill -0 $h 2>/dev/null; then echo "STILL RUNNING, stopped"; kill -9 $h; sudo pkill -f "^[^ ]*swarmd watch $D\$"; fi; wait $h; tail -n2 "$D.out"; sudo pkill -f "^[^ ]*swarmd watch $D\$"; exit 0
