#!/usr/bin/env bash
# Agents that read a list, think, and add to its end with ordinary shell tools: `>>`, sed -i,
# a script that rewrites the file. Each line must be there once.
# Usage: append.sh <scratch dir> <rounds>
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1"); D=$S/append
for n in $(seq "${2:-3}"); do sudo rm -rf "$D"; mkdir -p "$D/.git"; for f in 1 2; do printf '# List\n\n- first\n- second\n' >"$D/$f.md"; done
[ "${DAEMON:-1}" = 1 ] && { sudo "$B" watch "$D" >"$S/append.log" 2>&1 & sleep 0.5; }
python3 - "$D" <<'P'
import multiprocessing as mp, random, subprocess, sys, time, collections
D=sys.argv[1]; N,K=24,6
REWRITE="import sys;p,l=sys.argv[1:];b=open(p).read();open(p,'w').write(b+l+chr(10))"
def agent(a):
    r=random.Random(a*7919+time.time_ns())
    for k in range(K):
        f=f"{D}/{r.choice('12')}.md"; line=f"- item {a}-{k}."
        # The agent itself reads the list, so an old read of it is on record.
        subprocess.run(["cat",f],stdout=subprocess.DEVNULL) if r.random()<.5 else open(f).read()
        time.sleep(r.random()*1.5)
        how=r.choice(["append","append","sed","rewrite"])
        if how=="append": subprocess.run(["sh","-c",'printf "%s\\n" "$1" >>"$2"',"-",line,f],check=True)
        if how=="sed": subprocess.run(["sed","-i","$a\\"+line,f],check=True)
        if how=="rewrite": subprocess.run([sys.executable,"-c",REWRITE,f,line],check=True)
ps=[mp.get_context('fork').Process(target=agent,args=(a,)) for a in range(N)]; [p.start() for p in ps]; [p.join() for p in ps]; time.sleep(2)
c=collections.Counter(l for f in "12" for l in open(f"{D}/{f}.md").read().splitlines())
want=[f"- item {a}-{k}." for a in range(N) for k in range(K)]
print(f"edits {len(want)} LOST {sum(c[w]==0 for w in want)} doubled {sum(c[w]>1 for w in want)} lines {sum(c.values())} of {len(want)+8} markers {sum(v for l,v in c.items() if l.startswith('<<<<<<<'))}")
P
sudo pkill -f "^[^ ]*swarmd watch $D\$"; sleep 0.3; done
