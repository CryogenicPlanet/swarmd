#!/usr/bin/env bash
# 24 programs tick off their own rows of one Markdown table, as agents do in a shared to-do list.
# Neighbouring rows are different lines, so nobody may lose one and nothing may be a conflict.
# table.sh <swarmd> <scratch dir> [writers] [rows each] ("off" for <swarmd>: a plain folder)
B=$1; mkdir -p "$2"; D=$(realpath "$2")/table; W=${3:-24}; R=${4:-20}
sudo rm -rf "$D"; mkdir -p "$D"; git init -q "$D"; [ "$B" = off ] || B=$(realpath "$B")
{ printf '| File | State | Notes |\n|---|---|---|\n'; for i in $(seq 0 $((W*R-1))); do echo "| src/f$i | todo | |"; done; } >"$D/TABLE.md"
if [ "$B" != off ]; then sudo "$B" watch "$D" >"$D.log" 2>&1 & for _ in $(seq 100); do grep -q "swarmd: watching" "$D.log" && break; sleep 0.1; done; fi
python3 - "$D/TABLE.md" "$W" "$R" <<'P'
import os,random,sys,time,collections
f,W,R=sys.argv[1],int(sys.argv[2]),int(sys.argv[3])
def one(w):
    r=random.Random(w)
    for k in range(R):
        row=f"| src/f{k*W+w} "
        t=open(f).read(); time.sleep(r.random()*.03)
        t=t.replace(row+"| todo | |",row+f"| done | by {w} |"); tmp=f"{f}.{w}"
        if w%2: open(f,"w").write(t)
        else: open(tmp,"w").write(t); os.rename(tmp,f)
        time.sleep(r.random()*.05)
ps=[]
for w in range(W):
    p=os.fork()
    if p==0: one(w); os._exit(0)
    ps.append(p)
for p in ps: os.waitpid(p,0)
time.sleep(2); t=open(f).read()
want=[f"| src/f{k*W+w} | done | by {w} |" for w in range(W) for k in range(R)]
c=collections.Counter(t.splitlines()); lost=sum(c[x]==0 for x in want); two=sum(c[x]>1 for x in want); marks=t.count("<<<<<<<")
print(f"rows {len(want)} LOST {lost} doubled {two} conflicts {marks} lines {len(t.splitlines())} of {len(want)+2}")
sys.exit(bool(lost or two or marks))
P
x=$?; [ "$B" = off ] || sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait; exit $x
