#!/usr/bin/env python3
"""held.py <empty folder> [swarmd] [seconds 25] [child]: a writer keeps a file open for long before it writes.
A, B and C read a file. A saves, B saves. C empties it (O_TRUNC), waits, writes what it made of the
text it read, and closes. All three edits must be there, once each. With `child`, C hands the open
file to a program it starts and closes its own at once, as a shell does for `program > file`: the
close then comes under that program's number. Needs sudo."""
import os, subprocess, sys, time
d, b = os.path.abspath(sys.argv[1]), os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
hold, child = float((sys.argv[3:] or [25])[0]), sys.argv[4:] == ["child"]
os.makedirs(d + "/.git", exist_ok=True)
p = d + "/held.txt"
open(p, "w").write("".join(f"line {i}\n" for i in range(40)))
log = open(d + ".log", "w+")
w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", b, "watch", d], stdout=log, stderr=log)
for _ in range(200):
    if "swarmd: watching" in open(d + ".log").read(): break
    time.sleep(0.05)
else: sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
time.sleep(0.5)
ONE = r"""
import os, subprocess, sys, time
p, n, hold, child = sys.argv[1], sys.argv[2], float(sys.argv[3]), sys.argv[4] == "True"
text = open(p).read(); print("read", flush=True); input()
text = text.replace(f"line {n}\n", f"line {n}\nedit {n}\n")
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
if child and hold:
    c = subprocess.Popen(["sh", "-c", 'sleep "$0"; cat', str(hold)], stdin=subprocess.PIPE, stdout=fd, text=True)
    os.close(fd); c.communicate(text)
else:
    time.sleep(hold); os.write(fd, text.encode()); os.close(fd)
print("saved", flush=True)
"""
try:
    who = [subprocess.Popen([sys.executable, "-c", ONE, p, str(n), str(h), str(child)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) for n, h in ((5, 0), (15, 0), (25, hold))]
    for x in who: x.stdout.readline()
    for x in who:
        x.stdin.write("\n"); x.stdin.flush(); x.stdout.readline(); x.wait(); time.sleep(1)
    time.sleep(1.5)
    now = open(p).read(); got = [now.count(f"edit {n}\n") for n in (5, 15, 25)]
    ok = got == [1, 1, 1] and "<<<<<<<" not in now
    print("ok  " if ok else "FAIL", f"held open for {hold:.0f} s{' by a program it started' * child}: edits of A, B, C there {got} times")
finally:
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"])
sys.exit(not ok)
