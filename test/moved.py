#!/usr/bin/env python3
"""A file is moved, and then somebody saves under its old name. An edit of the old text by a program that
read the file before it was moved goes into the moved file, as in a git merge. Anything else stays where
it was put: a new file, a copy, or a new version next to a backup.
usage: moved.py <swarmd> <empty folder> [longest wait in seconds]"""
import os, shutil, subprocess, sys, threading, time
B, S = os.path.realpath(sys.argv[1]), os.path.realpath(sys.argv[2])
WAITS = [w for w in (.2, 3, 30) if w <= float((sys.argv[3:] or [30])[0])]
old = "".join(f"export function part{i}() {{ return {i}; }}\n" for i in range(12))
edit = old.replace("return 5;", "return 555;")
peer = old.replace("return 9;", "return 999;")
both = edit.replace("return 9;", "return 999;")
shim = "export * from './g.js';\n"
half = "".join(old.splitlines(True)[:6]) + "import './g.js';\n"
# A program that reads the file (or not), waits for us, and saves by rename or in place.
PROG = """import os, sys, time
f, reads, how, at_once = sys.argv[1:4] + [sys.argv[4] == "1"]
if reads == '1': open(f).read()
print('ready', flush=True); sys.stdin.readline(); text = sys.stdin.read()
if not os.path.isdir(os.path.dirname(f)):
    os.makedirs(os.path.dirname(f)); at_once or time.sleep(.1)
t = f + '.tmp' if how == 'rename' else f
open(t, 'w').write(text)
if t != f: os.rename(t, f)
"""
bad, lock, n = [], threading.Lock(), 0
D = f"{S}/moved"; shutil.rmtree(D, ignore_errors=True); os.makedirs(D); subprocess.run(["git", "init", "-q", D])
read = lambda p: open(p).read() if os.path.exists(p) else None
NAMES = {old: "the old text", edit: "the edit", peer: "the peer's edit", both: "both edits", shim: "the shim", half: "the half", None: "missing"}
def check(name, d, want):
    global n
    got = {k: read(f"{d}/{k}") for k in want}
    with lock:
        n += 1
        if got != want:
            bad.append(name); print(f"WRONG {name}: " + ", ".join(f"{k} is {NAMES.get(got[k], repr(got[k])[:60])}, not {NAMES.get(want[k], '?')}" for k in want if got[k] != want[k]), flush=True)
def late(name, text, reads, how, wait, want, to="g.js", peers=False, sub=False, at_once=False, then=None, by=None):
    d = f"{D}/{name}"; src = f"{d}/src" if sub else d; f = f"{src}/f.js"
    p = subprocess.Popen([sys.executable, "-c", PROG, f, str(int(reads)), how, str(int(at_once))], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True); p.stdout.readline()
    if by: subprocess.run(["bash", "-c", by], cwd=d, check=True)
    else: subprocess.run(["mv", "src", "lib"] if sub else ["mv", "f.js", to], cwd=d, check=True)
    if then: subprocess.run([sys.executable, "-c", f"open('f.js','w').write({then!r})"], cwd=d, check=True)
    if peers:
        time.sleep(.3); subprocess.run([sys.executable, "-c", f"t=open('{to}').read().replace('return 9;','return 999;'); open('{to}','w').write(t)"], cwd=d, check=True)
    time.sleep(wait); p.stdin.write("\n" + text); p.stdin.close(); p.wait(); time.sleep(2)
    # Written in the same instant as its folder, we cannot know by whom. Then both files stay.
    if at_once and read(f"{d}/src/f.js") == edit: want = {"src/f.js": edit, "lib/f.js": old}
    check(name, d, want)
def shell(name, cmd, want):
    d = f"{D}/{name}"; r = subprocess.run(["bash", "-c", cmd], cwd=d, capture_output=True, text=True); time.sleep(2)
    if r.returncode: print(f"{name}: {r.stderr.strip()[:120]}", flush=True)
    check(name, d, want)
jobs = []
def add(fn, name, *a, sub=False, **k):
    src = f"{D}/{name}/src" if sub else f"{D}/{name}"; os.makedirs(src); open(f"{src}/f.js", "w").write(old)
    if fn is late: k["sub"] = sub
    jobs.append(threading.Thread(target=fn, args=(name, *a), kwargs=k))
for w in WAITS:
    for how in ("rename", "inplace"):
        t = f"{how}-{w}s"
        add(late, f"edit-{t}", edit, True, how, w, {"f.js": None, "g.js": edit})
        add(late, f"edit-with-peer-{t}", edit, True, how, w, {"f.js": None, "g.js": both}, peers=True)
        add(late, f"folder-moved-{t}", edit, True, how, w, {"src/f.js": None, "lib/f.js": edit}, sub=True)
        add(late, f"folder-moved-at-once-{t}", edit, True, how, w, {"src/f.js": None, "lib/f.js": edit}, sub=True, at_once=True)
        add(late, f"shim-{t}", shim, True, how, w, {"f.js": shim, "g.js": old})
        add(late, f"edit-past-a-shim-{t}", edit, True, how, w, {"f.js": shim, "g.js": edit}, then=shim)
        add(late, f"edit-past-a-half-{t}", edit, True, how, w, {"f.js": half, "g.js": edit}, then=half)
        add(late, f"rewritten-by-way-of-a-temp-file-{t}", edit, True, how, w, {"f.js": both}, by="mv f.js t.js; sed 's/return 9;/return 999;/' t.js > f.js; rm t.js")
        add(late, f"rewritten-from-a-backup-{t}", edit, True, how, w, {"f.js": both, "f.js.bak": old}, by="mv f.js f.js.bak; sed 's/return 9;/return 999;/' f.js.bak > f.js")
        add(late, f"half-{t}", half, True, how, w, {"f.js": half, "g.js": old})
        add(late, f"never-read-{t}", edit, False, how, w, {"f.js": edit, "g.js": old})
        for b in ("f.js.bak", "f.old.js", "f.js~", "f.js.orig"):
            add(late, f"backup-{b}-{t}", edit, True, how, w, {"f.js": edit, b: old}, to=b)
sed = "s/return 5;/return 555;/"
add(shell, "perl-backup", f"perl -i.bak -pe '{sed}' f.js", {"f.js": edit, "f.js.bak": old})
add(shell, "perl-backup-folder", f"mkdir bak; perl -i'bak/*' -pe '{sed}' f.js", {"f.js": edit, "bak/f.js": old})
add(shell, "sed-backup", f"sed -i.bak '{sed}' f.js", {"f.js": edit, "f.js.bak": old})
add(shell, "sed-old-folder", f"mkdir old; mv f.js old/; sed '{sed}' old/f.js > f.js", {"f.js": edit, "old/f.js": old})
add(shell, "copy-back", "mv f.js g.js; cp g.js f.js", {"f.js": old, "g.js": old})
add(shell, "copy-back-and-edit", f"mv f.js g.js; cp g.js f.js && sed -i '{sed}' f.js", {"f.js": edit, "g.js": old})
add(shell, "sed-from-the-new-name", f"mv f.js g.js; sed '{sed}' g.js > f.js", {"f.js": edit, "g.js": old})
agent = "import subprocess,sys; open('f.js').read(); subprocess.run(['bash','-c',sys.argv[1]],check=True)"
add(shell, "agent-runs-git-checkout", f"sed '{sed}' f.js > x; h=$(git hash-object -w x); rm x; python3 -c \"{agent}\" \"mv f.js g.js; git cat-file blob $h > f.js\"", {"f.js": edit, "g.js": old})
add(shell, "there-and-back", f"mv f.js g.js; mv g.js f.js; sed -i '{sed}' f.js", {"f.js": edit, "g.js": None})
add(shell, "git-mv-and-checkout", "git add f.js; git mv f.js g.js; git show :./g.js > f.js", {"f.js": old, "g.js": old})
log = open(D + ".log", "w"); w = subprocess.Popen(["sudo", "-n", B, "watch", D], stdout=log, stderr=log)
while "watching" not in open(D + ".log").read(): time.sleep(.05)
time.sleep(.3); [t.start() for t in jobs]; [t.join() for t in jobs]
subprocess.run(["sudo", "-n", "pkill", "-f", f"^[^ ]*swarmd watch {D}$"]); w.wait()
if not bad: shutil.rmtree(D, ignore_errors=True)
print(f"{n - len(bad)} of {n} cases right"); sys.exit(bool(bad) or n != len(jobs))
