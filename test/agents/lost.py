#!/usr/bin/env python3
"""What saves from an old version cost, or would have cost, in a run made with RECORD=1.
Usage: lost.py [-v] <run folder>...     -v also shows the first of the lines
An agent reads a file, another one saves it, and the first one saves what it made from its old copy. For each such save:
  lines     lines that others had added or changed since then and that this save doesn't have
  put back  of these, how many the very next version has, because swarmd merged it
  at the end   of these, how many are in the file at the end of the run (without a merge, somebody wrote them again)
A line that is only gone because the same agent or a later one rewrote it on purpose counts as not there at the end."""
import difflib, json, os, sys

bare = lambda s: "".join(s.split())  # only where the line breaks are is different: that's no lost line

def rows(run):
    path = next(p for p in (run + "/tree/.git/swarmd/trace.jsonl", run + "/trace.jsonl") if os.path.exists(p))
    for l in open(path, errors="replace"):
        if l.endswith("}\n"): yield json.loads(l)

def look(run):
    newest, text, cases, waiting = {}, {}, [], {}
    for d in rows(run):
        f, new = d["file"], d["body"] if isinstance(d["body"], str) else ""
        if ".tmp" in f: continue
        if d["why"] == "saved" and d["base"] and f in newest and d["base"] != newest[f] and d["base"] in text:
            before, now = text[d["base"]].split("\n"), text[newest[f]].split("\n"); mine = bare(new)
            gone = [x[2:] for x in difflib.ndiff(before, now) if x.startswith("+ ") and bare(x[2:]) and bare(x[2:]) not in mine]
            waiting[f] = {"file": f, "gone": gone, "back": 0}; cases.append(waiting[f])
        elif d["why"] in ("merged", "both") and f in waiting:
            c = waiting.pop(f); have = bare(new); c["back"] = sum(bare(x) in have for x in c["gone"])
        newest[f] = d["id"]; text[d["id"]] = new
    for c in cases: have = bare(text[newest[c["file"]]]); c["end"] = sum(bare(x) in have for x in c["gone"])
    return cases

if __name__ == "__main__":
    runs = [a.rstrip("/") for a in sys.argv[1:] if not a.startswith("-")]
    if not runs: sys.exit(__doc__)
    print(" " * 40, "old saves   files   lines  put back  at the end")
    for r in runs:
        c = look(r); n = lambda k: sum(x[k] if k != "gone" else len(x[k]) for x in c)
        print(os.path.basename(r).ljust(40), f"{len(c):9} {len({x['file'] for x in c}):7} {n('gone'):7} {n('back'):9} {n('end'):11}")
        if "-v" in sys.argv:
            for x in c: print("    ", x["file"], len(x["gone"]), "lines, at the end", x["end"], [y.strip()[:90] for y in x["gone"][:2]])
