// Preloaded into either server. $CUT_DATA is the data folder, $CUT_SHADOW gets only what a disk is sure to hold: contents as of the start of
// each fsync/fdatasync. Renames and deletions are taken over at once. $SYNC_DELAY_US adds that much to every flush instead (no shadow).
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static const char *D, *S; static long delay;
__attribute__((constructor)) static void init(void) { D = getenv("CUT_DATA"); S = getenv("CUT_SHADOW"); char *d = getenv("SYNC_DELAY_US"); delay = d ? atol(d) : 0; }
static int to(const char *p, char *o) { if (!D || !S || strncmp(p, D, strlen(D))) return 0; snprintf(o, 1000, "%s%s", S, p + strlen(D)); return 1; }
static void keep(int fd) {
  static char a[1 << 18], b[1 << 18]; char l[64], p[900], o[1000]; struct stat s;
  snprintf(l, sizeof l, "/proc/self/fd/%d", fd); ssize_t n = readlink(l, p, sizeof p - 1); if (n < 0) return; p[n] = 0;
  if (fstat(fd, &s) || !S_ISREG(s.st_mode) || !to(p, o)) return;
  int f = open(p, O_RDONLY), t = open(o, O_RDWR | O_CREAT, 0600); if (f < 0 || t < 0) { fprintf(stderr, "cut: cannot copy %s\n", p); return; }
  for (off_t at = 0; at < s.st_size;) {
    off_t d = lseek(f, at, SEEK_DATA); if (d < 0) break; at = d / sizeof a * sizeof a; n = pread(f, a, sizeof a, at); if (n <= 0) break;
    if (pread(t, b, n, at) != n || memcmp(a, b, n)) pwrite(t, a, n, at);
    at += n;
  }
  ftruncate(t, s.st_size); close(f); close(t);
}
static int flush(const char *name, int fd) {
  if (S) { pthread_mutex_lock(&lock); keep(fd); pthread_mutex_unlock(&lock); }
  int r = ((int (*)(int))dlsym(RTLD_NEXT, name))(fd);
  if (delay) { struct timespec t = {delay / 1000000, delay % 1000000 * 1000}; nanosleep(&t, 0); }
  return r;
}
int fsync(int fd) { return flush("fsync", fd); }
int fdatasync(int fd) { return flush("fdatasync", fd); }
int rename(const char *a, const char *b) { char x[1000], y[1000]; int r = ((int (*)(const char *, const char *))dlsym(RTLD_NEXT, "rename"))(a, b); if (!r && to(a, x) && to(b, y)) syscall(82, x, y); return r; }
int unlink(const char *a) { char x[1000]; int r = ((int (*)(const char *))dlsym(RTLD_NEXT, "unlink"))(a); if (!r && to(a, x)) syscall(87, x); return r; }
