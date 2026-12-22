#!/usr/bin/env python3
"""kill_forensic.py <scratch dir> [swarmd] [rounds=4] [pause_ms=15]
Kills swarmd with SIGKILL under colliding in-place load (16 writers on 4 files, SWARM_TRACE=1)
and classifies every writer's last edit finished >100 ms before the kill:
  - in_tree: present (or superseded by a newer edit of the same writer) on disk
  - in_w / in_conf / in_trace: missing from tree, found in .git/swarmd/w*, conflict-*, or trace.jsonl
  - nowhere: missing from tree AND absent from w*, conflict-*, and trace.jsonl (lost from RAM queue)
Runs both `stop` (SIGSTOP writers at kill -> isolates pre-kill RAM-only loss) and `cont` (writers run
200 ms after kill without a daemon -> includes post-kill overwrites). Needs sudo."""
import glob, os, random, signal, subprocess, sys, time

S = os.path.abspath(sys.argv[1])
B = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 4
PAUSE_S = (int(sys.argv[4]) if len(sys.argv) > 4 else 15) / 1000.0
MODES = sys.argv[5:] or ["stop", "cont"]

WRITER_CODE = r"""
import os, sys, time
f = sys.argv[1]; wid = int(sys.argv[2]); logp = sys.argv[3]; pause = float(sys.argv[4])
tag_prefix = f"SLOT-{wid}-"
seq = 0
with open(logp, "w", buffering=1) as lf:
    while True:
        try:
            txt = open(f).read()
        except OSError:
            continue
        time.sleep(pause)
        seq += 1
        new_line = f"{tag_prefix}{seq}"
        lines = txt.splitlines()
        out = [new_line if l.startswith(tag_prefix) else l for l in lines]
        if new_line not in out:
            out.append(new_line)
        fd = os.open(f, os.O_WRONLY | os.O_TRUNC)
        os.write(fd, ("\n".join(out) + "\n").encode())
        os.close(fd)
        lf.write(f"{seq} {time.time():.6f}\n")
"""

def run_mode(mode):
    stop_at_kill = (mode == "stop")
    tot = dict(pre100=0, in_tree=0, miss=0, in_w=0, in_c=0, in_tr=0, nowhere=0, post_writes=0, w_files=0, lags=[])
    os.makedirs(S, exist_ok=True)
    for r in range(ROUNDS):
        d = os.path.join(S, f"kf-{mode}-{r}")
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"], check=False)
        os.makedirs(os.path.join(d, ".git"), exist_ok=True)
        for fi in range(4):
            with open(os.path.join(d, f"f{fi}.txt"), "w") as fp:
                for w in range(16):
                    if w % 4 == fi:
                        fp.write(f"SLOT-{w}-0\n")
        lf = open(d + ".log", "w+")
        dm = subprocess.Popen(["sudo", "env", "SWARM_TRACE=1", B, "watch", d], stdout=lf, stderr=lf)
        for _ in range(100):
            if "swarmd: watching" in open(d + ".log").read():
                break
            time.sleep(0.05)
        else:
            sys.exit(f"NOT RUN: daemon did not start: {open(d + '.log').read()}")
        t_start = time.time()
        procs, wlogs = [], []
        for w in range(16):
            wl = f"{d}.w{w}.log"
            wlogs.append(wl)
            procs.append(subprocess.Popen([sys.executable, "-c", WRITER_CODE,
                                           os.path.join(d, f"f{w % 4}.txt"), str(w), wl, str(PAUSE_S)]))
        time.sleep(random.uniform(0.5, 0.9))
        dpid = subprocess.check_output(["pgrep", "-f", f"^[^ ]*swarmd watch {d}$"]).decode().split()[0]
        if stop_at_kill:
            for p in procs:
                try: os.kill(p.pid, signal.SIGSTOP)
                except OSError: pass
        t_kill = time.time()
        subprocess.run(["sudo", "kill", "-KILL", dpid], check=False)
        dm.wait(timeout=5)
        if not stop_at_kill:
            time.sleep(0.20)
        for p in procs:
            try: os.kill(p.pid, signal.SIGKILL)
            except OSError: pass
            p.wait()

        tree_text = "\n".join(open(os.path.join(d, f"f{fi}.txt"), errors="ignore").read() for fi in range(4))
        w_paths = glob.glob(os.path.join(d, ".git/swarmd/w*"))
        c_paths = glob.glob(os.path.join(d, ".git/swarmd/conflict-*"))
        tot["w_files"] += len(w_paths)
        w_text = "\n".join(open(fp, errors="ignore").read() for fp in w_paths)
        c_text = "\n".join(open(fp, errors="ignore").read() for fp in c_paths)
        tr_path = os.path.join(d, ".git/swarmd/trace.jsonl")
        tr_text = open(tr_path, errors="ignore").read() if os.path.exists(tr_path) else ""

        for w in range(16):
            w_seqs = [(int(l.split()[0]), float(l.split()[1])) for l in open(wlogs[w]).read().splitlines()]
            tot["post_writes"] += sum(1 for _, t in w_seqs if t > t_kill)
            pre100 = [x for x in w_seqs if x[1] < t_kill - 0.100]
            if not pre100:
                continue
            tot["pre100"] += 1
            seq, _ = pre100[-1]
            best_tr = next((s for s, _ in reversed(w_seqs) if f"SLOT-{w}-{s}" in tr_text), 0)
            tr_ts = next((t for s, t in w_seqs if s == best_tr), t_start)
            tot["lags"].append((t_kill - tr_ts) * 1000.0)
            got = 0
            for ln in tree_text.splitlines():
                if ln.startswith(f"SLOT-{w}-"):
                    try: got = max(got, int(ln.split("-")[2]))
                    except ValueError: pass
            if got >= seq:
                tot["in_tree"] += 1
            else:
                tot["miss"] += 1
                tok = f"SLOT-{w}-{seq}"
                fw, fc, ft = tok in w_text, tok in c_text, tok in tr_text
                tot["in_w"] += fw; tot["in_c"] += fc; tot["in_tr"] += ft
                if not (fw or fc or ft):
                    tot["nowhere"] += 1
        subprocess.run(["sudo", "rm", "-rf", d, d + ".log"] + wlogs, check=False)
    avg_lag = sum(tot["lags"]) / len(tot["lags"]) if tot["lags"] else 0.0
    print(f"kill_forensic mode={mode:4s} pause={int(PAUSE_S*1000)}ms rounds={ROUNDS}: "
          f"pre100={tot['pre100']} in_tree={tot['in_tree']} miss={tot['miss']} "
          f"(in_w={tot['in_w']} in_conf={tot['in_c']} in_trace={tot['in_tr']} nowhere={tot['nowhere']}) "
          f"avg_trace_lag={avg_lag:.0f}ms post_writes={tot['post_writes']} w_files={tot['w_files']}")

for m in MODES:
    run_mode(m)
