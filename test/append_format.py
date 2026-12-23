#!/usr/bin/env python3
"""Agents add blocks to one file with `cat >>`, while formatters read all of it, think, and write it
back, in place or as a new file. Every block must be there at the end, once.
usage: append_format.py <folder watched by swarmd> [agents] [seconds] [think ms]"""
import os, random, subprocess, sys, threading, time

d, n, secs, think = sys.argv[1], *(float(x) for x in (sys.argv[2:] + ["40", "25", "1000"][len(sys.argv) - 2:]))
n, f, done = int(n), os.path.join(d, "types.ts"), []
open(f, "w").write("// types\n")
time.sleep(1)
stop = time.time() + secs

def add(a):
    k = 0
    while time.time() < stop:
        name, k = f"T{a}x{k}", k + 1
        block = f"\n/** {name} */\nexport interface {name} {{\n  a:   number\n}}"
        subprocess.run(["bash", "-c", f"cat >> types.ts <<'EOF'\n{block}\nEOF"], cwd=d, check=True)
        done.append(name)
        time.sleep(random.uniform(.2, 1.5))

FORMAT = """import os, sys, time
p, think, new = sys.argv[1], float(sys.argv[2]), sys.argv[3] == 'new'
was = open(p).read()
time.sleep(think)
now = was.replace('a:   number', 'a: number')
if now != was:
    to = f'{p}.{os.getpid()}' if new else p
    open(to, 'w').write(now)
    if new: os.rename(to, p)
"""

def fmt(a):
    while time.time() < stop:
        wait = think / 1000 * random.uniform(.5, 1.5)
        subprocess.run([sys.executable, "-c", FORMAT, f, str(wait), "same" if a % 3 else "new"], check=True)
        time.sleep(random.uniform(.2, 1))

threads = [threading.Thread(target=add, args=(a,)) for a in range(n)] + [threading.Thread(target=fmt, args=(a,)) for a in range(n // 2)]
for t in threads: t.start()
for t in threads: t.join()
time.sleep(3)
text = open(f).read()
lost = [x for x in done if f"\n/** {x} */\nexport interface {x} {{\n" not in text]
twice = [x for x in done if text.count(f"interface {x} ") > 1]
marks = text.count("<<<<<<<")
print(f"agents={n} think={think:.0f}ms added={len(done)} LOST={len(lost)} duplicated={len(twice)} markers={marks}", *(lost + twice)[:5])
sys.exit(bool(lost or twice or marks or not done))
