#!/usr/bin/env bash
# A writer freezes half-way through a save while seven more queue behind it.
# Usage: [B=binary] stall.sh <scratch dir>
H=$(cd "$(dirname "$0")/.." && pwd); B=${B:-$H/target/release/swarmd}; mkdir -p "${1:?scratch folder}"; D=$(realpath "$1")/stall
sudo rm -rf "$D"; mkdir -p "$D/.git"; sudo env SWARM_TRACE=1 "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.4
for ms in 20 200 350 450; do for age in 0 3; do python3 "$H/test/stall.py" "$D" $ms $age; done; done
python3 - "$D" <<'P'
import sys,time,threading
p=sys.argv[1]+"/app.log"; f=open(p,"w"); f.write("x\n"); f.flush()
def t(mode): a=time.time(); g=open(p,mode); g.close(); return (time.time()-a)*1e3
first=t("a"); time.sleep(.8); w=sorted(t("a") for _ in range(20))
print("file a program keeps open: right after it opened %.0f ms, later median %.2f ms, worst %.2f ms"%(first,w[10],w[-1]))
P
sudo pkill -f "^[^ ]*swarmd watch $D\$"; sudo pkill -f "^[^ ]*before swarmd $D\$"
