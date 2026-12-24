#!/usr/bin/env python3
"""What happened in a run of ten sessions: count.py <run folder>. Prints JSON. From the sessions' own logs and swarmd's record of every save."""
import collections, glob, json, os, re, subprocess, sys
run, here = sys.argv[1], os.path.dirname(os.path.abspath(__file__))
info, score = json.load(open(run + "/run.json")), json.load(open(run + "/score.json"))
def rows(path):
    for l in open(path, errors="replace"):
        try: yield json.loads(l)
        except ValueError: pass
c, tokens, each = collections.Counter(), collections.Counter(), {}
PATTERNS = {"told the file changed since it was read": r"modified since read|has been modified|unexpectedly modified", "told the text to replace wasn't there": r"String to replace not found"}
for path in sorted(glob.glob(run + "/*.jsonl")):
    name = os.path.basename(path)[:-6]
    if name == "sessions": continue
    e = collections.Counter()
    for d in rows(path):
        m = d.get("message"); content = m.get("content") if isinstance(m, dict) else None
        for x in content if isinstance(content, list) else []:
            if not isinstance(x, dict): continue
            if x.get("type") == "tool_use":
                e["tool calls"] += 1; e["edits"] += x["name"] in ("Edit", "Write", "MultiEdit"); cmd = str(x["input"].get("command", "")); e["seconds asleep"] += sum(int(n) for n in re.findall(r"\bsleep (\d+)", cmd)); e["read the skill"] |= x["name"] == "Skill" or "swarmd/SKILL.md" in cmd + str(x["input"].get("file_path", ""))
                e["git undo commands"] += bool(re.search(r"\bgit (-C \S+ )?(checkout|restore|reset|stash)\b", cmd)); e["own copies or worktrees"] += bool(re.search(r"git worktree add|git clone", cmd))
            if x.get("type") == "tool_result" and x.get("is_error"):
                t = json.dumps(x.get("content")); e["tool errors"] += 1
                for k, p in PATTERNS.items(): e[k] += bool(re.search(p, t))
        if d.get("type") == "result":
            for u in d.get("modelUsage", {}).values(): tokens["out"] += u["outputTokens"]; tokens["in"] += u["inputTokens"] + u["cacheReadInputTokens"] + u["cacheCreationInputTokens"]
    each[name] = dict(e); c.update(e)
times = {d["name"]: round(d["end"] - info["t0"]) for d in rows(run + "/sessions.jsonl")}
saves = {}
if info["setup"] != "worktrees":  # the collisions, counted as in the other benchmark
    code = open(here + "/../count.py").read().replace("/js-interpreter/", "/marked/").replace('info["setup"] in ("1-free", "2-worktrees", "3-shared")', 'info["setup"] == "plain"')
    r = subprocess.run([sys.executable, "-c", code, run], capture_output=True, text=True)
    saves = json.loads(r.stdout)["collisions"] if r.returncode == 0 else {"error": r.stderr[-300:]}
alone = {os.path.basename(p)[:-11]: json.load(open(p))["features"][os.path.basename(p)[:-11]] == "ok" for p in glob.glob(run + "/*.alone.json")}
print(json.dumps({"setup": info["setup"], "features that work": score["works"], "work all switched on together": score.get("together"), "as before": f'{score.get("before")} of {score.get("of")}', "npm test": open(run + "/npmtest.result").read().strip(),
    "broken": {k: v for k, v in score["features"].items() if v != "ok"}, "minutes": round((info["sessions"] + info["merge"]) / 60, 1), "of those merging": round(info["merge"] / 60, 1), "worked before merging": sum(alone.values()) if alone else None,
    "ended after seconds": times, "sessions": dict(c), "tokens out": tokens["out"], "tokens in": tokens["in"], "saves": saves, "each": each}, indent=1))
