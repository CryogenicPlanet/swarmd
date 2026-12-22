#!/usr/bin/env python3
"""answered.py <empty folder> [swarmd]: an admitted writer waiting on a retiring group's answer
must not count as at rest and must be answered before a second writer is let in on top of it.
Needs sudo."""
import os, subprocess, sys, time

if len(sys.argv) < 2:
    sys.exit("usage: answered.py <scratch dir> [swarmd]")
d = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
os.makedirs(d + "/.git", exist_ok=True)
f = os.path.join(d, "f.txt")
jam_f = os.path.join(d, "jam.txt")
churn_f = os.path.join(d, "churn.txt")
open(f, "w").write("line 0\nline 1\nline 2\nline 3\n")
ino0 = str(os.stat(f).st_ino)
open(jam_f, "w").write("x\n")
open(churn_f, "w").write("x\n")

c_jam, b_jam = d + ".jam.c", d + ".jam"
c_ch, b_ch = d + ".ch.c", d + ".ch"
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
open(c_ch, "w").write("""
#include <fcntl.h>
#include <unistd.h>
#include <stdio.h>
#include <signal.h>
#include <sys/resource.h>
static volatile sig_atomic_t stop = 0;
static void on_term(int s) { stop = 1; }
int main(int argc, char **argv) {
    signal(SIGTERM, on_term);
    struct rlimit rl;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0) {
        rl.rlim_cur = rl.rlim_max < 16384 ? rl.rlim_max : 16384;
        setrlimit(RLIMIT_NOFILE, &rl);
    }
    static int fds[12000];
    int n = 0;
    for (int i = 0; i < 12000; i++) {
        int fd = open(argv[1], O_RDONLY);
        if (fd < 0) break;
        fds[n++] = fd;
    }
    printf("READY %d\\n", n); fflush(stdout);
    char b; if (read(0, &b, 1) <= 0) return 0;
    for (int i = 0; i < n && !stop; i++) {
        close(fds[i]);
        usleep(250);
    }
    return 0;
}
""")
subprocess.run(["cc", "-O2", "-pthread", c_jam, "-o", b_jam], check=True)
subprocess.run(["cc", "-O2", c_ch, "-o", b_ch], check=True)

log_path = d + ".log"
log = open(log_path, "w+")
p = subprocess.Popen(
    ["sudo", "env", "SWARM_SHARDS=0", "SWARM_DEBUG=1", b, "watch", d],
    stdout=log, stderr=log,
)
for _ in range(200):
    if "swarmd: watching" in open(log_path).read():
        break
    time.sleep(0.05)
else:
    sys.exit("NOT RUN, no daemon: " + open(log_path).read())
time.sleep(0.5)

ok = False
churns = []
try:
    dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]

    # T1 and T2 both read v0
    t1_r, t1_w = os.pipe()
    t1_st_r, t1_st_w = os.pipe()
    t1 = subprocess.Popen([sys.executable, "-c", f"""
import os, sys, time
txt = open({f!r}).read()
os.write({t1_st_w}, b"R1\\n")
os.read({t1_r}, 1)
t0 = time.monotonic()
fd = os.open({f!r}, os.O_WRONLY | os.O_TRUNC)
dt = time.monotonic() - t0
os.write({t1_st_w}, f"OPEN1 {{dt:.3f}}\\n".encode())
os.pwrite(fd, txt.replace("line 1\\n", "EDIT_T1\\n").encode(), 0)
time.sleep(0.05)
os.close(fd)
"""], pass_fds=(t1_r, t1_st_w))
    os.close(t1_r); os.close(t1_st_w)
    assert os.read(t1_st_r, 64).strip() == b"R1"

    t2_r, t2_w = os.pipe()
    t2_cl_r, t2_cl_w = os.pipe()
    t2_st_r, t2_st_w = os.pipe()
    t2 = subprocess.Popen([sys.executable, "-c", f"""
import os, sys
txt = open({f!r}).read()
os.write({t2_st_w}, b"R2\\n")
os.read({t2_r}, 1)
fd = os.open({f!r}, os.O_WRONLY | os.O_TRUNC)
# Write EDIT_T2 immediately, then wait until driver says to close so if T1 wakes up
# on top of T2, T1's O_TRUNC wipes EDIT_T2 before T2's close is read.
os.pwrite(fd, txt.replace("line 3\\n", "EDIT_T2\\n").encode(), 0)
os.write({t2_st_w}, b"OPEN2\\n")
os.read({t2_cl_r}, 1)
os.close(fd)
"""], pass_fds=(t2_r, t2_cl_r, t2_st_w))
    os.close(t2_r); os.close(t2_cl_r); os.close(t2_st_w)
    assert os.read(t2_st_r, 64).strip() == b"R2"

    # Two pre-opened churn processes (~24,000 fds, >1.2 s of close traffic every ~50 us)
    for _ in range(2):
        ch = subprocess.Popen([b_ch, churn_f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert ch.stdout.readline().startswith("READY")
        churns.append(ch)

    # Freeze daemon, queue T1 + 300 jam opens on old_main, start close-churn, resume!
    subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
    os.write(t1_w, b"1"); os.close(t1_w)
    jammer = subprocess.Popen([b_jam, jam_f])
    time.sleep(0.15)
    for ch in churns:
        ch.stdin.write("g"); ch.stdin.flush()
    time.sleep(0.01)
    subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

    # Start T2 right after rotation begins
    time.sleep(0.05)
    os.write(t2_w, b"2"); os.close(t2_w)
    assert os.read(t2_st_r, 64).strip() == b"OPEN2"
    os.close(t2_st_r)
    for ch in churns:
        ch.terminate()
    msg1 = os.read(t1_st_r, 64).decode().strip()
    os.close(t1_st_r)
    assert t1.wait() == 0
    os.write(t2_cl_w, b"c"); os.close(t2_cl_w)
    assert jammer.wait() == 0
    for ch in churns:
        ch.wait()
    assert t2.wait() == 0
    time.sleep(0.6)

    final = open(f).read()
    ltxt = open(log_path).read()
    late_on_f = [l for l in ltxt.splitlines() if l.startswith("late ") and f"ino {ino0} " in l]
    has_t1 = "EDIT_T1\n" in final
    has_t2 = "EDIT_T2\n" in final
    no_conf = "<<<<<<<" not in final
    ok = has_t1 and has_t2 and no_conf and not late_on_f
    print(
        "ok  " if ok else "FAIL",
        f"answered: T1={has_t1} T2={has_t2} conflict={not no_conf} late={len(late_on_f)} ({msg1})",
        flush=True,
    )
finally:
    for ch in churns:
        if ch.poll() is None:
            ch.terminate()
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    try:
        p.wait(timeout=3)
    except subprocess.TimeoutExpired:
        subprocess.run(["sudo", "kill", "-9", str(p.pid)], stderr=subprocess.DEVNULL)
        p.wait()
    log.close()
    for x in (c_jam, b_jam, c_ch, b_ch):
        if os.path.exists(x):
            os.remove(x)
sys.exit(not ok)
