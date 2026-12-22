"""doubled.py <watched dir> [how many]: after a run with SWARM_TRACE=1, the first saves or merges
after which an EDIT-n- was in a file twice, with what went into them."""
import json, re, sys
V = [json.loads(l) for l in open(sys.argv[1] + "/.git/swarmd/trace.jsonl")]; by = {v["id"]: v for v in V}; left = int((sys.argv[2:] or [3])[0]); F = {}
for v in V:
    f = F.setdefault(v["file"], []); f.append(v)
    tags = set(re.findall(r"EDIT-\d+-", v["body"])); bad = [t for t in tags if v["body"].count(t) > 1 and (len(f) < 2 or f[-2]["body"].count(t) < 2)]
    if not bad or not left: continue
    left -= 1; print(f"\n{v['file']} version {v['id']} ({v['why']}) at {v['t']}: {len(bad)} doubled, {bad[:4]}")
    rows = [("out", v)] if v["why"] == "saved" else [("out", v), ("new", f[-2]), ("head", f[-3]), ("base", by.get(f[-2]["base"]))]
    if v["why"] == "saved": rows.append(("base", by.get(v["base"])))
    for n, x in rows:
        if not x: continue
        at = [m.start() for m in re.finditer(re.escape(bad[0]), x["body"])]
        print(f"  {n} {x['id']} {x['why']} base {x['base']} by {x['by'][:3]} has it {len(at)}x")
        for k in at[:2]: print("     ", repr(x["body"][max(0, k - 120):k + 110]))
