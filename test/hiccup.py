#!/usr/bin/env python3
"""After a hiccup swarmd must return to normal by itself, with nothing lost.
Usage: hiccup.py <swarmd> <scratch folder> [agents] [files] [seconds between an agent's edits]
(needs root; takes 80 seconds; 20000 agents, 5000 files and 15 seconds unless told otherwise)

64 agents share a program, as in Claude Code: it opens a file on one thread and closes it on another, saves a new
file under the old name, and a formatter runs beside it. Twice swarmd stands still for 3 seconds, so that everybody
waits for it at once. That happens for real: a busy machine, a slow disk, a laptop that wakes up.

It once got stuck here for good. Each answer wakes everybody who waits, so with thousands waiting it took a second to
let them all go on, and by then they all waited for their next file. And it never forgot who had read a file if another
thread closed it, so after half an hour going through those made it stand still without any help.

It fails if, 10 seconds after it goes on, there are fewer than 6 saves for every 10 there were before, if there were
fewer than three quarters of that in the whole minute, if a save waits longer than a second, if swarmd remembers more than a few
files as open, or if an edit is gone. For 10 seconds after a hiccup swarmd rather keeps an agent's own changed line twice
than loses a peer's (known gap 7 in docs/DESIGN.md), so up to 1 doubled line in 1,000 is only printed.
The machine must be able to merge faster than the agents save, or there is nothing left to catch up with."""
import os, re, resource, signal, subprocess, sys, time
B, W = os.path.realpath(sys.argv[1]), os.path.realpath(sys.argv[2])
AGENTS, FILES, PAUSE = [*sys.argv[3:], *("20000", "5000", "15")[len(sys.argv) - 3:]]
root = [] if os.geteuid() == 0 else ["sudo", "-n"]
D = W + "/hiccup"; bad = []

def room():
    """How many threads we may still start, by the limits of the user and of every group we are in."""
    most = resource.getrlimit(resource.RLIMIT_NPROC)[1]; left = [most] if most != resource.RLIM_INFINITY else []
    d = "/sys/fs/cgroup" + open("/proc/self/cgroup").read().split("::")[-1].strip()
    while d != "/sys/fs/cgroup" and len(d) > 1:
        try: left.append(int(open(d + "/pids.max").read()) - int(open(d + "/pids.current").read()))
        except (OSError, ValueError): pass # "max" is no limit
        d = os.path.dirname(d)
    return min(left, default=1 << 30)

# Every agent is a thread. Leave a third of the room to others, who may not be able to start anything otherwise.
need = int(AGENTS) * 5 // 4
if need > room() * 2 // 3: print(f"NOT RUN: {need} threads are too many here, there is room for {room()}. Try fewer agents."); sys.exit(2)

def numbers():
    for _ in range(50):
        try:
            seen = dict(re.findall(r"(\w+)=(\d+)", open(D + "/.git/swarmd/metrics").read()))
            if "closed" in seen: return {k: int(v) for k, v in seen.items()}
        except OSError: pass
        time.sleep(.05) # it is being written
    sys.exit("swarmd writes no metrics")

def go_on():
    # sudo stops itself when what it runs is stopped, so it needs this as well.
    subprocess.run([*root, "kill", "-CONT", pid, str(p.pid)])

def saves(seconds):
    t, was = time.time(), numbers()["closed"]; time.sleep(seconds)
    return (numbers()["closed"] - was) / (time.time() - t)

subprocess.run([*root, "rm", "-rf", D]); os.makedirs(D); subprocess.run([B, "seed", D, FILES], check=True, stdout=subprocess.DEVNULL)
mine = [f"{k}={v}" for k, v in os.environ.items() if k.startswith("SWARM_")]
log = open(D + ".log", "w")
p = subprocess.Popen([*root, "env", *mine, "SWARM_PROFILE=1", B, "watch", D], stdout=log, stderr=log)
while "watching" not in open(D + ".log").read():
    if p.poll() is not None: sys.exit(open(D + ".log").read())
    time.sleep(.1)
pid = subprocess.run(["pgrep", "-f", f"^{B} watch {D}$"], capture_output=True, text=True).stdout.split()[0]
load = subprocess.Popen([B, "endure", D, AGENTS, FILES, "1", PAUSE], stdout=open(D + ".load", "w"), start_new_session=True,
    env={**os.environ, "EACH": "64", "STYLE": "claude", "FORMATTER": "1", "DAEMON_PID": pid})
try:
    time.sleep(8); before = saves(7)
    for n in 1, 2:
        subprocess.run([*root, "kill", "-STOP", pid]); time.sleep(3); go_on()
        time.sleep(10); after = saves(6); m = numbers()
        print(f"hiccup {n}: {before:.0f} saves/s before, {after:.0f} after, the last one waited {m['behind_now'] / 1000:.1f} ms", flush=True)
        if after < before * .6: bad.append(f"only {after:.0f} saves/s after hiccup {n}")
        if m["behind_now"] > 1e6: bad.append(f"{m['behind_now'] / 1e6:.0f} s behind after hiccup {n}")
    load.wait(150)
except subprocess.TimeoutExpired: bad.append("the agents hang")
finally:
    go_on(); time.sleep(6); m = numbers()
    subprocess.run([*root, "kill", pid]); p.wait()
    if load.poll() is None: time.sleep(2); os.killpg(load.pid, signal.SIGKILL)
out = open(D + ".load").read()
end = re.search(r"end \d+ min: edits (\d+) LOST (\d+) doubled (\d+) gone (\d+) files with conflicts (\S+) late (\d+), .*after (\d+) s", out)
last = re.search(r"final check: \d+ of (\d+) last edits \((\d+) missing, (\d+) doubled\)", out)
if end: bad += [f"{v} {n}" for n, v in (("lost", end[2]), ("gone", end[4])) if v != "0"]
else: bad.append("no result")
# Right after a hiccup there can be many saves at once and then few, so count them all too.
part = m["closed"] / before / 60
if part < .75: bad.append(f"only {part:.0%} of the saves it could have been")
if not last or int(last[2]): bad.append(last[0] if last else "no final check")
twice = int(end[3]) + int(last[3]) if end and last else 0
if last and twice * 1000 > int(last[1]): bad.append(f"{twice} doubled")
# Whoever was in there during a hiccup stays noted for some time: a few for every program, not one for every read.
left = m.get("open", 0) + m.get("kept", 0)
if left > 5000: bad.append(f"{left} files that it takes for open")
print(f"FAIL: {', '.join(bad)}, see {D}.load" if bad else f"ok: {end[1]} edits, all there, {twice} doubled, {part:.0%} of the saves without hiccups, {left} files taken for open")
sys.exit(bool(bad))
