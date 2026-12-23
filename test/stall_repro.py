#!/usr/bin/env python3
"""Reproducers for gate holes where a second in-place writer is admitted beside an active writer.

Usage: python3 test/stall_repro.py <scratch dir> [swarmd] [case]

Cases:
  sigstop-after-write  W1 writes EDIT1 and is SIGSTOPped before close; W2..W4 enter via at_rest
                       and truncate EDIT1 unless gate reads it first.
  sigstop-write-again  W1 writes EDIT1, is SIGSTOPped, W2..W4 write, then W1 writes again (both
                       a sound second write and an unsound NUL-hole write at stale offset).
  half-write-snapshot  W1 writes only lines 0..100 of a 200-line file (or stops mid-line) and
                       pauses; W2 writes line 20; line 180 (peer edit) must never be deleted.
  reader-holds-newer   A reader holding a newer version stays open after W1; W1 writes from an
                       older version and pauses; snapshot must not be blamed on the reader.
  non-utf8-before-admit W1 writes non-UTF-8 bytes and pauses; W2 truncates; raw copy must be
                       saved in .git/swarmd and logged as CONFLICT.
  rplus-reads-half     W1 stops half-way (both line-aligned and mid-line); W2 opens r+, reads
                       the half, adds a line, and writes back; the tail of the file must survive.
  longest-3waiters     W1 blocks in fsync (state D) on a suspended dm-linear device >10 s while
                       W2..W4 wait; at LONGEST all three must still enter one at a time.

Needs sudo (and dmsetup for longest-3waiters). Always cleans up mounts and dm devices on exit.
"""
import glob, os, signal, subprocess, sys, time

root = os.path.abspath(sys.argv[1])
bin_path = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
want = sys.argv[3] if len(sys.argv) > 3 else ""
os.makedirs(root, exist_ok=True)


def start_daemon(d, log_path):
    logf = open(log_path, "w+")
    w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", bin_path, "watch", d], stdout=logf, stderr=logf)
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        sys.exit("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.3)
    return w, logf


def stop_daemon(d, w):
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    try:
        w.wait(timeout=5)
    except subprocess.TimeoutExpired:
        subprocess.run(["sudo", "pkill", "-9", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
        w.wait(timeout=5)


def run_sigstop_after_write():
    d = os.path.join(root, f"repro-sigstop-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p = d + "/f.txt"
    base = "".join(f"line {i}\n" for i in range(40))
    open(p, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    w1_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 5\n", "line 5\nEDIT1\n").encode())
print("WROTE1", flush=True)
input()
os.close(fd)
print("CLOSED1", flush=True)
"""
    wn_code = r"""
import os, sys, time
p, ln, tag = sys.argv[1], sys.argv[2], sys.argv[3]
t = open(p).read()
print("READ", tag, flush=True)
input()
t0 = time.monotonic()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
dt = time.monotonic() - t0
os.write(fd, t.replace(f"line {ln}\n", f"line {ln}\n{tag}\n").encode())
os.close(fd)
print(f"DONE {tag} waited={dt:.3f}s", flush=True)
"""
    try:
        ws = [
            subprocess.Popen([sys.executable, "-c", wn_code, p, str(ln), tag], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            for ln, tag in [(15, "EDIT2"), (25, "EDIT3"), (35, "EDIT4")]
        ]
        for x in ws:
            x.stdout.readline()
        w1 = subprocess.Popen([sys.executable, "-c", w1_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        for x in ws:
            x.stdin.write("\n")
            x.stdin.flush()
        out = [x.stdout.readline().strip() for x in ws]
        for x in ws:
            x.wait()
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n")
        w1.stdin.flush()
        w1.stdout.readline()
        w1.wait()
        time.sleep(1.0)
        final = open(p).read()
        counts = [final.count(t + "\n") for t in ("EDIT1", "EDIT2", "EDIT3", "EDIT4")]
        ok = counts == [1, 1, 1, 1] and "<<<<" not in final
        print("ok  " if ok else "FAIL", f"sigstop-after-write: counts={counts} {out}")
        for l in open(d + ".log").read().splitlines():
            if l.startswith(("late ", "taken", "empty ")):
                print("  ", l)
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_sigstop_write_again():
    """After W1's write was taken and W2..W4 wrote, W1 writes again:
    - Subcase A (sound): W1 rewrites cleanly with EDIT1B -> merged cleanly into live file.
    - Subcase B (unsound): W1 writes at its stale offset into truncated/replaced inode ->
      live file stays intact (no NULs, no conflict markers) and W1's text is kept aside and logged.
    """
    d = os.path.join(root, f"repro-again-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p1 = d + "/sound.txt"
    p2 = d + "/unsound.txt"
    base = "".join(f"line {i}\n" for i in range(40))
    open(p1, "w").write(base)
    open(p2, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    w1_sound = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 5\n", "line 5\nEDIT1\n").encode())
print("WROTE1", flush=True)
input()
os.lseek(fd, 0, os.SEEK_SET)
os.ftruncate(fd, 0)
os.write(fd, t.replace("line 5\n", "line 5\nEDIT1\n").replace("line 10\n", "line 10\nEDIT1B\n").encode())
os.close(fd)
print("CLOSED1", flush=True)
"""
    w1_unsound = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 5\n", "line 5\nEDIT1\n").encode())
print("WROTE1", flush=True)
input()
# Write a truncated/garbled chunk with NULs (simulating a stale-offset partial write).
os.lseek(fd, 0, os.SEEK_SET)
os.ftruncate(fd, 0)
os.write(fd, b"\x00\x00GARBLED_TAIL_NO_NL")
os.close(fd)
print("CLOSED1", flush=True)
"""
    wn_code = r"""
import os, sys, time
p, ln, tag = sys.argv[1], sys.argv[2], sys.argv[3]
t = open(p).read()
print("READ", tag, flush=True)
input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace(f"line {ln}\n", f"line {ln}\n{tag}\n").encode())
os.close(fd)
print("DONE", tag, flush=True)
"""
    try:
        # Subcase A: sound second write
        w2 = subprocess.Popen([sys.executable, "-c", wn_code, p1, "25", "EDIT2"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w2.stdout.readline()
        w1 = subprocess.Popen([sys.executable, "-c", w1_sound, p1], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        w2.stdin.write("\n"); w2.stdin.flush()
        w2.stdout.readline(); w2.wait()
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n"); w1.stdin.flush()
        w1.stdout.readline(); w1.wait()
        time.sleep(0.8)
        f1 = open(p1).read()
        c1 = [f1.count(t + "\n") for t in ("EDIT1", "EDIT1B", "EDIT2")]
        ok_a = c1 == [1, 1, 1] and "<<<<" not in f1 and "\x00" not in f1

        # Subcase B: unsound second write
        w2b = subprocess.Popen([sys.executable, "-c", wn_code, p2, "25", "EDIT2"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w2b.stdout.readline()
        w1b = subprocess.Popen([sys.executable, "-c", w1_unsound, p2], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1b.stdout.readline()
        os.kill(w1b.pid, signal.SIGSTOP)
        w2b.stdin.write("\n"); w2b.stdin.flush()
        w2b.stdout.readline(); w2b.wait()
        os.kill(w1b.pid, signal.SIGCONT)
        w1b.stdin.write("\n"); w1b.stdin.flush()
        w1b.stdout.readline(); w1b.wait()
        time.sleep(0.8)
        f2 = open(p2).read()
        c2 = [f2.count(t + "\n") for t in ("EDIT1", "EDIT2")]
        log_txt = open(d + "/.git/swarmd/log").read() if os.path.exists(d + "/.git/swarmd/log") else ""
        conflicts = glob.glob(d + "/.git/swarmd/conflict-*")
        kept_garbled = any(b"GARBLED_TAIL_NO_NL" in open(c, "rb").read() for c in conflicts)
        ok_b = c2 == [1, 1] and "\x00" not in f2 and "<<<<" not in f2 and kept_garbled and "CONFLICT unsound.txt" in log_txt

        ok = ok_a and ok_b
        print("ok  " if ok else "FAIL", f"sigstop-write-again: sound={c1} ok_a={ok_a} | unsound={c2} kept={kept_garbled} ok_b={ok_b}")
        if not ok:
            print("  log:", log_txt.strip())
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_half_write_snapshot():
    """Point 1: W1 writes only half of a 200-line file (and in subcase B stops mid-line with no
    trailing newline), then pauses; W2 adds EDIT2 at line 20. Peer's line at 180 and lines 101..199
    must survive."""
    d = os.path.join(root, f"repro-half-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p1 = d + "/half.txt"
    p2 = d + "/midline.txt"
    base = "".join(f"line {i}\n" for i in range(200))
    open(p1, "w").write(base)
    open(p2, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    peer_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 180\n", "line 180\nPEER180\n").encode())
os.close(fd)
"""
    w1_half = r"""
import os, sys
p, cut_nl = sys.argv[1], sys.argv[2] == "1"
lines = open(p).readlines()
half = "".join(lines[:101]).replace("line 50\n", "line 50\nEDIT1\n")
if cut_nl:
    half += "PARTIAL_NO_NEWLINE"
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, half.encode())
print("HALF", flush=True)
input()
os.close(fd)
print("CLOSED1", flush=True)
"""
    w2_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
print("READ2", flush=True)
input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 20\n", "line 20\nEDIT2\n").encode())
os.close(fd)
print("DONE2", flush=True)
"""
    try:
        # Subcase A: W1 stops cleanly after line 100 (trailing newline)
        subprocess.run([sys.executable, "-c", peer_code, p1], check=True)
        time.sleep(0.2)
        w2 = subprocess.Popen([sys.executable, "-c", w2_code, p1], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w2.stdout.readline()
        w1 = subprocess.Popen([sys.executable, "-c", w1_half, p1, "0"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        w2.stdin.write("\n"); w2.stdin.flush()
        w2.stdout.readline(); w2.wait()
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n"); w1.stdin.flush()
        w1.stdout.readline(); w1.wait()
        time.sleep(0.8)
        f1 = open(p1).read()
        c1 = [f1.count(s) for s in ("EDIT1\n", "EDIT2\n", "PEER180\n", "line 180\n", "line 199\n")]
        log_txt = open(d + "/.git/swarmd/log").read() if os.path.exists(d + "/.git/swarmd/log") else ""
        conflicts = glob.glob(d + "/.git/swarmd/conflict-*")
        e1_aside = any("EDIT1\n" in open(c, errors="replace").read() for c in conflicts) and "CONFLICT half.txt" in log_txt
        ok_a = c1[1:] == [1, 1, 1, 1] and (c1[0] == 1 or e1_aside) and "<<<<" not in f1

        # Subcase B: W1 stops mid-line with no trailing newline -> keep aside, live file untouched
        subprocess.run([sys.executable, "-c", peer_code, p2], check=True)
        time.sleep(0.2)
        w2b = subprocess.Popen([sys.executable, "-c", w2_code, p2], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w2b.stdout.readline()
        w1b = subprocess.Popen([sys.executable, "-c", w1_half, p2, "1"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1b.stdout.readline()
        os.kill(w1b.pid, signal.SIGSTOP)
        w2b.stdin.write("\n"); w2b.stdin.flush()
        w2b.stdout.readline(); w2b.wait()
        os.kill(w1b.pid, signal.SIGCONT)
        w1b.stdin.write("\n"); w1b.stdin.flush()
        w1b.stdout.readline(); w1b.wait()
        time.sleep(0.8)
        f2 = open(p2).read()
        c2 = [f2.count(s) for s in ("EDIT2\n", "PEER180\n", "line 180\n", "line 199\n")]
        log_txt = open(d + "/.git/swarmd/log").read() if os.path.exists(d + "/.git/swarmd/log") else ""
        conflicts = glob.glob(d + "/.git/swarmd/conflict-*")
        kept_mid = any("PARTIAL_NO_NEWLINE" in open(c, errors="replace").read() for c in conflicts)
        ok_b = c2 == [1, 1, 1, 1] and "PARTIAL_NO_NEWLINE" not in f2 and "<<<<" not in f2 and kept_mid and "CONFLICT midline.txt" in log_txt

        ok = ok_a and ok_b
        print("ok  " if ok else "FAIL", f"half-write-snapshot: half={c1} ok_a={ok_a} | midline={c2} kept={kept_mid} ok_b={ok_b}")
        if not ok:
            print("  log:", log_txt.strip())
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_reader_holds_newer():
    """Point 2: Reader R with a newer read (PEER_LINE) stays open after W1 in inside[ino].
    W1 writes from an older read (without PEER_LINE) and pauses. Snapshot must be attributed
    to W1 (the writable holder), never to R, so PEER_LINE is not deleted."""
    d = os.path.join(root, f"repro-reader-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p = d + "/f.txt"
    base = "".join(f"line {i}\n" for i in range(40))
    open(p, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    peer_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 30\n", "line 30\nPEER_LINE\n").encode())
os.close(fd)
"""
    w1_code = r"""
import os, sys
p = sys.argv[1]
old = open(p).read()
print("READ_OLD", flush=True)
input()
fd = os.open(p, os.O_WRONLY)
print("OPENED_W", flush=True)
input()
os.ftruncate(fd, 0)
os.lseek(fd, 0, os.SEEK_SET)
os.write(fd, old.replace("line 5\n", "line 5\nEDIT1\n").encode())
print("WROTE1", flush=True)
input()
os.close(fd)
print("CLOSED1", flush=True)
"""
    reader_code = r"""
import os, sys
p = sys.argv[1]
assert "PEER_LINE\n" in open(p, "r").read()
f = open(p, "r")
txt = f.read()
assert "PEER_LINE\n" in txt
print("READ_NEW", flush=True)
input()
f.close()
print("CLOSED_R", flush=True)
"""
    w2_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
assert "PEER_LINE\n" in t
print("READ2", flush=True)
input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 15\n", "line 15\nEDIT2\n").encode())
os.close(fd)
print("DONE2", flush=True)
"""
    try:
        # 1. W1 reads old V0 (no PEER_LINE).
        w1 = subprocess.Popen([sys.executable, "-c", w1_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert "READ_OLD" in w1.stdout.readline()
        # 2. Peer saves V1 (with PEER_LINE) in-place (same inode).
        subprocess.run([sys.executable, "-c", peer_code, p], check=True)
        time.sleep(0.2)
        # 3. W2 reads V1.
        w2 = subprocess.Popen([sys.executable, "-c", w2_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert "READ2" in w2.stdout.readline()
        # 4. W1 opens for write (without truncating yet, stamp stays V1).
        w1.stdin.write("\n"); w1.stdin.flush()
        assert "OPENED_W" in w1.stdout.readline()
        # 5. Reader R opens V1 AFTER W1 and stays open (last in inside[ino], with newer read V1).
        r = subprocess.Popen([sys.executable, "-c", reader_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert "READ_NEW" in r.stdout.readline()
        # 6. W1 writes V0 + EDIT1 (no PEER_LINE) and is SIGSTOPped.
        w1.stdin.write("\n"); w1.stdin.flush()
        assert "WROTE1" in w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        # 7. W2 saves V1 + EDIT2.
        w2.stdin.write("\n"); w2.stdin.flush()
        assert "DONE2" in w2.stdout.readline()
        w2.wait()
        # 8. Resume W1 and close both.
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n"); w1.stdin.flush()
        w1.stdout.readline(); w1.wait()
        r.stdin.write("\n"); r.stdin.flush()
        r.stdout.readline(); r.wait()
        time.sleep(0.8)
        final = open(p).read()
        counts = [final.count(t + "\n") for t in ("EDIT1", "EDIT2", "PEER_LINE")]
        ok = counts == [1, 1, 1] and "<<<<" not in final
        print("ok  " if ok else "FAIL", f"reader-holds-newer: counts={counts}")
        if not ok:
            for l in open(d + ".log").read().splitlines():
                if l.startswith(("taken", "late ", "closed ")):
                    print("  ", l)
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_non_utf8_before_admit():
    """Point 3: W1 writes non-UTF-8 bytes and pauses; W2 truncates. Raw bytes must be saved in
    .git/swarmd/conflict-* and logged as CONFLICT, never dropped silently."""
    d = os.path.join(root, f"repro-bin-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p = d + "/bin.dat"
    open(p, "wb").write(b"\xff\xfeINITIAL\x80\x81")
    w, _ = start_daemon(d, d + ".log")

    w1_code = r"""
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_TRUNC)
os.write(fd, b"\xff\xfeBINARY_EDIT1\x80\x81")
print("WROTE1", flush=True)
input()
os.close(fd)
print("CLOSED1", flush=True)
"""
    w2_code = r"""
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_TRUNC)
os.write(fd, b"\xff\xfeBINARY_EDIT2\x80\x81")
os.close(fd)
print("DONE2", flush=True)
"""
    try:
        w1 = subprocess.Popen([sys.executable, "-c", w1_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert "WROTE1" in w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        w2 = subprocess.Popen([sys.executable, "-c", w2_code, p], stdout=subprocess.PIPE, text=True)
        assert "DONE2" in w2.stdout.readline()
        w2.wait()
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n"); w1.stdin.flush()
        w1.stdout.readline(); w1.wait()
        time.sleep(0.8)
        log_txt = open(d + "/.git/swarmd/log").read() if os.path.exists(d + "/.git/swarmd/log") else ""
        conflicts = glob.glob(d + "/.git/swarmd/conflict-*")
        kept_bin = any(open(c, "rb").read() == b"\xff\xfeBINARY_EDIT1\x80\x81" for c in conflicts)
        final = open(p, "rb").read()
        ok = final == b"\xff\xfeBINARY_EDIT2\x80\x81" and kept_bin and "CONFLICT bin.dat" in log_txt
        print("ok  " if ok else "FAIL", f"non-utf8-before-admit: kept={kept_bin} logged={'CONFLICT bin.dat' in log_txt}")
        if not ok:
            print("  log:", log_txt.strip())
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_rplus_reads_half():
    """Case 3: W1 stops half-way; W2 opens r+, reads the half text, adds EDIT2, writes back.
    Tests both a line-aligned half (completed) and a mid-line half (kept aside); in both cases
    the end of the file (PEER180, line 199) and EDIT2 must survive."""
    d = os.path.join(root, f"repro-rplus-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p1 = d + "/half.txt"
    p2 = d + "/midline.txt"
    base = "".join(f"line {i}\n" for i in range(200)).replace("line 180\n", "line 180\nPEER180\n")
    open(p1, "w").write(base)
    open(p2, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    w1_code = r"""
import os, sys
p, cut = sys.argv[1], sys.argv[2] == "1"
lines = open(p).readlines()
half = "".join(lines[:101]).replace("line 50\n", "line 50\nEDIT1\n")
if cut:
    half += "UNFINISHED_LINE"
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, half.encode())
print("HALF", flush=True)
input()
os.close(fd)
print("CLOSED1", flush=True)
"""
    w2_rplus = r"""
import os, sys
p = sys.argv[1]
fd = os.open(p, os.O_RDWR)
data = b""
while True:
    chunk = os.read(fd, 65536)
    if not chunk:
        break
    data += chunk
txt = data.decode()
assert "line 199\n" not in txt, "expected to read half text"
new_txt = txt.replace("line 20\n", "line 20\nEDIT2\n")
os.lseek(fd, 0, os.SEEK_SET)
os.ftruncate(fd, 0)
os.write(fd, new_txt.encode())
os.close(fd)
print("DONE2", flush=True)
"""
    try:
        res = []
        for path, cut in [(p1, "0"), (p2, "1")]:
            w1 = subprocess.Popen([sys.executable, "-c", w1_code, path, cut], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert "HALF" in w1.stdout.readline()
            os.kill(w1.pid, signal.SIGSTOP)
            w2 = subprocess.Popen([sys.executable, "-c", w2_rplus, path], stdout=subprocess.PIPE, text=True)
            assert "DONE2" in w2.stdout.readline()
            w2.wait()
            os.kill(w1.pid, signal.SIGCONT)
            w1.stdin.write("\n"); w1.stdin.flush()
            w1.stdout.readline(); w1.wait()
            time.sleep(0.8)
            final = open(path).read()
            c = [final.count(s) for s in ("EDIT2\n", "PEER180\n", "line 180\n", "line 199\n")]
            res.append((c, "<<<<" not in final))
        ok = all(c == [1, 1, 1, 1] and clean for c, clean in res)
        print("ok  " if ok else "FAIL", f"rplus-reads-half: aligned={res[0]} midline={res[1]}")
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


def run_longest_3waiters():
    img = os.path.join(root, f"repro-longest-{os.getpid()}.img")
    d = img + ".mnt"
    name = f"swarmd-repro-{os.getpid()}"
    loop = ""
    w = None

    def sh(c, check=True):
        return subprocess.run(c, shell=True, check=check, capture_output=True, text=True).stdout.strip()

    w1_code = r"""
import os, sys
p = sys.argv[1]
t = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, t.replace("line 5\n", "line 5\nEDIT1\n").encode())
print("HALF", flush=True)
input()
os.fsync(fd)
os.close(fd)
print("DONE1", flush=True)
"""
    wn_code = r"""
import os, sys, time
p, ln, tag = sys.argv[1], sys.argv[2], sys.argv[3]
t = open(p).read()
print("READ", tag, flush=True)
input()
t0 = time.monotonic()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
t1 = time.monotonic()
os.write(fd, t.replace(f"line {ln}\n", f"line {ln}\n{tag}\n").encode())
os.close(fd)
print(f"DONE {tag} open_t={t1:.3f} waited={t1 - t0:.3f}s", flush=True)
"""
    try:
        sh(f"truncate -s 256M {img} && mkfs.ext4 -q {img} && mkdir -p {d}")
        loop = sh(f"sudo losetup -f --show {img}")
        sz = sh(f"sudo blockdev --getsz {loop}")
        sh(f"sudo dmsetup create {name} --table '0 {sz} linear {loop} 0'")
        sh(f"sudo mount -o commit=1 /dev/mapper/{name} {d} && sudo chown {os.getuid()} {d}")
        os.makedirs(d + "/p/.git")
        p = d + "/p/f.txt"
        base = "".join(f"line {i}\n" for i in range(40))
        open(p, "w").write(base)
        os.sync()
        w, _ = start_daemon(d + "/p", img + ".log")
        ws = [
            subprocess.Popen([sys.executable, "-c", wn_code, p, str(ln), tag], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            for ln, tag in [(15, "EDIT2"), (25, "EDIT3"), (35, "EDIT4")]
        ]
        for x in ws:
            x.stdout.readline()
        w1 = subprocess.Popen([sys.executable, "-c", w1_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        w1.stdout.readline()
        os.sync()
        sh(f"sudo dmsetup suspend --noflush --nolockfs {name}")
        w1.stdin.write("\n")
        w1.stdin.flush()
        time.sleep(0.5)
        st = open(f"/proc/{w1.pid}/stat").read().rsplit(") ", 1)[1][0]
        for x in ws:
            x.stdin.write("\n")
            x.stdin.flush()
        time.sleep(11.5)
        sh(f"sudo dmsetup resume {name}")
        out = [x.stdout.readline().strip() for x in ws]
        for x in ws:
            x.wait()
        w1.stdout.readline()
        w1.wait()
        time.sleep(1.5)
        final = open(p).read()
        counts = [final.count(t + "\n") for t in ("EDIT1", "EDIT2", "EDIT3", "EDIT4")]
        ok = counts == [1, 1, 1, 1] and "<<<<" not in final
        print("ok  " if ok else "FAIL", f"longest-3waiters (w1_state={st}): counts={counts}")
        for o in out:
            print("  ", o)
        for l in open(img + ".log").read().splitlines():
            if l.startswith(("late ", "taken", "empty ")):
                print("  ", l)
        return ok
    finally:
        sh(f"sudo dmsetup resume {name}", False)
        if w:
            stop_daemon(d + "/p", w)
        sh(f"sudo umount {d}; rmdir {d}; sudo dmsetup remove {name}; sudo losetup -d {loop}; rm -f {img} {img}.log", False)


def run_noop_close_after_snapshot():
    """W1 truncates, writes a first half and stops; C opens O_WRONLY without writing and closes
    after being admitted (taking a pre-admit snapshot of W1's first half). C's no-op close has an
    unchanged stamp and must not emit a `mixed` read of W1's own snapshot back to W1; when W1
    resumes, writes the second half and closes, the live file must become W1's full text."""
    d = os.path.join(root, f"repro-noop-{os.getpid()}")
    os.makedirs(d + "/.git", exist_ok=True)
    p = d + "/f.txt"
    base = "".join(f"line {i}\n" for i in range(40))
    open(p, "w").write(base)
    w, _ = start_daemon(d, d + ".log")

    w1_code = r"""
import os, sys
p = sys.argv[1]
_ = open(p).read()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC)
os.write(fd, b"first half\n")
print("HALF", flush=True)
input()
os.write(fd, b"second half\n")
os.close(fd)
print("DONE1", flush=True)
"""
    c_code = r"""
import os, sys
p = sys.argv[1]
fd = os.open(p, os.O_WRONLY)
os.close(fd)
print("DONEC", flush=True)
"""
    try:
        w1 = subprocess.Popen([sys.executable, "-c", w1_code, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert "HALF" in w1.stdout.readline()
        os.kill(w1.pid, signal.SIGSTOP)
        c = subprocess.Popen([sys.executable, "-c", c_code, p], stdout=subprocess.PIPE, text=True)
        assert "DONEC" in c.stdout.readline()
        assert c.wait() == 0
        os.kill(w1.pid, signal.SIGCONT)
        w1.stdin.write("\n"); w1.stdin.flush()
        assert "DONE1" in w1.stdout.readline()
        assert w1.wait() == 0
        time.sleep(0.6)
        final = open(p).read()
        ok = final == "first half\nsecond half\n"
        print("ok  " if ok else "FAIL", f"noop-close-after-snapshot: final={final[:40]!r}")
        return ok
    finally:
        stop_daemon(d, w)
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"])


cases = {
    "sigstop-after-write": run_sigstop_after_write,
    "sigstop-write-again": run_sigstop_write_again,
    "half-write-snapshot": run_half_write_snapshot,
    "reader-holds-newer": run_reader_holds_newer,
    "non-utf8-before-admit": run_non_utf8_before_admit,
    "rplus-reads-half": run_rplus_reads_half,
    "noop-close-after-snapshot": run_noop_close_after_snapshot,
    "longest-3waiters": run_longest_3waiters,
}
run = [want] if want else list(cases)
ok = all(cases[c]() for c in run)
sys.exit(0 if ok else 1)
