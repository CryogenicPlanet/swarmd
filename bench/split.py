#!/usr/bin/env python3
"""Splits the official tests in two halves: split.py <checkout of tc39/test262> <folder>. The agents get <folder>/given.
The score comes from <folder>/hidden, which they never see. Left out: modules, internationalization, proposals (staging),
and tests that need several engines or threads, or a host object ($262). Also those in slow.txt: they take so long on the
untouched interpreter that they may or may not make the 5-second limit."""
import hashlib, os, re, shutil, sys
src, out = sys.argv[1:3]; lists = {"given": [], "hidden": []}
slow = set(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "slow.txt")).read().split())
for folder, _, files in os.walk(src + "/test"):
    for f in files:
        path = os.path.join(folder, f); name = os.path.relpath(path, src + "/test")
        if not f.endswith(".js") or "_FIXTURE" in f or name in slow or name.startswith(("intl402", "staging", "harness")): continue
        text = open(path, encoding="utf8", errors="replace").read(); meta = (re.search(r"/\*---(.*?)---\*/", text, re.S) or [0, ""])[1]
        if re.search(r"flags:.*(module|CanBlock)", meta) or "$262" in text or re.search(r"dynamic-import|cross-realm|IsHTMLDDA|detachArrayBuffer\.js|atomicsHelper|testIntl", meta): continue
        lists["given" if hashlib.md5(name.encode()).digest()[0] % 2 else "hidden"].append(name)
for half, names in lists.items():
    shutil.copytree(src + "/harness", f"{out}/{half}/harness", dirs_exist_ok=True)
    for n in names: os.makedirs(os.path.dirname(f"{out}/{half}/test/{n}"), exist_ok=True); shutil.copyfile(f"{src}/test/{n}", f"{out}/{half}/test/{n}")
    open(f"{out}/{half}/list.txt", "w").write("\n".join(sorted(names)) + "\n"); print(half, len(names))
