"""utf8.py <empty folder> [swarmd]: concurrent writers on files containing multi-byte UTF-8
(pairs sharing a first byte like é/ü, 日/本, →/←, 👍/👎 and pairs sharing a last byte like é/©, 本/€, 🚀/😀).
Exercises both add_line and splice_merge/sync_changed. Daemon must stay alive and keep every edit. Needs sudo."""
import os, subprocess, sys, time

d = os.path.abspath(sys.argv[1])
b = os.path.abspath((sys.argv[2:] or ["target/release/swarmd"])[0])
os.makedirs(d + "/.git", exist_ok=True)
bad = 0

base1 = "aé\né\nxé\nx→ b\n// © a\nxé\n©\n// é a\n"
base2 = "b\n日本\n本\n👍\n👍\né\nx©\n"
base3 = "fn f() {\n    // é ü © ¡\n    let a = 1;\n    // 日本 本 €\n    let b = 2;\n    // → ← 👍 👎 🚀 😀\n}\n"

open(f"{d}/a.rs", "w", encoding="utf-8").write(base1)
open(f"{d}/b.rs", "w", encoding="utf-8").write(base2)
open(f"{d}/c.rs", "w", encoding="utf-8").write(base3)

pidfile = d + ".pid"
log = open(d + ".log", "w+")
w = subprocess.Popen(
    ["sudo", "sh", "-c", 'echo $$ > "$1"; exec "$2" watch "$3"', "_", pidfile, b, d],
    stdout=log, stderr=log,
)
for _ in range(200):
    if os.path.exists(pidfile) and os.path.getsize(pidfile) > 0 and "swarmd: watching" in open(d + ".log").read():
        break
    time.sleep(0.05)
else:
    sys.exit("NOT RUN, no daemon: " + open(d + ".log").read())
dpid = int(open(pidfile).read().strip())
time.sleep(0.3)

def concurrent_edit(path, edit1, edit2):
    """Two separate processes read the same base, then both write concurrently."""
    code = (
        "import sys\n"
        "p, old, new = sys.argv[1], sys.argv[2], sys.argv[3]\n"
        "b = open(p, encoding='utf-8').read()\n"
        "print('ready', flush=True)\n"
        "sys.stdin.readline()\n"
        "assert old in b, f'missing {old!r} in {b!r}'\n"
        "open(p, 'w', encoding='utf-8').write(b.replace(old, new, 1))\n"
    )
    p1 = subprocess.Popen([sys.executable, "-c", code, path, edit1[0], edit1[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    p2 = subprocess.Popen([sys.executable, "-c", code, path, edit2[0], edit2[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    assert p1.stdout.readline().strip() == "ready"
    assert p2.stdout.readline().strip() == "ready"
    p1.stdin.write("\n"); p1.stdin.flush()
    p1.wait()
    p2.stdin.write("\n"); p2.stdin.flush()
    p2.wait()
    assert p1.returncode == 0 and p2.returncode == 0
    time.sleep(0.5)

try:
    # 1. Exact add_line reproducer (single-line insertion against multi-line additions in head).
    concurrent_edit(
        f"{d}/a.rs",
        ("xé\nx→ b\n// © a\nxé\n", "xé\n👍\n©\nx→ b\n// © a\n本\nxé\n"),
        ("aé\n", "né24\naé\n"),
    )
    now1 = open(f"{d}/a.rs", encoding="utf-8").read()
    ok1 = now1.count("né24\n") == 1 and now1.count("👍\n") == 1 and now1.count("本\n") == 1 and "<<<<<<<" not in now1
    bad += not ok1
    print("ok  " if ok1 else "FAIL", f"1 (add_line UTF-8): né24={now1.count('né24')} 👍={now1.count('👍')} 本={now1.count('本')}")

    # 2. Exact splice_merge/sync_changed reproducer.
    concurrent_edit(
        f"{d}/b.rs",
        ("b\n日本\n本\n👍\n👍\n", "b\n// é a\n日本\n日本\n本\n👍\n本\n👍\n"),
        ("é\nx©\n", "é\nné588\nx©\n"),
    )
    now2 = open(f"{d}/b.rs", encoding="utf-8").read()
    ok2 = now2.count("// é a\n") == 1 and now2.count("né588\n") == 1 and "<<<<<<<" not in now2
    bad += not ok2
    print("ok  " if ok2 else "FAIL", f"2 (splice_merge UTF-8): // é a={now2.count('// é a')} né588={now2.count('né588')}")

    # 3. Shared-first-byte and shared-last-byte replacements + insertions in a Rust file.
    concurrent_edit(
        f"{d}/c.rs",
        ("    // é ü © ¡\n", "    // ü é ¡ ©\n    let café = 1;\n"),
        ("    // → ← 👍 👎 🚀 😀\n", "    // → ← 👍 👎 🚀 😀\n    // 本 € 👎 😀\n"),
    )
    now3 = open(f"{d}/c.rs", encoding="utf-8").read()
    ok3 = now3.count("let café = 1;\n") == 1 and now3.count("// 本 € 👎 😀\n") == 1 and "<<<<<<<" not in now3
    bad += not ok3
    print("ok  " if ok3 else "FAIL", f"3 (Rust UTF-8): café={now3.count('let café = 1;')} 本€={now3.count('// 本 € 👎 😀')}")

    # 4. Daemon must still be alive with zero panics.
    alive = w.poll() is None and os.path.exists(f"/proc/{dpid}")
    log_text = open(d + ".log", encoding="utf-8", errors="replace").read()
    no_panic = "panicked" not in log_text
    ok4 = alive and no_panic
    bad += not ok4
    print("ok  " if ok4 else "FAIL", f"4 (daemon alive): alive={alive} no_panic={no_panic}")
    if not no_panic:
        print(log_text)
finally:
    subprocess.run(["sudo", "kill", str(dpid)], stderr=subprocess.DEVNULL)
    try:
        w.wait(timeout=3)
    except subprocess.TimeoutExpired:
        subprocess.run(["sudo", "kill", "-9", str(dpid)], stderr=subprocess.DEVNULL)
    subprocess.run(["sudo", "rm", "-f", pidfile], stderr=subprocess.DEVNULL)

sys.exit(bad)
