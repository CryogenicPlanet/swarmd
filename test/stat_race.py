#!/usr/bin/env python3
"""Regression test for the ev_stat -> has_writer() race.

Uses --features chaos with CHAOS_STAT_DELAY_MS=20 (CHAOS_DROP=0) to widen the
window between ev_stat and has_writer(&f) on an open while a writer W is inside:
  T0: Reader R's FAN_OPEN_PERM runs ev_stat -> S0 (while W holds f.txt open).
  T1: W writes W-edit in place (S1) and closes while gate sleeps 20 ms.
  T2: Gate wakes up, calls has_writer(&f) -> false, and admits R.
  T3: answer() must re-stat S1 (not reuse S0) so Core records R as reading S1.

When answer() reuses S0, R reads S1, appends R-edit, saves via rename, and Core
merges R against S0 instead of S1, producing a conflict and duplicating W-edit.

Usage: test/stat_race.py <chaos-swarmd-bin> <scratch-dir>
Needs sudo.
"""
import os, subprocess, sys, time

if len(sys.argv) < 3:
    sys.exit("usage: stat_race.py <chaos-swarmd-bin> <scratch-dir>")

bin_path = os.path.abspath(sys.argv[1])
work = os.path.abspath(sys.argv[2])
d = os.path.join(work, "proj")
log_path = os.path.join(work, "daemon.log")

subprocess.run(["sudo", "rm", "-rf", work], check=True)
os.makedirs(os.path.join(d, ".git"), exist_ok=True)
b = os.path.join(work, "swarmd")
subprocess.run(["cp", bin_path, b], check=True)

f = os.path.join(d, "f.txt")
open(f, "w").write("base 0\nbase 1\nbase 2\nbase 3\n")

log = open(log_path, "w+")
p = subprocess.Popen(
    [
        "sudo", "env",
        "SWARM_SHARDS=0", "SWARM_DEBUG=1",
        "CHAOS_DROP=0", "CHAOS_STAT_DELAY_MS=20",
        b, "watch", d,
    ],
    stdout=log, stderr=log,
)
for _ in range(200):
    if "swarmd: watching" in open(log_path).read():
        break
    time.sleep(0.05)
else:
    raise RuntimeError("daemon did not start: " + open(log_path).read())
time.sleep(0.2)

try:
    w_code = f"""
import os, time
fd = os.open({f!r}, os.O_RDWR)
open({work + '/w_ready'!r}, 'w').write('1')
while not os.path.exists({work + '/w_go'!r}):
    time.sleep(0.001)
time.sleep(0.005)
os.lseek(fd, 0, os.SEEK_SET)
body = b"base 0\\nW-edit\\nbase 2\\nbase 3\\n"
os.write(fd, body)
os.ftruncate(fd, len(body))
os.close(fd)
"""
    r_code = f"""
import os, time
with open({f!r}, 'r') as rf:
    txt = rf.read()
open({work + '/r_saw'!r}, 'w').write(txt)
time.sleep(0.1)
new_txt = txt.replace("W-edit\\n", "W-edit\\nR-edit\\n", 1)
tmp = {f + '.tmp'!r}
with open(tmp, 'w') as wf:
    wf.write(new_txt)
os.replace(tmp, {f!r})
"""
    pw = subprocess.Popen([sys.executable, "-c", w_code])
    while not os.path.exists(work + "/w_ready"):
        time.sleep(0.002)
    time.sleep(0.05)

    pr = subprocess.Popen([sys.executable, "-c", r_code])
    open(work + "/w_go", "w").write("1")

    pw.wait(timeout=5)
    pr.wait(timeout=5)
    time.sleep(0.3)
    final = open(f).read()
    r_saw = open(work + "/r_saw").read()
finally:
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    p.wait(timeout=5)
    log.close()

log_txt = open(log_path).read()
w_cnt = final.count("W-edit")
r_cnt = final.count("R-edit")
conflicts = log_txt.count("CONFLICT") + final.count("<<<<<<<")
print(
    f"stat-race r_saw_W={'W-edit' in r_saw} W_cnt={w_cnt} R_cnt={r_cnt} conflicts={conflicts}"
)
if "W-edit" not in r_saw:
    sys.exit("FAIL: reader did not observe W-edit (race window missed)")
if w_cnt != 1 or r_cnt != 1 or conflicts != 0:
    print(final)
    sys.exit(f"FAIL: stale base in answer() (W_cnt={w_cnt}, R_cnt={r_cnt}, conflicts={conflicts})")
print("PASS stat-race")
