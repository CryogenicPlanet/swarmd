#!/usr/bin/env python3
"""What happened in a run: count.py <run folder>. Prints JSON. Collisions come from swarmd's record of every save, git from
git's own record (GIT_TRACE2_EVENT), and subagents from the session. Nothing here comes from what an agent says it did."""
import collections, glob, json, re, sys, zlib
run = sys.argv[1]; bare = lambda s: "".join(s.split())
def rows(path):
    try: lines = open(path, errors="replace").readlines()
    except OSError: return
    for l in lines:
        try: yield json.loads(l)
        except ValueError: pass
info = json.load(open(run + "/run.json"))

# --- Collisions. A collision is a save made from an older version of the file than the newest: somebody else saved in between.
lines = lambda s: collections.Counter(x for x in map(bare, s.split("\n")) if len(x) > 3)
def added(old, new): return list((lines(new) - lines(old)).elements())
class Texts(dict):  # thousands of versions of a big file: packed, and only the newest 400 of each file
    def __init__(self): self.order = collections.defaultdict(collections.deque)
    def put(self, f, i, s):
        self[i] = zlib.compress(s.encode(), 1); self.order[f].append(i)
        if len(self.order[f]) > 400: self.pop(self.order[f].popleft(), None)
    def get(self, i): return zlib.decompress(self[i]).decode()
newest, text, seen, changed, hit, waiting, gone = {}, Texts(), collections.Counter(), set(), set(), {}, collections.defaultdict(collections.Counter)
c = collections.Counter()
for d in rows(run + "/js-interpreter/.git/swarmd/trace.jsonl"):
    f, new, why = d["file"], d["body"] if isinstance(d["body"], str) else "", d["why"]
    if re.search(r"\.tmp|/sed[A-Za-z0-9]{6}$|^\.", f): continue
    if why == "saved":
        c["saves"] += 1; seen[int(d["stamp"][1])] += 1; changed.add(f)
        old = d["base"] in text and f in newest and d["base"] != newest[f]
        if old:
            base, have = text.get(d["base"]), lines(new)
            others = [x for x in added(base, text.get(newest[f])) if x not in have]
            if others: c["collisions"] += 1; hit.add(f); c["lines hit"] += len(others); waiting[f] = others
        if f in newest:  # was one of these lines written before, and lost since?
            if gone[f] and newest[f] in text:
                for x in added(base if old else text.get(newest[f]), new):
                    if gone[f][x] > 0: gone[f][x] -= 1; c["lines written again"] += 1
            gone[f] += collections.Counter()  # drops the zeros
        if waiting.get(f) and info["setup"] in ("1-free", "2-worktrees", "3-shared"):  # nobody merges here
            for x in waiting.pop(f): gone[f][x] += 1; c["lines overwritten"] += 1
    elif why in ("merged", "both") and f in waiting:
        have = lines(new)
        for x in waiting.pop(f):
            if x in have: c["lines kept by merging"] += 1
            else: gone[f][x] += 1; c["lines overwritten"] += 1
    newest[f] = d["id"]; text.put(f, d["id"], new)
for f, l in waiting.items():
    for x in l: gone[f][x] += 1; c["lines overwritten"] += 1
c["lines missing at the end"] = sum(n for f, l in gone.items() if l for end in [lines(text.get(newest[f]))] for x, n in l.items() if n > 0 and x not in end)
log = collections.Counter(l.split(" ")[1] for l in open(run + "/js-interpreter/.git/swarmd/log", errors="replace") if l.count(" ") > 1) if glob.glob(run + "/js-interpreter/.git/swarmd/log") else {}

# --- git: every git command that ran, also those that an agent program runs itself.
g = collections.Counter()
for path in glob.glob(run + "/git/*"):
    argv, code = None, 0
    for d in rows(path):
        if d.get("event") == "start" and argv is None: argv = [a for a in d["argv"][1:]]
        if d.get("event") == "exit": code = d.get("code", 0)
    words = [a for a in argv or [] if not a.startswith("-")]
    if words[:1] == ["worktree"] and "add" in words and not code: g["worktrees made"] += 1
    if words and words[0] in ("merge", "cherry-pick", "rebase", "apply", "am", "pull") or "stash" in words and ("pop" in words or "apply" in words):
        g["merges with git"] += 1; g["merges with git that hit a conflict"] += code == 1
    if words and words[0] in ("checkout", "restore", "reset", "stash"): g["undo commands"] += 1

# --- Subagents and tokens.
started, spans, skill, tokens = 0, {}, False, collections.Counter()
if info["tool"] == "claude":
    last = {}
    for i, d in enumerate(rows(run + "/out.jsonl")):
        p = d.get("parent_tool_use_id")
        if p: spans[p] = (spans.get(p, (i,))[0], i)
        if d.get("type") == "result": last[d.get("session_id")] = d
        for x in d["message"].get("content", []) if d.get("type") == "assistant" and isinstance(d["message"].get("content"), list) else []:
            if x.get("type") == "tool_use": started += x["name"] in ("Agent", "Task"); skill |= "swarmd" in json.dumps(x["input"]) and (x["name"] == "Skill" or "SKILL.md" in json.dumps(x["input"]))
    for d in last.values():
        for u in d.get("modelUsage", {}).values(): tokens["out"] += u["outputTokens"]; tokens["in"] += u["inputTokens"] + u["cacheReadInputTokens"] + u["cacheCreationInputTokens"]
if info["tool"] == "codex":  # each thread leaves a file, the lead's is the oldest
    files = sorted(glob.glob(run + "/home/.codex/sessions/**/*.jsonl", recursive=True))
    for path in files:
        l = list(rows(path)); times = [d["timestamp"] for d in l if d.get("timestamp")]; whole = open(path, errors="replace").read()
        skill |= bool(re.search(r"(cat|sed|head|read)[^\"]{0,200}skills/swarmd/SKILL\.md", whole))
        if path != files[0] and times: started += 1; spans[path] = (times[0], times[-1])
        u = next((d["payload"]["info"]["total_token_usage"] for d in reversed(l) if d.get("payload", {}).get("type") == "token_count" and d["payload"].get("info")), {})
        tokens["out"] += u.get("output_tokens", 0); tokens["in"] += u.get("input_tokens", 0)
most = max((sum(a <= x <= z for a, z in spans.values()) for x, _ in spans.values()), default=0)

# --- The machine.
s = list(rows(run + "/samples.jsonl")); busy = [(b["cpu"] - a["cpu"]) / (b["t"] - a["t"]) for a, b in zip(s, s[1:]) if b["t"] > a["t"] and b["cpu"] >= a["cpu"]]
top = lambda k: max((x[k] for x in s), default=0)
print(json.dumps({
    "subagents": {"started": started, "at once": most, "read the skill": skill, "tokens in": tokens["in"], "tokens out": tokens["out"]},
    "collisions": {"saves": c["saves"], "most saves in a second": max(seen.values(), default=0), "files changed": len(changed), "files collided": len(hit), "collisions": c["collisions"], "lines hit": c["lines hit"],
        "lines kept by merging": c["lines kept by merging"], "lines overwritten": c["lines overwritten"], "lines written again": c["lines written again"], "lines missing at the end": c["lines missing at the end"], "conflicts in swarmd": log.get("CONFLICT", 0)},
    "git": {k: g[k] for k in ("worktrees made", "merges with git", "merges with git that hit a conflict", "undo commands")},
    "machine": {"cpu seconds": round(top("cpu")), "cores on average": round(top("cpu") / s[-1]["t"], 2) if s and s[-1]["t"] else 0, "cores at most": round(max(busy, default=0), 1), "seconds waiting for a processor": round(top("stall")),
        "memory MB": round(top("mem") / 1e6), "disk added MB": round((top("disk") - s[0]["disk"]) / 1e6, 1) if s else 0, "programs at most": top("tasks"),
        "swarmd cpu seconds": round(max((x["swarmd"]["cpu"] for x in s), default=0), 2), "swarmd memory MB": round(max((x["swarmd"]["mem"] for x in s), default=0) / 1e6)}}))
