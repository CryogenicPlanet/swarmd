"""clash.py <watched dir> <out dir>: after a run with SWARM_TRACE=1, save each conflict as
<n>/base.js, head.js, new.js, to look at with CASE=<out dir>/<n> cargo test case -- --nocapture"""
import json, os, sys
V = [json.loads(l) for l in open(sys.argv[1] + "/.git/swarmd/trace.jsonl")]; by = {v["id"]: v for v in V}; n = 0
for f in {v["file"] for v in V}:
    F = [v for v in V if v["file"] == f]
    for i, v in enumerate(F):
        if v["why"] != "clash": continue
        n += 1; d = f"{sys.argv[2]}/{n}"; os.makedirs(d, exist_ok=True)
        new, head = F[i - 1], F[i - 2]; print(n, f, "version", v["id"], "at", v["t"], "markers in head" if "<<<<<<<" in head["body"] else "")
        for name, x in (("base", by.get(new["base"], head)), ("head", head), ("new", new)): open(f"{d}/{name}.js", "w").write(x["body"])
