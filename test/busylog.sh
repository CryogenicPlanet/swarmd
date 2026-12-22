#!/usr/bin/env bash
# A program keeps its log open and computes. Can others still read the log? busylog.sh <swarmd> <dir>
: "${2:?scratch folder}"
bad=0; B=$(realpath "$1"); mkdir -p "$(dirname "$2")"; D=$(realpath -m "$2"); sudo rm -rf "$D"; mkdir -p "$D/.git"; echo start > "$D/train.log"
sudo "$B" watch "$D" >"$D.log" 2>&1 & 
for i in $(seq 100); do grep -q "swarmd: watching" "$D.log" && break; sleep 0.1; done
python3 - "$D/train.log" <<"P" &
import sys,time
f=open(sys.argv[1],"a"); f.write("step 1\n"); f.flush()
t=time.time()
while time.time()-t<14: pass
P
W=$!; sleep 2
for i in 1 2 3; do s=$(date +%s%N); timeout 3 cat "$D/train.log" >/dev/null; r=$?; [ $r = 0 ] || bad=1; echo "  read $i: exit $r after $(( ($(date +%s%N)-s)/1000000 )) ms"; done
wait $W; s=$(date +%s%N); timeout 5 cat "$D/train.log" >/dev/null; echo "  after it ended: exit $? after $(( ($(date +%s%N)-s)/1000000 )) ms"
sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null; exit $bad
