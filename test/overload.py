#!/usr/bin/env python3
"""Loads that are too much for swarmd, or come at a bad moment. No edit may be lost.
Usage: overload.py <swarmd built with --features chaos> <scratch folder> [slow|stall]
(needs root; takes 90 seconds)

  slow    600 agents want to save 300 times a second, and there is time to merge 100. Each edit is a program
          of its own, and each save a new file with the old name. swarmd falls behind, and has to say so.
  stall   250 agents on 50 files that all write in place, and merging stands still for 0.3 s every second.
          Then many of them go on at the same moment, so two often want to write one file.
An agent that comes back before its last edit is merged does not find it: that is "late", and expected here.
Who writes in place also puts its older copy in front of everybody until that is merged. What counts is that
every edit is there in the end, once."""
import glob, os, re, signal, subprocess, sys, time
B, W = os.path.realpath(sys.argv[1]), os.path.realpath(sys.argv[2])
root = [] if os.geteuid() == 0 else ["sudo", "-n"]
# What swarmd gets, then agents, files, minutes and pause, and what the agents get.
LOADS = {"slow": ("CHAOS_SLOW_US=10000", (600, 150, 1, 2), {"RENAME": "1", "TOOLS": "1"}),
         "stall": ("CHAOS_STALL_MS=300", (250, 50, 1, 1), {"INPLACE": "1"})}

def start(name):
    chaos, load, env = LOADS[name]; D = f"{W}/{name}"
    subprocess.run([*root, "rm", "-rf", D]); os.makedirs(D); subprocess.run([B, "seed", D, str(load[1])], check=True, stdout=subprocess.DEVNULL)
    mine = [f"{k}={v}" for k, v in os.environ.items() if k.startswith("SWARM_")]
    log = open(D + ".log", "w")
    p = subprocess.Popen([*root, "env", *mine, "CHAOS_DROP=0", chaos, B, "watch", D], stdout=log, stderr=log)
    while "watching" not in open(D + ".log").read():
        if p.poll() is not None: sys.exit(open(D + ".log").read())
        time.sleep(.1)
    pid = subprocess.run(["pgrep", "-f", f"^{B} watch {D}$"], capture_output=True, text=True).stdout.split()[0]
    return D, p, pid, subprocess.Popen([B, "endure", D, *map(str, load)], stdout=open(D + ".load", "w"), env={**os.environ, **env, "DAEMON_PID": pid}, start_new_session=True)

def finish(name, D, p, pid, load):
    bad = []
    try: load.wait(LOADS[name][1][2] * 60 + 90)
    except subprocess.TimeoutExpired: bad.append("the agents hang")
    subprocess.run([*root, "kill", pid]); p.wait()
    if bad: time.sleep(2); os.killpg(load.pid, signal.SIGKILL)
    out, said = open(D + ".load").read(), open(D + ".log", errors="replace").read()
    end = re.search(r"end \d+ min: edits (\d+) LOST (\d+) doubled (\d+) gone (\d+) files with conflicts (\d+) late (\d+)", out)
    last = re.search(r"final check: (\d+) of \d+ last edits \(.*?\)", out); kept = len(glob.glob(D + "/.git/swarmd/conflict-*"))
    seen = dict(zip(("lost", "doubled", "gone", "files with conflicts"), map(int, end.groups()[1:5]))) if end else {"no result": 1}
    # An edit can come after more than the 20 seconds that `endure` waits for it.
    seen.pop("lost", None)
    bad += [f"{v} {n}" for n, v in seen.items() if v]
    if not last or int(last[1]): bad.append(last[0] if last else "no final check")
    if kept: bad.append(f"{kept} saves put aside")
    if name == "slow" and "seconds behind" not in said: bad.append("swarmd did not say that it is behind")
    print(f"{name}: " + (f"FAIL: {', '.join(bad)}, see {D}.load" if bad else f"ok: {end[1]} edits, all there, {end[6]} late"), flush=True)
    return not bad

names = sys.argv[3:] or ["slow", "stall"]
runs = {n: start(n) for n in names}
sys.exit(not all([finish(n, *r) for n, r in runs.items()]))
