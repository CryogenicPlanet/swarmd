#!/usr/bin/env python3
"""Reproducers for gate holes where a second in-place writer is admitted beside an active writer.

Usage: python3 test/stall_repro.py <scratch dir> [swarmd] [case]

Cases:
  sigstop-after-write  W1 writes EDIT1 and is SIGSTOPped before close; W2..W4 enter via at_rest
                       and truncate EDIT1 unless gate reads it first.
  sigstop-write-again  W1 writes EDIT1, is SIGSTOPped, W2..W4 write, then W1 writes again (both
                       a sound second write and an unsound NUL-hole write at stale offset).

Needs sudo. Always cleans up on exit.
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


cases = {
    "sigstop-after-write": run_sigstop_after_write,
    "sigstop-write-again": run_sigstop_write_again,
}
run = [want] if want else list(cases)
ok = all(cases[c]() for c in run)
sys.exit(0 if ok else 1)
