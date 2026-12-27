// Takes the disk away from a program that uses the library. The program must go on: each command gets an answer, after the failure an error, also
// those that wait or only read; another database in the same program notices nothing; and once the directory is opened again, everything that was
// confirmed is there.
// build: cc -O2 -g -pthread -rdynamic -Ilibrary/include -o target/failing-test tests/embedded/failing.c -Ltarget/release -lsandpiperdb -Wl,-rpath,'$ORIGIN/release'
//   with the library made by: cargo build --release -p sandpiperdb-library --features tiny-segments
// usage: failing-test <empty directory> [rounds] [seed]
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
#include "sandpiperdb.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "line %d: %s (round %d: %s)\n", __LINE__, #x, round_, what); abort(); } } while (0)
static int round_; static char what[100] = "start", root[400], dir[450];
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }

/* ---- a disk that fails: the program's own versions of these calls come before those of the C library ----

   A flush that failed may leave the kernel with data that it takes for written. So this notes what was written to each file since its last good
   flush. After a failed one it counts as lost until it is written again. */
enum { PWRITE, FSYNC, FDATASYNC, RENAME, FALLOCATE, FTRUNCATE, MMAP, KINDS };
static const char *names[] = {"pwrite", "fsync", "fdatasync", "rename", "fallocate", "ftruncate", "mmap"};
static pthread_mutex_t disk = PTHREAD_MUTEX_INITIALIZER;
static int kind = -1, error; static long left, many; static volatile int failed;
static struct part { ino_t file; off_t from, to; int lost; } *parts; static size_t count, room;
static int in_victim(int fd) { // is this file in the directory that is to fail?
  char l[40], p[500]; snprintf(l, sizeof l, "/proc/self/fd/%d", fd); ssize_t n = readlink(l, p, sizeof p - 1); if (n < 0) return 0; p[n] = 0; size_t d = strlen(dir); return !strncmp(p, dir, d) && (p[d] == '/' || !p[d]);
}
static int fails(int k) { // with the disk locked
  if (k != kind || left-- > 0 || many-- <= 0) return 0;
  failed = 1; errno = error; return 1;
}
static void wrote(ino_t f, off_t from, off_t to) {
  for (size_t i = 0; i < count; i++) if (parts[i].file == f && parts[i].from >= from && parts[i].to <= to) parts[i--] = parts[--count];
  if (count == room) parts = realloc(parts, (room = room * 2 + 64) * sizeof *parts);
  parts[count++] = (struct part){f, from, to, 0};
}
static void flushed(ino_t f, int ok) { for (size_t i = 0; i < count; i++) if (parts[i].file == f) { if (!ok) parts[i].lost = 1; else if (!parts[i].lost) parts[i--] = parts[--count]; } }
static ino_t inode(int fd) { struct stat s; return fstat(fd, &s) ? 0 : s.st_ino; }
ssize_t pwrite64(int fd, const void *b, size_t n, off_t at) {
  if (!in_victim(fd)) return syscall(SYS_pwrite64, fd, b, n, at);
  pthread_mutex_lock(&disk); int bad = fails(PWRITE), e = errno; ssize_t r = syscall(SYS_pwrite64, fd, b, bad ? n / 2 : n, at); if (r > 0) wrote(inode(fd), at, at + r); pthread_mutex_unlock(&disk);
  if (bad) { errno = e; return -1; } return r;
}
ssize_t pwrite(int fd, const void *b, size_t n, off_t at) { return pwrite64(fd, b, n, at); }
static int flush(int k, long call, int fd) {
  if (!in_victim(fd)) return syscall(call, fd);
  pthread_mutex_lock(&disk); int r = fails(k) ? -1 : (int)syscall(call, fd), e = errno; flushed(inode(fd), !r); pthread_mutex_unlock(&disk); errno = e; return r;
}
int fsync(int fd) { return flush(FSYNC, SYS_fsync, fd); }
int fdatasync(int fd) { return flush(FDATASYNC, SYS_fdatasync, fd); }
#define MAY_FAIL(k, yes) if (yes) { pthread_mutex_lock(&disk); int bad = fails(k), e = errno; pthread_mutex_unlock(&disk); if (bad) { errno = e; return -1; } }
int rename(const char *a, const char *b) { MAY_FAIL(RENAME, !strncmp(a, dir, strlen(dir))) return syscall(SYS_renameat2, AT_FDCWD, a, AT_FDCWD, b, 0); }
int fallocate(int fd, int m, off_t a, off_t n) { MAY_FAIL(FALLOCATE, in_victim(fd)) return syscall(SYS_fallocate, fd, m, a, n); }
int ftruncate64(int fd, off_t n) { MAY_FAIL(FTRUNCATE, in_victim(fd)) return syscall(SYS_ftruncate, fd, n); }
int ftruncate(int fd, off_t n) { return ftruncate64(fd, n); }
void *mmap(void *at, size_t n, int prot, int flags, int fd, off_t off) {
  if (fd >= 0 && (flags & MAP_FIXED) && in_victim(fd)) { pthread_mutex_lock(&disk); int bad = fails(MMAP), e = errno; pthread_mutex_unlock(&disk); if (bad) { errno = e; return MAP_FAILED; } }
  return (void *)syscall(SYS_mmap, at, n, prot, flags, fd, off);
}
static void arm(int k, long after, int e, long times) { pthread_mutex_lock(&disk); kind = k; left = after; error = e; many = times; failed = 0; pthread_mutex_unlock(&disk); }

/* ---- commands ---- */
static char *run(sandpiperdb *d, sandpiperdb_reply *r, const char *f, ...) {
  char c[3000]; va_list a; va_start(a, f); vsnprintf(c, sizeof c, f, a); va_end(a); CHECK(sandpiperdb_run_json(d, c, r) == SANDPIPERDB_OK); return (char *)r->data;
}
static int ok(const char *reply) { return strstr(reply, "\"ok\":1") != NULL; }
/* The error that a failed database gives. */
static int dead(const char *reply) { return strstr(reply, "\"code\":39,") && strstr(reply, "has to be closed and opened again"); }
static sandpiperdb *opened(const char *path, int flags) { sandpiperdb *d; char why[500]; if (sandpiperdb_open(path, flags, &d, why, sizeof why)) { fprintf(stderr, "round %d (%s): %s\n", round_, what, why); abort(); } return d; }

enum { WRITERS = 3, IDS = 60 };
static sandpiperdb *db, *other; static int flags; static volatile int stop; static long cursor;
static int saved[WRITERS][IDS], tried[WRITERS][IDS]; // the number each document was given last, and the one it may have been given. -1: none
static char filler[2000];
static void *writes(void *arg) {
  int me = (long)arg; unsigned seed = round_ * 100 + me; sandpiperdb_reply r = {0};
  for (int n = 1; !stop; n++) {
    int i = rand_r(&seed) % IDS, del = rand_r(&seed) % 8 == 0; const char *j = rand_r(&seed) % 10 ? "false" : "true"; tried[me][i] = del ? -1 : n;
    char *a = del ? run(db, &r, "{\"delete\":\"c\",\"deletes\":[{\"q\":{\"_id\":\"%d-%d\"},\"limit\":1}],\"writeConcern\":{\"j\":%s},\"$db\":\"t\"}", me, i, j)
                  : run(db, &r, "{\"update\":\"c\",\"updates\":[{\"q\":{\"_id\":\"%d-%d\"},\"u\":{\"n\":%d,\"f\":\"%.*s\"},\"upsert\":true}],\"writeConcern\":{\"j\":%s},\"$db\":\"t\"}", me, i, n, rand_r(&seed) % 1999, filler, j);
    if (dead(a)) break;
    if (ok(a) && !strstr(a, "writeErrors")) saved[me][i] = tried[me][i]; else tried[me][i] = saved[me][i]; // refused: nothing has changed
  }
  sandpiperdb_reply_free(&r); return NULL;
}
static void *alters(void *_) { // the catalog
  sandpiperdb_reply r = {0};
  for (int n = 0; !stop; n++) {
    char *a = n % 3 == 0 ? run(db, &r, "{\"create\":\"x%d\",\"$db\":\"t\"}", n) : n % 3 == 1 ? run(db, &r, "{\"createIndexes\":\"c\",\"indexes\":[{\"key\":{\"n\":1},\"name\":\"n%d\"}],\"$db\":\"t\"}", n % 2) : run(db, &r, "{\"drop\":\"x%d\",\"$db\":\"t\"}", n - 2);
    if (dead(a)) break; usleep(3000);
  }
  sandpiperdb_reply_free(&r); return NULL;
}
static void *moves(void *_) { // transactions: both documents change or neither
  sandpiperdb_reply r = {0};
  for (int n = 1; !stop && flags; n++) {
    const char *in = "\"lsid\":{\"id\":{\"$binary\":{\"base64\":\"AAAAAAAAAAAAAAAAAAAAAA==\",\"subType\":\"04\"}}},\"txnNumber\":{\"$numberLong\":\"%d\"},\"autocommit\":false"; char t[300]; snprintf(t, sizeof t, in, n);
    char *a = run(db, &r, "{\"update\":\"pair\",\"updates\":[{\"q\":{\"_id\":1},\"u\":{\"n\":%d,\"f\":\"%s\"},\"upsert\":true},{\"q\":{\"_id\":2},\"u\":{\"n\":%d},\"upsert\":true}],%s,\"startTransaction\":true,\"$db\":\"t\"}", n, filler, n, t);
    if (dead(a)) break; if (ok(a) && dead(run(db, &r, "{\"commitTransaction\":1,%s,\"$db\":\"admin\"}", t))) break;
  }
  sandpiperdb_reply_free(&r); return NULL;
}
static void *reads(void *_) { sandpiperdb_reply r = {0}; while (!stop && !dead(run(db, &r, "{\"aggregate\":\"c\",\"pipeline\":[{\"$group\":{\"_id\":1,\"n\":{\"$sum\":\"$n\"}}}],\"cursor\":{},\"$db\":\"t\"}"))); sandpiperdb_reply_free(&r); return NULL; }
static void *computes(void *_) { // would never end by itself
  sandpiperdb_reply r = {0}; CHECK(!ok(run(db, &r, "{\"aggregate\":1,\"pipeline\":[{\"$currentOp\":{}},{\"$match\":{\"$expr\":{\"$function\":{\"body\":\"function(){while(true){}}\",\"args\":[],\"lang\":\"js\"}}}}],\"cursor\":{},\"$db\":\"admin\"}"))); sandpiperdb_reply_free(&r); return NULL;
}
static void *watches(void *_) { // waits for a collection that nobody touches
  sandpiperdb_reply r = {0}; if (cursor) CHECK(!ok(run(db, &r, "{\"getMore\":{\"$numberLong\":\"%ld\"},\"collection\":\"quiet\",\"maxTimeMS\":600000,\"$db\":\"t\"}", cursor))); sandpiperdb_reply_free(&r); return NULL;
}
static int added; static void *elsewhere(void *_) { // the other database
  sandpiperdb_reply r = {0}; while (!stop) { CHECK(ok(run(other, &r, "{\"insert\":\"c\",\"documents\":[{\"n\":1}],\"$db\":\"t\"}"))); added++; usleep(500); } sandpiperdb_reply_free(&r); return NULL;
}
static void *(*const jobs[])(void *) = {writes, writes, writes, alters, moves, reads, computes, watches, elsewhere};
enum { JOBS = sizeof jobs / sizeof *jobs };

/* Everything that was confirmed is there. */
static void compare(sandpiperdb_reply *r) {
  for (int t = 0; t < WRITERS; t++) for (int i = 0; i < IDS; i++) {
    char *a = run(db, r, "{\"find\":\"c\",\"filter\":{\"_id\":\"%d-%d\"},\"projection\":{\"_id\":0,\"n\":1},\"$db\":\"t\"}", t, i), *n = strstr(a, "\"n\":"); int got = n ? atoi(n + 4) : -1; CHECK(ok(a));
    if (got != saved[t][i] && got != tried[t][i]) { fprintf(stderr, "round %d (%s): %d-%d is %d, not %d or %d\n", round_, what, t, i, got, saved[t][i], tried[t][i]); abort(); }
    saved[t][i] = tried[t][i] = got;
  }
  char *a = run(db, r, "{\"find\":\"pair\",\"projection\":{\"_id\":0,\"n\":1},\"$db\":\"t\"}"), *x = strstr(a, "\"n\":"), *y = x ? strstr(x + 4, "\"n\":") : NULL; CHECK(ok(a) && !x == !y && (!x || atoi(x + 4) == atoi(y + 4)));
}
/* What a program sees of a database that has failed. */
static void refuses(sandpiperdb_reply *r) {
  sandpiperdb *d; char why[500];
  CHECK(dead(run(db, r, "{\"find\":\"c\",\"$db\":\"t\"}"))); CHECK(dead(run(db, r, "{\"ping\":1,\"$db\":\"t\"}"))); CHECK(dead(run(db, r, "{\"insert\":\"c\",\"documents\":[{}],\"$db\":\"t\"}"))); CHECK(sandpiperdb_flush(db) == SANDPIPERDB_ERROR);
  CHECK(sandpiperdb_open(dir, flags, &d, why, sizeof why) == SANDPIPERDB_ERROR && strstr(why, "has to be closed and opened again"));
}
static void closes(void) { double t = now(); sandpiperdb_close(db); sandpiperdb_free(db); CHECK(now() - t < 3); }

static int one_round(unsigned *seed) {
  static const int most[KINDS] = {300, 15, 30, 12, 6, 6, 60}; sandpiperdb_reply r = {0}; pthread_t t[JOBS]; int k = rand_r(seed) % KINDS, e = k == MMAP ? ENOMEM : rand_r(seed) % 2 ? EIO : ENOSPC; long n = rand_r(seed) % most[k], m = rand_r(seed) % 2 ? 1 : 1L << 40;
  flags = round_ % 2 ? SANDPIPERDB_TRANSACTIONS : 0; snprintf(dir, sizeof dir, "%s/d%d", root, round_ % 2); snprintf(what, sizeof what, "%s:%ld:%d:%ld%s", names[k], n, e, m, flags ? " with transactions" : ""); 
  db = opened(dir, flags); compare(&r); cursor = 0; stop = 0;
  if (flags) { char *id = strstr(run(db, &r, "{\"aggregate\":\"quiet\",\"pipeline\":[{\"$changeStream\":{}}],\"cursor\":{},\"$db\":\"t\"}"), "\"id\":"); CHECK(id); cursor = atol(id + 5); CHECK(cursor); }
  arm(k, n, e, m); for (long i = 0; i < JOBS; i++) CHECK(!pthread_create(&t[i], NULL, jobs[i], (void *)i));
  for (double end = now() + 1; now() < end && !failed;) usleep(1000);
  usleep(100000); int gone = dead(run(db, &r, "{\"ping\":1,\"$db\":\"t\"}")); double from = now(); // some failures only make a write fail
  if (gone) { for (int i = 0; i < JOBS - 1; i++) pthread_join(t[i], NULL); CHECK(now() - from < 3); refuses(&r); stop = 1; pthread_join(t[JOBS - 1], NULL); closes(); }
  else { stop = 1; double c = now(); sandpiperdb_close(db); CHECK(now() - c < 3); for (int i = 0; i < JOBS; i++) pthread_join(t[i], NULL); sandpiperdb_free(db); }
  arm(-1, 0, 0, 0); db = opened(dir, flags); compare(&r); CHECK(ok(run(db, &r, "{\"insert\":\"after\",\"documents\":[{}],\"writeConcern\":{\"j\":true},\"$db\":\"t\"}")));
  // that is confirmed, so all before it in the log has to be on disk too
  pthread_mutex_lock(&disk); DIR *d = opendir(dir); struct dirent *f; while ((f = readdir(d))) { char p[800]; struct stat s; snprintf(p, sizeof p, "%s/%s", dir, f->d_name); if (!stat(p, &s)) for (size_t i = 0; i < count; i++) CHECK(!(parts[i].file == s.st_ino && parts[i].lost && parts[i].from < s.st_size)); }
  closedir(d); count = 0; pthread_mutex_unlock(&disk);
  CHECK(ok(run(other, &r, "{\"ping\":1,\"$db\":\"t\"}"))); closes(); sandpiperdb_reply_free(&r); return gone;
}

/* ---- a data file that cannot be read any more ---- */
static sigjmp_buf back; static void theirs(int sig) { (void)sig; siglongjmp(back, 1); }
static void unreadable(void) {
  sandpiperdb_reply r = {0}; char p[600] = "", copy[1100], cmd[3000]; snprintf(what, sizeof what, "unreadable"); snprintf(dir, sizeof dir, "%s/bad", root);
  for (flags = 0; flags < 2; flags++) {
    db = opened(dir, flags); for (int i = 0; i < 3000; i++) CHECK(ok(run(db, &r, "{\"insert\":\"c\",\"documents\":[{\"f\":\"%s\"}],\"$db\":\"t\"}", filler))); CHECK(!sandpiperdb_flush(db));
    snprintf(p, sizeof p, "%s/00001.seg", dir); snprintf(copy, sizeof copy, "%s.saved", dir); snprintf(cmd, sizeof cmd, "cp %s %s", p, copy); CHECK(!system(cmd)); CHECK(!truncate(p, 8192));
    char *a = run(db, &r, "{\"aggregate\":\"c\",\"pipeline\":[{\"$group\":{\"_id\":\"$f\",\"n\":{\"$sum\":1}}}],\"cursor\":{},\"$db\":\"t\"}"); CHECK(dead(a) && strstr(a, "00001.seg cannot be read at byte")); refuses(&r); closes();
    sandpiperdb *d; char why[500]; CHECK(sandpiperdb_open(dir, flags, &d, why, sizeof why) == SANDPIPERDB_ERROR); // cut short, and it says so
    snprintf(cmd, sizeof cmd, "cat %s > %s", copy, p); CHECK(!system(cmd)); db = opened(dir, flags); snprintf(why, sizeof why, "\"n\":%d", 3000 * (flags + 1)); CHECK(strstr(run(db, &r, "{\"count\":\"c\",\"$db\":\"t\"}"), why)); closes();
  }
  // the program's own files are its own affair
  FILE *f = tmpfile(); char *m = mmap(NULL, 4096, PROT_READ, MAP_SHARED, fileno(f), 0); CHECK(m != MAP_FAILED); if (!sigsetjmp(back, 1)) { (void)*(volatile char *)m; CHECK(!"it was read"); }
  sandpiperdb_reply_free(&r);
}
int main(int n, char **v) {
  CHECK(n > 1); snprintf(root, sizeof root, "%s", v[1]); int rounds = n > 2 ? atoi(v[2]) : 40, gone = 0; unsigned seed = n > 3 ? atoi(v[3]) : 1; char p[500];
  signal(SIGBUS, theirs); memset(filler, 'x', sizeof filler - 1); memset(saved, -1, sizeof saved); memset(tried, -1, sizeof tried); snprintf(p, sizeof p, "%s/other", root); other = opened(p, 0);
  static int kept[2][WRITERS][IDS]; memset(kept, -1, sizeof kept);
  for (round_ = 0; round_ < rounds; round_++) { memcpy(saved, kept[round_ % 2], sizeof saved); memcpy(tried, saved, sizeof tried); gone += one_round(&seed); memcpy(kept[round_ % 2], saved, sizeof saved); }
  unreadable(); sandpiperdb_reply r = {0}; snprintf(p, sizeof p, "\"n\":%d", added); CHECK(strstr(run(other, &r, "{\"count\":\"c\",\"$db\":\"t\"}"), p)); sandpiperdb_reply_free(&r); sandpiperdb_free(other);
  CHECK(gone > rounds / 4 || rounds < 20); printf("OK, the database failed in %d of %d rounds\n", gone, rounds); return 0;
}
