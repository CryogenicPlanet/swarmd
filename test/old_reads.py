#!/usr/bin/env python3
"""old_reads.py <dir> [swarmd] [case]: live checks for clock-free read-candidate tracking.
Cases (all run by default):
  gap-64           - 64 agents in one claude-style pool process with read-to-save gaps of
                     1 s, 5 s, 30 s, and 120 s (staggered so peers save & read newer versions
                     during the gap). Expects 0 lost, 0 doubled, 0 conflicts.
  ki7-single       - Single-threaded process adds a line, re-reads, and replaces its own line
                     at 0.1 s and 5 s gaps. Expects only the newest line to remain.
  ki7-pool         - Single agent inside an 8-thread pool (claude-style) adds a line, re-reads,
                     and replaces its own line at 0.1 s and 5 s gaps (reports behaviour plainly).
  undo-checkout    - Verifies explicit undo (writing exact prior text after reading head) and
                     `git checkout -- file` still revert cleanly.
  hot-replace      - 32 agents in one process doing constant-line-count replacements on 4 hot
                     files (2,048 saves) to measure worst-case infer cost when line counts tie.
"""
import concurrent.futures, glob, os, shutil, subprocess, sys, threading, time

root = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
want = sys.argv[3] if len(sys.argv) > 3 else None

def sh(c, cwd=None, check=True):
    return subprocess.run(c, shell=True, cwd=cwd, check=check, capture_output=True, text=True)

def start_daemon(d, extra_env=None, clean=True):
    if clean:
        sh(f"sudo rm -rf {d} {d}.log")
    else:
        sh(f"sudo rm -f {d}.log")
    os.makedirs(d + "/.git", exist_ok=True)
    log_path = d + ".log"
    log = open(log_path, "w+")
    env = ["sudo", "env"]
    if "RECENT_MS" in os.environ:
        env.append(f"RECENT_MS={os.environ['RECENT_MS']}")
    for k, v in (extra_env or {}).items():
        env.append(f"{k}={v}")
    p = subprocess.Popen(env + [b, "watch", d], stdout=log, stderr=log)
    for _ in range(300):
        if "swarmd: watching" in open(log_path).read():
            break
        time.sleep(0.05)
    else:
        sys.exit("NOT RUN: daemon failed to start: " + open(log_path).read())
    time.sleep(0.2)
    return p, log, log_path

def stop_daemon(d, p, log):
    sh(f"sudo pkill -f '^[^ ]*swarmd watch {d}$'", check=False)
    try:
        p.wait(timeout=10)
    except subprocess.TimeoutExpired:
        p.kill()
    log.close()

def claude_save(pool, path, body, probes=2):
    """Mimic Claude Code's pooled open/write/fsync/close/rename sequence."""
    def probe():
        fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        return fd
    for _ in range(probes):
        fd = pool.submit(probe).result()
        pool.submit(os.close, fd).result()
    parent = os.path.dirname(path)
    base = os.path.basename(path)
    dirfd = pool.submit(os.open, parent, os.O_RDONLY | os.O_DIRECTORY).result()
    tmp_name = f"{base}.tmp.{os.getpid()}.{time.monotonic_ns():x}"
    tmp_path = os.path.join(parent, tmp_name)
    proc_path = f"/proc/self/fd/{dirfd}/{tmp_name}"
    def open_tmp():
        fd = os.open(proc_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)
        os.close(dirfd)
        return fd
    fd = pool.submit(open_tmp).result()
    pool.submit(os.write, fd, body.encode()).result()
    pool.submit(os.fsync, fd).result()
    pool.submit(os.close, fd).result()
    pool.submit(os.replace, tmp_path, path).result()

def claude_read(pool, path):
    fd = pool.submit(os.open, path, os.O_RDONLY).result()
    data = pool.submit(os.read, fd, 1 << 20).result()
    pool.submit(os.close, fd).result()
    return data.decode()

def make_file_text(seed, funcs=40):
    return "".join(
        f"fn f{seed}_{k}() {{\n    // body {k}\n    let a = {k};\n    // end {k}\n}}\n\n"
        for k in range(funcs)
    )

def case_gap_64():
    """64 agents in one claude-style pool process across gaps 1, 5, 30, 120 s.
    Half the agents read at t=0 and sleep for `gap`; during the gap, the other half
    reads and saves multiple waves so newer versions are saved and read well after t=0."""
    gaps = [int(x) for x in os.environ.get("GAPS", "1,5,30,120").split(",")]
    all_ok = True
    for gap_s in gaps:
        d = os.path.join(root, f"gap64-{gap_s}s")
        p, log, log_path = start_daemon(d)
        try:
            nfiles = 16
            for i in range(nfiles):
                open(os.path.join(d, f"f{i}.rs"), "w").write(make_file_text(i, funcs=40))
            time.sleep(0.3)

            pool = concurrent.futures.ThreadPoolExecutor(max_workers=8)
            tags = []
            tags_lock = threading.Lock()
            errors = []

            def slow_agent(a):
                try:
                    fi = a % nfiles
                    fp = os.path.join(d, f"f{fi}.rs")
                    body = claude_read(pool, fp)
                    time.sleep(gap_s)
                    tag = f"SLOW-{a}-"
                    anchor = f"    // body {a % 40}\n"
                    new = body.replace(anchor, f"{anchor}    // {tag}\n", 1)
                    claude_save(pool, fp, new)
                    with tags_lock:
                        tags.append((fi, tag))
                except Exception as e:
                    errors.append(f"slow {a}: {e}")

            def fast_agent(a):
                try:
                    # Wait briefly so slow agents all read V0 first, then save & re-read
                    # during the gap (including right before the slow agents wake up).
                    fi = a % nfiles
                    fp = os.path.join(d, f"f{fi}.rs")
                    time.sleep(min(0.3, gap_s * 0.2))
                    body = claude_read(pool, fp)
                    tag = f"FAST-{a}-"
                    anchor = f"    // body {(a + 16) % 40}\n"
                    new = body.replace(anchor, f"{anchor}    // {tag}\n", 1)
                    claude_save(pool, fp, new)
                    with tags_lock:
                        tags.append((fi, tag))
                    # Re-read the newer version near the end of the gap so V1..Vk are fresh reads.
                    if gap_s >= 5:
                        time.sleep(max(0.1, gap_s - 1.5))
                    claude_read(pool, fp)
                except Exception as e:
                    errors.append(f"fast {a}: {e}")

            threads = [threading.Thread(target=slow_agent, args=(a,)) for a in range(32)]
            threads += [threading.Thread(target=fast_agent, args=(a,)) for a in range(32)]
            for t in threads: t.start()
            for t in threads: t.join()
            pool.shutdown(wait=True)
            time.sleep(1.5)

            lost = dup = markers = 0
            for i in range(nfiles):
                txt = open(os.path.join(d, f"f{i}.rs")).read()
                markers += txt.count("<<<<<<<")
            for fi, tag in tags:
                txt = open(os.path.join(d, f"f{fi}.rs")).read()
                c = txt.count(f"// {tag}\n")
                if c == 0: lost += 1
                elif c > 1: dup += 1
            conflicts = open(log_path).read().count("CONFLICT")
            ok = not errors and len(tags) == 64 and lost == 0 and dup == 0 and markers == 0 and conflicts == 0
            print(
                "ok  " if ok else "FAIL",
                f"gap-64 ({gap_s:3d}s): edits={len(tags)} lost={lost} dup={dup} markers={markers} conflicts={conflicts} errors={errors[:2]}",
                flush=True,
            )
            if not ok:
                all_ok = False
        finally:
            stop_daemon(d, p, log)
            sh(f"sudo rm -rf {d} {d}.log", check=False)
    return all_ok

def case_ki7_single():
    """Single-threaded process adds a line, re-reads, replaces it twice, at 0.1 s and 5 s."""
    all_ok = True
    for gap_s in [0.1, 5.0]:
        d = os.path.join(root, f"ki7-single-{gap_s}")
        p, log, log_path = start_daemon(d)
        try:
            fp = os.path.join(d, "f.txt")
            open(fp, "w").write("one\ntwo\nthree\nfour\nfive\n")
            time.sleep(0.2)
            # Run a dedicated single-threaded child process so pid is cleanly single-threaded.
            code = f"""
import os, time
p = {fp!r}
last = None
for r in range(3):
    time.sleep({gap_s})
    body = open(p).read()
    nxt = f"two\\nMINE {{r}}\\n"
    new = body.replace("two\\n", nxt, 1) if r == 0 else body.replace(last, nxt, 1)
    tmp = f"{{p}}.tmp.{{os.getpid()}}"
    open(tmp, "w").write(new)
    os.replace(tmp, p)
    last = nxt
"""
            subprocess.run([sys.executable, "-c", code], check=True)
            time.sleep(0.5)
            now = open(fp).read()
            ok = now == "one\ntwo\nMINE 2\nthree\nfour\nfive\n"
            print(
                "ok  " if ok else "FAIL",
                f"ki7-single ({gap_s}s): result={now!r}",
                flush=True,
            )
            if not ok:
                all_ok = False
        finally:
            stop_daemon(d, p, log)
            sh(f"sudo rm -rf {d} {d}.log", check=False)
    return all_ok

def case_ki7_pool():
    """Single agent inside an 8-thread pool replaces a line it just added.
    With 1 open/read (certain sample), must be clean at 5 s and 30 s (0.1 s reported as info).
    With an extra O_RDONLY|O_NONBLOCK probe before reading (2 opens/read), reports honestly as info."""
    all_ok = True
    for probes, gap_s, must_clean in [(False, 0.1, False), (False, 5.0, True), (False, 30.0, True), (True, 5.0, False)]:
        label = f"ki7-pool{'-probes' if probes else ''} ({gap_s}s)"
        d = os.path.join(root, f"ki7-pool-{'p' if probes else '1'}-{gap_s}")
        p, log, log_path = start_daemon(d)
        try:
            fp = os.path.join(d, "f.txt")
            open(fp, "w").write("one\ntwo\nthree\nfour\nfive\n")
            time.sleep(0.2)
            # Run in a fresh child process so each gap starts with a clean ProcInfo.
            code = f"""
import concurrent.futures, os, time, uuid
fp = {fp!r}
def claude_read(pool, path):
    if {probes!r}:
        fd = pool.submit(lambda: os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)).result()
        pool.submit(lambda: os.close(fd)).result()
    fd = pool.submit(lambda: os.open(path, os.O_RDONLY | os.O_NOFOLLOW)).result()
    chunks = []
    while True:
        chunk = pool.submit(lambda: os.read(fd, 65536)).result()
        if not chunk: break
        chunks.append(chunk)
    pool.submit(lambda: os.close(fd)).result()
    return b"".join(chunks).decode()

def claude_save(pool, path, text):
    dirp, base = os.path.split(path)
    tmp = os.path.join(dirp, f"{{base}}.tmp.{{os.getpid()}}.{{uuid.uuid4().hex[:12]}}")
    fd = pool.submit(lambda: os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)).result()
    pool.submit(lambda: os.write(fd, text.encode())).result()
    pool.submit(lambda: os.fsync(fd)).result()
    pool.submit(lambda: os.close(fd)).result()
    pool.submit(lambda: os.replace(tmp, path)).result()

pool = concurrent.futures.ThreadPoolExecutor(max_workers=8)
for r in range(3):
    if r > 0:
        time.sleep({gap_s})
    body = claude_read(pool, fp)
    new = body.replace("two\\n", f"two\\nMINE {{r}}\\n", 1) if r == 0 else body.replace(f"MINE {{r-1}}\\n", f"MINE {{r}}\\n", 1)
    claude_save(pool, fp, new)
pool.shutdown(wait=True)
"""
            subprocess.run([sys.executable, "-c", code], check=True)
            time.sleep(0.5)
            now = open(fp).read()
            mines = [l for l in now.splitlines() if l.startswith("MINE ")]
            clean = mines == ["MINE 2"]
            if must_clean:
                if not clean:
                    all_ok = False
                tag = "ok  " if clean else "FAIL"
            else:
                tag = "info"
            print(
                tag,
                f"{label}: lines_remaining={mines} ({'clean' if clean else 'triggered'})",
                flush=True,
            )
        finally:
            stop_daemon(d, p, log)
            sh(f"sudo rm -rf {d} {d}.log", check=False)
    return all_ok

def case_sudden_queue():
    """200 quick saves by an 8-thread pool, followed immediately by a sudden > 2 s queue
    (128 agents reading concurrently and queuing behind the 8-thread pool on 20 files)."""
    d = os.path.join(root, "sudden-queue")
    p, log, log_path = start_daemon(d)
    try:
        nfiles = 20
        for i in range(nfiles):
            open(os.path.join(d, f"f{i}.rs"), "w").write(make_file_text(i, funcs=40))
        open(os.path.join(d, "quick.txt"), "w").write("top\n")
        time.sleep(0.3)

        code = f"""
import concurrent.futures, json, os, threading, time, uuid
d = {d!r}
nfiles = {nfiles}

def claude_read(pool, path):
    fd = pool.submit(lambda: os.open(path, os.O_RDONLY | os.O_NOFOLLOW)).result()
    data = pool.submit(lambda: os.read(fd, 1 << 20)).result()
    pool.submit(lambda: os.close(fd)).result()
    return data.decode()

def claude_save(pool, path, text, slow_ms=0):
    dirp, base = os.path.split(path)
    tmp = os.path.join(dirp, f"{{base}}.tmp.{{os.getpid()}}.{{uuid.uuid4().hex[:12]}}")
    fd = pool.submit(lambda: os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)).result()
    def write_and_sync():
        if slow_ms > 0:
            time.sleep(slow_ms / 1000.0)
        os.write(fd, text.encode())
        os.fsync(fd)
    pool.submit(write_and_sync).result()
    pool.submit(lambda: os.close(fd)).result()
    pool.submit(lambda: os.replace(tmp, path)).result()

pool = concurrent.futures.ThreadPoolExecutor(max_workers=8)
qf = os.path.join(d, "quick.txt")
for k in range(200):
    b = claude_read(pool, qf)
    claude_save(pool, qf, b + f"q{{k}}\\n")

# Sudden queue: 128 agents all read concurrently, then save across the 8-thread pool with
# 250 ms queued save work so read-to-save gaps jump past 3-5 s immediately.
barrier = threading.Barrier(128)
tags = []
lock = threading.Lock()
max_gap = [0.0]

def agent(a):
    fi = a % nfiles
    fp = os.path.join(d, f"f{{fi}}.rs")
    body = claude_read(pool, fp)
    t0 = time.monotonic()
    barrier.wait()
    tag = f"SQ-{{a}}"
    anchor = f"// body {{a % 40}}\\n"
    new = body.replace(anchor, anchor + f"// {{tag}}\\n", 1)
    claude_save(pool, fp, new, slow_ms=250)
    gap = time.monotonic() - t0
    with lock:
        tags.append((fi, tag))
        if gap > max_gap[0]: max_gap[0] = gap

ts = [threading.Thread(target=agent, args=(a,)) for a in range(128)]
for t in ts: t.start()
for t in ts: t.join()
pool.shutdown(wait=True)
print(json.dumps({{"tags": tags, "max_gap": max_gap[0]}}))
"""
        out = subprocess.check_output([sys.executable, "-c", code], text=True)
        import json
        res = json.loads(out.strip().splitlines()[-1])
        time.sleep(1.5)
        lost = dup = markers = 0
        for i in range(nfiles):
            markers += open(os.path.join(d, f"f{i}.rs")).read().count("<<<<<<<")
        for fi, tag in res["tags"]:
            c = open(os.path.join(d, f"f{fi}.rs")).read().count(f"// {tag}\n")
            if c == 0: lost += 1
            elif c > 1: dup += 1
        conflicts = open(log_path).read().count("CONFLICT")
        ok = lost == 0 and dup == 0 and markers == 0 and conflicts == 0 and res["max_gap"] >= 2.0
        print(
            "ok  " if ok else "FAIL",
            f"sudden-queue: edits={len(res['tags'])} max_gap={res['max_gap']:.2f}s lost={lost} dup={dup} markers={markers} conflicts={conflicts}",
            flush=True,
        )
        return ok
    finally:
        stop_daemon(d, p, log)
        sh(f"sudo rm -rf {d} {d}.log", check=False)

def case_hard_mix():
    """Hard mix: ki7-pool agents replacing their own lines at 5 s WHILE a > 2 s queue runs
    in the SAME 8-thread process. Reports both queue lost/dup and ki7 clean/triggered plainly."""
    d = os.path.join(root, "hard-mix")
    p, log, log_path = start_daemon(d)
    try:
        nfiles = 20
        nki = 4
        for i in range(nfiles):
            open(os.path.join(d, f"f{i}.rs"), "w").write(make_file_text(i, funcs=40))
        for k in range(nki):
            open(os.path.join(d, f"ki{k}.txt"), "w").write("one\ntwo\nthree\nfour\nfive\n")
        time.sleep(0.3)

        code = f"""
import concurrent.futures, json, os, threading, time, uuid
d = {d!r}
nfiles = {nfiles}
nki = {nki}

def claude_read(pool, path):
    fd = pool.submit(lambda: os.open(path, os.O_RDONLY | os.O_NOFOLLOW)).result()
    data = pool.submit(lambda: os.read(fd, 1 << 20)).result()
    pool.submit(lambda: os.close(fd)).result()
    return data.decode()

def claude_save(pool, path, text, slow_ms=0):
    dirp, base = os.path.split(path)
    tmp = os.path.join(dirp, f"{{base}}.tmp.{{os.getpid()}}.{{uuid.uuid4().hex[:12]}}")
    fd = pool.submit(lambda: os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o644)).result()
    def write_and_sync():
        if slow_ms > 0:
            time.sleep(slow_ms / 1000.0)
        os.write(fd, text.encode())
        os.fsync(fd)
    pool.submit(write_and_sync).result()
    pool.submit(lambda: os.close(fd)).result()
    pool.submit(lambda: os.replace(tmp, path)).result()

pool = concurrent.futures.ThreadPoolExecutor(max_workers=8)
tags = []
lock = threading.Lock()
max_gap = [0.0]
stop_q = threading.Event()

def queue_wave(w):
    barrier = threading.Barrier(64)
    def agent(a):
        fi = (a + w * 7) % nfiles
        fp = os.path.join(d, f"f{{fi}}.rs")
        body = claude_read(pool, fp)
        t0 = time.monotonic()
        barrier.wait()
        tag = f"HM-{{w}}-{{a}}"
        anchor = f"// body {{(a + w * 13) % 40}}\\n"
        new = body.replace(anchor, anchor + f"// {{tag}}\\n", 1)
        claude_save(pool, fp, new, slow_ms=300)
        gap = time.monotonic() - t0
        with lock:
            tags.append((fi, tag))
            if gap > max_gap[0]: max_gap[0] = gap
    ts = [threading.Thread(target=agent, args=(a,)) for a in range(64)]
    for t in ts: t.start()
    for t in ts: t.join()

def queue_loop():
    w = 0
    while not stop_q.is_set() and w < 4:
        queue_wave(w)
        w += 1

def ki_agent(k):
    fp = os.path.join(d, f"ki{{k}}.txt")
    for r in range(3):
        if r > 0:
            time.sleep(5.0)
        body = claude_read(pool, fp)
        new = body.replace("two\\n", f"two\\nMINE {{r}}\\n", 1) if r == 0 else body.replace(f"MINE {{r-1}}\\n", f"MINE {{r}}\\n", 1)
        claude_save(pool, fp, new)

qt = threading.Thread(target=queue_loop)
kts = [threading.Thread(target=ki_agent, args=(k,)) for k in range(nki)]
qt.start()
time.sleep(0.5)
for t in kts: t.start()
for t in kts: t.join()
stop_q.set()
qt.join()
pool.shutdown(wait=True)
print(json.dumps({{"tags": tags, "max_gap": max_gap[0]}}))
"""
        out = subprocess.check_output([sys.executable, "-c", code], text=True)
        import json
        res = json.loads(out.strip().splitlines()[-1])
        time.sleep(1.5)
        lost = dup = markers = 0
        for i in range(nfiles):
            markers += open(os.path.join(d, f"f{i}.rs")).read().count("<<<<<<<")
        for fi, tag in res["tags"]:
            c = open(os.path.join(d, f"f{fi}.rs")).read().count(f"// {tag}\n")
            if c == 0: lost += 1
            elif c > 1: dup += 1
        ki_clean = ki_trig = 0
        for k in range(nki):
            mines = [l for l in open(os.path.join(d, f"ki{k}.txt")).read().splitlines() if l.startswith("MINE ")]
            if mines == ["MINE 2"]: ki_clean += 1
            else: ki_trig += 1
        conflicts = open(log_path).read().count("CONFLICT")
        ok = lost == 0 and dup == 0 and markers == 0 and conflicts == 0
        print(
            "ok  " if ok else "FAIL",
            f"hard-mix: queue_edits={len(res['tags'])} max_gap={res['max_gap']:.2f}s lost={lost} dup={dup} markers={markers} conflicts={conflicts} ki7_clean={ki_clean}/{nki} ki7_triggered={ki_trig}/{nki}",
            flush=True,
        )
        return ok
    finally:
        stop_daemon(d, p, log)
        sh(f"sudo rm -rf {d} {d}.log", check=False)

def case_undo_checkout():
    """Verify explicit undo and git checkout still revert cleanly under clock-free infer."""
    d = os.path.join(root, "undo-checkout")
    sh(f"sudo rm -rf {d} {d}.log")
    os.makedirs(d, exist_ok=True)
    sh("git init -q && git config user.email t@t && git config user.name t", cwd=d)
    fp = os.path.join(d, "f.txt")
    v0 = "one\ntwo\nthree\nfour\nfive\n"
    open(fp, "w").write(v0)
    sh("git add f.txt && git commit -q -m init", cwd=d)
    p, log, log_path = start_daemon(d, clean=False)
    try:
        # 1. Explicit undo by the same single-thread process after reading head.
        code = f"""
import os, time
p = {fp!r}
v0 = open(p).read()
v1 = v0.replace("two\\n", "two\\nADDED\\n", 1)
open(p, "w").write(v1)
time.sleep(0.3)
_ = open(p).read()
open(p, "w").write(v0)
"""
        subprocess.run([sys.executable, "-c", code], check=True)
        time.sleep(0.5)
        after_undo = open(fp).read()
        ok1 = after_undo == v0

        # 2. Peer adds a line, then `git checkout -- f.txt` reverts to committed v0.
        open(fp, "w").write(v0.replace("three\n", "three\nTEMP\n", 1))
        time.sleep(0.3)
        sh("git checkout -- f.txt", cwd=d)
        time.sleep(0.5)
        after_co = open(fp).read()
        ok2 = after_co == v0
        ok = ok1 and ok2
        print("ok  " if ok else "FAIL", f"undo-checkout: undo={ok1} ({after_undo!r}) git_checkout={ok2} ({after_co!r})", flush=True)
        return ok
    finally:
        stop_daemon(d, p, log)
        sh(f"sudo rm -rf {d} {d}.log", check=False)

def case_hot_replace():
    """32 agents in one process doing constant-line-count replacements on 4 hot files (2,048 saves).
    Every version has the exact same line count (abs_diff == 0) and distinct non-adjacent slots,
    testing worst-case infer cost with zero expected conflicts."""
    d = os.path.join(root, "hot-replace")
    p, log, log_path = start_daemon(d)
    try:
        nfiles = 4
        nagents = 32
        waves = 16
        calls = waves * nfiles
        nslots = nagents * waves
        for i in range(nfiles):
            body = "".join(f"// sep {k}a\nslot {k}: init\n// sep {k}b\n" for k in range(nslots))
            open(os.path.join(d, f"h{i}.txt"), "w").write(body)
        time.sleep(0.3)

        t0 = time.monotonic()
        def worker(a):
            for c in range(calls):
                fi = (a + c) % nfiles
                w = c // nfiles
                slot = a * waves + w
                fp = os.path.join(d, f"h{fi}.txt")
                body = open(fp).read()
                old_ln = f"slot {slot}: init\n"
                new_ln = f"slot {slot}: rev-{a}-{w}\n"
                new = body.replace(old_ln, new_ln, 1)
                tmp = f"{fp}.tmp.{a}.{c}"
                open(tmp, "w").write(new)
                os.replace(tmp, fp)

        ts = [threading.Thread(target=worker, args=(a,)) for a in range(nagents)]
        for t in ts: t.start()
        for t in ts: t.join()
        wall = time.monotonic() - t0
        # Wait until all 4 files stop changing for 1 s so we measure true daemon catch-up time.
        t_done = time.monotonic()
        def stamps():
            return [(os.stat(os.path.join(d, f"h{i}.txt")).st_ino, os.stat(os.path.join(d, f"h{i}.txt")).st_mtime_ns) for i in range(nfiles)]
        last_st, quiet = stamps(), time.monotonic()
        while time.monotonic() - quiet < 1.0 and time.monotonic() - t_done < 60.0:
            time.sleep(0.02)
            cur = stamps()
            if cur != last_st:
                last_st, quiet = cur, time.monotonic()
        behind_ms = int((quiet - t_done) * 1000)

        wrong = markers = 0
        for i in range(nfiles):
            txt = open(os.path.join(d, f"h{i}.txt")).read()
            markers += txt.count("<<<<<<<")
            for a in range(nagents):
                for w in range(waves):
                    slot = a * waves + w
                    want_ln = f"slot {slot}: rev-{a}-{w}\n"
                    if txt.count(want_ln) != 1:
                        wrong += 1
        conflicts = open(log_path).read().count("CONFLICT")
        ok = wrong == 0 and markers == 0 and conflicts == 0
        rate = (nagents * calls) / max(wall, 0.001)
        print(
            "ok  " if ok else "FAIL",
            f"hot-replace: saves={nagents*calls} wall={wall:.2f}s ({rate:.0f} edits/s) behind={behind_ms}ms wrong={wrong} markers={markers} conflicts={conflicts}",
            flush=True,
        )
        return ok
    finally:
        stop_daemon(d, p, log)
        sh(f"sudo rm -rf {d} {d}.log", check=False)

CASES = [
    ("gap-64", case_gap_64),
    ("ki7-single", case_ki7_single),
    ("ki7-pool", case_ki7_pool),
    ("sudden-queue", case_sudden_queue),
    ("hard-mix", case_hard_mix),
    ("undo-checkout", case_undo_checkout),
    ("hot-replace", case_hot_replace),
]

all_ok = True
for name, fn in CASES:
    if want and want != name:
        continue
    if not fn():
        all_ok = False
sys.exit(not all_ok)
