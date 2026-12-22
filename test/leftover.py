#!/usr/bin/env python3
"""leftover.py <empty folder> [swarmd]: a displaced staging file whose text is nowhere in the tree
must survive daemon kill -9 and restart, moved into left-*/ and named in .git/swarmd/log as
LEFTOVER. Needs sudo."""
import glob, os, shutil, subprocess, sys, time

d = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
shutil.rmtree(d, ignore_errors=True)
os.makedirs(d + "/.git", exist_ok=True)
p = d + "/f.txt"
base = "".join(f"line {i}\n" for i in range(20))
open(p, "w").write(base)

def start_daemon(tag):
    lp = f"{d}.{tag}.log"
    lf = open(lp, "w+")
    proc = subprocess.Popen(["sudo", b, "watch", d], stdout=lf, stderr=lf)
    for _ in range(200):
        if "swarmd: watching" in open(lp).read():
            return proc
        time.sleep(0.05)
    sys.exit(f"NOT RUN ({tag}): " + open(lp).read())

def kill_daemon(sig="KILL"):
    subprocess.run(["sudo", "pkill", f"-{sig}", "-f", f"^[^ ]*swarmd watch {d}$"],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

w1 = w2 = None
ok = False
try:
    w1 = start_daemon("run1")
    time.sleep(0.2)
    # Two separate processes read the same base, then both write so the daemon merges and swaps
    # via RENAME_EXCHANGE, leaving a real displaced w<N> in .git/swarmd/. Meanwhile a third open
    # fd keeps the displaced inode so we can write a last-moment edit into it right after kill -9.
    A = r"""
import os, sys
p = sys.argv[1]; text = open(p).read(); print("read", flush=True); input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, text.replace("line 2\n", "line 2 from-A\n").encode())
os.close(fd)
"""
    B = r"""
import os, sys
p = sys.argv[1]; text = open(p).read(); print("read", flush=True); input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, text.replace("line 15\n", "line 15 from-B\n").encode())
os.close(fd)
"""
    pa = subprocess.Popen([sys.executable, "-c", A, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    pb = subprocess.Popen([sys.executable, "-c", B, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    assert pa.stdout.readline().strip() == "read"
    assert pb.stdout.readline().strip() == "read"
    # Writer A saves first (fast path, in-place on original inode).
    pa.stdin.write("\n"); pa.stdin.flush(); pa.wait()
    time.sleep(0.3)
    # Keep a writable fd on the current inode before B triggers RENAME_EXCHANGE.
    held_fd = os.open(p, os.O_RDWR)
    orig_ino = os.fstat(held_fd).st_ino
    # Writer B saves from old base -> daemon merges A+B and swaps via RENAME_EXCHANGE,
    # moving orig_ino to .git/swarmd/w<N>.
    pb.stdin.write("\n"); pb.stdin.flush(); pb.wait()
    displaced = None
    for _ in range(100):
        for cand in glob.glob(d + "/.git/swarmd/w*"):
            try:
                if os.stat(cand).st_ino == orig_ino:
                    displaced = cand
                    break
            except FileNotFoundError:
                pass
        if displaced:
            break
        time.sleep(0.05)
    assert displaced is not None, f"no displaced w<N> found for ino {orig_ino}"

    # Kill -9 the daemon before the last-moment save lands on the displaced inode.
    kill_daemon("KILL")
    w1.wait(timeout=5)
    marker = "ONLY-IN-DISPLACED-EDIT-7741"
    os.lseek(held_fd, 0, os.SEEK_END)
    os.write(held_fd, (marker + "\n").encode())
    os.close(held_fd)

    assert marker not in open(p).read(), "marker should not be in tree file"
    assert marker in open(displaced).read(), "marker should be in displaced w<N>"

    # Also simulate a crash right after write_staging into .git/swarmd/new/ with the exact
    # same w<N> filename to verify startup sweep preserves both without colliding.
    new_marker = "ONLY-IN-NEW-STAGING-8852"
    new_path = os.path.join(d, ".git/swarmd/new", os.path.basename(displaced))
    if os.path.isdir(os.path.join(d, ".git/swarmd/new")):
        open(new_path, "w").write(new_marker + "\n")
    else:
        new_marker = None

    # Restart daemon: startup sweep must preserve the unique displaced file and log LEFTOVER.
    w2 = start_daemon("run2")
    time.sleep(0.3)
    kill_daemon("TERM")
    w2.wait(timeout=5)

    found_paths = []
    found_new = []
    for root, _, files in os.walk(d + "/.git/swarmd"):
        for fn in files:
            fp = os.path.join(root, fn)
            if fn in ("log", "log.1", "trace.jsonl"):
                continue
            try:
                txt = open(fp, errors="ignore").read()
                if marker in txt:
                    found_paths.append(fp)
                if new_marker and new_marker in txt:
                    found_new.append(fp)
            except OSError:
                pass
    log_text = open(d + "/.git/swarmd/log").read()
    has_left_dir = any("/left-" in fp for fp in found_paths)
    has_new_left = (new_marker is None) or any("/left-" in fp for fp in found_new)
    has_log = "LEFTOVER" in log_text and "left-" in log_text
    ok = has_left_dir and has_new_left and has_log
    print("ok  " if ok else "FAIL",
          f"displaced={os.path.basename(displaced)} found={found_paths} found_new={found_new} log_has_LEFTOVER={has_log}")
    if not ok:
        print("log tail:\n" + "\n".join(log_text.splitlines()[-10:]))
finally:
    kill_daemon("KILL")
sys.exit(0 if ok else 1)
