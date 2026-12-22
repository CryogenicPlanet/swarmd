#!/usr/bin/env python3
"""Where the wall time of a run of ways.sh goes (Claude Code only).
Usage: timeline.py [-v] [--json] <runs/job-tool-way-id>...     one column per run; -v adds a line per agent
Reads out/*.jsonl, start, events.jsonl and progress.jsonl. Times are in seconds from the start.
"Agent seconds" add up what all subagents did, so they can be many times the wall time."""
import glob, json, os, re, sys
from datetime import datetime

CHECK = re.compile(r"\b(tsc|tsgo|typecheck|type-check|mypy|cargo check)\b")
TEST = re.compile(r"\b(mocha|jest|vitest|pytest|npm (run )?test|cargo test)\b")
FORMAT = re.compile(r"\b(prettier|npm run format|eslint|npm run lint)\b")
SLEEP = re.compile(r"\bsleep (\d+)")  # 5 s or more: shorter ones retry a lock
STALE = re.compile(r"modified since read|not been read yet|String to replace not found")
CHANGES = re.compile(r"sed -i|open\([^)]*['\"]w|writeFile|git mv|cat >+ *\S*src|perl -\S*i")

def when(d):
    s = d.get("timestamp") or d.get("written_at")
    return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() if s else None

def union(spans):
    total, end = 0, float("-inf")
    for a, z in sorted(spans):
        if z > end: total += z - max(a, end); end = z
    return total

def kind(name, given):
    if name != "Bash": return {"Read": "read", "Grep": "read", "Glob": "read", "Edit": "edit", "Write": "edit"}.get(name, "other")
    c = given.get("command", "")
    if any(int(n) >= 5 for n in SLEEP.findall(c)): return "wait"
    for k, r in (("check", CHECK), ("test", TEST), ("format", FORMAT)):
        if r.search(c): return k
    return "other"

class Agent:
    def __init__(s, name): s.name, s.start, s.end, s.calls, s.seen, s.written, s.stale, s.prompt = name, None, None, {}, [], 0, 0, ""
    def at(s, t):
        if t: s.seen.append(t)

def load(run):
    start = float(open(run + "/start").read()) if os.path.exists(run + "/start") else None
    agents, lead, first = {}, Agent("lead"), None
    for path in sorted(glob.glob(run + "/out/*.jsonl")):
        for line in open(path):
            try: d = json.loads(line)
            except ValueError: continue
            t, sub = when(d), d.get("subtype")
            first = first or t
            if d.get("type") == "system":
                if sub == "task_started" and d.get("task_type") == "local_agent":
                    a = agents.setdefault(d["tool_use_id"], Agent(d.get("description", "")))
                    a.name, a.start, a.prompt = d.get("description", ""), a.start or t, d.get("prompt", "")
                    agents[d["task_id"]] = a
                if sub in ("task_updated", "task_notification") and d.get("task_id") in agents:
                    if (d.get("patch") or d).get("status") in ("completed", "failed", "killed", "stopped"): agents[d["task_id"]].end = t
                continue
            who = d.get("parent_tool_use_id")
            a = agents.setdefault(who, Agent("?")) if who else lead
            if d.get("type") not in ("assistant", "user"): continue
            a.at(t)
            body = d["message"].get("content")
            if not isinstance(body, list): continue
            for c in body:
                if c.get("type") == "tool_use":
                    a.calls[c["id"]] = [kind(c["name"], c["input"]), t, None, c["name"], c["input"]]
                    a.written += len(json.dumps(c["input"]))
                if c.get("type") == "text" and d["type"] == "assistant": a.written += len(c["text"])
                if c.get("type") == "tool_result":
                    if c.get("tool_use_id") in a.calls: a.calls[c["tool_use_id"]][2] = t
                    r = c.get("content"); r = r if isinstance(r, str) else json.dumps(r)
                    if c.get("is_error") and STALE.search(r[:400]): a.stale += 1
    subs = list({id(a): a for a in agents.values() if a.seen}.values())
    for a in subs: a.start, a.end = a.start or a.seen[0], a.end or a.seen[-1]
    lead.start, lead.end = start or first, max(x.seen[-1] for x in [lead] + subs)  # the others can be last in a run that isn't over
    return lead, sorted(subs, key=lambda a: a.start)

def spans(a, *kinds): return [(c[1], c[2]) for c in a.calls.values() if c[2] and (not kinds or c[0] in kinds)]

def measure(run):
    lead, subs = load(run); t0 = lead.start; wall = lead.end - t0; r = {"wall": wall}
    ev = [json.loads(l) for l in open(run + "/events.jsonl")] if os.path.exists(run + "/events.jsonl") else []
    r["finished"] = "yes" if any(e["what"] == "end" for e in ev) else "still running"
    prog = []
    if os.path.exists(run + "/progress.jsonl"): prog = [json.loads(l) for l in open(run + "/progress.jsonl") if l.strip().startswith("{")]
    if prog:
        top = max(p["ts"] for p in prog)
        r["95% of files exist at"] = next(p["t"] for p in prog if p["ts"] >= .95 * top)
    r["subagents"] = len(subs)
    if not subs: r["agent seconds"] = 0; who = [lead]
    else:
        who = subs
        edges = sorted([(a.start, 1) for a in subs] + [(a.end, -1) for a in subs]); at, n = {}, 0
        for (t, d), (u, _) in zip(edges, edges[1:]): n += d; at[n] = at.get(n, 0) + u - t
        most = max(at); ends = sorted(a.end for a in subs); last = ends[-1]
        wide = sorted(a.start for a in subs)[max(0, (len(subs) + 1) // 2 - 1)]
        r["first subagent at"] = subs[0].start - t0
        r["half of them started at"] = wide - t0
        r["last subagent done at"] = last - t0
        r["lead alone afterwards"] = lead.end - last
        r["most at once"] = most
        r["average at once, whole run"] = sum(a.end - a.start for a in subs) / wall
        r["fewer than half at work"] = sum(s for n, s in at.items() if n < most / 2)
        r["only one at work"] = at.get(1, 0)
        long = [a.end - a.start for a in subs]; r["shortest / median / longest"] = "%d / %d / %d" % (min(long), sorted(long)[len(long) // 2], max(long))
        r["agent seconds"] = sum(long)
        # Had every agent skipped its waiting and done the rest just as fast. A guess, and the best case.
        slept = {id(a): union(spans(a, "wait")) for a in subs}
        r["last one done, without the waiting"] = max(a.end - slept[id(a)] for a in subs) - t0
    alive = sum(a.end - a.start for a in who) or 1; tools = sum(union(spans(a)) for a in who)
    r["  model"] = "%d%%" % (100 * (alive - tools) / alive)
    for k, label in (("wait", "asleep, waiting for others"), ("check", "type checks"), ("test", "tests"), ("format", "format, lint")):
        r["  " + label] = "%d%% (%d x %.0f s)" % (100 * sum(union(spans(a, k)) for a in who) / alive, sum(len(spans(a, k)) for a in who),
            sum(z - b for a in who for b, z in spans(a, k)) / max(1, sum(len(spans(a, k)) for a in who)))
    r["  other tools"] = "%d%%" % (100 * sum(union(spans(a, "read", "edit", "other")) for a in who) / alive)
    naps = [(a, c) for a in who for c in a.calls.values() if c[0] == "wait" and c[2]]
    r["longest sleep"] = max((c[2] - c[1] for _, c in naps), default=0.0)
    changes = lambda c: c[0] == "edit" or CHANGES.search(str(c[4].get("command", "")))
    r["slept, then changed nothing more"] = sum(c[2] - c[1] for a, c in naps if not changes(c) and not any(x[1] > c[1] and changes(x) for x in a.calls.values()))
    r["tool calls"] = sum(len(a.calls) for a in who)
    r["Edit or Write refused, file changed"] = sum(a.stale for a in subs) + lead.stale
    r["characters written by all"] = sum(a.written for a in subs) + lead.written
    return r, lead, subs, t0

def show(v): return ("%.0f" % v if v >= 20 else "%.1f" % v) if isinstance(v, float) else str(v)

if __name__ == "__main__":
    args = sys.argv[1:]; verbose = "-v" in args; runs = [a.rstrip("/") for a in args if not a.startswith("-")]
    if not runs: sys.exit(__doc__)
    got = [(run, *measure(run)) for run in runs]
    if "--json" in args: print(json.dumps([{"run": g[0], **g[1]} for g in got], indent=1)); sys.exit()
    rows = list(dict.fromkeys(k for g in got for k in g[1]))
    names = [os.path.basename(g[0]).replace("-claude", "") + ("*" if "old-prompt" in g[0] else "") for g in got]
    table = [["", *names]] + [[k, *(show(g[1].get(k, "-")) for g in got)] for k in rows]
    wide = [max(len(r[i]) for r in table) for i in range(len(table[0]))]
    for r in table: print("  ".join(c.ljust(w) if i == 0 else c.rjust(w) for i, (c, w) in enumerate(zip(r, wide))))
    if verbose:
        for run, _, lead, subs, t0 in got:
            print("\n" + run + "\n start   end  long model check  test  wait calls  chars  what")
            for a in [lead] + subs:
                p = lambda *k: union(spans(a, *k)); n = a.end - a.start
                print("%6d%6d%6d%6d%6d%6d%6d%6d%7d  %s" % (a.start - t0, a.end - t0, n, n - p(), p("check"), p("test"), p("wait"), len(a.calls), a.written, a.name[:60]))
