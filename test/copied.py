"""copied.py <empty folder> [swarmd]: a program started while a file is open has a copy of it, and closes it
last. The close then carries that program's number, or comes much later. Needs sudo.
1: somebody read a file and closed it, then such a program ended. The next writer must not wait for the reader.
2: somebody saved in place, and such a program still has the file. The next writer must not wipe out that save."""
import os, subprocess, sys, time
d, b = os.path.abspath(sys.argv[1]), os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
os.makedirs(d + "/.git", exist_ok=True); bad = 0
base = "".join(f"line {i}\n" for i in range(40))
for n in ("a", "b"): open(f"{d}/{n}.txt", "w").write(base)
log = open(d + ".log", "w+")
w = subprocess.Popen(["sudo", "env", "SWARM_DEBUG=1", b, "watch", d], stdout=log, stderr=log)
for _ in range(200):
    if "swarmd: watching" in open(d + ".log").read(): break
    time.sleep(0.05)
else: sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
time.sleep(0.5)
def copy(seconds):  # a child with a copy of all our open files
    if not (c := os.fork()): time.sleep(seconds); os._exit(0)
    return c
try:
    f = os.open(d + "/a.txt", os.O_RDONLY); c = copy(0.2); os.read(f, 9999); os.close(f); os.waitpid(c, 0)
    t = time.time(); r = subprocess.run([sys.executable, "-c", f"import os,time; t=time.time(); os.open({d + '/a.txt'!r}, os.O_WRONLY); print(time.time()-t)"], capture_output=True, text=True)
    ms = float(r.stdout) * 1000; ok = ms < 200; bad += not ok
    print("ok  " if ok else "FAIL", f"1: the next writer waited {ms:.0f} ms")
    p = d + "/b.txt"
    o = subprocess.Popen([sys.executable, "-c", f"p={p!r}\nb=open(p).read(); print('read', flush=True); input()\nopen(p,'w').write(b.replace('line 35\\n','line 35\\nother\\n'))"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    o.stdout.readline()
    f = os.open(p, os.O_RDWR | os.O_TRUNC); c = copy(4); os.write(f, base.replace("line 3\n", "line 3\nmine\n").encode()); os.close(f)
    o.stdin.write("\n"); o.stdin.flush(); o.wait(); os.waitpid(c, 0); time.sleep(1.5)
    now = open(p).read(); ok = now.count("mine\n") == 1 == now.count("other\n"); bad += not ok
    print("ok  " if ok else "FAIL", f"2: mine {now.count('mine')} times, other {now.count('other')} times")
finally:
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"])
sys.exit(bad)
