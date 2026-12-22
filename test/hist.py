#!/usr/bin/env python3
"""hist.py <run dir> [before] [after]: everything the daemon did around the moment an edit vanished"""
import json,sys,re
d=sys.argv[1]; a,b=(int(x) for x in (sys.argv[2:4] or (10,8)))
V=[json.loads(l) for l in open(d+"/.git/swarmd/trace.jsonl")]
for tag in open(d+".missing").read().split("\n")[:1]:
    has=[v for v in V if tag+"\n" in v["body"]]
    if not has: print(tag,"never seen"); break
    last=has[-1]; n=re.search(r"\w(\d)\.",last["file"])[1]
    w=[v for v in V if re.search(r"\w"+n+r"\.",v["file"])]; k=w.index(last)
    for v in w[max(0,k-a):k+b]: print(v["id"],round(v["t"],4),v["file"].replace("ThreadId",""),v["why"],"base",v["base"],"ino",v["stamp"][0],len(v["body"]),"HAS" if tag+"\n" in v["body"] else "")
    t0=json.loads(open(d+"/.git/swarmd/trace.jsonl").readline())
    for l in open(d+"/.git/swarmd/log"):
        if " merged " not in l and re.search(r"\w"+n+r"\.rs",l): print("   log",l.strip().replace(d,"")[:160])
