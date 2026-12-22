#!/usr/bin/env python3
"""The disk stalls: whoever has emptied a file cannot refill it until the stall is
over, while more writers (8 per file) queue behind. stall.py <watched dir> <stall ms> <age s>
Age 0: the files were created only half a second before the saves."""
import os, sys, time
d, stall = sys.argv[1], int(sys.argv[2]) / 1000
files = [f"{d}/s{i}.txt" for i in range(4)]
if sys.argv[3] == "0": [os.path.exists(f) and os.unlink(f) for f in files]
for f in files: open(f, "w").write("".join(f"line {n}\n" for n in range(60)))
time.sleep(float(sys.argv[3]))
go = time.time() + .5; kids = []
for i, f in enumerate(files):
    for w in range(8):
        if (pid := os.fork()) == 0:
            L = open(f).read().split("\n"); L[w * 7 + 1] += f" EDIT-{i}-{w}-"
            time.sleep(max(0, go - time.time()) + (.002 * w if w else 0))
            fd = os.open(f, os.O_WRONLY | os.O_TRUNC)
            time.sleep(max(0, go + stall - time.time()))  # nobody's write gets through until then
            os.write(fd, "\n".join(L).encode()); os.close(fd); os._exit(0)
        kids.append(pid)
for k in kids: os.waitpid(k, 0)
took = time.time() - go; time.sleep(1)
all_ = "".join(open(f).read() for f in files)
lost = [f"{i}-{w}" for i in range(4) for w in range(8) if f"EDIT-{i}-{w}-" not in all_]
print(f"files {'new' if sys.argv[3] == '0' else 'known'}, stall {stall*1e3:.0f} ms: LOST {len(lost)} of 32, last writer done after {took*1e3:.0f} ms")
