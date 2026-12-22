# What freezes? Every 100 ms: how late the timer fires, and how long a small save and rename takes in
# <dir>, outside the watched folder. With a daemon's pid, also what its threads are doing.
# Usage: freeze.py <dir> <seconds> [pid]. Prints only moments over 200 ms.
import os, sys, time
d, secs = sys.argv[1], float(sys.argv[2])
pid = sys.argv[3] if len(sys.argv) > 3 else None
os.makedirs(d, exist_ok=True)


def threads():
    out = []
    for t in os.listdir('/proc/%s/task' % pid):
        b = '/proc/%s/task/%s/' % (pid, t)
        try:
            state = open(b + 'stat').read().rsplit(') ', 1)[1][0]
            out.append(state + ':' + open(b + 'wchan').read())
        except OSError:
            pass
    return ' '.join(out)


def psi(k):
    try:
        return open('/proc/pressure/' + k).read().split()[1]
    except OSError:
        return '?'


end = time.time() + secs
while time.time() < end:
    t = time.monotonic(); time.sleep(0.1); late = time.monotonic() - t - 0.1
    t = time.monotonic()
    with open(d + '/x.tmp', 'w') as f:
        f.write('x' * 4000)
    os.rename(d + '/x.tmp', d + '/x')
    save = time.monotonic() - t
    if late > 0.2 or save > 0.2:
        print('%.1f timer late %4d ms, save took %5d ms, io %s cpu %s, load %s %s' % (
            time.time(), late * 1000, save * 1000, psi('io'), psi('cpu'), open('/proc/loadavg').read().split()[0], threads() if pid else ''), flush=True)
