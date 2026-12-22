# The ways real editors and tools save, one at a time, against a running daemon. Each case: an
# agent reads, an unrelated process saves an edit, then the agent saves from what it read.
# Both edits must be in the file once (except rsync, a deliberate copy). Usage: editors.py <watched dir> <case>
import mmap, os, subprocess, sys, time

D, case = sys.argv[1], sys.argv[2]
P = D + '/a.txt'
EOL = '\r\n' if case == 'crlf' else '\n'


def read(p=None):
    with open(p or P, newline='') as f:
        return f.read()


def write(p, s, mode='w'):
    with open(p, mode, newline='') as f:
        f.write(s)


def after(s, line, new):
    return s.replace('line %s%s' % (line, EOL), 'line %s%s%s%s' % (line, EOL, new, EOL), 1)


def mine(s):
    return after(s, 3, 'MINE')


def rename_over(p, s, suffix='.tmp'):
    write(p + suffix, s)
    os.rename(p + suffix, p)


def peer(inplace=False, p=None):
    """Not our child, so what it reads is not taken for something we read."""
    p = p or P
    r, w = os.pipe()
    if os.fork() == 0:
        if os.fork() == 0:
            time.sleep(0.05)  # our parent is gone by now
            s = after(read(p), 15, 'PEER')
            write(p, s) if inplace else rename_over(p, s, '.peer')
            os.write(w, b'x')
        os._exit(0)
    os.wait()
    os.close(w)
    os.read(r, 1)
    os.close(r)
    time.sleep(0.2)


def run(*a, **k):
    subprocess.run(a, check=True, cwd=D, **k)


def vim():  # backupcopy=auto
    s = read(); peer()
    os.rename(P, P + '~'); write(P, mine(s)); os.remove(P + '~')


def bak():  # perl -i.bak, Emacs
    s = read(); peer()
    os.rename(P, P + '.bak'); write(P, mine(s))


def sed_bak():  # the other way round: our edit is the stale one
    s = read()
    run('sed', '-i.bak', 's/^line 15$/line 15\\nPEER/', 'a.txt'); time.sleep(0.2)
    rename_over(P, mine(s))


def unlink():  # perl -i
    s = read(); peer()
    os.remove(P); write(P, mine(s))


def held_read():  # still has the file open for reading when it writes
    with open(P) as f:
        s = f.read(); peer(inplace=True); write(P, mine(s))


def held_read_rename():
    with open(P) as f:
        s = f.read(); peer(); write(P, mine(s))


def rplus():
    with open(P, 'r+') as f:
        s = f.read(); peer(); f.seek(0); f.write(mine(s)); f.truncate()


def rplus_slow():  # holds it past the daemon's patience, so the peer gets in
    with open(P, 'r+') as f:
        s = f.read(); time.sleep(0.6); peer(); time.sleep(2.5); f.seek(0); f.write(mine(s)); f.truncate()


def mapped():
    fd = os.open(P, os.O_RDWR)
    m = mmap.mmap(fd, 0)
    os.close(fd)
    s = m[:].decode(); peer()
    n = mine(s).encode()
    m.resize(len(n)); m[:] = n; m.flush(); m.close()


def append():  # tee -a
    peer()
    run('tee', '-a', 'a.txt', input=b'MINE\n', stdout=subprocess.DEVNULL)


def node():
    peer_js = 'const fs=require("fs");const s=fs.readFileSync("a.txt","utf8");' \
        'setTimeout(()=>fs.writeFileSync("a.txt",s.replace("line 3\\n","line 3\\nMINE\\n")),900)'
    p = subprocess.Popen(['node', '-e', peer_js], cwd=D)
    time.sleep(0.5); peer(); p.wait()


def patch():
    s = read()
    write(D + '.new', mine(s))
    d = subprocess.run(['diff', '-u', 'a.txt', D + '.new'], cwd=D, capture_output=True).stdout
    peer()
    run('patch', '-s', 'a.txt', input=d)


def rsync():
    s = read(); peer()
    write(D + '.new', mine(s))
    run('rsync', '-I', D + '.new', 'a.txt')


def plain():  # crlf, no final newline, big files
    s = read(); peer(); rename_over(P, mine(s))


def renamed_dir():  # the folder moves between our read and our write
    global P
    os.mkdir(D + '/old'); time.sleep(0.2); os.rename(P, D + '/old/a.txt'); time.sleep(0.2)
    P = D + '/old/a.txt'
    s = read(); peer(p=P)
    os.rename(D + '/old', D + '/new'); time.sleep(0.2)
    P = D + '/new/a.txt'
    rename_over(P, mine(s))


def sed_i():  # sed -i and perl -i under a stale writer
    s = read(); run('sed', '-i', 's/^line 15$/line 15\\nPEER/', 'a.txt'); time.sleep(0.2); rename_over(P, mine(s))


def perl_i():
    s = read(); run('perl', '-pi', '-e', 's/^line 15$/line 15\\nPEER/', 'a.txt'); time.sleep(0.2); rename_over(P, mine(s))


def git(*a):
    run('git', '-c', 'user.name=t', '-c', 'user.email=t@t', *a, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def commit():
    git('add', 'a.txt')
    git('commit', '-qm', 'x')


def seed():
    return ''.join('line %d\n' % i for i in range(big))


def settled(s):
    """A busy machine merges late: give it a while."""
    end = time.time() + 30
    time.sleep(1)
    while (not os.path.exists(P) or read() != s) and time.time() < end:
        time.sleep(0.2)


def expect(s):
    settled(s)
    if read() != s:
        sys.exit('%-17s FAIL: after git, PEER %d, MINE %d, %d lines' % (case, read().count('PEER'), read().count('MINE'), read().count('\n')))


def git_apply():
    commit(); peer()
    patch = subprocess.run(['git', 'diff'], cwd=D, capture_output=True).stdout
    git('checkout', 'a.txt'); time.sleep(0.2)
    s = read()
    run('git', 'apply', input=patch); time.sleep(0.2)
    rename_over(P, mine(s))


def git_stash():
    commit(); peer()
    s = read()
    git('stash'); expect(seed())
    git('stash', 'pop'); time.sleep(0.2)
    rename_over(P, mine(s))


def git_restore():  # undoing must give back exactly what was committed
    commit(); peer()
    rename_over(P, mine(read()))
    git('checkout', '--', 'a.txt'); expect(seed())
    sys.exit(print('%-17s ok' % case))


def git_reset():
    commit(); peer(); commit()
    git('reset', '-q', '--hard', 'HEAD~1'); expect(seed())
    sys.exit(print('%-17s ok' % case))


def git_switch():  # another branch's file, right after edits to this one
    commit(); git('switch', '-qc', 'other')
    other = after(seed(), 10, 'OTHER')
    write(P, other); commit(); git('switch', '-q', '-'); time.sleep(0.2)
    peer(); rename_over(P, mine(read())); time.sleep(0.2); commit()
    git('switch', '-q', 'other'); expect(other)
    sys.exit(print('%-17s ok' % case))


def git_rebase():
    commit(); git('switch', '-qc', 'other'); peer(); commit()
    git('switch', '-q', '-'); write(D + '/b.txt', 'b\n'); git('add', 'b.txt'); git('commit', '-qm', 'b'); time.sleep(0.2)
    s = read()
    git('rebase', '-q', 'other'); time.sleep(0.2)
    rename_over(P, mine(s))


big = {'big': 150_000, 'huge': 400_000}.get(case, 20)
write(P, EOL.join('line %d' % i for i in range(big)) + ('' if case == 'noeol' else EOL))
time.sleep(0.3)
cases = {'vim': vim, 'bak': bak, 'sed-bak': sed_bak, 'unlink': unlink, 'held-read': held_read,
         'held-read-rename': held_read_rename, 'rplus': rplus, 'rplus-slow': rplus_slow, 'mmap': mapped,
         'append': append, 'node': node, 'patch': patch, 'rsync': rsync, 'crlf': plain, 'noeol': plain,
         'big': plain, 'huge': plain, 'sed': sed_i, 'perl': perl_i, 'renamed-dir': renamed_dir, 'git-apply': git_apply, 'git-stash': git_stash,
         'git-restore': git_restore, 'git-reset': git_reset, 'git-switch': git_switch, 'git-rebase': git_rebase}
cases[case]()
want = after(after(''.join('line %d%s' % (i, EOL) for i in range(big)), 15, 'PEER'), 3, 'MINE')
if case == 'append':
    want = after(''.join('line %d\n' % i for i in range(big)), 15, 'PEER') + 'MINE\n'
if case == 'rsync':  # reads what it replaces, then copies over it: that is meant
    want = mine(''.join('line %d\n' % i for i in range(big)))
if case == 'noeol':
    want = want[:-len(EOL)]
settled(want)
if not os.path.exists(P):
    sys.exit('%-17s FAIL: the file is gone' % case)
s = read()
if s != want:
    sys.exit('%-17s FAIL: PEER %d, MINE %d, %d lines' % (case, s.count('PEER'), s.count('MINE'), s.count('\n')))
print('%-17s ok' % case)
