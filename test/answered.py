#!/usr/bin/env python3
"""answered.py <empty folder> [swarmd] [case]:
  answered           admitted writer waiting on a retiring group's answer must not count as at rest
  unlinked-retiring  unlinked in-place writer closes after group switch while old group still lives
  unlinked-gone      unlinked in-place writer closes long after the old group is closed and gone
  again-switch       stale O_WRONLY|O_TRUNC write across forced switches must not count as a read
  quiet-write-only   quiet sharded O_WRONLY open by a peer thread of the same PID is not a read
  pool-heard-drop    open on thread A, close on thread B across switch must not drop save 2
  pool-retiring-steal retiring repeat of thread B close must not steal thread A's open record
  pool-two-fds        two pre-switch fds of one process closed by one pool thread across a switch
  pool-repeat-midwrite retiring repeat with changed stamp while another thread is mid-write keeps half text out
  fput-looker         /proc/<pid>/fdinfo and /proc/<pid>/fd lookers stealing fput under POOL=1 mixed and claude
  pool-opener-reopen  opener thread parked in open() on another file must not block on-behalf or drop sibling close
  seq-close-after-open close of X processed after open of Y must not advance last_ev past open(Y)
  fput-no-holder      gate_tid FAN_CLOSE_WRITE on an inode not in inside/kept still reaches Core with a log line
Needs sudo."""
import os, re, shutil, subprocess, sys, time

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
#include <stdlib.h>
#include <signal.h>
#include <sys/resource.h>
static volatile sig_atomic_t stop = 0;
static void on_term(int s) { (void)s; stop = 1; }
int main(int argc, char **argv) {
    signal(SIGTERM, on_term);
    struct rlimit rl;
    if (getrlimit(RLIMIT_NOFILE, &rl) == 0) {
        rl.rlim_cur = rl.rlim_max < 16384 ? rl.rlim_max : 16384;
        setrlimit(RLIMIT_NOFILE, &rl);
    }
    static int fds[12000];
    int want = argc > 2 ? atoi(argv[2]) : 12000;
    int delay_us = argc > 3 ? atoi(argv[3]) : 250;
    const char *p2 = argc > 4 ? argv[4] : argv[1];
    if (want > 12000) want = 12000;
    int n = 0;
    for (int i = 0; i < want; i++) {
        int fd = open((i & 1) ? p2 : argv[1], O_RDONLY);
        if (fd < 0) break;
        fds[n++] = fd;
    }
    printf("READY %d\\n", n); fflush(stdout);
    char b; if (read(0, &b, 1) <= 0) return 0;
    for (int i = 0; i < n && !stop; i++) {
        close(fds[i]);
        if (delay_us > 0) usleep(delay_us);
    }
    return 0;
}
""")
subprocess.run(["cc", "-O2", "-pthread", c_jam, "-o", b_jam], check=True)
subprocess.run(["cc", "-O2", c_ch, "-o", b_ch], check=True)


def start_daemon(d, shards="0", debug=True):
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    log_path = d + ".log"
    log = open(log_path, "w+")
    cmd = ["sudo", "env", f"SWARM_SHARDS={shards}"]
    if debug:
        cmd.append("SWARM_DEBUG=1")
    cmd += [b, "watch", d]
    p = subprocess.Popen(cmd, stdout=log, stderr=log)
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


def case_pool_heard_drop():
    """B.1: One process (like Node/libuv) opens on thread A and closes on thread B.
    Save 1 closes on thread B during a switch (entering heard[(B, ino)]). Save 2 opens on
    thread A (does not clear heard[(B, ino)]) and closes on thread B on the new main group.
    Save 2 must not be dropped as 'told twice'."""
    d = os.path.join(root, "pool-heard-drop")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    f = os.path.join(d, "f.txt")
    jam_f = os.path.join(d, "jam.txt")
    churn_f = os.path.join(d, "churn.txt")
    base = "".join(f"line {i}\n" for i in range(20))
    open(f, "w").write(base)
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
    time.sleep(0.4)

    ok = False
    churns = []
    try:
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
        worker_code = r"""
import os, queue, sys, threading

f = sys.argv[1]
q_open, q_close, q_done = queue.Queue(), queue.Queue(), queue.Queue()

def opener():
    while True:
        item = q_open.get()
        if item is None: break
        tag, line_old = item
        txt = open(f).read()
        fd = os.open(f, os.O_WRONLY | os.O_TRUNC)
        os.write(fd, txt.replace(line_old, tag).encode())
        q_done.put(("OPENED", fd))

def closer():
    while True:
        fd = q_close.get()
        if fd is None: break
        os.close(fd)
        q_done.put(("CLOSED",))

ta = threading.Thread(target=opener, daemon=True)
tb = threading.Thread(target=closer, daemon=True)
ta.start(); tb.start()

# Save 1: open+write on thread A, wait for driver, then close on thread B.
q_open.put(("EDIT_S1\n", "line 3\n"))
ev, fd1 = q_done.get()
assert ev == "OPENED"
print("READY1", flush=True)
assert sys.stdin.readline().strip() == "CLOSE1"
q_close.put(fd1)
assert q_done.get() == ("CLOSED",)
print("CLOSED1", flush=True)

# Save 2: open+write on thread A, close on thread B (same inode, in place).
assert sys.stdin.readline().strip() == "SAVE2"
q_open.put(("EDIT_S2\n", "line 12\n"))
ev, fd2 = q_done.get()
assert ev == "OPENED"
q_close.put(fd2)
assert q_done.get() == ("CLOSED",)
print("CLOSED2", flush=True)

q_open.put(None); q_close.put(None)
ta.join(); tb.join()
"""
        w = subprocess.Popen([sys.executable, "-c", worker_code, f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert w.stdout.readline().strip() == "READY1"

        for _ in range(2):
            ch = subprocess.Popen([b_ch, churn_f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert ch.stdout.readline().startswith("READY")
            churns.append(ch)

        # Freeze daemon, queue jammer + Save 1 close on old_main (parting/retiring), resume.
        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        jammer = subprocess.Popen([b_jam, jam_f])
        w.stdin.write("CLOSE1\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "CLOSED1"
        time.sleep(0.15)
        for ch in churns:
            ch.stdin.write("g"); ch.stdin.flush()
        time.sleep(0.01)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

        for _ in range(100):
            if "groups: main " in open(log_path).read():
                break
            time.sleep(0.02)
        time.sleep(0.15)
        for ch in churns:
            ch.terminate()
        assert jammer.wait() == 0
        for ch in churns:
            ch.wait()

        # Peer reads f (seeing EDIT_S1) before Save 2, then saves EDIT_PEER after Save 2.
        # If Save 2 was dropped as 'told twice', merging EDIT_PEER onto Save 1 wipes EDIT_S2.
        peer_r, peer_w = os.pipe()
        peer_st_r, peer_st_w = os.pipe()
        peer = subprocess.Popen([sys.executable, "-c", f"""
import os
txt = open({f!r}).read()
os.write({peer_st_w}, b"PREAD\\n")
os.read({peer_r}, 1)
tmp = {f!r} + ".tmp"
with open(tmp, "w") as out:
    out.write(txt.replace("line 17\\n", "EDIT_PEER\\n"))
os.replace(tmp, {f!r})
"""], pass_fds=(peer_r, peer_st_w))
        os.close(peer_r); os.close(peer_st_w)
        assert os.read(peer_st_r, 64).strip() == b"PREAD"
        os.close(peer_st_r)

        # Now Save 2 within 5 s of switch: thread A opens (new_main), thread B closes (new_main).
        w.stdin.write("SAVE2\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "CLOSED2"
        assert w.wait() == 0
        time.sleep(0.2)
        os.write(peer_w, b"g"); os.close(peer_w)
        assert peer.wait() == 0
        time.sleep(0.5)

        final = open(f).read()
        ltxt = open(log_path).read()
        switches = sum(1 for l in ltxt.splitlines() if l.startswith("groups: main "))
        has_s1 = "EDIT_S1\n" in final
        has_s2 = "EDIT_S2\n" in final
        has_peer = "EDIT_PEER\n" in final
        no_conf = "<<<<<<<" not in final
        ok = switches >= 1 and has_s1 and has_s2 and has_peer and no_conf
        print(
            "ok  " if ok else "FAIL",
            f"pool-heard-drop: switches={switches} S1={has_s1} S2={has_s2} PEER={has_peer} conflict={not no_conf}",
            flush=True,
        )
    finally:
        for ch in churns:
            if ch.poll() is None:
                ch.terminate()
        stop_daemon(d, p, log)
    return ok


def case_pool_retiring_steal():
    """B.2: One process has thread T5 holding f open from before a switch while thread T3 closes
    its own write on f after the switch. Even when new_main handles T3's close first and a retiring
    group repeats T3's close while T5 is still inside, the repeat must not be treated as a live
    on-behalf close that consumes T5's inside record."""
    d = os.path.join(root, "pool-retiring-steal")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    f = os.path.join(d, "f.txt")
    jam_f = os.path.join(d, "jam.txt")
    hold_f = os.path.join(d, "hold.txt")
    cdir = d
    # 2,850 distinct files in the same dir `d` as hold.txt/f.txt so fanotify cannot merge their
    # closes (>64 KB = 2,730 events on old_main, while <=180 per shard < JAM=256).
    churn_fs = [os.path.join(cdir, f"c{i}.txt") for i in range(2850)]
    base = "".join(f"line {i}\n" for i in range(20))
    open(f, "w").write(base)
    open(jam_f, "w").write("x\n")
    for cf in churn_fs:
        open(cf, "w").write("x\n")

    churns = []
    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", "SWARM_SHARDS=16", "SWARM_DEBUG=1", b, "watch", d],
        stdout=log, stderr=log,
    )
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.4)
    # Create 0-byte hold.txt AFTER startup so Core::found does not shard it and hold_w parks on old_main.
    open(hold_f, "w").write("")

    ok = False
    try:
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
        worker_code = r"""
import os, queue, sys, threading, time

f = sys.argv[1]
q5, q3, q_done = queue.Queue(), queue.Queue(), queue.Queue()

def t5():
    txt = open(f).read()
    fd = os.open(f, os.O_RDWR)
    os.set_inheritable(fd, True)
    q_done.put(("T5_OPEN", threading.get_native_id()))
    assert q5.get() == "HANDOFF"
    # Spawn a child inheriting fd, then close fd in parent so open_files(parent) no longer has f.
    child_r, child_w = os.pipe()
    child_st_r, child_st_w = os.pipe()
    import subprocess as sp
    new_t5 = txt.replace("line 3\n", "EDIT_T5\n")
    chp = sp.Popen([sys.executable, "-c", f'''
import os
os.write({child_st_w}, b"CREADY\\n")
os.read({child_r}, 1)
os.ftruncate({fd}, 0)
os.pwrite({fd}, {new_t5!r}.encode(), 0)
os.close({fd})
os.write({child_st_w}, b"CDONE\\n")
'''], pass_fds=(fd, child_r, child_st_w))
    os.close(child_r); os.close(child_st_w)
    assert os.read(child_st_r, 64).strip() == b"CREADY"
    os.close(fd)
    q_done.put(("T5_HANDED",))
    assert q5.get() == "WRITE_CLOSE"
    os.write(child_w, b"g"); os.close(child_w)
    assert os.read(child_st_r, 64).strip() == b"CDONE"
    os.close(child_st_r)
    assert chp.wait() == 0
    q_done.put(("T5_CLOSED",))

def t3():
    assert q3.get() == "OPEN"
    txt = open(f).read()
    fd = os.open(f, os.O_WRONLY | os.O_TRUNC)
    os.write(fd, txt.replace("line 10\n", "EDIT_T3\n").encode())
    q_done.put(("T3_WROTE", threading.get_native_id()))
    assert q3.get() == "CLOSE"
    os.close(fd)
    q_done.put(("T3_CLOSED",))

th5 = threading.Thread(target=t5, daemon=True)
th3 = threading.Thread(target=t3, daemon=True)
th5.start(); th3.start()

ev, tid5 = q_done.get()
assert ev == "T5_OPEN"
print(f"T5_OPEN {tid5}", flush=True)
assert sys.stdin.readline().strip() == "OPEN3"
q3.put("OPEN")
ev, tid3 = q_done.get()
assert ev == "T3_WROTE"
print(f"T3_WROTE {tid3}", flush=True)
assert sys.stdin.readline().strip() == "CLOSE3"
q3.put("CLOSE")
assert q_done.get() == ("T3_CLOSED",)
q5.put("HANDOFF")
assert q_done.get() == ("T5_HANDED",)
print("T3_CLOSED", flush=True)
assert sys.stdin.readline().strip() == "FINISH5"
q5.put("WRITE_CLOSE")
assert q_done.get() == ("T5_CLOSED",)
print("T5_CLOSED", flush=True)
th5.join(); th3.join()
"""
        w = subprocess.Popen([sys.executable, "-c", worker_code, f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        l5 = w.stdout.readline().strip().split()
        assert l5[0] == "T5_OPEN"
        tid5 = l5[1]
        # Let T5 become calm (at rest), then let T3 open and write EDIT_T3.
        time.sleep(0.8)
        w.stdin.write("OPEN3\n"); w.stdin.flush()
        l3 = w.stdout.readline().strip().split()
        assert l3[0] == "T3_WROTE"
        tid3 = l3[1]

        # Open 1 fd on each of 2,850 distinct files (so fanotify cannot merge closes; >64 KB
        # on old_main, while <=180 per active shard < JAM=256 so no second switch happens).
        ch_code = r"""
import os, resource, sys
lo, hi = resource.getrlimit(resource.RLIMIT_NOFILE)
resource.setrlimit(resource.RLIMIT_NOFILE, (min(hi, 16384), hi))
cdir = sys.argv[1]
fds = [os.open(os.path.join(cdir, f"c{i}.txt"), os.O_RDONLY) for i in range(2850)]
print("READY", len(fds), flush=True)
sys.stdin.readline()
for fd in fds:
    os.close(fd)
"""
        ch = subprocess.Popen([sys.executable, "-c", ch_code, cdir], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert ch.stdout.readline().startswith("READY")
        churns.append(ch)

        # Open hold_h RIGHT BEFORE SIGSTOP so hold_h is fresh (< patience) and hold_w parks on old_main.
        hh_r, hh_w = os.pipe()
        hh_st_r, hh_st_w = os.pipe()
        hh = subprocess.Popen([sys.executable, "-c", f"""
import os
fd = os.open({hold_f!r}, os.O_RDWR)
os.write({hh_st_w}, b"H\\n")
os.read({hh_r}, 1)
os.close(fd)
"""], pass_fds=(hh_r, hh_st_w))
        os.close(hh_r); os.close(hh_st_w)
        assert os.read(hh_st_r, 64).strip() == b"H"
        os.close(hh_st_r)
        churns.append(hh)

        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        # Park hold_w on old_main (hold.txt is 0 bytes so never sharded) plus 300 jammer opens.
        hw = subprocess.Popen([sys.executable, "-c", f"import os; fd=os.open({hold_f!r}, os.O_WRONLY); os.close(fd)"])
        jammer = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.15)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

        for _ in range(100):
            if "groups: main " in open(log_path).read():
                break
            time.sleep(0.02)
        # Touch all 2,850 churn files once on new_main so shard_mark ignores them on new_main;
        # old_main (kept alive in retiring by parked hold_w) still receives all 2,850 churn closes!
        for cf in churn_fs:
            fd = os.open(cf, os.O_RDONLY); os.close(fd)
        time.sleep(0.1)

        # Freeze daemon, burst 2,850 closes into retiring old_main (>64 KB, 2 reads;
        # new_main ignores sharded churn files), then close T3 and hand off T5. On SIGCONT,
        # poll 1 handles T3 on new_main first; poll 2 delivers T3's repeat on old_main while T5
        # is still in inside.
        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        ch.stdin.write("g\n"); ch.stdin.flush()
        assert ch.wait() == 0
        w.stdin.write("CLOSE3\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "T3_CLOSED"
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)
        time.sleep(0.3)
        os.write(hh_w, b"x"); os.close(hh_w)
        assert hh.wait() == 0
        assert hw.wait() == 0
        assert jammer.wait() == 0
        time.sleep(0.2)

        # Peer saves EDIT_PEER on line 16 after T3 closed (before T5 writes from v0).
        peer = subprocess.Popen([sys.executable, "-c", f"""
import os
txt = open({f!r}).read()
tmp = {f!r} + ".tmp"
with open(tmp, "w") as out:
    out.write(txt.replace("line 16\\n", "EDIT_PEER\\n"))
os.replace(tmp, {f!r})
"""])
        assert peer.wait() == 0
        time.sleep(0.2)

        # Now T5 writes EDIT_T5 (from v0!) and closes.
        w.stdin.write("FINISH5\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "T5_CLOSED"
        assert w.wait() == 0
        time.sleep(0.5)

        final = open(f).read()
        ltxt = open(log_path).read()
        switches = sum(1 for l in ltxt.splitlines() if l.startswith("groups: main "))
        stole = any(f"on-behalf {tid3} closed what {tid5} wrote" in l for l in ltxt.splitlines())
        has_t3 = "EDIT_T3\n" in final
        has_t5 = "EDIT_T5\n" in final
        has_peer = "EDIT_PEER\n" in final
        no_conf = "<<<<<<<" not in final
        ok = switches >= 1 and not stole and has_t3 and has_t5 and has_peer and no_conf
        print(
            "ok  " if ok else "FAIL",
            f"pool-retiring-steal: switches={switches} stole={stole} T3={has_t3} T5={has_t5} PEER={has_peer} conflict={not no_conf}",
            flush=True,
        )
    finally:
        for ch in churns:
            if ch.poll() is None:
                ch.terminate()
        stop_daemon(d, p, log)
    return ok


def case_pool_two_fds():
    """Two descriptors of one process on one file, both opened before a switch (fd2 let in
    beside fd1 at rest), both closed by the same pool thread during/across the switch with
    different stamps. The second save's text must arrive and survive a peer merge."""
    d = os.path.join(root, "pool-two-fds")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    for i in range(200):
        os.makedirs(os.path.join(d, f"sub{i}"), exist_ok=True)
    nfiles = 16
    files = [os.path.join(d, f"f{i}.txt") for i in range(nfiles)]
    jam_f = os.path.join(d, "jam.txt")
    base = "".join(f"line {k}\n" for k in range(20))
    for f in files:
        open(f, "w").write(base)
    open(jam_f, "w").write("x\n")

    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", "SWARM_SHARDS=0", "HOLD_MS=100", "SWARM_DEBUG=1", b, "watch", d],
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
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
        wcode = r"""
import os, queue, sys, threading, time
files = sys.argv[1:]
q_a, q_b, q_c, q_done = queue.Queue(), queue.Queue(), queue.Queue(), queue.Queue()
def ta():
    fds = []
    for i, f in enumerate(files):
        txt = open(f).read()
        fd = os.open(f, os.O_RDWR)
        os.ftruncate(fd, 0)
        os.pwrite(fd, txt.replace("line 3\n", f"EDIT1_{i}\n").encode(), 0)
        fds.append(fd)
    q_done.put(("A", fds))
    q_a.get()
def tb():
    q_b.get()
    fds = [None] * len(files)
    def one(i, f):
        txt = open(f).read()
        fds[i] = (os.open(f, os.O_RDWR), txt)
    ts = [threading.Thread(target=one, args=(i, f)) for i, f in enumerate(files)]
    for t in ts: t.start()
    for t in ts: t.join()
    q_done.put(("B", fds))
def tc():
    while True:
        it = q_c.get()
        if it is None: break
        k, pay = it
        if k == "C1":
            for fd in pay: os.close(fd)
            q_done.put(("C1",))
        else:
            for i, (fd, txt) in enumerate(pay):
                os.ftruncate(fd, 0)
                os.pwrite(fd, txt.replace("line 12\n", f"EDIT2_{i}\n").encode(), 0)
                os.close(fd)
                time.sleep(0.0005)
            q_done.put(("C2",))
a = threading.Thread(target=ta, daemon=True)
b = threading.Thread(target=tb, daemon=True)
c = threading.Thread(target=tc, daemon=True)
a.start(); b.start(); c.start()
_, fd1s = q_done.get()
time.sleep(0.25)
q_b.put(1)
_, fd2s = q_done.get()
print("READY", flush=True)
assert sys.stdin.readline().strip() == "C1"
q_c.put(("C1", fd1s)); q_done.get()
print("C1_DONE", flush=True)
assert sys.stdin.readline().strip() == "C2"
q_c.put(("C2", fd2s)); q_done.get()
print("C2_DONE", flush=True)
q_a.put(None); q_c.put(None)
a.join(); b.join(); c.join()
"""
        w = subprocess.Popen([sys.executable, "-c", wcode] + files, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert w.stdout.readline().strip() == "READY"

        peer_r, peer_w = os.pipe()
        peer_st_r, peer_st_w = os.pipe()
        peer = subprocess.Popen([sys.executable, "-c", f"""
import os, sys
snaps = [open(f).read() for f in sys.argv[1:]]
os.write({peer_st_w}, b"P\\n"); os.read({peer_r}, 1)
for i, (f, txt) in enumerate(zip(sys.argv[1:], snaps)):
    t = f + ".ptmp"
    open(t, "w").write(txt.replace("line 17\\n", f"EDIT_PEER_{{i}}\\n"))
    os.replace(t, f)
"""] + files, pass_fds=(peer_r, peer_st_w))
        os.close(peer_r); os.close(peer_st_w)
        assert os.read(peer_st_r, 8).strip() == b"P"
        os.close(peer_st_r)

        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        jam = subprocess.Popen([b_jam, jam_f])
        w.stdin.write("C1\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "C1_DONE"
        time.sleep(0.15)
        cont = subprocess.Popen(["sudo", "kill", "-CONT", dpid])
        w.stdin.write("C2\n"); w.stdin.flush()
        assert cont.wait() == 0
        assert w.stdout.readline().strip() == "C2_DONE"
        assert w.wait() == 0
        assert jam.wait() == 0
        time.sleep(0.2)

        os.write(peer_w, b"g"); os.close(peer_w)
        assert peer.wait() == 0
        time.sleep(0.4)

        ltxt = open(log_path).read()
        switches = sum(1 for l in ltxt.splitlines() if l.startswith("groups: main "))
        miss2 = sum(1 for i, f in enumerate(files) if f"EDIT2_{i}\n" not in open(f).read())
        missp = sum(1 for i, f in enumerate(files) if f"EDIT_PEER_{i}\n" not in open(f).read())
        confs = sum(1 for f in files if "<<<<<<<" in open(f).read())
        ok = switches >= 1 and miss2 == 0 and missp == 0 and confs == 0
        print(
            "ok  " if ok else "FAIL",
            f"pool-two-fds: switches={switches} miss2={miss2} missp={missp} conflicts={confs}",
            flush=True,
        )
    finally:
        stop_daemon(d, p, log)
    return ok


def case_pool_repeat_midwrite():
    """A repeated close on a retiring group arrives with a changed stamp while another thread
    of the same process has truncated the file and written only the first half. The has_writer
    guard ('somebody is writing') must mark the close late so the half text never becomes a
    version and the full file survives."""
    d = os.path.join(root, "pool-repeat-midwrite")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    f = os.path.join(d, "f.txt")
    jam_f = os.path.join(d, "jam.txt")
    hold_f = os.path.join(d, "hold.txt")
    churn_fs = [os.path.join(d, f"c{i}.txt") for i in range(2850)]
    base = "".join(f"line {i}\n" for i in range(200))
    open(f, "w").write(base)
    open(jam_f, "w").write("x\n")
    for cf in churn_fs:
        open(cf, "w").write("x\n")

    churns = []
    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", "SWARM_SHARDS=16", "SWARM_DEBUG=1", b, "watch", d],
        stdout=log, stderr=log,
    )
    for _ in range(200):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        raise RuntimeError("NOT RUN, no daemon: " + open(log_path).read())
    time.sleep(0.4)
    open(hold_f, "w").write("")

    ok = False
    try:
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().strip().splitlines()[0]
        wcode = r"""
import os, queue, sys, threading
f = sys.argv[1]
q5, q3, q_done = queue.Queue(), queue.Queue(), queue.Queue()
def t5():
    txt = open(f).read()
    fd = os.open(f, os.O_RDWR)
    q_done.put(("T5_OPEN", threading.get_native_id()))
    assert q5.get() == "HALF"
    lines = txt.splitlines(keepends=True)
    lines[10] = "EDIT_T5_HEAD\n"
    lines[185] = "EDIT_T5_TAIL\n"
    half = "".join(lines[:90]).encode()
    rest = "".join(lines[90:]).encode()
    os.ftruncate(fd, 0)
    os.pwrite(fd, half, 0)
    q_done.put(("T5_HALF",))
    assert q5.get() == "REST"
    os.pwrite(fd, rest, len(half))
    os.close(fd)
    q_done.put(("T5_CLOSED",))
def t3():
    assert q3.get() == "OPEN"
    txt = open(f).read()
    fd = os.open(f, os.O_WRONLY | os.O_TRUNC)
    os.write(fd, txt.replace("line 5\n", "EDIT_T3\n").encode())
    q_done.put(("T3_WROTE", threading.get_native_id()))
    assert q3.get() == "CLOSE"
    os.close(fd)
    q_done.put(("T3_CLOSED",))
th5 = threading.Thread(target=t5, daemon=True)
th3 = threading.Thread(target=t3, daemon=True)
th5.start(); th3.start()
ev, tid5 = q_done.get(); assert ev == "T5_OPEN"; print(f"T5_OPEN {tid5}", flush=True)
assert sys.stdin.readline().strip() == "OPEN3"; q3.put("OPEN")
ev, tid3 = q_done.get(); assert ev == "T3_WROTE"; print(f"T3_WROTE {tid3}", flush=True)
assert sys.stdin.readline().strip() == "CLOSE3"; q3.put("CLOSE")
assert q_done.get() == ("T3_CLOSED",); print("T3_CLOSED", flush=True)
assert sys.stdin.readline().strip() == "HALF5"; q5.put("HALF")
assert q_done.get() == ("T5_HALF",); print("T5_HALF", flush=True)
assert sys.stdin.readline().strip() == "REST5"; q5.put("REST")
assert q_done.get() == ("T5_CLOSED",); print("T5_CLOSED", flush=True)
th5.join(); th3.join()
"""
        w = subprocess.Popen([sys.executable, "-c", wcode, f], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert w.stdout.readline().strip().startswith("T5_OPEN")
        time.sleep(0.8)
        w.stdin.write("OPEN3\n"); w.stdin.flush()
        l3 = w.stdout.readline().strip().split()
        assert l3[0] == "T3_WROTE"
        tid3 = l3[1]

        # Open 2 fds per churn file in two rounds (5,700 alternating closes = 3 reads on old_main)
        # so Poll 1 handles T3 on new_main while old_main still has >1 read left before T3's repeat.
        ch_code = r"""
import os, resource, sys
lo, hi = resource.getrlimit(resource.RLIMIT_NOFILE)
resource.setrlimit(resource.RLIMIT_NOFILE, (min(hi, 16384), hi))
cdir = sys.argv[1]
fds = []
for _ in range(2):
    for i in range(2850):
        fds.append(os.open(os.path.join(cdir, f"c{i}.txt"), os.O_RDONLY))
print("READY", len(fds), flush=True)
sys.stdin.readline()
for fd in fds:
    os.close(fd)
"""
        ch = subprocess.Popen([sys.executable, "-c", ch_code, d], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert ch.stdout.readline().startswith("READY")
        churns.append(ch)

        hh_r, hh_w = os.pipe()
        hh_st_r, hh_st_w = os.pipe()
        hh = subprocess.Popen([sys.executable, "-c", f"""
import os
fd = os.open({hold_f!r}, os.O_RDWR)
os.write({hh_st_w}, b"H\\n")
os.read({hh_r}, 1)
os.close(fd)
"""], pass_fds=(hh_r, hh_st_w))
        os.close(hh_r); os.close(hh_st_w)
        assert os.read(hh_st_r, 64).strip() == b"H"
        os.close(hh_st_r)
        churns.append(hh)

        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        hw = subprocess.Popen([sys.executable, "-c", f"import os; fd=os.open({hold_f!r}, os.O_WRONLY); os.close(fd)"])
        jammer = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.15)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

        for _ in range(100):
            if "groups: main " in open(log_path).read():
                break
            time.sleep(0.02)
        for cf in churn_fs:
            fd = os.open(cf, os.O_RDONLY); os.close(fd)
        time.sleep(0.1)

        # Freeze daemon, queue 5,700 churn closes into old_main, then close T3.
        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        ch.stdin.write("g\n"); ch.stdin.flush()
        assert ch.wait() == 0
        w.stdin.write("CLOSE3\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "T3_CLOSED"
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)

        # As soon as new_main handles T3's close, truncate f and write only half on T5 so
        # old_main's repeat of T3 arrives with a changed stamp while T5 is mid-write.
        marker = f"gate-close {f}"
        for _ in range(400):
            if marker in open(log_path).read():
                break
            time.sleep(0.001)
        w.stdin.write("HALF5\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "T5_HALF"
        time.sleep(0.35)

        os.write(hh_w, b"x"); os.close(hh_w)
        assert hh.wait() == 0
        assert hw.wait() == 0
        assert jammer.wait() == 0

        # Finish T5's second half and close, plus a peer edit on line 150.
        w.stdin.write("REST5\n"); w.stdin.flush()
        assert w.stdout.readline().strip() == "T5_CLOSED"
        assert w.wait() == 0
        time.sleep(0.3)

        final = open(f).read()
        ltxt = open(log_path).read()
        switches = sum(1 for l in ltxt.splitlines() if l.startswith("groups: main "))
        saw_writing = "somebody is writing:" in ltxt
        has_t3 = "EDIT_T3\n" in final
        has_h = "EDIT_T5_HEAD\n" in final
        has_t = "EDIT_T5_TAIL\n" in final
        has_end = "line 199\n" in final
        no_conf = "<<<<<<<" not in final
        ok = switches >= 1 and has_t3 and has_h and has_t and has_end and no_conf
        print(
            "ok  " if ok else "FAIL",
            f"pool-repeat-midwrite: switches={switches} guard={saw_writing} T3={has_t3} T5=({has_h},{has_t}) tail={has_end} conflict={not no_conf}",
            flush=True,
        )
    finally:
        for ch in churns:
            if ch.poll() is None:
                ch.terminate()
        stop_daemon(d, p, log)
    return ok


def case_fput_looker():
    """A foreign process (like lsof/fuser/htop) reading /proc/<pid>/fdinfo and /proc/<pid>/fd
    pins the writer's struct file via fget_task(). When the writer closes just then, the looker
    runs __fput() and fanotify reports FAN_CLOSE_WRITE / FAN_CLOSE_NOWRITE with the looker's tid
    (or swarmd's own gate tid when open_files() or switch-scan looks). None of those closes may
    be dropped or misattributed to the looker."""
    c_lk, b_lk = root + ".looker.c", root + ".looker"
    c_fl, b_fl = root + ".flwr.c", root + ".flwr"
    open(c_lk, "w").write(r"""
#include <dirent.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
static volatile sig_atomic_t stop = 0;
static void on_sig(int s) { (void)s; stop = 1; }
int main(int c, char **v) {
    if (c < 2) return 2;
    int pid = atoi(v[1]);
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    char p1[64], p2[64], q[128], buf[4096];
    snprintf(p1, sizeof p1, "/proc/%d/fdinfo", pid);
    snprintf(p2, sizeof p2, "/proc/%d/fd", pid);
    int round = 0;
    while (!stop) {
        const char *p = (round++ % 3 == 0) ? p2 : p1;
        DIR *d = opendir(p);
        if (!d) { usleep(1000); continue; }
        struct dirent *e;
        while ((e = readdir(d))) {
            if (e->d_name[0] == '.') continue;
            snprintf(q, sizeof q, "%s/%s", p, e->d_name);
            if (p == p2) {
                if (readlink(q, buf, sizeof buf) < 0) {}
            } else {
                int f = open(q, O_RDONLY);
                if (f >= 0) { if (read(f, buf, sizeof buf) < 0) {} close(f); }
            }
        }
        closedir(d);
    }
    return 0;
}
""")
    open(c_fl, "w").write(r"""
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static volatile int phase = 0;
static const char *dir;
static const char *base_txt = "line 0\nline 1\nline 2\nline 3\nline 4\n";
static void *wr(void *arg) {
    long id = (long)arg;
    char p[512], tmp[512];
    snprintf(p, sizeof p, "%s/f%ld.txt", dir, id);
    snprintf(tmp, sizeof tmp, "%s/f%ld.tmp", dir, id);
    int rfd = open(p, O_RDONLY);
    if (rfd >= 0) { char b[256]; if (read(rfd, b, sizeof b)) {} close(rfd); }
    while (phase == 0) usleep(1000);
    while (phase == 1) {
        int fd = open(tmp, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (fd < 0) continue;
        if (write(fd, base_txt, strlen(base_txt))) {}
        close(fd);
        rename(tmp, p);
        usleep(100);
    }
    return 0;
}
int main(int c, char **v) {
    if (c < 2) return 2;
    dir = v[1];
    pthread_t th[8];
    for (long i = 0; i < 8; i++) pthread_create(&th[i], 0, wr, (void *)i);
    usleep(100000);
    printf("READ_DONE\n"); fflush(stdout);
    char ch; if (read(0, &ch, 1)) {}
    phase = 1;
    if (read(0, &ch, 1)) {}
    phase = 2;
    for (int i = 0; i < 8; i++) pthread_join(th[i], 0);
    return 0;
}
""")
    subprocess.run(["cc", "-O2", c_lk, "-o", b_lk], check=True)
    subprocess.run(["cc", "-O2", "-pthread", c_fl, "-o", b_fl], check=True)
    ok_all = True
    parts = []
    try:
        # 1. Foreign looker stealing fput of a stale writer must not attribute the save to the
        # looker (which never read the file and would silently undo the peer's edit).
        d = os.path.join(root, "fput-looker-undo")
        p, log, log_path, _dpid = start_daemon(d, shards="16", debug=False)
        lookers = []
        try:
            base = "line 0\nline 1\nline 2\nline 3\nline 4\n"
            for i in range(8):
                open(os.path.join(d, f"f{i}.txt"), "w").write(base)
            time.sleep(0.2)
            w = subprocess.Popen([b_fl, d], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            assert w.stdout.readline().strip() == "READ_DONE"
            for i in range(8):
                open(os.path.join(d, f"f{i}.txt"), "w").write(base.replace("line 2\n", f"line 2\nPEER_{i}\n"))
            time.sleep(0.2)
            for _ in range(2):
                lookers.append(subprocess.Popen([b_lk, str(w.pid)]))
            w.stdin.write("g"); w.stdin.flush()
            time.sleep(1.5)
            w.stdin.write("s"); w.stdin.flush()
            assert w.wait() == 0
            for lk in lookers:
                lk.terminate()
            for lk in lookers:
                lk.wait()
            lookers.clear()
            time.sleep(0.3)
            miss = [i for i in range(8) if f"PEER_{i}\n" not in open(os.path.join(d, f"f{i}.txt")).read()]
            if miss:
                ok_all = False
            parts.append(f"foreign-undo(miss={len(miss)}/8)")
        finally:
            for lk in lookers:
                if lk.poll() is None:
                    lk.terminate()
                    lk.wait()
            stop_daemon(d, p, log)

        # 2. Hammer POOL=1 mixed and claude under heavy /proc/<pid>/fdinfo + /proc/<pid>/fd looking.
        for label, style, extra_env in [
            ("pool1-mixed", "mixed", {"POOL": "1"}),
            ("claude", "claude", {}),
        ]:
            d = os.path.join(root, f"fput-looker-{label}")
            p, log, log_path, _dpid = start_daemon(d, shards="16", debug=False)
            subprocess.run([b, "seed", d, "40"], check=True, stdout=subprocess.DEVNULL)
            time.sleep(0.2)
            lookers = []
            try:
                env = os.environ.copy()
                env.update({"PAUSE_MS": "5", "GAP_MS": "1"})
                env.update(extra_env)
                hm = subprocess.Popen(
                    [b, "hammer", d, "32", "80", "40", style],
                    env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                )
                for _ in range(2):
                    lookers.append(subprocess.Popen([b_lk, str(hm.pid)]))
                out, _ = hm.communicate(timeout=90)
                for lk in lookers:
                    lk.terminate()
                for lk in lookers:
                    lk.wait()
                lookers.clear()
                line = next((l for l in out.splitlines() if "edits=" in l), out.strip())
                m_lost = re.search(r"LOST=(\d+)", line)
                m_dup = re.search(r"duplicated=(\d+)", line)
                m_mark = re.search(r"markers=(\d+)", line)
                lost = int(m_lost.group(1)) if m_lost else -1
                dup = int(m_dup.group(1)) if m_dup else -1
                mark = int(m_mark.group(1)) if m_mark else -1
                sub_ok = hm.returncode == 0 and lost == 0 and dup == 0 and mark == 0
                if not sub_ok:
                    ok_all = False
                parts.append(f"{label}(LOST={lost},dup={dup},markers={mark})")
            finally:
                for lk in lookers:
                    if lk.poll() is None:
                        lk.terminate()
                        lk.wait()
                stop_daemon(d, p, log)
    finally:
        for x in (c_lk, b_lk, c_fl, b_fl):
            if os.path.exists(x):
                os.remove(x)
    print("ok  " if ok_all else "FAIL", f"fput-looker: {' '.join(parts)}", flush=True)
    return ok_all


def case_pool_opener_reopen():
    """In a shared thread pool (Claude Code, POOL=1, POOL=all), thread T1 opens temp files for
    writing and immediately moves on to open another file (parking in openat). Thread T2 of the
    same process writes, closes, and renames those temp files. Because T1 is in openat on a
    DIFFERENT file, past_open(T1) returns Some(false), breaking left()/heir() and triggering
    `somebody is writing` whenever has_writer(&f) is still true inside __fput, dropping the save."""
    d = os.path.join(root, "pool-opener-reopen")
    p, log, log_path, _dpid = start_daemon(d, shards="16")
    try:
        nfiles = 20
        base = "".join(f"line {k}\n" for k in range(20))
        files = [os.path.join(d, f"f{i}.txt") for i in range(nfiles)]
        park_f = os.path.join(d, "park.txt")
        for f in files:
            open(f, "w").write(base)
        open(park_f, "w").write("park\n")
        time.sleep(0.25)

        # Hold park.txt open O_RDWR in a helper process so T1 parks in openat(park.txt).
        h_go_r, h_go_w = os.pipe()
        h_st_r, h_st_w = os.pipe()
        holder = subprocess.Popen([sys.executable, "-c", f"""
import os
fd = os.open({park_f!r}, os.O_RDWR)
os.write({h_st_w}, b"H\\n")
os.read({h_go_r}, 1)
os.close(fd)
"""], pass_fds=(h_go_r, h_st_w))
        os.close(h_go_r); os.close(h_st_w)
        assert os.read(h_st_r, 8).strip() == b"H"
        os.close(h_st_r)

        # Worker process: T1 opens all 20 temp files O_WRONLY|O_CREAT|O_EXCL, hands fds to T2,
        # then immediately calls open(park.txt, O_RDWR) and parks in SYS_openat.
        # While T1 is parked in openat(park.txt), T2 writes, closes, and renames all 20 files.
        w_code = r"""
import os, queue, sys, threading, time
park_f = sys.argv[1]
files = sys.argv[2:]
q = queue.Queue()
t1_ready = threading.Event()

def t1():
    fds = []
    for i, f in enumerate(files):
        tmp = f + f".tmp.{os.getpid()}.{i}"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
        fds.append((i, f, tmp, fd))
    q.put(fds)
    t1_ready.set()
    # Park in openat(park.txt) — a DIFFERENT file from all 20 temp files!
    pfd = os.open(park_f, os.O_RDWR)
    os.close(pfd)

def t2():
    fds = q.get()
    t1_ready.wait()
    time.sleep(0.05)  # let T1 enter openat(park.txt) and park in FAN_OPEN_PERM
    for i, f, tmp, fd in fds:
        txt = "".join(f"line {k}\n" for k in range(20)).replace("line 3\n", f"line 3\nEDIT_{i}\n")
        os.write(fd, txt.encode())
        os.close(fd)
        os.replace(tmp, f)

a = threading.Thread(target=t1)
b = threading.Thread(target=t2)
a.start(); b.start()
b.join()
print("T2_DONE", flush=True)
a.join()
"""
        w = subprocess.Popen([sys.executable, "-c", w_code, park_f] + files, stdout=subprocess.PIPE, text=True)
        assert w.stdout.readline().strip() == "T2_DONE"
        # Unblock T1 from park.txt
        os.write(h_go_w, b"g"); os.close(h_go_w)
        assert holder.wait() == 0
        assert w.wait() == 0
        # Peer edits all 20 files from the original base so any dropped temp save would be wiped.
        for i, f in enumerate(files):
            t = f + ".peer"
            open(t, "w").write(base.replace("line 15\n", f"line 15\nPEER_{i}\n"))
            os.replace(t, f)
        time.sleep(0.4)

        ltxt = open(log_path).read()
        sw = sum(1 for l in ltxt.splitlines() if "somebody is writing:" in l)
        onb = sum(1 for l in ltxt.splitlines() if l.startswith("on-behalf ") and "wrote" in l)
        miss_e = [i for i, f in enumerate(files) if f"EDIT_{i}\n" not in open(f).read()]
        miss_p = [i for i, f in enumerate(files) if f"PEER_{i}\n" not in open(f).read()]
        ok = sw == 0 and onb == nfiles and not miss_e and not miss_p
        print(
            "ok  " if ok else "FAIL",
            f"pool-opener-reopen: somebody_writing={sw} on_behalf={onb}/{nfiles} miss_edit={len(miss_e)} miss_peer={len(miss_p)}",
            flush=True,
        )
    finally:
        stop_daemon(d, p, log)
    return ok


def case_seq_close_after_open():
    """Events arrive in per-group batches (got), so close(X) on a higher-indexed shard can be
    processed AFTER open(Y) on a lower-indexed shard even though the thread did close(X) then
    open(Y). If close(X) advances last_ev[T] past open_seq(Y), left_with thinks T already
    returned from open(Y) while T is still blocked waiting for open(Y)'s answer, letting a
    sibling close steal T's inside record."""
    d = os.path.join(root, "seq-close-after-open")
    p, log, log_path, dpid = start_daemon(d, shards="16")
    churns = []
    try:
        base = "".join(f"line {k}\n" for k in range(20))
        jam_f = os.path.join(d, "jam.txt")
        churn_f = os.path.join(d, "churn.txt")
        open(jam_f, "w").write("j\n")
        open(churn_f, "w").write("c\n")
        # Pick Y and Z on the same low shard (<=2) and X on a high shard (>=12) so:
        # (1) `got` processes Y's shard BEFORE X's shard (so open(Y) gets open_seq < close(X)'s last_ev);
        # (2) parking a waiter on Z keeps Y's retiring shard open (is_parked=true), holding T1's
        #     open(Y) in retiring.owed while T2 closes T0's fd on Y!
        fx = fy = fz = None
        ys = []
        for i in range(800):
            fp = os.path.join(d, f"pick{i}.txt")
            open(fp, "w").write(base)
            sh = os.stat(fp).st_ino % 16
            if sh == 0:
                ys.append(fp)
            elif fx is None and sh >= 12:
                fx = fp
            if len(ys) >= 36 and fx:
                break
        assert len(ys) >= 36 and fx, f"could not pick files on ordered shards ({len(ys)}, {fx})"
        fy, fz, fpad = ys[0], ys[1], ys[2:36]
        # Touch all so they are shard-marked on their respective shards (0 and >=12).
        for fp in [fx, fy, fz] + fpad:
            open(fp).read()
        time.sleep(0.25)

        # Worker process P with 3 threads:
        # - T0 opens Y O_RDWR (stays open >0.7s so T1 is not parked on Y).
        # - T1 opens X O_RDWR and holds it.
        # On GO1 (while daemon is SIGSTOPped): T1 closes X (shard >=12), then calls open(Y) (shard 0).
        # On GO2 (after SIGCONT + switch, while T1 is held in retiring.owed on shard 0):
        #   T2 writes EDIT_T0 and closes T0's fd on Y. T1's inside record for Y must NOT be stolen!
        w_code = r"""
import os, queue, sys, threading, time
fx, fy = sys.argv[1], sys.argv[2]
q_go1, q_t2, q_t0, q_done = queue.Queue(), queue.Queue(), queue.Queue(), queue.Queue()
fd_y0 = [None]

def t0():
    fd = os.open(fy, os.O_RDWR)
    fd_y0[0] = fd
    q_done.put(("T0", threading.get_native_id()))
    q_t0.get()

def t1():
    fdx = os.open(fx, os.O_RDWR)
    os.pwrite(fdx, b"x\n", 0)
    q_done.put(("T1", threading.get_native_id()))
    q_go1.get()
    os.close(fdx)
    fdy = os.open(fy, os.O_RDWR)
    q_done.put(("T1_OPENED",))
    os.close(fdy)

def t2():
    q_t2.get()
    txt = "".join(f"line {k}\n" for k in range(20)).replace("line 3\n", "line 3\nEDIT_T0\n")
    os.ftruncate(fd_y0[0], 0); os.pwrite(fd_y0[0], txt.encode(), 0)
    os.close(fd_y0[0])
    q_done.put(("T2_CLOSED",))

a = threading.Thread(target=t0)
b = threading.Thread(target=t1)
c = threading.Thread(target=t2)
a.start(); b.start(); c.start()
ids = dict([q_done.get(), q_done.get()])
time.sleep(0.7)  # T0 rests > patience so T1 is admitted directly to Y
print(f"READY {ids['T0']} {ids['T1']}", flush=True)
sys.stdin.readline()
q_go1.put(1)
sys.stdin.readline()
q_t2.put(1)
got = [q_done.get(), q_done.get()]
assert ("T2_CLOSED",) in got and ("T1_OPENED",) in got, got
print("DONE", flush=True)
q_t0.put(1)
a.join(); b.join(); c.join()
"""
        w = subprocess.Popen([sys.executable, "-c", w_code, fx, fy], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        hdr = w.stdout.readline().strip().split()
        assert hdr[0] == "READY", hdr
        t0_tid, t1_tid = hdr[1], hdr[2]

        # Pad helper: 40 threads ready on a barrier before SIGSTOP so all 40 opens on shard 0
        # queue during SIGSTOP, making is_parked=True and owed.len() > 32 on shard 0!
        pad_code = r"""
import os, sys, threading
fz, fpad = sys.argv[1], sys.argv[2:]
go = threading.Event()
ready = threading.Barrier(len(fpad) + 2)
def one(p, mode):
    ready.wait()
    go.wait()
    os.close(os.open(p, mode))
ts = [threading.Thread(target=one, args=(p, os.O_RDONLY)) for p in fpad]
ts.append(threading.Thread(target=one, args=(fz, os.O_RDWR)))
for t in ts: t.start()
ready.wait()
print("PAD_READY", flush=True)
sys.stdin.readline()
go.set()
for t in ts: t.join()
"""
        pad = subprocess.Popen([sys.executable, "-c", pad_code, fz] + fpad, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        assert pad.stdout.readline().strip() == "PAD_READY"

        # Open fz freshly RIGHT before SIGSTOP (<50ms old < patience) so pad's waiter on fz parks!
        hz_go_r, hz_go_w = os.pipe()
        hz_st_r, hz_st_w = os.pipe()
        hz = subprocess.Popen([sys.executable, "-c", f"""
import os
fd = os.open({fz!r}, os.O_RDWR)
os.write({hz_st_w}, b"Z\\n")
os.read({hz_go_r}, 1)
os.close(fd)
"""], pass_fds=(hz_go_r, hz_st_w))
        os.close(hz_go_r); os.close(hz_st_w)
        assert os.read(hz_st_r, 8).strip() == b"Z"
        os.close(hz_st_r)

        subprocess.run(["sudo", "kill", "-STOP", dpid], check=True)
        w.stdin.write("1\n"); w.stdin.flush()
        pad.stdin.write("g\n"); pad.stdin.flush()
        jammer = subprocess.Popen([b_jam, jam_f])
        time.sleep(0.15)
        subprocess.run(["sudo", "kill", "-CONT", dpid], check=True)
        # Wait until the group switch happens; T1 is now held in retiring.owed on shard 0,
        # while close(X) on shard >=12 already ran AFTER open(Y) on shard 0 in the same batch!
        for _ in range(100):
            if "groups: main " in open(log_path).read():
                break
            time.sleep(0.01)
        time.sleep(0.05)
        w.stdin.write("2\n"); w.stdin.flush()
        time.sleep(0.15)
        # Release fz so shard 0 closes and T1 finishes open(Y).
        os.write(hz_go_w, b"g"); os.close(hz_go_w)
        assert hz.wait() == 0
        assert pad.wait() == 0
        assert jammer.wait() == 0
        assert w.stdout.readline().strip() == "DONE"
        assert w.wait() == 0
        time.sleep(0.3)

        ltxt = open(log_path).read()
        stole_t1 = f"closed what {t1_tid} wrote" in ltxt
        got_t0 = f"closed what {t0_tid} wrote" in ltxt
        ok = (not stole_t1) and got_t0 and ("EDIT_T0\n" in open(fy).read())
        print(
            "ok  " if ok else "FAIL",
            f"seq-close-after-open: stole_t1={stole_t1} got_t0={got_t0} t0={t0_tid} t1={t1_tid}",
            flush=True,
        )
    finally:
        for ch in churns:
            if ch.poll() is None:
                ch.terminate(); ch.wait()
        stop_daemon(d, p, log)
    return ok


def case_fput_no_holder():
    """A process opens files BEFORE swarmd starts (so those inodes are not in inside or kept),
    then writes and closes them while another thread of the same process drives cross-thread
    closes so gate_tid scans /proc/<pid>/fdinfo. Any FAN_CLOSE_WRITE reported under gate_tid
    for those pre-existing inodes must still reach Core (with tid 0, empty lineage, and a log
    line) instead of being silently dropped."""
    d = os.path.join(root, "fput-no-holder")
    subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=True)
    os.makedirs(d + "/.git", exist_ok=True)
    npre = 256
    base = "line 0\nline 1\nline 2\nline 3\nline 4\n"
    pre_files = [os.path.join(d, f"pre{i}.txt") for i in range(npre)]
    trig_files = [os.path.join(d, f"trig{i}.txt") for i in range(16)]
    for f in pre_files + trig_files:
        open(f, "w").write(base)

    # Start worker BEFORE swarmd so all pre0..pre63 fds are opened with no inside/kept record.
    c_w, b_w = root + ".prew.c", root + ".prew"
    open(c_w, "w").write(r"""
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
static volatile int go = 0, done = 0;
static int npre;
static char **pre_paths;
static char **trig_paths;
static int *pre_fds;
static int trig_q[256];
static volatile int qh = 0, qt = 0;
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;

static void *trig_open(void *a) {
    (void)a;
    while (!go) usleep(1000);
    int k = 0;
    while (!done) {
        int fd = open(trig_paths[k++ % 16], O_WRONLY | O_TRUNC);
        if (fd < 0) continue;
        if (write(fd, "x\n", 2) < 0) {}
        pthread_mutex_lock(&mu);
        if (qt - qh < 200) trig_q[(qt++) & 255] = fd;
        else close(fd);
        pthread_mutex_unlock(&mu);
    }
    return 0;
}
static void *trig_close(void *a) {
    (void)a;
    while (!go) usleep(1000);
    while (!done || qh < qt) {
        int fd = -1;
        pthread_mutex_lock(&mu);
        if (qh < qt) fd = trig_q[(qh++) & 255];
        pthread_mutex_unlock(&mu);
        if (fd >= 0) close(fd);
        else usleep(50);
    }
    return 0;
}
int main(int c, char **v) {
    npre = atoi(v[1]);
    pre_paths = v + 2;
    trig_paths = v + 2 + npre;
    pre_fds = calloc(npre, sizeof(int));
    for (int i = 0; i < npre; i++) {
        pre_fds[i] = open(pre_paths[i], O_RDWR);
        if (pre_fds[i] < 0) return 2;
    }
    pthread_t to, tc;
    pthread_create(&to, 0, trig_open, 0);
    pthread_create(&tc, 0, trig_close, 0);
    printf("PRE_OPEN\n"); fflush(stdout);
    char ch; if (read(0, &ch, 1) <= 0) return 3;
    go = 1;
    usleep(50000);
    // Write and close pre-existing fds slowly enough for gate_tid's open_files() scans to
    // catch them, while peer edits happen right after each close.
    for (int i = 0; i < npre; i++) {
        char buf[256];
        int n = snprintf(buf, sizeof buf, "line 0\nline 1\nPRE_%d\nline 2\nline 3\nline 4\n", i);
        if (ftruncate(pre_fds[i], 0) < 0) {}
        if (pwrite(pre_fds[i], buf, n, 0) < 0) {}
        close(pre_fds[i]);
        usleep(1500);
    }
    done = 1;
    pthread_join(to, 0);
    pthread_join(tc, 0);
    return 0;
}
""")
    subprocess.run(["cc", "-O2", "-pthread", c_w, "-o", b_w], check=True)
    w = subprocess.Popen([b_w, str(npre)] + pre_files + trig_files, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    assert w.stdout.readline().strip() == "PRE_OPEN"

    log_path = d + ".log"
    log = open(log_path, "w+")
    p = subprocess.Popen(
        ["sudo", "env", "SWARM_SHARDS=16", b, "watch", d],
        stdout=log, stderr=log,
    )
    ok = False
    try:
        for _ in range(200):
            if "swarmd: watching" in open(log_path).read():
                break
            time.sleep(0.05)
        else:
            raise RuntimeError("NOT RUN, no daemon")
        time.sleep(0.2)
        w.stdin.write("g"); w.stdin.flush()
        assert w.wait(timeout=30) == 0
        time.sleep(0.3)
        # Peer edits all 64 files from original base: any pre<i> whose close was dropped by
        # gate_tid will NOT be in Core's history, so peer's rename will wipe out PRE_<i>!
        for i, f in enumerate(pre_files):
            t = f + ".peer"
            open(t, "w").write(base.replace("line 3\n", f"line 3\nPEER_{i}\n"))
            os.replace(t, f)
        time.sleep(0.4)
        ltxt = open(log_path).read()
        logged = ltxt.count("close without holder (gate fput)")
        miss_pre = [i for i, f in enumerate(pre_files) if f"PRE_{i}\n" not in open(f).read()]
        miss_peer = [i for i, f in enumerate(pre_files) if f"PEER_{i}\n" not in open(f).read()]
        ok = not miss_pre and not miss_peer
        print(
            "ok  " if ok else "FAIL",
            f"fput-no-holder: logged={logged} miss_pre={len(miss_pre)} miss_peer={len(miss_peer)}",
            flush=True,
        )
    finally:
        if w.poll() is None:
            w.terminate(); w.wait()
        stop_daemon(d, p, log)
        for x in (c_w, b_w):
            if os.path.exists(x):
                os.remove(x)
    return ok


def case_recycled_inode_empty():
    """Ext4 reuses the inode number of an unlinked file immediately, often within the same
    4 ms coarse btime tick as the last open of the old file. If gate fails to evict the old
    file's stale `inside` holder (e.g. from a cross-thread CLOSE_NOWRITE), the brand-new
    0-byte temp file parks for `patience` (500 ms), `doubt` `taken` slurps the empty temp
    file under the old file's opened stamp, and Core's `backup_of` path empties the live file."""
    import threading
    d = os.path.join(root, "recycled-inode-empty")
    p, log, log_path, _ = start_daemon(d, shards="16")
    try:
        base = "".join(f"line {k}\n" for k in range(20))
        f = os.path.join(d, "f0.rs")
        open(f, "w").write(base)
        time.sleep(0.1)

        reused = 0
        stalled = 0
        emptied = 0
        # Run open on T1, close on T2 in one process, then immediately unlink via rename and
        # create f0.rs.tmp.<k> so ext4 recycles the inode within the same coarse btime tick.
        for k in range(30):
            # Prepare replacement file first so replace + create happen back-to-back (<1 ms).
            rep = os.path.join(d, f"rep_{k}.tmp")
            open(rep, "w").write(base + f"// rep {k}\n")
            ino_box = []
            fd_box = []
            ev1 = threading.Event()
            ev2 = threading.Event()
            def t_open():
                fd = os.open(f, os.O_RDONLY)
                ino_box.append(os.fstat(fd).st_ino)
                fd_box.append(fd)
                ev1.set()
            def t_close():
                ev1.wait()
                os.close(fd_box[0])
                ev2.set()
            ta = threading.Thread(target=t_open)
            tb = threading.Thread(target=t_close)
            ta.start(); tb.start()
            ev2.wait()
            ta.join(); tb.join()
            old_ino = ino_box[0]

            os.replace(rep, f)
            tmp = f"{f}.tmp.{k}"
            t0 = time.monotonic()
            tfd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o644)
            dt = time.monotonic() - t0
            new_ino = os.fstat(tfd).st_ino
            if new_ino == old_ino:
                reused += 1
            if dt >= 0.35:
                stalled += 1
            # Give Core a moment to handle any bogus `taken` empty close before we write `tmp`.
            if dt >= 0.35:
                time.sleep(0.1)
                if os.path.getsize(f) == 0:
                    emptied += 1
            os.write(tfd, (base + f"// tmp {k}\n").encode())
            os.close(tfd)
            os.replace(tmp, f)
            if os.path.getsize(f) == 0:
                emptied += 1
            if emptied:
                break

        time.sleep(0.2)
        if os.path.getsize(f) == 0:
            emptied += 1
        ltxt = open(log_path).read()
        taken_empty = sum(1 for l in ltxt.splitlines() if l.startswith("taken ") and ", 0)" in l)
        fs_type = subprocess.run(
            ["stat", "-f", "-c", "%T", d], capture_output=True, text=True
        ).stdout.strip()
        if reused == 0 and fs_type == "btrfs" and stalled == 0 and emptied == 0 and taken_empty == 0:
            print(
                f"skip recycled-inode-empty: btrfs does not reuse inode numbers "
                f"(reused={reused} stalled={stalled} emptied={emptied} taken_empty={taken_empty})",
                flush=True,
            )
            return True
        ok = reused > 0 and stalled == 0 and emptied == 0 and taken_empty == 0
        print(
            "ok  " if ok else "FAIL",
            f"recycled-inode-empty: reused={reused} stalled={stalled} emptied={emptied} taken_empty={taken_empty}",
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
    ("pool-heard-drop", case_pool_heard_drop),
    ("pool-retiring-steal", case_pool_retiring_steal),
    ("pool-two-fds", case_pool_two_fds),
    ("pool-repeat-midwrite", case_pool_repeat_midwrite),
    ("fput-looker", case_fput_looker),
    ("pool-opener-reopen", case_pool_opener_reopen),
    ("seq-close-after-open", case_seq_close_after_open),
    ("fput-no-holder", case_fput_no_holder),
    ("recycled-inode-empty", case_recycled_inode_empty),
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
