#!/usr/bin/env python3
"""again.py <run folder> <copy of the project> <swarmd>: do again what the agents of a recorded run did
to its files, at the same times and without a model, and print each time swarmd's memory grew by 5 MB
and which commands ran then. SPEED=3 goes three times as fast; UNTIL=60 starts nothing after 60 s."""
import json, os, subprocess, sys, threading, time, datetime
run, tree, b = sys.argv[1:4]; was = os.path.realpath(run) + "/tree"; lanes = {}; t0 = None
for l in open(run + "/out/0.jsonl"):
    try: d = json.loads(l)
    except ValueError: continue
    m = d.get("message"); c = m.get("content") if isinstance(m, dict) else None
    for x in c if isinstance(c, list) else []:
        if x.get("type") == "tool_use" and x["name"] in ("Bash", "Edit", "Write", "Read") and d.get("timestamp"):
            t = datetime.datetime.fromisoformat(d["timestamp"].replace("Z", "+00:00")).timestamp(); t0 = t0 or t
            lanes.setdefault(d.get("parent_tool_use_id"), []).append(((t - t0) / float(os.environ.get('SPEED', 1)), x["name"], json.loads(json.dumps(x["input"]).replace(was, tree))))
p = subprocess.Popen(["sudo", "-n", "env", "SWARM_MEM=1", b, "watch", tree], stdout=open(tree + ".log", "w"), stderr=subprocess.STDOUT); time.sleep(2)
pid = subprocess.check_output(["pgrep", "-f", f"^{b} watch {tree}$"], text=True).split()[-1]; go = time.time(); now = {}; stop = False
def lane(k, xs):
    for t, name, i in xs:
        if t > float(os.environ.get('UNTIL', 1e9)): break
        time.sleep(max(0, t - (time.time() - go))); now[k] = (name, (i.get("command") or i.get("file_path", ""))[-160:].replace("\n", ";"))
        try:
            if name == "Bash": subprocess.run(["bash", "-c", i["command"]], cwd=tree, capture_output=True, timeout=120, stdin=subprocess.DEVNULL)
            elif name == "Read": open(i["file_path"], "rb").read()
            else:
                s = i.get("content") or open(i["file_path"]).read().replace(i["old_string"], i["new_string"], 1)
                q = i["file_path"] + ".tmp.1.a"; open(q, "w").write(s); os.rename(q, i["file_path"])
        except Exception: pass
        now[k] = None
def watch():
    top = 0
    while not stop:
        s = open(f"/proc/{pid}/status").read(); r = int(s.split("VmRSS:")[1].split()[0]) // 1024
        if r > top + 4: top = r; print(f"{time.time() - go:6.1f} s  {r} MB  busy: " + " | ".join(f"{v[0]} {v[1]}" for v in list(now.values()) if v)[:1500], flush=True)
        time.sleep(.1)
w = threading.Thread(target=watch); w.start(); T = [threading.Thread(target=lane, args=x) for x in lanes.items()]; [t.start() for t in T]; [t.join() for t in T]; stop = True; w.join()
s = open(f"/proc/{pid}/status").read(); print("PEAK", int(s.split("VmHWM:")[1].split()[0]) // 1024, "MB, now", int(s.split("VmRSS:")[1].split()[0]) // 1024, "MB, tools", sum(map(len, lanes.values())), "lanes", len(lanes), flush=True)
subprocess.run(["sudo", "-n", "pkill", "-TERM", "-f", f"^{b} watch {tree}$"])
