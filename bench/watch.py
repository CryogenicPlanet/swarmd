#!/usr/bin/env python3
"""Looks at a run while it goes, every 2 seconds: watch.py <run folder> <scope> <pid of swarmd>. Writes samples.jsonl.
cpu: processor seconds so far. stall: seconds in which something waited for a processor. mem: bytes the programs hold,
without the file cache. disk: bytes in the run's folder, without our own records. swarmd's own cost is counted apart.
Every 5 minutes it also keeps a copy of the project as it is then, in at/<minute>, to score later."""
import json, os, shutil, subprocess, sys, time
run, scope, pid = sys.argv[1:4]
show = lambda: subprocess.run(["systemctl", "--user", "show", "-p", "ControlGroup", "--value", scope], capture_output=True, text=True).stdout.strip()
def read(path):
    try: return open(path).read()
    except OSError: return ""
def field(text, name): return next((int(l.split()[1]) for l in text.splitlines() if l.startswith(name + " ")), 0)
def disk():
    n = subprocess.run(["du", "-sk", "--exclude=home", "--exclude=swarmd", "--exclude=git", "--exclude=at", "--exclude=*.jsonl", run], capture_output=True, text=True).stdout
    return int(n.split()[0]) * 1024 if n else 0
def swarmd():
    s, m = read(f"/proc/{pid}/stat").rsplit(") ", 1)[-1].split(), read(f"/proc/{pid}/status")
    peak = next((int(l.split()[1]) * 1024 for l in m.splitlines() if l.startswith("VmHWM")), 0)
    return {"cpu": (int(s[11]) + int(s[12])) / os.sysconf("SC_CLK_TCK") if len(s) > 12 else 0, "mem": peak}
out, group, n, last, t0 = open(run + "/samples.jsonl", "w", buffering=1), "", 0, disk(), time.time()
def keep(minute):
    skip = shutil.ignore_patterns(".git", ".claude", ".agents", "node_modules")
    try: shutil.copytree(run + "/js-interpreter", f"{run}/at/{minute}", ignore=skip, symlinks=True)
    except (OSError, shutil.Error): pass  # a file went away meanwhile
due = 5
while True:
    if time.time() - t0 >= due * 60: keep(due); due += 5
    group = group or show(); g = "/sys/fs/cgroup" + group if group else "/nowhere"
    if n % 5 == 0: last = disk()
    some = next((l for l in read(g + "/cpu.pressure").splitlines() if l.startswith("some")), "total=0")
    out.write(json.dumps({"t": round(time.time() - t0, 1), "cpu": field(read(g + "/cpu.stat"), "usage_usec") / 1e6, "stall": int(some.split("total=")[1]) / 1e6,
        "mem": field(read(g + "/memory.stat"), "anon"), "tasks": int(read(g + "/pids.current") or 0), "disk": last, "swarmd": swarmd()}) + "\n")
    n += 1; time.sleep(2)
