#!/usr/bin/env python3
"""Live group-switch proof for G3 (skipping /proc/<tid>/syscall on empty new files).

Runs two workloads under continuous forced group switches (retiring groups alive):
1. Atomic rename saves (creating brand-new empty temp files before, during, and
   after group switches) across 16 threads x 40 edits = 640 tagged edits on 16 files.
2. Concurrent contended empty-file opens/creates on shared filenames across group
   switches (multiple threads opening the same 0-byte file as O_CREAT|O_RDWR,
   O_RDONLY, and O_WRONLY|O_TRUNC while retiring groups double-report opens).

Verifies switches >= 5, 0 lost edits, 0 duplicated edits, 0 conflicts, 0 panics,
0 unanswered, and no deadlocks/stalls. A close that was dropped and then rescued lost nothing:
it is only counted.

Usage: test/empty_switch.py <swarmd-bin> <scratch-dir>
Needs sudo.
"""
import os, subprocess, sys, threading, time

if len(sys.argv) < 3:
    sys.exit("usage: empty_switch.py <swarmd-bin> <scratch-dir>")

bin_path = os.path.abspath(sys.argv[1])
work = os.path.abspath(sys.argv[2])
d = os.path.join(work, "proj")
log_path = os.path.join(work, "daemon.log")

subprocess.run(["sudo", "rm", "-rf", work], check=True)
os.makedirs(os.path.join(d, ".git"), exist_ok=True)
b = os.path.join(work, "swarmd")
subprocess.run(["cp", bin_path, b], check=True)

# Build small C jammer to force continuous group switches (300 concurrent opens).
c_jam, b_jam = work + "/jam.c", work + "/jam"
open(c_jam, "w").write("""
#include <pthread.h>
#include <fcntl.h>
#include <unistd.h>
static const char *p;
static void *w(void *a) { int fd = open(p, O_RDONLY); if (fd >= 0) close(fd); return NULL; }
int main(int argc, char **argv) {
    p = argv[1];
    pthread_t th[300];
    for (int i = 0; i < 300; i++) pthread_create(&th[i], NULL, w, NULL);
    for (int i = 0; i < 300; i++) pthread_join(th[i], NULL);
    return 0;
}
""")
subprocess.run(["cc", "-O2", "-pthread", c_jam, "-o", b_jam], check=True)

nfiles = 16
for i in range(nfiles):
    open(os.path.join(d, f"f{i}.txt"), "w").write(
        "".join(f"line {k}\n" for k in range(20))
    )
jam_f = os.path.join(d, "jam.txt")
open(jam_f, "w").write("jam\n")

log = open(log_path, "w+")
p = subprocess.Popen(
    ["sudo", "env", "SWARM_SHARDS=4", "SWARM_DEBUG=1", *(["CHAOS_FAIL_MARK=1"] if "CHAOS_FAIL_MARK" in os.environ else []), b, "watch", d],
    stdout=log, stderr=log,
)
for _ in range(200):
    if "swarmd: watching" in open(log_path).read():
        break
    time.sleep(0.05)
else:
    raise RuntimeError("daemon did not start: " + open(log_path).read())
time.sleep(0.3)

dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
stop_jam = threading.Event()

def jam_loop():
    while not stop_jam.is_set():
        # Brief STOP/CONT so 300 opens queue in one batch -> guaranteed group switch.
        subprocess.run(["sudo", "kill", "-STOP", dpid], check=False)
        jp = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.04)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=False)
        jp.wait()
        time.sleep(0.06)

jt = threading.Thread(target=jam_loop, daemon=True)
jt.start()

errors = []
edits_per_thread = 40
nthreads = 16
expected_tags = []
tag_lock = threading.Lock()

def rename_worker(tid):
    try:
        for r in range(edits_per_thread):
            fi = (tid + r) % nfiles
            path = os.path.join(d, f"f{fi}.txt")
            tag = f"TAG_T{tid}_R{r}"
            with open(path, "r") as rf:
                txt = rf.read()
            anchor = f"line {(tid % 16) + 2}\n"
            if anchor not in txt:
                errors.append(f"missing anchor {anchor!r} in {path}")
                return
            new_txt = txt.replace(anchor, anchor + tag + "\n", 1)
            tmp = os.path.join(d, f".tmp.{tid}.{r}")
            fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
            os.write(fd, new_txt.encode())
            os.close(fd)
            os.replace(tmp, path)
            with tag_lock:
                expected_tags.append((fi, tag))
            time.sleep(0.004)
    except Exception as e:
        errors.append(f"worker {tid}: {e}")

# Contended empty-file workers: open/create shared empty files simultaneously during switches.
def empty_contender(cid):
    try:
        for r in range(40):
            ep = os.path.join(d, f"empty_{r % 4}.txt")
            if cid % 3 == 0:
                fd = os.open(ep, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o644)
                os.write(fd, f"EMPTY_C{cid}_R{r}\n".encode())
                os.close(fd)
            elif cid % 3 == 1:
                try:
                    fd = os.open(ep, os.O_RDONLY)
                    os.read(fd, 128)
                    os.close(fd)
                except FileNotFoundError:
                    pass
            else:
                fd = os.open(ep, os.O_RDWR | os.O_CREAT, 0o644)
                os.read(fd, 128)
                os.close(fd)
            time.sleep(0.003)
    except Exception as e:
        errors.append(f"empty {cid}: {e}")

try:
    workers = [threading.Thread(target=rename_worker, args=(i,)) for i in range(nthreads)]
    contenders = [threading.Thread(target=empty_contender, args=(i,)) for i in range(6)]
    for t in workers + contenders:
        t.start()
    for t in workers + contenders:
        t.join(timeout=60)
        if t.is_alive():
            errors.append("worker thread stalled/deadlocked")
    stop_jam.set()
    jt.join(timeout=10)
    time.sleep(0.5)
finally:
    stop_jam.set()
    subprocess.run(["sudo", "kill", "-CONT", dpid, str(p.pid)], check=False)
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    try:
        p.wait(timeout=5)
    except subprocess.TimeoutExpired:
        subprocess.run(["sudo", "kill", "-9", str(p.pid)], stderr=subprocess.DEVNULL)
        p.wait()
    log.close()

log_txt = open(log_path).read()
switches = sum(1 for l in log_txt.splitlines() if l.startswith("groups: main "))
conflicts = log_txt.count("CONFLICT")
panics = log_txt.count("panicked")
unanswered = log_txt.count("unanswered ")
rescued = log_txt.count("rescued dropped close")

lost = 0
dup = 0
markers = 0
contents = [open(os.path.join(d, f"f{i}.txt")).read() for i in range(nfiles)]
for c in contents:
    markers += c.count("<<<<<<<")
for fi, tag in expected_tags:
    cnt = contents[fi].count(tag + "\n")
    if cnt == 0:
        lost += 1
    elif cnt > 1:
        dup += 1

print(
    f"empty-switch edits={len(expected_tags)} switches={switches} "
    f"LOST={lost} dup={dup} markers={markers} conflicts={conflicts} "
    f"unanswered={unanswered} rescued={rescued} panics={panics} errors={len(errors)}"
)
if errors:
    for e in errors[:10]:
        print("  ERR:", e)
if switches < 5 or lost or dup or markers or conflicts or panics or unanswered or errors:
    sys.exit("FAIL empty-switch")
print("PASS empty-switch")
