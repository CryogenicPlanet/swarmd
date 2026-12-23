#!/usr/bin/env python3
"""old_group.py <swarmd built with --features chaos> <scratch dir>   (needs sudo)

swarmd replaces the group it hears of opens from when too many programs wait on it. It keeps the
old one while a program still has a deleted file open that the new one cannot watch. A program that
waits for its answer from that old group must get it all the same, or both wait forever.
Here marking such a file always fails, and swarmd replaces its groups all the time."""
import os, subprocess, sys, time

binary, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
project, daemon_log = work + "/proj", work + "/daemon.log"
subprocess.run(["sudo", "rm", "-rf", work], check=True)
os.makedirs(project + "/.git")
subprocess.run(["cp", binary, work + "/swarmd"], check=True)
open(work + "/load.c", "w").write(r"""
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>
static time_t end; static long opens;
static void *reads(void *a) {
    char p[32], b[64]; sprintf(p, "f%ld", (long)a % 4);
    while (time(0) < end) {
        int fd = open(p, O_RDONLY); if (fd < 0) continue;
        read(fd, b, 64); usleep(200); close(fd); __sync_fetch_and_add(&opens, 1);
    }
    return 0;
}
static void *replaces(void *a) {
    char p[32], t[32]; sprintf(p, "f%ld", (long)a % 4); sprintf(t, "t%ld", (long)a);
    while (time(0) < end) {
        int fd = open(t, O_WRONLY | O_CREAT | O_TRUNC, 0644); write(fd, "text\n", 5); close(fd);
        rename(t, p); usleep(300);
    }
    return 0;
}
int main(void) {
    pthread_t t[100]; end = time(0) + 8;
    for (long i = 0; i < 100; i++) pthread_create(&t[i], 0, i < 4 ? replaces : reads, (void *)i);
    for (int i = 0; i < 100; i++) pthread_join(t[i], 0);
    printf("%ld", opens);
}
""")
subprocess.run(["cc", "-O2", "-w", "-pthread", work + "/load.c", "-o", work + "/load"], check=True)
for i in range(4): open(f"{project}/f{i}", "w").write("text\n")

with open(daemon_log, "w") as log:
    daemon = subprocess.Popen(["sudo", "env", "CHAOS_FAIL_MARK=1", "SWARM_SHARDS=4", "SWARM_DEBUG=1", work + "/swarmd", "watch", project], stdout=log, stderr=log)
says = lambda what: sum(what in line for line in open(daemon_log, errors="replace"))
for _ in range(200):
    if says("swarmd: watching"): break
    time.sleep(.05)
load = subprocess.Popen([work + "/load"], cwd=project, stdout=subprocess.PIPE, text=True)
try: opens, hung = int(load.communicate(timeout=20)[0]), False
except subprocess.TimeoutExpired: opens, hung = 0, True
subprocess.run(["sudo", "pkill", *(["-9"] if hung else []), "-f", f"^{work}/swarmd watch {project}$"])
daemon.wait(20)
switches, failed = says("groups: main "), says("switch-mark failed")
print(f"old-group opens={opens} switches={switches} failed marks={failed} HUNG={int(hung)}")
if hung: sys.exit("FAIL: nobody got an answer any more")
if not switches or not failed: sys.exit("FAIL: this did not test anything. Was swarmd built with --features chaos?")
