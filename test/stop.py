#!/usr/bin/env python3
"""stop.py <empty folder> [swarmd]: a clean stop loses nothing, and `swarmd alert` says how swarmd ended.
40 programs read, think 5 to 50 ms, and save the same 6 files. Then swarmd gets SIGTERM, and from that
moment nobody starts anew. All they saved must be in the files. Needs sudo."""
import glob, os, shutil, subprocess, sys, time
top = os.path.abspath(sys.argv[1]); b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
W = r'''
import os, random, sys, time
d, me, halt, log = sys.argv[1:5]; r = random.Random(int(me)); n = 0; out = open(log, "a")
while not os.path.exists(halt):
    p = f"{d}/f{r.randrange(6)}.txt"; text = open(p).read(); time.sleep(r.uniform(.005, .05)); n += 1
    at = f"## {r.randrange(8)}\n"; new = text.replace(at, f"{at}w{me}-{n}\n", 1)
    if n % 2:
        with open(p, "w") as f: f.write(new)
    else:
        t = f"{p}.{me}.tmp"
        with open(t, "w") as f: f.write(new)
        os.rename(t, p)
    out.write(f"w{me}-{n}\n"); out.flush(); time.sleep(r.uniform(0, .05))
'''
OLD = "OLD" in os.environ  # a version without `alert`: only count what a stop loses
bad = 0
def check(name, ok, more=""):
    global bad
    bad += not ok; print("ok " if ok else "BAD", name, more, flush=True)
def sudo(*a): return subprocess.run(["sudo", *a], capture_output=True)
class Run:
    def __init__(self, name):
        self.d = f"{top}/{name}"; shutil.rmtree(self.d, ignore_errors=True); os.makedirs(self.d); subprocess.run(["git", "init", "-q", self.d])
        for i in range(6): open(f"{self.d}/f{i}.txt", "w").write("".join(f"## {k}\nend {k}\n\n" for k in range(8)))
        self.start()
    def start(self):
        self.log = open(f"{self.d}.log", "w"); self.p = subprocess.Popen(["sudo", b, "watch", self.d], stdout=self.log, stderr=self.log)
        for _ in range(200):
            if "swarmd: watching" in open(f"{self.d}.log").read(): return
            time.sleep(.05)
        sys.exit("NOT RUN: " + open(f"{self.d}.log").read())
    def signal(self, s): sudo("pkill", f"-{s}", "-f", f"^{b} watch {self.d}$")
    def alert(self):
        a = subprocess.Popen([b, "alert", self.d], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        check("alert waits while swarmd runs", "is on for" in a.stdout.readline() and a.poll() is None); return a
def swarm(r, secs):
    halt = f"{top}/halt"; [os.remove(x) for x in glob.glob(f"{top}/saved-*") + glob.glob(halt)]
    ps = [subprocess.Popen([sys.executable, "-c", W, r.d, str(i), halt, f"{top}/saved-{i}"]) for i in range(40)]
    time.sleep(secs); open(halt, "w").close(); return ps
def lost():
    want = [l.strip() for f in glob.glob(f"{top}/saved-*") for l in open(f)]
    have = [l.strip() for f in glob.glob(f"{r.d}/f*.txt") for l in open(f)]
    return len(want), [w for w in want if have.count(w) != 1]
for k in range(int(os.environ.get("ROUNDS", 5))):
    r = Run(f"clean{k}"); a = None if OLD else r.alert(); ps = swarm(r, 1.5); t = time.time(); r.signal("TERM"); r.p.wait(); took = time.time() - t
    [p.wait() for p in ps]; n, gone = lost(); said = a and a.communicate(timeout=20)[0]
    check("clean stop", not gone, f"{n} saves, {len(gone)} lost or doubled, stopped in {took:.2f} s {gone[:4]}")
    if OLD: continue
    check("alert after a clean stop", "swarmd was stopped. Saves" in said and "Everything saved before that is merged" in said and "swarmd on" in said, "" if "stopped" in said else said)
    check("it says so itself", "everything saved is merged" in open(f"{r.d}.log").read())
if OLD: sys.exit(bad > 0)
r = Run("slow"); f = open(f"{r.d}/f0.txt", "r+"); text = f.read(); open(f"{r.d}/f1.txt").read()
other = subprocess.run([sys.executable, "-c", "import sys; p=sys.argv[1]; t=open(p).read(); q=p+'.x'; open(q,'w').write(t.replace('end 7','end 7 other')); import os; os.rename(q,p)", f"{r.d}/f0.txt"])
time.sleep(.2); t = time.time(); r.signal("INT"); time.sleep(1); check("waits for a program in the middle of a save", r.p.poll() is None)
f.seek(0); f.write(text.replace("end 0", "end 0 mine")); f.truncate(); f.close(); r.p.wait(); took = time.time() - t; now = open(f"{r.d}/f0.txt").read()
check("and merges it", "other" in now, f"after {took:.2f} s; mine too: {'mine' in now}")
r = Run("stuck"); f = open(f"{r.d}/f0.txt", "r+"); time.sleep(.1); t = time.time(); r.signal("TERM"); r.p.wait(); took = time.time() - t; f.close()
check("not longer than 3 s, and says that it is not sure", 2.5 < took < 4.5 and "but not everything" in open(f"{r.d}.log").read(), f"{took:.2f} s")
r = Run("twice"); f = open(f"{r.d}/f0.txt", "r+"); time.sleep(.1); t = time.time(); r.signal("TERM"); time.sleep(.5); r.signal("TERM"); r.p.wait(); took = time.time() - t; f.close()
check("a second signal stops it at once", took < 1.2, f"{took:.2f} s")
import pty
r = Run("nohup"); r.signal("TERM"); r.p.wait(); r.log = open(f"{r.d}.log", "w")
r.p = subprocess.Popen(["sudo", "nohup", b, "watch", r.d], stdout=r.log, stderr=r.log); time.sleep(1.5); r.signal("HUP"); time.sleep(.7)
check("goes on after a hangup under nohup", r.p.poll() is None); r.signal("TERM"); r.p.wait()
check("and still stops cleanly", "everything saved is merged" in open(f"{r.d}.log").read())
d = Run("ctrl-c"); d.signal("TERM"); d.p.wait(); pid, tty = pty.fork()
if pid == 0: os.execvp("sudo", ["sudo", b, "watch", d.d])
said = ""
while "swarmd: watching" not in said: said += os.read(tty, 4096).decode()
f = open(f"{d.d}/f0.txt", "r+"); time.sleep(.1); os.write(tty, b"\x03"); time.sleep(.6); f.close()
try:
    while x := os.read(tty, 4096): said += x.decode()
except OSError: pass
os.waitpid(pid, 0); check("one Ctrl-C in a terminal stops it cleanly", "everything saved is merged" in said, said[-200:])
r = Run("killed"); a = r.alert(); ps = swarm(r, 1); r.signal("KILL"); r.p.wait(); [p.wait() for p in ps]; said = a.communicate(timeout=20)[0]
check("alert after a kill", "swarmd was killed. Saves" in said and "f0.txt" in said, said if "killed" not in said else "")
r = Run("back"); a = r.alert(); open(f"{r.d}/f2.txt", "a").write("x\n"); r.signal("KILL"); r.p.wait(); r.start(); said = a.communicate(timeout=20)[0]
check("alert when it is back", "swarmd was killed and started again" in said and "f2.txt" in said, said if "again" not in said else "")
two = subprocess.run(["sudo", b, "watch", r.d], capture_output=True, text=True, timeout=20)
check("a second one for the same folder refuses", two.returncode == 1 and "another swarmd" in two.stderr, two.stderr[:100])
open(f"{r.d}/f3.txt", "a").write("y\n"); time.sleep(2.5)
off = subprocess.run([b, "off", r.d], stdin=subprocess.DEVNULL, capture_output=True, text=True)
check("`off` warns while agents work", off.returncode != 0 and "saved in" in off.stderr, off.stderr.strip()[:200])
r.signal("TERM"); r.p.wait()
no = subprocess.run([b, "alert", r.d], capture_output=True, text=True); check("alert without swarmd", no.returncode == 1 and "is not on for" in no.stderr)
print("all good" if not bad else f"{bad} BAD"); sys.exit(bad > 0)
