#!/usr/bin/env python3
"""What happened in a run: count.py <run folder>. Prints JSON. Collisions come from swarmd's record of every save, git from
git's own record (GIT_TRACE2_EVENT), and subagents from the session. Nothing here comes from what an agent says it did."""
import collections, difflib, glob, json, re, sys
run = sys.argv[1]; bare = lambda s: "".join(s.split())
def rows(path):
    try: lines = open(path, errors="replace").readlines()
    except OSError: return
    for l in lines:
        try: yield json.loads(l)
        except ValueError: pass
info = json.load(open(run + "/run.json"))

# --- Collisions. A collision is a save made from an older version of the file than the newest: somebody else saved in between.
def added(old, new): return [x[2:] for x in difflib.ndiff(old, new) if x.startswith("+ ") and len(bare(x[2:])) > 3]
newest, text, seen, changed, hit, waiting, gone = {}, {}, collections.Counter(), set(), set(), {}, collections.defaultdict(collections.Counter)
c = collections.Counter()
for d in rows(run + "/commander/.git/swarmd/trace.jsonl"):
    f, new, why = d["file"], d["body"] if isinstance(d["body"], str) else "", d["why"]
    if re.search(r"\.tmp|/sed[A-Za-z0-9]{6}$|^\.", f): continue
    if why == "saved":
        c["saves"] += 1; seen[int(d["stamp"][1])] += 1; changed.add(f)
        old = d["base"] in text and f in newest and d["base"] != newest[f]
        if old:
            now, have = text[newest[f]].split("\n"), bare(new)
            others = [x for x in added(text[d["base"]].split("\n"), now) if bare(x) not in have]
            if others: c["collisions"] += 1; hit.add(f); c["lines hit"] += len(others); waiting[f] = others
        if f in newest:  # was one of these lines written before, and lost since?
            before = text[newest[f]].split("\n") if not old else text[d["base"]].split("\n")
            for x in added(before, new.split("\n")):
                if gone[f][bare(x)] > 0: gone[f][bare(x)] -= 1; c["lines written again"] += 1
        if waiting.get(f) and info["setup"] in ("1-task-only", "2-worktrees", "3-shared"):  # nobody merges here
            for x in waiting.pop(f): gone[f][bare(x)] += 1; c["lines overwritten"] += 1
    elif why in ("merged", "both") and f in waiting:
        have = bare(new)
        for x in waiting.pop(f):
            if bare(x) in have: c["lines kept by merging"] += 1
            else: gone[f][bare(x)] += 1; c["lines overwritten"] += 1
    newest[f] = d["id"]; text[d["id"]] = new
for f, l in waiting.items():
    for x in l: gone[f][bare(x)] += 1; c["lines overwritten"] += 1
c["lines missing at the end"] = sum(n for f, l in gone.items() for x, n in l.items() if n > 0 and x not in bare(text[newest[f]]))
log = collections.Counter(l.split(" ")[1] for l in open(run + "/commander/.git/swarmd/log", errors="replace") if l.count(" ") > 1) if glob.glob(run + "/commander/.git/swarmd/log") else {}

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
    "machine": {"cpu seconds": round(top("cpu")), "cores on average": round(top("cpu") / s[-1]["t"], 2) if s else 0, "cores at most": round(max(busy, default=0), 1), "seconds waiting for a processor": round(top("stall")),
        "memory MB": round(top("mem") / 1e6), "disk added MB": round((top("disk") - s[0]["disk"]) / 1e6, 1) if s else 0, "programs at most": top("tasks"),
        "swarmd cpu seconds": round(max((x["swarmd"]["cpu"] for x in s), default=0), 2), "swarmd memory MB": round(max((x["swarmd"]["mem"] for x in s), default=0) / 1e6)}}))
