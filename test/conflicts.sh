#!/usr/bin/env bash
# Agents resolve the conflict blocks of one file while others edit it. Far from a block nothing
# may conflict; beside one it may, but nothing anybody wrote may vanish.
# conflicts.sh <swarmd> <scratch dir> [rounds]
B=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2"); bad=0
for round in $(seq "${3:-5}"); do for where in far beside; do
  D=$S/conflicts; sudo rm -rf "$D"; mkdir -p "$D"; git init -q "$D"
  python3 - "$D/f.txt" <<'P'
import sys
out=[]
for i in range(8):
    out+=[f"above{i}",f"gap{i}a",f"gap{i}b","<<<<<<< saved first",f"first{i}","||||||| before either",f"was{i}","=======",f"second{i}",">>>>>>> saved second, by x",f"gap{i}c",f"gap{i}d",f"far{i}",f"gap{i}e"]
open(sys.argv[1],"w").write("\n".join(out)+"\n")
P
  sudo "$B" watch "$D" >"$D.log" 2>&1 & for _ in $(seq 100); do grep -q "swarmd: watching" "$D.log" && break; sleep 0.1; done
  python3 - "$D/f.txt" "$where" "$round" <<'P' || bad=1
import os,random,re,sys,time
f,where,seed=sys.argv[1],sys.argv[2],int(sys.argv[3])
def save(w,t):
    if w%2: open(f,"w").write(t)
    else: open(f"{f}.{w}","w").write(t); os.rename(f"{f}.{w}",f)
def agent(w):
    r=random.Random(seed*100+w); i=w%8; time.sleep(r.random()*.1)
    t=open(f).read(); time.sleep(r.random()*.05)
    if w<8:   # resolve block i
        t=re.sub(rf"<<<<<<< saved first\nfirst{i}\n.*?\n>>>>>>> saved second[^\n]*\n",f"resolved{i}\n",t,flags=re.S)
    else:
        line=f"far{i}" if where=="far" else (f"gap{i}b" if w%2 else f"gap{i}c")
        t=t.replace(line+"\n",f"{line} edited{i}\n")
    save(w,t)
ps=[]
for w in random.Random(seed).sample(range(16),16):
    p=os.fork()
    if p==0: agent(w); os._exit(0)
    ps.append(p)
for p in ps: os.waitpid(p,0)
time.sleep(2); t=open(f).read()
want=[f"resolved{i}" for i in range(8)]+[f"edited{i}" for i in range(8)]
lost=[x for x in want if x not in t]; new=t.count("<<<<<<<"); two=[x for x in want if t.count(x)>1]
exact=where=="far" and (lost or two or new)
print(f"{where:6} round {seed}: LOST {len(lost)} doubled {len(two)} blocks left {new}",*lost)
if lost or exact: open(f+".end","w").write(t); sys.exit(1)
P
  sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait
  [ $bad = 0 ] || exit 1
done; done
