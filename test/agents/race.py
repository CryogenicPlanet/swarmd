#!/usr/bin/env python3
"""ways.sh runs -> data for the race page: race.py <jobs.json> <run dir>...
Per run: marks, saves on the shared tree, each agent's [start, stopped working, landed],
conflicts being resolved, wall time and what the checker found."""
import json,sys,re,subprocess,pathlib
here=pathlib.Path(__file__).parent; out={}
for d in sys.argv[2:]:
    r=json.loads(subprocess.check_output([sys.executable,here/"replay.py",d,sys.argv[1]])); p=pathlib.Path(d)
    _,tool,way,n=p.name.split("-"); E=[json.loads(l) for l in open(p/"events.jsonl")]
    V=[json.loads(l) for l in open(p/"express/.swarm/trace.jsonl")]
    # The daemon starts 1 s before the clock; replay.py counts from the first save.
    files={"lib/response.js","lib/application.js","lib/router/index.js","lib/plugins/index.js","History.md"}
    off=min([v["t"] for v in V if v["why"]!="found" and v["file"] in files])-1.0
    ag={}; fix=[]
    for e in E:
        a=ag.setdefault(e["job"],[None,None,None]); w,t=e["what"],e["t"]
        if w=="start": a[0]=t
        if w=="done": a[1]=t; a[2]=t if way!="worktree" else None
        if w in("merged","resolved","gave-up"): a[2]=t
        if w=="conflict": fix.append([e["job"],t,None])
        if w in("resolved","gave-up"): fix[-1][2]=t
    end=ag.pop(-1,None); txt=(p/"result.txt").read_text(); k=re.search(r"kept (\d+)/(\d+)",txt)
    wall=float(re.search(r"wall=([\d.]+)",txt)[1]); cost=re.search(r"cost \$([\d.]+)",txt); tok=re.search(r"output tokens (\d+)",txt)
    out.setdefault(tool,{}).setdefault(way,[]).append(dict(run=n,wall=wall,kept=int(k[1]),of=int(k[2]),markers=0 if 'conflict markers: none' in txt else 1,tests=re.search(r"tests (\d+)/",txt)[1],cost=cost and float(cost[1]),tokens=int(tok[1]),conflicts=len(fix),
        failed=re.search(r"failed=(\S*)",txt)[1],marks=r["marks"],ev=[[round(e[0]+off,2),*e[1:]] for e in r["ev"]],agents=[ag[i] for i in sorted(ag)],fix=fix))
print(json.dumps(out,separators=(",",":")))
