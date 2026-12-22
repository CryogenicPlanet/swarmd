#!/usr/bin/env python3
"""Two agents read one line of code. One changes its end and the other its beginning, each through a temp file.
Both changes must be there, in the right place. A merge that puts words in the wrong order can be broken code.
Usage: sudo python3 test/order.py <scratch dir> [swarmd] [files]"""
import os, subprocess as sp, sys, time
d = os.path.abspath(sys.argv[1]); B = os.path.abspath(sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "../target/release/swarmd"))
N = int(sys.argv[3]) if len(sys.argv) > 3 else 20
agent = """import os, sys
p, a, b = sys.argv[1:]; t = open(p).read(); print("read", flush=True); input()
open(p + ".tmp", "w").write(t.replace(a, b)); os.rename(p + ".tmp", p)"""
def start(p, a, b):
    x = sp.Popen([sys.executable, "-c", agent, p, a, b], stdin=sp.PIPE, stdout=sp.PIPE, text=True); x.stdout.readline(); return x
sp.run(["rm", "-rf", d]); os.makedirs(d); sp.run(["git", "init", "-q", d])
log = open(d + ".log", "w"); w = sp.Popen([B, "watch", d], stdout=log, stderr=log)
for _ in range(200):
    if "swarmd: watching" in open(d + ".log").read(): break
    time.sleep(0.05)
else: sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
right = conflict = 0; other = []
try:
    for i in range(N):
        p = f"{d}/m{i}.js"; open(p, "w").write("call(a, b, c);\nlast(1);\n"); time.sleep(0.2)
        for x in [start(p, "b, c", "b, d"), start(p, "(a,", "(a + x.y,")]:
            x.stdin.write("\n"); x.stdin.flush(); x.wait(); time.sleep(0.15)
        s = open(p).read()
        if s == "call(a + x.y, b, d);\nlast(1);\n": right += 1
        elif "<<<<" in s: conflict += 1
        else: other.append(s.splitlines()[0])
finally:
    w.terminate(); w.wait()
print("FAIL" if right < N else "ok  ", f"{N} files: right {right}, conflict {conflict}, wrong without a conflict {len(other)}", other[:1] or "")
sys.exit(right < N)
