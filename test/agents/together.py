#!/usr/bin/env python3
"""How often agents change the same file, and how often each has files of its own (Claude Code only).
Usage: together.py [-v] [--json] <runs/job-tool-way-id>...     -v also names the files that most agents changed
  one agent / several   files that one agent changed, and files that several did, at any time in the run
  at once               saves to a file that another agent saved less than a minute before or after
  older                 saves made from an older version than the newest: these need a merge, or undo somebody's work
  merged                what swarmd's log says it did
A run made with RECORD=1 has a record of every save, also those of scripts. The others only have the Edit and Write
calls ("tools"). Agents make big changes with scripts, which those can't show, so then all but `merged` is too low."""
import collections, glob, json, os, re, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from timeline import when
SOON = 60

def plain(f):  # .js becomes .ts, and the same file in another worktree counts as the same
    m = re.search(r"/(?:tree|trees/[^/]+)/(?:\.claude/worktrees/[^/]+/)?(.*)", f)
    return re.sub(r"\.(js|ts)$", "", m[1] if m else f)

def calls(run):
    """Every call that can change a file: (asked, answered, agent, tool, input). An agent is a session, or a subagent of
    one: (file, session, subagent or None). A file has several sessions if its agent was sent again."""
    out = []
    for path in sorted(glob.glob(run + "/out/*.jsonl")):
        me, seen = os.path.basename(path)[:-6], {}
        for line in open(path, errors="replace"):
            try: d = json.loads(line)
            except ValueError: continue
            if d.get("type") not in ("assistant", "user") or not isinstance(d["message"].get("content"), list): continue
            t = when(d)
            for c in d["message"]["content"]:
                if c.get("type") == "tool_use" and c["name"] in ("Bash", "Edit", "Write") and t: seen[c["id"]] = (t, (me, d.get("session_id"), d.get("parent_tool_use_id")), c["name"], c["input"])
                if c.get("type") == "tool_result" and c.get("tool_use_id") in seen:
                    a, who, name, given = seen.pop(c["tool_use_id"])
                    if name == "Bash" or not c.get("is_error"): out.append((a, float("inf") if given.get("run_in_background") else t, who, name, given))
        out += [(a, float("inf"), who, name, given) for a, who, name, given in seen.values() if name == "Bash"]
    return sorted(out, key=lambda x: x[0])

def align(groups, asked):
    """(how well it fits, the number of a call for each group or None). Which call started which command. Both are in the order they started in, and a command saves only while its
    call runs. groups: (first save, last save, files)."""
    n, m = len(groups), len(asked); best = [[0] * (m + 1) for _ in range(n + 1)]
    def score(g, c):
        if not c[0] - .5 <= g[0] or not g[1] <= c[1] + .5: return 0
        return 4 if any(os.path.basename(f) in c[5] for f in g[2]) else 1
    s = [[score(g, c) for c in asked] for g in groups]
    for i in range(n):
        up, row, si = best[i], best[i + 1], s[i]
        for j in range(m):
            v = max(up[j + 1], row[j]); row[j + 1] = max(v, up[j] + si[j]) if si[j] else v
    out, i, j = [None] * n, n, m
    while i and j:
        if best[i][j] == best[i - 1][j]: i -= 1
        elif best[i][j] == best[i][j - 1]: j -= 1
        else: i -= 1; j -= 1; out[i] = j
    return best[n][m], out

def innermost(chains, above):
    """The innermost program that nearly all of these saves come from."""
    under = collections.Counter()
    for by in chains:
        p, seen = by[0], set()
        while p and p not in seen: seen.add(p); under[p] += 1; p = above.get(p)
    wide = {p for p, n in under.items() if n > .9 * len(chains)}
    return next((p for p in wide if not any(above.get(q) == p for q in wide)), None)

def below(by, top, above):
    """The program right under `top` that this save comes from. None if it isn't from there, 0 if `top` saved itself."""
    p, last, n = by[0], 0, 0
    while p and p != top and n < 99: p, last, n = above.get(p), p, n + 1
    return last if p == top else None

def recorded(run):
    """From swarmd's record: (when, agent or None, file, made from an older version). None without a record."""
    path = next((p for p in (run + "/tree/.git/swarmd/trace.jsonl", run + "/tree/.swarm/trace.jsonl") if os.path.exists(p)), None)
    if not path: return None
    rows = [json.loads(l) for l in open(path, errors="replace") if l.endswith("}\n")]
    newest, saves = {}, []
    for d in rows:
        old = newest.get(d["file"]); newest[d["file"]] = d["id"]
        if d["why"] != "saved" or re.search(r"\.tmp\b|\.tmp\.|/sed[A-Za-z0-9]{6}$", d["file"]) or not d["by"]: continue
        saves.append((d["stamp"][1] + d["stamp"][2] / 1e9, d["by"], plain(d["file"]), bool(d["base"]) and old is not None and d["base"] != old))
    asked, above, who = calls(run), {}, [None] * len(saves)
    for _, by, _, _ in saves: above.update(zip(by, by[1:]))  # a save has 8 ancestors at most, together they have all
    span = {}
    for a, z, w, _, _ in asked: b, e = span.get(w[:2], (a, a)); span[w[:2]] = (min(a, b), max(e, a, z if z < 1e12 else a))
    batches = []  # sessions that ran at the same time
    for k, (a, z) in sorted(span.items(), key=lambda x: x[1]):
        if batches and a < batches[-1][1]: batches[-1][0].append(k); batches[-1][1] = max(z, batches[-1][1])
        else: batches.append([[k], z, a])
    for n, (sessions, _, start) in enumerate(batches):
        end = batches[n + 1][2] if n + 1 < len(batches) else float("inf")
        mine = [i for i, x in enumerate(saves) if start - 1 <= x[0] < end - 1]
        if not mine: continue
        parts = collections.defaultdict(list); top = innermost([saves[i][1] for i in mine], above)
        for i in mine: parts[0 if len(sessions) == 1 else below(saves[i][1], top, above)].append(i)
        fits = []
        for part, own in parts.items():
            if part is None: continue
            session, commands = innermost([saves[i][1] for i in own], above), collections.defaultdict(list)
            for i in own: commands[below(saves[i][1], session, above)].append(i)
            order = sorted((c for c in commands if c), key=lambda c: saves[commands[c][0]][0])
            for k in sessions:
                its = [c for c in asked if c[2][:2] == k]; bash = [(*c, json.dumps(c[4])) for c in its if c[3] == "Bash"]
                fit, found = align([(saves[commands[c][0]][0], saves[commands[c][-1]][0], {saves[i][2] for i in commands[c]}) for c in order], bash)
                got = {i: bash[j][2] for c, j in zip(order, found) if j is not None for i in commands[c]}
                for i in commands.get(0, []):  # saved by the session itself: its edit tool
                    w = next((c[2] for c in its if c[3] != "Bash" and plain(c[4].get("file_path", "")) == saves[i][2] and c[0] - .5 <= saves[i][0] <= c[1] + .5), None)
                    if w: got[i] = w; fit += 4
                if not any(c[2][2] for c in its): got = {i: (*k, None) for i in own}  # no subagents: all of it is this agent's
                fits.append((fit, part, k, got))
        used = set()
        for fit, part, k, got in sorted(fits, key=lambda x: -x[0]):
            if part in used or k in used: continue
            used |= {part, k}
            for i, w in got.items(): who[i] = w
    return [(t, w, f, o) for (t, _, f, o), w in zip(saves, who)]

def measure(run):
    saves = recorded(run); r = {"seen": "all saves" if saves is not None else "tools"}
    if saves is None: saves = sorted((z, w, plain(g.get("file_path", "")), None) for _, z, w, name, g in calls(run) if name != "Bash")
    by = collections.defaultdict(list)
    for t, w, f, o in saves: by[f].append((t, w))
    many = {f: len({w for _, w in l if w}) for f, l in by.items()}
    r["files"] = len(by); r["one agent"] = sum(n < 2 for n in many.values()); r["several"] = sum(n > 1 for n in many.values()); r["most on one"] = max(many.values(), default=0)
    r["saves"] = len(saves); r["agent not known"] = sum(w is None for _, w, _, _ in saves)
    r["at once"] = sum(any(o and w and o != w and abs(u - t) < SOON for u, o in by[f]) for t, w, f, _ in saves)
    r["older"] = sum(bool(o) for *_, o in saves) if r["seen"] == "all saves" else "-"
    log = next((p for p in (run + "/tree/.git/swarmd/log", run + "/tree/.swarm/log") if os.path.exists(p)), None)
    what = collections.Counter(l.split(" ")[1] for l in open(log, errors="replace") if l.count(" ") > 1) if log else {}
    r["merged"] = sum(n for k, n in what.items() if k.startswith("merged")) if log else "-"; r["conflicts"] = what.get("CONFLICT", 0) if log else "-"
    return r, sorted(many.items(), key=lambda x: -x[1])

if __name__ == "__main__":
    runs = [a.rstrip("/") for a in sys.argv[1:] if not a.startswith("-")]
    if not runs: sys.exit(__doc__)
    got = [(os.path.basename(x), *measure(x)) for x in runs]
    if "--json" in sys.argv: print(json.dumps({n: r for n, r, _ in got}, indent=1)); sys.exit()
    keys = list(got[0][1]); wide = [max(len(k), 9) for k in keys]
    print(" " * 44, *(k.rjust(w) for k, w in zip(keys, wide)))
    for n, r, most in got:
        print(n.ljust(44), *(str(r[k]).rjust(w) for k, w in zip(keys, wide)))
        if "-v" in sys.argv: print("    " + ", ".join("%s %d" % x for x in most[:6] if x[1] > 1))
