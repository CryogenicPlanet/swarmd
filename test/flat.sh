#!/usr/bin/env bash
# No pause at all: 32 writers, 4 files. TOOLS=1: every edit its own process.
# Usage: flat.sh <scratch dir> <rounds>
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1")
for i in $(seq "$2"); do D=$S/flat$TOOLS-$i; sudo rm -rf "$D" "$D.missing"; mkdir "$D"; "$B" seed "$D" 4; sudo env SWARM_TRACE=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.4
D=$S/flat$TOOLS-$i; PAUSE_MS=0 "$B" hammer "$D" 32 40 4 rename; sudo pkill -f "^[^ ]*swarmd watch $D\$"; done |
awk -v w="${TOOLS:+one process per edit}" '{for(i=2;i<=NF;i++)if(split($i,k,"=")==2)n[k[1]]+=k[2]} END{print (w?w:"one process for all")": edits",n["edits"],"LOST",n["LOST"],"kept-aside",n["kept-aside"],"duplicated",n["duplicated"],"markers",n["markers"],"behind",n["behind"]/NR"ms"}'
