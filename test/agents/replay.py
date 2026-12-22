#!/usr/bin/env python3
"""Trace of a swarm run -> small JSON for the replay page: replay.py <run dir> <jobs.json>
Works out, from what the daemon recorded, what each save did to the pieces of work in a file:
landed (add), wiped off the disk (lost), or wiped and put back by the daemon (back)."""
import json,sys,re
run,jobs=sys.argv[1],json.load(open(sys.argv[2]))
V=[json.loads(l) for l in open(run+"/express/.swarm/trace.jsonl")]
camel=lambda s:re.sub(r"-(.)",lambda m:m[1].upper(),s)
M=[]
for i,j in enumerate(jobs):
    if j["kind"]=="codemod": M+=[(rf"trace\(['\"]{j['pre']}\.{n}['\"]\)",i,j["file"],f"{j['pre']}.{n}") for n in j["names"]]
    if j["kind"]=="owner": M+=[(rf"// owner: {j['team']}/{n}\n",i,j["file"],f"{j['team']}/{n}") for n in j["names"]]
    if j["kind"]=="plugin": M+=[(rf"require\(['\"]\./{j['n']}['\"]\)",i,"lib/plugins/index.js",j["n"]),(rf"add {j['n']} plugin",i,"History.md",j["n"])]
files=["lib/response.js","lib/application.js","lib/router/index.js","lib/plugins/index.js","History.md"]
has=lambda v:{k for k,(n,_,f,_l) in enumerate(M) if f==v["file"] and re.search(n,v["body"])}
S=[v for v in V if v["file"] in files]; by={v["id"]:v for v in S}; H={v["id"]:has(v) for v in S}
t0=min(v["t"] for v in S if v["why"]!="found"); disk={f:set() for f in files}; ev=[]; gone=set()
for k,v in enumerate(S):
    if v["why"]=="found": continue
    f=v["file"]; h=H[v["id"]]
    if v["why"]=="saved":
        new=h-H.get(v["base"],set()); who=sorted({M[m][1] for m in new}); before=disk[f]
        e=dict(t=round(v["t"]-t0,2),f=files.index(f),who=who[0] if len(who)==1 else -1,add=sorted(h-before),lost=sorted(before-h),back=[]); ev.append(e); last=e
    else:
        last["back"]=sorted(set(last["lost"])&h); last["lost"]=sorted(set(last["lost"])-h); last["add"]=sorted(set(last["add"])|(h-disk[f]-set(last["back"])))
        last["add"]=sorted(set(last["add"])&h)
    disk[f]=set(h)
ev=[e for e in ev if e["add"] or e["lost"] or e["back"]]
print(json.dumps(dict(marks=[[l,i,files.index(f)] for _,i,f,l in M],ev=[[e["t"],e["f"],e["who"],e["add"],e["lost"],e["back"]] for e in ev],final=sum(map(len,disk.values()))),separators=(",",":")))
