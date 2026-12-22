// closes.c: why does a FAN_CLOSE not come with the thread id of the FAN_OPEN_PERM? Needs root.
//   cc -O2 -pthread closes.c -o closes; sudo ./closes <empty folder> spawn|quiet|flush|flush-nowait
// spawn:  threads open, read and close files while another thread starts programs (posix_spawn).
// quiet:  the same without starting programs.
// flush:  one thread waits for an answer in this folder, the marks get flushed, others go on.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/fanotify.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#define T 16
#define F 8
static const char *dir; static volatile int stop; static int spawns;
static void name(char *b, int i) { sprintf(b, "%s/f%d", dir, i); }
static int group(void) { return fanotify_init(FAN_CLASS_CONTENT | FAN_CLOEXEC | FAN_NONBLOCK | FAN_UNLIMITED_QUEUE | FAN_UNLIMITED_MARKS | FAN_REPORT_TID, O_RDONLY | O_CLOEXEC); }
static void mark(int g) { if (fanotify_mark(g, FAN_MARK_ADD, FAN_OPEN_PERM | FAN_CLOSE | FAN_EVENT_ON_CHILD, AT_FDCWD, dir)) { perror("mark"); exit(1); } }
static void allow(int g, int fd) { struct fanotify_response r = {fd, FAN_ALLOW}; if (write(g, &r, sizeof r) < 0) perror("answer"); close(fd); }
static void *reader(void *a) {
  char p[256], b[64]; unsigned s = (long)a + 1;
  while (!stop) { name(p, rand_r(&s) % F); int fd = open(p, O_RDONLY | O_CLOEXEC); if (fd < 0) continue; if (read(fd, b, sizeof b) < 0) perror("read"); usleep(rand_r(&s) % 200); close(fd); usleep(200); }
  return 0;
}
static void *spawner(void *a) {
  extern char **environ; char *v[] = {"true", 0}; (void)a;
  while (!stop) { pid_t c; if (!posix_spawn(&c, "/bin/true", 0, 0, v, environ)) { spawns++; waitpid(c, 0, 0); } }
  return 0;
}
static void *once(void *a) { char p[256]; name(p, (long)a); int fd = open(p, O_RDONLY | O_CLOEXEC); usleep(1000); close(fd); return (void *)(long)gettid(); }
// What a group has to say. Leaves opens by `skip` unanswered (their fd in *owed).
static void drain(int g, const char *what, ino_t skip, int *owed) {
  _Alignas(8) char b[65536]; ssize_t n; int opens = 0, closes = 0;
  while ((n = read(g, b, sizeof b)) > 0)
    for (struct fanotify_event_metadata *e = (void *)b; FAN_EVENT_OK(e, n); e = FAN_EVENT_NEXT(e, n)) {
      struct stat s; fstat(e->fd, &s);
      if (e->mask & FAN_OPEN_PERM) { opens++; if (s.st_ino == skip) *owed = e->fd; else allow(g, e->fd); } else { closes++; close(e->fd); }
    }
  printf("  %-44s opens %d closes %d\n", what, opens, closes);
}
static void flush(int wait) {
  int g = group(), owed = -1; mark(g); pthread_t w, o; struct stat s; char p[256]; name(p, 0); stat(p, &s);
  if (wait) { pthread_create(&w, 0, once, (void *)0); usleep(100000); drain(g, "before the flush, one opener left waiting", s.st_ino, &owed); }
  fanotify_mark(g, FAN_MARK_FLUSH, 0, AT_FDCWD, 0);
  for (int k = 0; k < 3; k++) { sleep(1); for (long i = 1; i < F; i++) { pthread_create(&o, 0, once, (void *)i); pthread_join(o, 0); } char m[64]; sprintf(m, "%d s after the flush, 7 files opened+closed", k + 1); drain(g, m, 0, &owed); }
  if (wait) { allow(g, owed); pthread_join(w, 0); usleep(100000); drain(g, "the waiting one answered", 0, &owed); }
  for (long i = 1; i < F; i++) { pthread_create(&o, 0, once, (void *)i); pthread_join(o, 0); }
  drain(g, "7 files more", 0, &owed);
}
int main(int c, char **v) {
  if (c < 3) return 1;
  dir = v[1]; char p[256];
  for (int i = 0; i < F; i++) { name(p, i); int fd = open(p, O_CREAT | O_WRONLY, 0644); if (write(fd, "hello\n", 6) < 0) perror("w"); close(fd); }
  if (!strncmp(v[2], "flush", 5)) { flush(!v[2][5]); return 0; }
  int g = group(); mark(g); pthread_t t[T], s;
  for (long i = 0; i < T; i++) pthread_create(&t[i], 0, reader, (void *)i);
  if (!strcmp(v[2], "spawn")) pthread_create(&s, 0, spawner, 0);
  // in[tid]: files this thread was let in to and has not closed. One at a time per thread.
  static struct { ino_t ino; } in[1 << 22]; int me = getpid(), opens = 0, own = 0, never = 0, stranger = 0, merged = 0;
  for (int turn = 0; turn < 1500; turn++) {
    struct pollfd q = {g, POLLIN, 0}; poll(&q, 1, 10); if (turn == 1300) stop = 1;
    _Alignas(8) char b[65536]; ssize_t n = read(g, b, sizeof b);
    for (struct fanotify_event_metadata *e = (void *)b; n > 0 && FAN_EVENT_OK(e, n); e = FAN_EVENT_NEXT(e, n)) {
      struct stat x; fstat(e->fd, &x); int tid = e->pid;
      if (e->mask & FAN_OPEN_PERM) { if (in[tid].ino) never++; in[tid].ino = x.st_ino; opens++; allow(g, e->fd); }
      else { if (in[tid].ino == x.st_ino) { in[tid].ino = 0; own++; } else { char f[64]; sprintf(f, "/proc/%d/task/%d", me, tid); if (access(f, F_OK)) stranger++; else merged++; } close(e->fd); }
    }
  }
  int still = 0; for (int i = 0; i < 1 << 22; i++) still += in[i].ino != 0;
  printf("%s: programs started %d, opens %d, closed by the same thread %d, NEVER closed by it %d, closes by a process that never opened it %d, by another thread of ours %d\n", v[2], spawns, opens, own, never + still, stranger, merged);
  fflush(stdout); _exit(0);
}
