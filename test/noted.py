#!/usr/bin/env python3
"""noted.py <empty folder> [swarmd]: whoever keeps a file open while another writes it is noted for
what that one leaves, also when the writer was let in at a close.
We read a file and keep it open, write it in place through a second open, and close that. Another
writer waited behind it and goes in at that close. Then we read its text through the open we kept,
and change the line it changed. Needs sudo."""
import os, subprocess, sys, time
d, b = os.path.abspath(sys.argv[1]), os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
os.makedirs(d + "/.git", exist_ok=True)
p = d + "/noted.txt"; base = "".join(f"line {i}\n" for i in range(40))
open(p, "w").write(base)
log = open(d + ".log", "w+")
w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", b, "watch", d], stdout=log, stderr=log)
for _ in range(200):
    if "swarmd: watching" in open(d + ".log").read(): break
    time.sleep(0.05)
else: sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
time.sleep(0.5)
OTHER = r"""
import os, sys
p = sys.argv[1]; text = open(p).read(); print("read", flush=True); input()
fd = os.open(p, os.O_WRONLY | os.O_TRUNC); os.write(fd, text.replace("line 20\n", "line 20 theirs\n").encode()); os.close(fd)
"""
try:
    other = subprocess.Popen([sys.executable, "-c", OTHER, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    other.stdout.readline()  # it has read the file, and closed it, before anybody writes
    kept = os.open(p, os.O_RDONLY); os.pread(kept, 99999, 0)
    time.sleep(0.8)  # longer than the daemon's patience: from now on we count as one who keeps it open
    again = os.open(p, os.O_WRONLY); os.write(again, base.encode())
    other.stdin.write("\n"); other.stdin.flush()  # its open waits: we are part-way through writing
    time.sleep(0.25); os.close(again)  # before it runs out of patience, so it goes in at this close
    other.wait(); time.sleep(1)
    text = os.pread(kept, 99999, 0).decode()
    fd = os.open(p, os.O_WRONLY | os.O_TRUNC); os.write(fd, text.replace("line 20 theirs\n", "line 20 theirs and ours\n").encode()); os.close(fd)
    time.sleep(1.5)
    now, said = open(p).read(), open(d + ".log").read()
    how = "at a close" if f"late {other.pid} " not in said else "late"
    noted = f"mixed {os.getpid()} " in said
    clean = now.count("line 20 theirs and ours\n") == 1 and now.count("line 20") == 1 and "<<<<<<<" not in now
    ok = noted and clean
    print("ok  " if ok else "FAIL", f"the other writer went in {how}; we were {'noted' if noted else 'NOT noted'} for what it left; line 20 is now {[l for l in now.split(chr(10)) if l.startswith('line 20') or l.startswith('<') or l.startswith('>') or l.startswith('=')]}")
finally:
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"])
sys.exit(not ok)
