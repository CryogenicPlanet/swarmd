#!/usr/bin/env python3
"""stuck.py <image file> [swarmd] [case]: a writer is stuck on the disk in the middle of a save.
Makes a small ext4 file system in the image, as test/disk.sh does, and suspends its dm device
for 33 s while writer X is blocked in fsync (state D).
Cases (all run by default):
  plain        - X writes "first half\\n", pauses in fsync; C opens+closes at 16 s (waits ~10 s),
                 E opens+closes right after (must wait >3 s OR open a new displaced inode),
                 then X writes "second half\\n" and closes; whole text survives.
  saves-inplace- X edits lines 2 and 37, writes first half and pauses in fsync; C and E each
                 read, add a line, and save in place; X finishes second half. All four edits
                 must appear once each, with no conflict markers and nothing unmerged in conflict-*.
  saves-rename - Same as saves-inplace, with C and E saving via temp file + rename.
  same-inode   - X writes non-UTF-8 bytes so take_before_admit cannot replace the live file with
                 a snapshot; E opens the SAME inode as X and MUST wait >3 s (proves 2df03cc).
Needs sudo. Always undone at the end."""
import glob, os, subprocess, sys, time

img = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
want = sys.argv[3] if len(sys.argv) > 3 else None
d, name, loop = img + ".mnt", f"swarmd-stuck-{os.getpid()}", ""

def sh(c, check=True):
    return subprocess.run(c, shell=True, check=check, capture_output=True, text=True).stdout.strip()

ASK = """
import os, sys, time
t = time.time()
fd = os.open(sys.argv[1], os.O_WRONLY)
dt = time.time() - t
ino = os.fstat(fd).st_ino
os.close(fd)
print(f"{dt} {ino}", flush=True)
"""

SAVE_PLAIN = """
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_TRUNC)
ino = os.fstat(fd).st_ino
os.write(fd, b"first half\\n")
print(f"half {ino}", flush=True)
input()
os.fsync(fd)
os.write(fd, b"second half\\n")
os.close(fd)
print("saved", flush=True)
"""

SAVE_BINARY = """
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_TRUNC)
ino = os.fstat(fd).st_ino
os.write(fd, b"\\xff\\xfe\\x00half\\n")
print(f"half {ino}", flush=True)
input()
os.fsync(fd)
os.ftruncate(fd, 0)
os.lseek(fd, 0, os.SEEK_SET)
os.write(fd, b"first half\\nsecond half\\n")
os.close(fd)
print("saved", flush=True)
"""

SAVE_REAL_X = """
import os, sys
p = sys.argv[1]
lines = open(p).readlines()
first = lines[:3] + ["X_FIRST\\n"] + lines[3:20]
second = lines[20:38] + ["X_SECOND\\n"] + lines[38:]
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
ino = os.fstat(fd).st_ino
os.write(fd, "".join(first).encode())
print(f"half {ino}", flush=True)
input()
os.fsync(fd)
os.write(fd, "".join(second).encode())
os.close(fd)
print("saved", flush=True)
"""

EDIT_PEER = """
import os, sys, time
p, anchor, tag, mode = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
t = time.time()
fd = os.open(p, os.O_RDONLY)
dt = time.time() - t
ino = os.fstat(fd).st_ino
body = os.read(fd, 1 << 20).decode()
os.close(fd)
print(f"opened {dt} {ino}", flush=True)
assert anchor in body, f"missing anchor {anchor!r} in {body[:120]!r}"
new = body.replace(anchor, anchor + tag + "\\n", 1)
if mode == "inplace":
    wfd = os.open(p, os.O_WRONLY | os.O_TRUNC)
    os.write(wfd, new.encode())
    os.close(wfd)
else:
    tmp = f"{p}.tmp.{os.getpid()}"
    wfd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
    os.write(wfd, new.encode())
    os.close(wfd)
    os.replace(tmp, p)
print("done", flush=True)
"""

def proc_state(pid):
    return open(f"/proc/{pid}/stat").read().rsplit(") ", 1)[1][0]

def start_daemon(proj, log_path):
    os.makedirs(proj + "/.git", exist_ok=True)
    log = open(log_path, "w+")
    w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", b, "watch", proj], stdout=log, stderr=log)
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        sys.exit("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.5)
    return w, log

def stop_daemon(proj, w, log):
    if w:
        sh(f"sudo pkill -f '^[^ ]*swarmd watch {proj}$'", False)
        w.wait(timeout=10)
    if log:
        log.close()

def base_text():
    return "".join(f"line {i}\n" for i in range(40))

def wait_for_x_in_d(x):
    line = x.stdout.readline().strip()
    assert line.startswith("half "), f"unexpected X output: {line!r}"
    x_ino = int(line.split()[1])
    os.sync()
    sh(f"sudo dmsetup suspend --noflush --nolockfs {name}")
    t0 = time.time()
    x.stdin.write("\n")
    x.stdin.flush()
    time.sleep(1)
    state = proc_state(x.pid)
    if state != "D":
        sh(f"sudo dmsetup resume {name}", False)
        sys.exit(f"NOT RUN, the writer is in state {state}, not stuck on the disk")
    return x_ino, t0

def run_plain(proj, log_path):
    os.makedirs(proj + "/.git", exist_ok=True)
    p = proj + "/stuck.txt"
    open(p, "w").write(base_text())
    os.sync()
    w, log = start_daemon(proj, log_path)
    try:
        ask = lambda: subprocess.Popen([sys.executable, "-c", ASK, p], stdout=subprocess.PIPE, text=True)
        x = subprocess.Popen([sys.executable, "-c", SAVE_PLAIN, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        x_ino, t0 = wait_for_x_in_d(x)
        time.sleep(max(0, t0 + 16 - time.time()))
        c, c_ino = map(float, ask().stdout.readline().split())
        still = proc_state(x.pid)
        ep = ask()
        time.sleep(max(0, t0 + 33 - time.time()))
        sh(f"sudo dmsetup resume {name}")
        e, e_ino = map(float, ep.stdout.readline().split())
        e_ino = int(e_ino)
        x.stdout.readline(); x.wait(); time.sleep(1.5)
        now = open(p).read()
        one = 8 < c < 12
        two = still == "D" and (e > 3 or e_ino != x_ino)
        whole = now == "first half\nsecond half\n"
        why = f"waited {e:.1f} s on same inode {e_ino}" if e_ino == x_ino else f"opened displaced inode {e_ino} != {x_ino} (waited {e:.1f} s)"
        print("ok  " if one else "FAIL", f"plain 1: behind writer stuck 16 s, C waited {c:.1f} s (ino {int(c_ino)})", flush=True)
        print("ok  " if two else "FAIL", f"plain 2: E {why} (X in state {still})", flush=True)
        print("ok  " if whole else "FAIL", f"plain 3: stuck save whole: {now[:60]!r}", flush=True)
        return one and two and whole
    finally:
        sh(f"sudo dmsetup resume {name}", False)
        stop_daemon(proj, w, log)

def run_saves(proj, log_path, mode):
    os.makedirs(proj + "/.git", exist_ok=True)
    p = proj + f"/save_{mode}.txt"
    open(p, "w").write(base_text())
    os.sync()
    w, log = start_daemon(proj, log_path)
    try:
        x = subprocess.Popen([sys.executable, "-c", SAVE_REAL_X, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        x_ino, t0 = wait_for_x_in_d(x)
        time.sleep(max(0, t0 + 16 - time.time()))
        cp = subprocess.Popen([sys.executable, "-c", EDIT_PEER, p, "line 10\n", "C_EDIT", mode], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        cline = cp.stdout.readline().strip()
        assert cline.startswith("opened "), f"C failed before open: {cline!r} {cp.stderr.read()}"
        c, c_ino = float(cline.split()[1]), int(cline.split()[2])
        still = proc_state(x.pid)
        ep = subprocess.Popen([sys.executable, "-c", EDIT_PEER, p, "line 15\n", "E_EDIT", mode], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        time.sleep(max(0, t0 + 33 - time.time()))
        sh(f"sudo dmsetup resume {name}")
        eline = ep.stdout.readline().strip()
        assert eline.startswith("opened "), f"E failed before open: {eline!r} {ep.stderr.read()}"
        e, e_ino = float(eline.split()[1]), int(eline.split()[2])
        _, cerr = cp.communicate(timeout=30)
        assert cp.returncode == 0, f"C failed: {cerr}"
        _, eerr = ep.communicate(timeout=30)
        assert ep.returncode == 0, f"E failed: {eerr}"
        x.stdout.readline(); x.wait(timeout=30); time.sleep(1.5)
        now = open(p).read()
        now_lines = set(now.splitlines())
        counts = {k: now.count(k + "\n") for k in ("X_FIRST", "X_SECOND", "C_EDIT", "E_EDIT")}
        markers = "<<<<<<<" in now
        stray = []
        for cf in sorted(glob.glob(proj + "/.git/swarmd/conflict-*")):
            for ln in open(cf).read().splitlines():
                if ln not in now_lines:
                    stray.append((os.path.basename(cf), ln))
        one = 8 < c < 12
        two = still == "D" and (e > 3 or e_ino != x_ino)
        all_in = all(v == 1 for v in counts.values()) and not markers and not stray
        why = f"waited {e:.1f} s on same inode {e_ino}" if e_ino == x_ino else f"opened displaced inode {e_ino} != {x_ino} (waited {e:.1f} s)"
        print("ok  " if one else "FAIL", f"saves-{mode} 1: C waited {c:.1f} s", flush=True)
        print("ok  " if two else "FAIL", f"saves-{mode} 2: E {why} (X in state {still})", flush=True)
        print("ok  " if all_in else "FAIL", f"saves-{mode} 3: counts={counts} markers={markers} stray_conflict={stray[:3]}", flush=True)
        return one and two and all_in
    finally:
        sh(f"sudo dmsetup resume {name}", False)
        stop_daemon(proj, w, log)

def run_same_inode(proj, log_path):
    os.makedirs(proj + "/.git", exist_ok=True)
    p = proj + "/same_inode.txt"
    open(p, "w").write(base_text())
    os.sync()
    w, log = start_daemon(proj, log_path)
    try:
        ask = lambda: subprocess.Popen([sys.executable, "-c", ASK, p], stdout=subprocess.PIPE, text=True)
        x = subprocess.Popen([sys.executable, "-c", SAVE_BINARY, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        x_ino, t0 = wait_for_x_in_d(x)
        time.sleep(max(0, t0 + 16 - time.time()))
        c, c_ino = map(float, ask().stdout.readline().split())
        still = proc_state(x.pid)
        ep = ask()
        time.sleep(max(0, t0 + 33 - time.time()))
        sh(f"sudo dmsetup resume {name}")
        e, e_ino = map(float, ep.stdout.readline().split())
        e_ino = int(e_ino)
        x.stdout.readline(); x.wait(); time.sleep(1.5)
        now = open(p).read()
        one = 8 < c < 12
        two = still == "D" and e_ino == x_ino and e > 3
        whole = now == "first half\nsecond half\n"
        print("ok  " if one else "FAIL", f"same-inode 1: C waited {c:.1f} s (ino {int(c_ino)})", flush=True)
        print("ok  " if two else "FAIL", f"same-inode 2: E waited {e:.1f} s on inode {e_ino} (X ino {x_ino}, state {still})", flush=True)
        print("ok  " if whole else "FAIL", f"same-inode 3: stuck save whole: {now[:60]!r}", flush=True)
        return one and two and whole
    finally:
        sh(f"sudo dmsetup resume {name}", False)
        stop_daemon(proj, w, log)

ok = False
try:
    sh(f"truncate -s 1G {img} && mkfs.ext4 -q {img} && mkdir -p {d}")
    loop = sh(f"sudo losetup -f --show {img}")
    sh(f"sudo dmsetup create {name} --table '0 {sh(f'sudo blockdev --getsz {loop}')} linear {loop} 0'")
    sh(f"sudo mount -o commit=1 /dev/mapper/{name} {d} && sudo chown {os.getuid()} {d}")
    cases = [
        ("plain", lambda: run_plain(d + "/p_plain", img + ".plain.log")),
        ("saves-inplace", lambda: run_saves(d + "/p_in", img + ".in.log", "inplace")),
        ("saves-rename", lambda: run_saves(d + "/p_mv", img + ".mv.log", "rename")),
        ("same-inode", lambda: run_same_inode(d + "/p_same", img + ".same.log")),
    ]
    ok = True
    for cname, fn in cases:
        if want and want != cname:
            continue
        if not fn():
            ok = False
finally:
    sh(f"sudo dmsetup resume {name}", False)
    sh(f"sudo umount {d}; rmdir {d}; sudo dmsetup remove {name}; sudo losetup -d {loop}; rm -f {img}", False)
sys.exit(not ok)
