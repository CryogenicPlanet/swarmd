"""clash_trace.py <folder with swarmd/trace.jsonl>, from KEEP= of disk.sh with SWARM_TRACE=1: the first
versions in which an agent's own line went missing or back to an older one, and what they were based on."""
import collections, json, re, sys
V = [json.loads(l) for l in open(sys.argv[1] + "/swarmd/trace.jsonl")]; F = collections.defaultdict(list); by = {}
for v in V:
    v["m"] = {a: int(n) for a, n in re.findall(r"// (E\d+)-(\d+)$", v["body"], re.M)}
    v["size"] = len(v["body"]); by[v["id"]] = v
    if ".tmp" not in v["file"]: F[v["file"]].append(v)
kinds, left = collections.Counter(), int((sys.argv[2:] or [6])[0])
for f, q in F.items():
    for i, (a, b) in enumerate(zip(q, q[1:])):
        gone = [k for k in a["m"] if b["m"].get(k, 0) < a["m"][k]]
        if not gone or b["why"] == "saved" and i + 2 < len(q) and q[i + 2]["why"] in ("merged", "both", "clash"): continue
        kinds[b["why"]] += 1
        if left > 0:
            left -= 1; print(f"\n{f}: version {b['id']} ({b['why']}) lacks {gone[:5]}")
            for v in q[max(0, i - 4):i + 4]: print("  ", v["id"], v["why"], "base", v["base"], f"t {v['t']:.2f}", "size", v["size"], "agents", len(v["m"]), "by", v["by"][:2], "stamp", v["stamp"][:1])
print("\nversions that dropped something", dict(kinds), "of", len(V), "clashes", [(v["file"], v["id"], v["base"]) for v in V if v["why"] == "clash"][:8])
