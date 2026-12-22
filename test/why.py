"""why.py <watched dir> <daemon log> <version id>: what the writer of a version was let in to,
which versions those were, and which versions of the file it could have started from."""
import json, re, sys
V = [json.loads(l) for l in open(sys.argv[1] + "/.git/swarmd/trace.jsonl")]; n = int(sys.argv[3])
me = next(v for v in V if v["id"] == n); S = {tuple(v["stamp"]): v for v in V}; L = open(sys.argv[2], errors="replace").read().split("\n")
F = [v for v in V if v["file"] == me["file"] and v["id"] <= n]
end = next((i for i, l in enumerate(L) if f"infer next={n} " in l), len(L))
print(me["file"], "version", n, "by", me["by"][:3], "base", me["base"]); print(L[end][:700])
for v in F[-7:]: print("  version", v["id"], v["why"], round(v["t"], 4), "base", v["base"], "stamp", v["stamp"], "by", v["by"][:2])
near = {v["stamp"][0] for v in F[-7:]}
for i, l in enumerate(L[:end + 1]):
    m = re.match(r"opened Some\((\d+)\) \((\d+), (\d+), (\d+), (\d+)\)", l)
    if m and int(m[1]) in me["by"][:3]:
        s = tuple(map(int, m.groups()[1:])); v = S.get(s)
        if not v or v["file"] == me["file"] or s[0] in near: print("  ", i, l[:90], "->", v and (v["file"], v["id"]))
    elif i > end - 400 and me["file"] in l and not l.startswith("opened"): print("  ", i, l[:230])
