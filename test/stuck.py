#!/usr/bin/env python3
"""stuck.py <image file> [swarmd]: a writer is stuck on the disk in the middle of a save, for half a minute.
Makes a small file system in the image, as test/disk.sh does, and holds back what goes to its disk.
X empties a file, writes half of it and waits for the disk (fsync), which stands still for 33 s.
1: C asks to write the file 16 s later. X has not had its chance to finish, so C waits: for as long
   as anybody waits (10 s), and no longer.
2: E asks right after C got in and left again. X is still stuck, so E waits for it too, until the
   disk moves again and X is done.
Needs sudo. Always undone at the end."""
import os, subprocess, sys, time
img, b = os.path.abspath(sys.argv[1]), os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
d, name, loop, w, ok = img + ".mnt", f"swarmd-stuck-{os.getpid()}", "", None, False
def sh(c, check=True): return subprocess.run(c, shell=True, check=check, capture_output=True, text=True).stdout.strip()
ASK = "import os, sys, time; t = time.time(); fd = os.open(sys.argv[1], os.O_WRONLY); print(time.time() - t, flush=True); os.close(fd)"
SAVE = """
import os, sys
fd = os.open(sys.argv[1], os.O_WRONLY | os.O_TRUNC); os.write(fd, b"first half\\n"); print("half", flush=True); input()
os.fsync(fd); os.write(fd, b"second half\\n"); os.close(fd); print("saved", flush=True)
"""
try:
    sh(f"truncate -s 1G {img} && mkfs.ext4 -q {img} && mkdir -p {d}")
    loop = sh(f"sudo losetup -f --show {img}")
    sh(f"sudo dmsetup create {name} --table '0 {sh(f'sudo blockdev --getsz {loop}')} linear {loop} 0'")
    sh(f"sudo mount -o commit=1 /dev/mapper/{name} {d} && sudo chown {os.getuid()} {d}")
    os.makedirs(d + "/p/.git"); p = d + "/p/stuck.txt"
    open(p, "w").write("".join(f"line {i}\n" for i in range(40))); os.sync()
    log = open(img + ".log", "w+")
    w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", b, "watch", d + "/p"], stdout=log, stderr=log)
    for _ in range(200):
        if "swarmd: watching" in open(img + ".log").read(): break
        time.sleep(0.05)
    else: sys.exit("NOT RUN, no daemon: " + open(img + ".log").read())
    time.sleep(0.5)
    ask = lambda: subprocess.Popen([sys.executable, "-c", ASK, p], stdout=subprocess.PIPE, text=True)
    x = subprocess.Popen([sys.executable, "-c", SAVE, p], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    x.stdout.readline(); os.sync()
    sh(f"sudo dmsetup suspend --noflush --nolockfs {name}"); t0 = time.time()
    x.stdin.write("\n"); x.stdin.flush(); time.sleep(1)
    state = open(f"/proc/{x.pid}/stat").read().rsplit(") ", 1)[1][0]
    if state != "D": sys.exit(f"NOT RUN, the writer is in state {state}, not stuck on the disk")
    time.sleep(max(0, t0 + 16 - time.time()))
    c = float(ask().stdout.readline())
    still = open(f"/proc/{x.pid}/stat").read().rsplit(") ", 1)[1][0]
    e = ask(); time.sleep(max(0, t0 + 33 - time.time()))
    sh(f"sudo dmsetup resume {name}"); e = float(e.stdout.readline()); x.stdout.readline(); x.wait(); time.sleep(1.5)
    now = open(p).read()
    one, two, whole = 8 < c < 12, still == "D" and e > 3, now == "first half\nsecond half\n"
    print("ok  " if one else "FAIL", f"1: behind a writer stuck on the disk for 16 s, the next one waited {c:.1f} s")
    print("ok  " if two else "FAIL", f"2: the one after that waited {e:.1f} s (the writer was in state {still})")
    print("ok  " if whole else "FAIL", f"3: the stuck save is there whole: {now[:60]!r}")
    ok = one and two and whole
finally:
    sh(f"sudo dmsetup resume {name}", False)
    if w: sh(f"sudo pkill -f '^[^ ]*swarmd watch {d}/p$'", False); time.sleep(0.5)
    sh(f"sudo umount {d}; rmdir {d}; sudo dmsetup remove {name}; sudo losetup -d {loop}; rm -f {img}", False)
sys.exit(not ok)
