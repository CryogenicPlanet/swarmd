#!/usr/bin/env python3
"""answered.py <empty folder> [swarmd] [case]:
  answered           admitted writer waiting on a retiring group's answer must not count as at rest
  unlinked-retiring  unlinked in-place writer closes after group switch while old group still lives
  unlinked-gone      unlinked in-place writer closes long after the old group is closed and gone
  again-switch       stale O_WRONLY|O_TRUNC write across forced switches must not count as a read
  quiet-write-only   quiet sharded O_WRONLY open by a peer thread of the same PID is not a read
Needs sudo."""
import os, shutil, subprocess, sys, time

if len(sys.argv) < 2:
    sys.exit("usage: answered.py <scratch dir> [swarmd] [case]")
root = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
want = sys.argv[3] if len(sys.argv) > 3 else None

os.makedirs(root, exist_ok=True)
c_jam, b_jam = root + ".jam.c", root + ".jam"
c_ch, b_ch = root + ".ch.c", root + ".ch"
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


def start_daemon(d, shards="0"):
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", f"SWARM_SHARDS={shards}", "SWARM_DEBUG=1", b, "watch", d],
        stdout=log, stderr=log,
    )
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.4)
    dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
    return p, log, log_path, dpid


def stop_daemon(d, p, log):
    subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd watch {d}$"], stderr=subprocess.DEVNULL)
    try:
        p.wait(timeout=5)
    except subprocess.TimeoutExpired:
        subprocess.run(["sudo", "kill", "-9", str(p.pid)], stderr=subprocess.DEVNULL)
        p.wait()
    log.close()


def case_answered():
    d = os.path.join(root, "answered")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    f = os.path.join(d, "f.txt")
    jam_f = os.path.join(d, "jam.txt")
    churn_f = os.path.join(d, "churn.txt")
    open(f, "w").write("line 0\nline 1\nline 2\nline 3\n")
    ino0 = str(os.stat(f).st_ino)
    open(jam_f, "w").write("x\n")
    open(churn_f, "w").write("x\n")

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
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.5)

    ok = False
    churns = []
    try:
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]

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
os.pwrite(fd, txt.replace("line 3\\n", "EDIT_T2\\n").encode(), 0)
os.write({t2_st_w}, b"OPEN2\\n")
os.read({t2_cl_r}, 1)
os.close(fd)
"""], pass_fds=(t2_r, t2_cl_r, t2_st_w))
        os.close(t2_r); os.close(t2_cl_r); os.close(t2_st_w)
        assert os.read(t2_st_r, 64).strip() == b"R2"

        for _ in range(2):
            ch = subprocess.Popen([b_ch, churn_f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert ch.stdout.readline().startswith("READY")
            churns.append(ch)

        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        os.write(t1_w, b"1"); os.close(t1_w)
        jammer = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.15)
        for ch in churns:
            ch.stdin.write("g"); ch.stdin.flush()
        time.sleep(0.01)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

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
        stop_daemon(d, p, log)
    return ok


def case_unlinked(name, keep_old_alive):
    """W1 opens sub/f.txt in place and waits; a peer replaces sub/f.txt (replacing sub so the old
    directory inode is gone); force a group switch; W1 writes and closes (either while the old
    group still lives, or long after it is gone). Nobody else touches f. Both edits must survive."""
    d = os.path.join(root, name)
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    sub = os.path.join(d, "sub")
    os.makedirs(sub, exist_ok=True)
    f = os.path.join(sub, "f.txt")
    jam_f = os.path.join(d, "jam.txt")
    churn_f = os.path.join(d, "churn.txt")
    base = "".join(f"line {i}\n" for i in range(20))
    open(f, "w").write(base)
    open(jam_f, "w").write("x\n")
    open(churn_f, "w").write("x\n")

    # Use shards=4 so f gets pinned onto a shard group (matching default daemon config).
    log_path = d + ".log"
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
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.4)

    ok = False
    churns = []
    try:
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]

        # W1 reads sub/f.txt, then opens sub/f.txt in place (O_RDWR) and waits.
        w1_r, w1_w = os.pipe()
        w1_st_r, w1_st_w = os.pipe()
        w1 = subprocess.Popen([sys.executable, "-c", f"""
import os
txt = open({f!r}).read()
fd = os.open({f!r}, os.O_RDWR)
os.write({w1_st_w}, b"OPEN\\n")
os.read({w1_r}, 1)
new_txt = txt.replace("line 3\\n", "EDIT_W1\\n")
os.ftruncate(fd, 0)
os.pwrite(fd, new_txt.encode(), 0)
os.close(fd)
os.write({w1_st_w}, b"CLOSED\\n")
"""], pass_fds=(w1_r, w1_st_w))
        os.close(w1_r); os.close(w1_st_w)
        assert os.read(w1_st_r, 64).strip() == b"OPEN"
        time.sleep(0.1)

        # Peer reads sub/f.txt and replaces sub/ (unlinking W1's file and its old parent dir so
        # a new main group watching the new sub/ directory cannot see W1's old inode without an
        # explicit inode mark).
        peer = subprocess.Popen([sys.executable, "-c", f"""
import os, time
txt = open({f!r}).read()
os.unlink({f!r})
os.rmdir({sub!r})
os.mkdir({sub!r})
time.sleep(0.15)
tmp = {f!r} + ".tmp"
with open(tmp, "w") as out:
    out.write(txt.replace("line 15\\n", "EDIT_PEER\\n"))
os.replace(tmp, {f!r})
"""])
        assert peer.wait() == 0
        time.sleep(0.3)

        if keep_old_alive:
            # Keep the retiring group alive with continuous close traffic when we switch.
            for _ in range(2):
                ch = subprocess.Popen([b_ch, churn_f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
                assert ch.stdout.readline().startswith("READY")
                churns.append(ch)

        # Force a group switch by freezing daemon and queueing 300 opens on jam_f.
        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        jammer = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.15)
        if keep_old_alive:
            for ch in churns:
                ch.stdin.write("g"); ch.stdin.flush()
            time.sleep(0.01)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

        # Wait until the log confirms a group switch happened.
        for _ in range(100):
            if "groups: main " in open(log_path).read():
                break
            time.sleep(0.02)
        if keep_old_alive:
            # Close right away while retiring groups are still alive and busy with churn.
            os.write(w1_w, b"g"); os.close(w1_w)
            assert os.read(w1_st_r, 64).strip() == b"CLOSED"
            os.close(w1_st_r)
            time.sleep(0.15)
            for ch in churns:
                ch.terminate()
            assert jammer.wait() == 0
            for ch in churns:
                ch.wait()
        else:
            # Wait for jammer to finish and for the retiring groups to close completely.
            assert jammer.wait() == 0
            time.sleep(1.0)
            os.write(w1_w, b"g"); os.close(w1_w)
            assert os.read(w1_st_r, 64).strip() == b"CLOSED"
            os.close(w1_st_r)
        assert w1.wait() == 0
        time.sleep(0.5)

        final = open(f).read()
        ltxt = open(log_path).read()
        switches = sum(1 for l in ltxt.splitlines() if l.startswith("groups: main "))
        has_w1 = "EDIT_W1\n" in final
        has_peer = "EDIT_PEER\n" in final
        no_conf = "<<<<<<<" not in final
        ok = switches >= 1 and has_w1 and has_peer and no_conf
        print(
            "ok  " if ok else "FAIL",
            f"{name}: switches={switches} W1={has_w1} PEER={has_peer} conflict={not no_conf}",
            flush=True,
        )
    finally:
        for ch in churns:
            if ch.poll() is None:
                ch.terminate()
        stop_daemon(d, p, log)
    return ok


def case_again_switch():
    """One process (like a multi-agent runtime) reads old text, saves a peer edit on each file,
    then writes the old text back in place while 240 jammer threads force continuous group switches.
    A double report with again=false (e.g. from /proc/<tid>/syscall returning "running" on either
    report) makes Core think the process read the peer's version and silently undo the peer edit."""
    d = os.path.join(root, "again-switch")
    nfiles = 600
    files = [os.path.join(d, f"f{i}.txt") for i in range(nfiles)]
    c_ag, b_ag = root + ".ag.c", root + ".ag"
    open(c_ag, "w").write(r"""
#define _GNU_SOURCE
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int nfiles;
static int waves;
static char **paths;
static char **olds;
static size_t *old_lens;
static pthread_barrier_t bar;

static char *slurp(const char *p, size_t *out_len) {
    int fd = open(p, O_RDONLY);
    if (fd < 0) exit(2);
    char *buf = malloc(1 << 16);
    size_t n = 0;
    for (;;) {
        ssize_t r = read(fd, buf + n, (1 << 16) - n - 1);
        if (r <= 0) break;
        n += (size_t)r;
    }
    close(fd);
    buf[n] = 0;
    *out_len = n;
    return buf;
}

static void *wr_fn(void *arg) {
    int i = (int)(long)arg;
    pthread_barrier_wait(&bar);
    // Test both O_WRONLY|O_TRUNC (even) and O_RDWR + ftruncate (odd) so both
    // the syscall-flag guard and the "running"/again guard are exercised.
    int fd = (i % 2 == 0) ? open(paths[i], O_WRONLY | O_TRUNC) : open(paths[i], O_RDWR);
    if (fd >= 0) {
        if (i % 2 != 0 && ftruncate(fd, 0) < 0) {}
        size_t off = 0;
        while (off < old_lens[i]) {
            ssize_t r = write(fd, olds[i] + off, old_lens[i] - off);
            if (r <= 0) break;
            off += (size_t)r;
        }
        close(fd);
    }
    return NULL;
}

int main(int argc, char **argv) {
    waves = atoi(argv[1]);
    nfiles = argc - 2;
    paths = argv + 2;
    olds = calloc(nfiles, sizeof(char *));
    old_lens = calloc(nfiles, sizeof(size_t));
    pthread_t *wth = calloc(nfiles, sizeof(pthread_t));
    for (int w = 0; w < waves; w++) {
        for (int i = 0; i < nfiles; i++) {
            free(olds[i]);
            olds[i] = slurp(paths[i], &old_lens[i]);
        }
        // Peer edit on the main thread (same process, different tid from wr_fn).
        for (int i = 0; i < nfiles; i++) {
            char tmp[512];
            snprintf(tmp, sizeof(tmp), "%s.tmp", paths[i]);
            char *pos = strstr(olds[i], "line 5\n");
            if (!pos) exit(3);
            pos += strlen("line 5\n");
            int tfd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
            if (tfd < 0) exit(4);
            char tag[64];
            int tlen = snprintf(tag, sizeof(tag), "PEER_%d_%d\n", w, i);
            size_t head = (size_t)(pos - olds[i]);
            if (write(tfd, olds[i], head) < 0 || write(tfd, tag, tlen) < 0 || write(tfd, pos, old_lens[i] - head) < 0) exit(5);
            close(tfd);
            if (rename(tmp, paths[i]) != 0) exit(6);
        }
        usleep(40000);
        // Release 600 (> 512) writer threads on one barrier so ready.len() >= 512 calls answer()
        // mid-batch on the old group right before the loop processes the new group's second report,
        // catching the just-woken threads in "running".
        pthread_barrier_init(&bar, NULL, nfiles);
        for (int i = 0; i < nfiles; i++) pthread_create(&wth[i], NULL, wr_fn, (void *)(long)i);
        for (int i = 0; i < nfiles; i++) pthread_join(wth[i], NULL);
        pthread_barrier_destroy(&bar);
        usleep(40000);
    }
    return 0;
}
""")
    subprocess.run(["cc", "-O2", "-pthread", c_ag, "-o", b_ag], check=True)
    base = "".join(f"line {i}\n" for i in range(20))

    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", "SWARM_SHARDS=0", b, "watch", d],
        stdout=log, stderr=log,
    )
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.3)
    for f in files:
        open(f, "w").write(base)
    time.sleep(0.3)
    ok = False
    try:
        waves = 15
        subprocess.run([b_ag, str(waves)] + files, check=True)
        # Wait for the daemon to finish processing all queued merges before checking.
        deadline = time.monotonic() + 8.0
        last_snap = None
        same_since = time.monotonic()
        missing = []
        conflicts = 0
        while True:
            missing = []
            conflicts = 0
            snap = []
            for i, f in enumerate(files):
                txt = open(f).read()
                snap.append(len(txt))
                if "<<<<<<<" in txt:
                    conflicts += 1
                for w in range(waves):
                    tag = f"PEER_{w}_{i}\n"
                    if tag not in txt:
                        missing.append(tag.strip())
            if not missing and conflicts == 0:
                break
            now = time.monotonic()
            if snap != last_snap:
                last_snap = snap
                same_since = now
            if now >= deadline or now - same_since >= 1.5:
                break
            time.sleep(0.2)

        ok = not missing and conflicts == 0
        print(
            "ok  " if ok else "FAIL",
            f"again-switch: waves={waves} missing={len(missing)} ({missing[:5]}) conflicts={conflicts}",
            flush=True,
        )
    finally:
        stop_daemon(d, p, log)
        for x in (c_ag, b_ag):
            if os.path.exists(x):
                os.remove(x)
    return ok


def case_quiet_write_only():
    """Quiet time, shards on, no jammer, one process (multi-agent model):
    1) Plain form: A reads v0; B (same PID) saves v1 in place on a sharded file;
       A itself opens O_WRONLY|O_TRUNC and writes v0 (no third open).
    2) Concurrent O_WRONLY form: A reads v0; B (same PID) saves v1 in place;
       C (same PID) holds an O_WRONLY open on v1 while A saves v0 by rename.
    Neither O_WRONLY open may count as a read of head v1, so B's edit survives."""
    d = os.path.join(root, "quiet-write-only")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    f_plain = os.path.join(d, "plain.txt")
    f_conc = os.path.join(d, "conc.txt")
    base = "".join(f"line {i}\n" for i in range(20))
    open(f_plain, "w").write(base)
    open(f_conc, "w").write(base)

    log_path = d + ".log"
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
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.3)
    ok = False
    try:
        worker = subprocess.Popen([sys.executable, "-c", f"""
import os, threading, time

# 1) Plain form: B saves v1 in place, then A opens O_WRONLY|O_TRUNC and writes v0.
fp = {f_plain!r}
v0p = open(fp).read()
def b_plain():
    v1 = v0p.replace("line 5\\n", "line 5\\nEDIT_B_PLAIN\\n")
    fd = os.open(fp, os.O_WRONLY | os.O_TRUNC)
    os.write(fd, v1.encode())
    os.close(fd)
tb = threading.Thread(target=b_plain); tb.start(); tb.join()
time.sleep(0.2)
def a_plain():
    fd = os.open(fp, os.O_WRONLY | os.O_TRUNC)
    os.write(fd, v0p.encode())
    os.close(fd)
ta = threading.Thread(target=a_plain); ta.start(); ta.join()
time.sleep(0.2)

# 2) Concurrent O_WRONLY form: B saves v1 in place, C holds O_WRONLY while A renames v0.
fc = {f_conc!r}
v0c = open(fc).read()
def b_conc():
    v1 = v0c.replace("line 5\\n", "line 5\\nEDIT_B_CONC\\n")
    fd = os.open(fc, os.O_WRONLY | os.O_TRUNC)
    os.write(fd, v1.encode())
    os.close(fd)
tb2 = threading.Thread(target=b_conc); tb2.start(); tb2.join()
time.sleep(0.2)
hold_ev, done_ev = threading.Event(), threading.Event()
def c_conc():
    fd = os.open(fc, os.O_WRONLY)
    hold_ev.set()
    done_ev.wait()
    os.close(fd)
tc = threading.Thread(target=c_conc); tc.start(); hold_ev.wait()
time.sleep(0.1)
def a_conc():
    tmp = fc + ".a.tmp"
    with open(tmp, "w") as out:
        out.write(v0c)
    os.replace(tmp, fc)
ta2 = threading.Thread(target=a_conc); ta2.start(); ta2.join()
time.sleep(0.2)
done_ev.set(); tc.join()
"""])
        assert worker.wait() == 0
        time.sleep(0.4)
        fp_txt = open(f_plain).read()
        fc_txt = open(f_conc).read()
        has_p = "EDIT_B_PLAIN\n" in fp_txt
        has_c = "EDIT_B_CONC\n" in fc_txt
        no_conf = "<<<<<<<" not in fp_txt and "<<<<<<<" not in fc_txt
        ok = has_p and has_c and no_conf
        print(
            "ok  " if ok else "FAIL",
            f"quiet-write-only: plain={has_p} conc={has_c} conflict={not no_conf}",
            flush=True,
        )
    finally:
        stop_daemon(d, p, log)
    return ok


CASES = [
    ("answered", case_answered),
    ("unlinked-retiring", lambda: case_unlinked("unlinked-retiring", True)),
    ("unlinked-gone", lambda: case_unlinked("unlinked-gone", False)),
    ("again-switch", case_again_switch),
    ("quiet-write-only", case_quiet_write_only),
]

all_ok = True
try:
    for name, fn in CASES:
        if want and name != want:
            continue
        if not fn():
            all_ok = False
finally:
    for x in (c_jam, b_jam, c_ch, b_ch):
        if os.path.exists(x):
            os.remove(x)
sys.exit(not all_ok)
