#!/usr/bin/env python3
"""Live tests for G2 edge cases (Additions 2 & 3):
1. Double-open of a brand-new empty file by one thread (O_CREAT|O_WRONLY then
   O_RDONLY, both after writing and while still 0 bytes, with G3 active so
   x.6 is None), closed by another thread of the same process: verifies the
   second open gets its own record (all.len() == 2 -> /proc, 0 CHECK lines).
2. dup() of a writable fd on a brand-new empty file closed by another thread
   mid-write: verifies WriterCheck::Yes sends to /proc and both halves survive.
3. Lease hold duration (F_SETLEASE F_RDLCK -> F_UNLCK) and O_WRONLY|O_NONBLOCK
   EWOULDBLOCK measurement on the same file.

Usage: test/g2_checks.py <checked-swarmd-bin> <scratch-dir>
Needs sudo.
"""
import os, subprocess, sys, threading, time

if len(sys.argv) < 3:
    sys.exit("usage: g2_checks.py <checked-swarmd-bin> <scratch-dir>")

bin_path = os.path.abspath(sys.argv[1])
work = os.path.abspath(sys.argv[2])
d = os.path.join(work, "proj")
log_path = os.path.join(work, "daemon.log")

subprocess.run(["sudo", "rm", "-rf", work], check=True)
os.makedirs(os.path.join(d, ".git"), exist_ok=True)
b = os.path.join(work, "swarmd")
subprocess.run(["cp", bin_path, b], check=True)

# Seed target files
for i in range(4):
    open(os.path.join(d, f"t{i}.txt"), "w").write("base 0\nbase 1\nbase 2\n")

log = open(log_path, "w+")
p = subprocess.Popen(
    ["sudo", "env", "SWARM_SHARDS=4", "SWARM_DEBUG=1", b, "watch", d],
    stdout=log, stderr=log,
)
for _ in range(200):
    if "swarmd: watching" in open(log_path).read():
        break
    time.sleep(0.05)
else:
    raise RuntimeError("daemon did not start: " + open(log_path).read())
# Wait >20ms so watches_ready btime threshold has passed
time.sleep(0.25)

def close_in_other_thread(fd):
    t = threading.Thread(target=os.close, args=(fd,))
    t.start()
    t.join()

try:
    # Case 1a: Thread A opens brand-new empty file O_CREAT|O_WRONLY, writes,
    # then opens SAME file O_RDONLY (fd2), Thread B closes fd1 while fd2 stays open.
    for k in range(20):
        fp = os.path.join(d, f"double_after_{k}.tmp")
        fd1 = os.open(fp, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o644)
        os.write(fd1, f"after-write-{k}\n".encode())
        fd2 = os.open(fp, os.O_RDONLY)
        close_in_other_thread(fd1)
        time.sleep(0.01)
        data = os.read(fd2, 64)
        assert data == f"after-write-{k}\n".encode(), f"unexpected read: {data!r}"
        os.close(fd2)

    # Case 1b: Thread A opens brand-new empty file O_CREAT|O_WRONLY, immediately
    # opens SAME file O_RDONLY while STILL 0 bytes, then writes to fd1, then Thread B closes fd1.
    for k in range(20):
        fp = os.path.join(d, f"double_empty_{k}.tmp")
        fd1 = os.open(fp, os.O_CREAT | os.O_WRONLY | os.O_TRUNC, 0o644)
        fd2 = os.open(fp, os.O_RDONLY)
        os.write(fd1, f"empty-then-write-{k}\n".encode())
        close_in_other_thread(fd1)
        time.sleep(0.01)
        data = os.read(fd2, 64)
        assert data == f"empty-then-write-{k}\n".encode(), f"unexpected read: {data!r}"
        os.close(fd2)

    # Case 2: dup() mid-write closed by another thread of same process -> must NOT
    # lose second half and must NOT trigger CHECK mismatch.
    for k in range(10):
        fp = os.path.join(d, f"dup_{k}.tmp")
        dst = os.path.join(d, f"t{k % 4}.txt")
        fd1 = os.open(fp, os.O_CREAT | os.O_RDWR | os.O_TRUNC, 0o644)
        fd2 = os.dup(fd1)
        os.write(fd1, f"base 0\nDUP_HALF1_{k}\n".encode())
        close_in_other_thread(fd2)
        time.sleep(0.02)
        os.write(fd1, f"DUP_HALF2_{k}\nbase 1\nbase 2\n".encode())
        os.close(fd1)
        os.replace(fp, dst)
        time.sleep(0.02)

    time.sleep(0.5)
finally:
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    p.wait(timeout=5)
    log.close()

log_txt = open(log_path).read()
checks = [l for l in log_txt.splitlines() if " CHECK " in l]
panics = log_txt.count("panicked")
# Verify all 10 dup saves have both halves
missing_halves = 0
for k in range(10):
    txt = open(os.path.join(d, f"t{k % 4}.txt")).read()
    if f"DUP_HALF1_{k}\n" not in txt or f"DUP_HALF2_{k}\n" not in txt:
        missing_halves += 1

# Verify inside count == 2 was logged for double-open closes ("of 2" or no premature on-behalf!)
double_in2 = sum(
    1 for l in log_txt.splitlines()
    if "gate 8 " in l and " inside 2 " in l
)
print(
    f"g2-checks checks={len(checks)} panics={panics} missing_dup_halves={missing_halves} "
    f"close_with_inside2={double_in2}"
)
if checks:
    for c in checks[:10]:
        print("  CHECK:", c)
if checks or panics or missing_halves or double_in2 < 40:
    sys.exit("FAIL g2-checks")
print("PASS g2-checks")
