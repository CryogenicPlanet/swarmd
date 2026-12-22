#!/usr/bin/env python3
"""lost.py <dir>: for a run with SWARM_TRACE=1 that left <dir>.missing, say which step dropped each edit."""
import collections, json, re, sys
d = sys.argv[1]; miss = {l.strip()[3:] for l in open(d + ".missing")}
last = collections.defaultdict(list); never = set(miss); why = collections.Counter()
for l in open(d + "/.git/swarmd/trace.jsonl"):
    v = json.loads(l); v["tags"] = set(re.findall(r"// (TAG-\d+-\d+-)$", v.pop("body"), re.M)); last[v["file"]].append(v); never -= v["tags"]
for f, vs in last.items():
    byid = {v["id"]: v for v in vs}
    for a, b in zip(vs, vs[1:]):
        for t in (a["tags"] - b["tags"]) & miss:
            base = byid.get(b["base"])
            k = (b["why"], "base had it" if base and t in base["tags"] else "base lacked it" if base else "base not on record")
            why[k] += 1
            if 0: print(k, f, t, [(x["id"], x["why"], x["base"], round(x["t"], 2), len(x["tags"])) for x in vs][:10])
print("under temp names", sum(1 for f in last if ".tmp" in f)); print("missing", len(miss), "never recorded", len(never), sorted(never)[:4], dict(why))
only = [t for t in miss if all(".tmp" in f for f, vs in last.items() for v in vs if t in v["tags"])]
print("reached only the temp file", len(only), sorted(only)[:3])
