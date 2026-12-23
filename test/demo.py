#!/usr/bin/env python3
"""The same 12 agents fill in one file, once in a plain folder and once in a folder swarmd watches.
Usage: demo.py <swarmd-bin> [scratch-dir] [--record out.json]    Needs sudo. Takes about 10 seconds.
Each agent is a process of its own: it reads the file, thinks for a moment, and saves its one
function with a temp file and a rename, the way editors and coding agents do."""
import json, os, random, shutil, subprocess, sys, tempfile, time

NAMES = "add remove total coupon tax shipping refund invoice stock search login export".split()
TODO, DONE = "function {}() {{ /* todo */ }}", "function {}() {{ return done('{}') }}"

def agent(path, name, seed):
    r = random.Random(seed)
    time.sleep(r.uniform(0, 2.5))
    text = open(path).read()
    time.sleep(r.uniform(0.6, 2.5))
    text = text.replace(TODO.format(name), DONE.format(name, name))
    tmp = f"{path}.{name}.tmp"
    with open(tmp, "w") as f: f.write(text)
    os.rename(tmp, path)

def state(path):
    text = open(path).read()
    return [DONE.format(n, n) in text for n in NAMES]

def main():
    args = sys.argv[1:]
    out = args.pop(args.index("--record") + 1) if "--record" in args else None
    if out: args.remove("--record")
    if not args: sys.exit(__doc__)
    swarmd, scratch = os.path.abspath(args[0]), args[1] if len(args) > 1 else os.path.expanduser("~")
    top = tempfile.mkdtemp(prefix="swarmd-demo-", dir=scratch)
    dirs = {"plain": f"{top}/plain", "swarmd": f"{top}/swarmd"}
    for d in dirs.values():
        os.mkdir(d); subprocess.run(["git", "init", "-q", d], check=True)
        open(f"{d}/shop.js", "w").write("\n\n".join(TODO.format(n) for n in NAMES) + "\n")
    log = open(f"{top}/swarmd.log", "w+")
    daemon = subprocess.Popen(["sudo", swarmd, "watch", dirs["swarmd"]], stdout=log, stderr=log)
    try:
        for _ in range(200):
            if "swarmd: watching" in open(log.name).read(): break
            time.sleep(0.05)
        else: sys.exit("swarmd did not start: " + open(log.name).read())
        time.sleep(0.3)
        seed, pids, seen = 7, [], {w: [] for w in dirs}
        t0 = time.monotonic()
        for d in dirs.values():
            for i, n in enumerate(NAMES):
                pid = os.fork()
                if pid == 0:
                    agent(f"{d}/shop.js", n, seed * 100 + i); os._exit(0)
                pids.append(pid)
        tty, drawn, end = sys.stdout.isatty(), False, None
        while end is None or time.monotonic() < end:
            pids = [p for p in pids if os.waitpid(p, os.WNOHANG) == (0, 0)]
            if not pids and end is None: end = time.monotonic() + 0.4
            now = round(time.monotonic() - t0, 3)
            for w, d in dirs.items():
                s = state(f"{d}/shop.js")
                if not seen[w] or seen[w][-1][1] != s: seen[w].append([now, s])
            if tty: drawn = draw(seen, now, drawn)
            time.sleep(0.02)
        if not tty: draw(seen, now, False)
        ok = {w: sum(state(f"{d}/shop.js")) for w, d in dirs.items()}
        print(f"\nPlain folder: {ok['plain']} of 12 edits are left.  With swarmd: {ok['swarmd']} of 12.")
        if out: json.dump({"names": NAMES, "seen": seen}, open(out, "w"))
    finally:
        subprocess.run(["sudo", "pkill", "-f", f"^[^ ]*swarmd[^ ]* watch {dirs['swarmd']}$"])
        daemon.wait(timeout=10); shutil.rmtree(top, ignore_errors=True)
        subprocess.run(["sudo", "rm", "-rf", top])
    sys.exit(ok["swarmd"] != 12)

def draw(seen, now, again):
    if again: print(f"\033[{len(NAMES) + 2}A", end="")
    print(f"\033[K{'plain folder':<28}with swarmd        {now:4.1f} s\n\033[K")
    for i, n in enumerate(NAMES):
        cell = []
        for w in ("plain", "swarmd"):
            had = any(s[i] for _, s in seen[w]); has = seen[w][-1][1][i]
            cell.append(("\033[32m", f"{n}() done") if has else ("\033[31m", f"{n}() LOST") if had else ("\033[2m", f"{n}() ..."))
        print("\033[K" + "".join(f"{c}{t:<28}\033[0m" for c, t in cell))
    return True

main()
