#!/usr/bin/env python3
"""An agent replaces its own line again and again, through a temp file. A program it just started has a copy of
that file and closes it last, while the agent is on a processor, so /proc can't say what the agent is doing.
swarmd has been held up shortly before, so versions read long ago count again as what a save was made from,
except those the same thread has saved over since. For that it must know whose save this is.
Last, with nothing held up: an agent adds a line and changes it 0.1 s later, having looked again.
Usage: sudo python3 test/busy.py <scratch dir> [swarmd] [rounds]"""
import os, signal, subprocess as sp, sys, time
d = os.path.abspath(sys.argv[1]); B = os.path.abspath(sys.argv[2] if len(sys.argv) > 2 else os.path.join(os.path.dirname(__file__), "../target/release/swarmd"))
rounds = int(sys.argv[3]) if len(sys.argv) > 3 else 10
total = 0
for helper, jam in ((False, True), (True, True), (False, False)):
    sp.run(["rm", "-rf", d]); os.makedirs(d); sp.run(["git", "init", "-q", d]); f = d + "/f.txt"
    open(f, "w").write("".join(f"line {i}\n" for i in range(40)))
    log = open(d + ".log", "w"); p = sp.Popen([B, "watch", d], stdout=log, stderr=log, env={**os.environ, "SWARM_DEBUG": "1"})
    for _ in range(200):
        if "swarmd: watching" in open(d + ".log").read(): break
        time.sleep(0.05)
    else: sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
    bad = 0
    try:
        for n in range(rounds + 1):
            if not n and not jam:
                was = open(f).read(); continue
            if n and not jam:
                # A new line, then the same line changed a moment later: in place and by rename.
                # Each text is read once and saved from once; the look at the result is the next
                # round's read. A second read of one text would look like a second agent's.
                for i, word in enumerate(("first", "then")):
                    new = "".join(l for l in was.splitlines(1) if not l.startswith("mine ")).replace("line 20\n", f"line 20\nmine {n} {word}\n")
                    to = f if n % 2 else f + ".tmp"
                    with open(to, "w") as t: t.write(new)
                    if to != f: os.rename(to, f)
                    time.sleep(0.1 if i == 0 else 0.3)
                    was = open(f).read()
                got = [l.strip() for l in was.splitlines() if l.startswith("mine ")]
                bad += got != [f"mine {n} then"]
                if got != [f"mine {n} then"] and bad < 3: print("  round", n, got)
                continue
            if n:
                p.send_signal(signal.SIGSTOP); time.sleep(0.2); p.send_signal(signal.SIGCONT); time.sleep(0.1)
            was = open(f).read()
            new = "".join(l for l in was.splitlines(1) if not l.startswith("mine ")).replace("line 20\n", f"line 20\nmine {n}\n")
            t = open(f + ".tmp", "w"); t.write(new); t.flush()
            kid = helper and os.fork()
            if helper and not kid: time.sleep(0.03); os._exit(0)
            t.close(); end = time.monotonic() + 0.08
            while time.monotonic() < end: pass
            os.rename(f + ".tmp", f)
            if kid: os.waitpid(kid, 0)
            time.sleep(0.25 if n else 2.5)  # the first version is long ago for all later rounds
            got = [l.strip() for l in open(f) if l.startswith("mine ")]
            bad += got != [f"mine {n}"]
            if got != [f"mine {n}"] and bad < 3: print("  round", n, got)
    finally:
        p.terminate(); p.wait()
    total += bad
    what = "changed at once:   " if not jam else "closed by a helper:" if helper else "closed by itself:  "
    print("FAIL" if bad else "ok  ", what, f"{bad} of {rounds + bool(jam)} saves merged with the wrong version")
sys.exit(total > 0)
