#!/usr/bin/env python3
"""page/build.py <race.json> <out.html>: fill race.html. race.json comes from claude/race.py."""
import json, sys, pathlib
R = json.load(open(sys.argv[1])); T = json.loads(pathlib.Path(__file__).with_name("text.json").read_text())
mid = lambda rs: sorted(rs, key=lambda r: r["wall"])[(len(rs) - 1) // 2]["run"]
SHOW = {t: {w: mid(rs) for w, rs in ws.items()} for t, ws in R.items()}
for t in R:  # only the runs on screen need their full recording
    for w, rs in R[t].items():
        assert all(not r["failed"] for r in rs), (t, w)
        for r in rs:
            if r["run"] != SHOW[t][w]: r.update(marks=[], ev=[], agents=[], fix=[])
s = pathlib.Path(__file__).with_name("race.html").read_text()
for k in ("LEDE", "RUNNOTE", "STRESSLINE", "CROWDLINE", "CROWDNOTE", "SCORELINE", "N1", "N2", "N3"): s = s.replace(f"__{k}__", T[k])
for k, v in dict(__RACE__=R, __SHOW__=SHOW, __STRESS__=T["STRESS"], __OPEN__=T["OPEN"], __CROWD__=T["CROWD"], __SCORE__=T["SCORE"]).items():
    s = s.replace(k, json.dumps(v, separators=(",", ":")).replace("</", "<\\/"))
import re; assert not re.search(r"__[A-Z0-9]+__", s), "unfilled placeholder"
open(sys.argv[2], "w").write(s)
for t, ws in R.items():
    for w, rs in ws.items(): print(t, w, "shown", SHOW[t][w], [(r["run"], round(r["wall"]), "lost", r["of"] - r["kept"], "tests", r["tests"], "conflicts", r["conflicts"], r["tokens"], r["cost"]) for r in rs])
