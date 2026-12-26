// Preloaded into the server by disk.py: makes one kind of system call fail. FAIL=<call>:<which one>:<errno>:<how many>.
// Build: cc -shared -fPIC -O2 -o fail.so fail.c -ldl
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static atomic_long calls;
static int fails(const char *name) {
    const char *f = getenv("FAIL");
    size_t n = strlen(name);
    long which = 0, many = 1;
    int e = EIO;
    if (!f || strncmp(f, name, n) || f[n] != ':') return 0;
    sscanf(f + n, ":%ld:%d:%ld", &which, &e, &many);
    long c = atomic_fetch_add(&calls, 1);
    if (c < which || c >= which + many) return 0;
    dprintf(2, "fail.so: %s call %ld\n", name, c);
    errno = e;
    return 1;
}
#define REAL(type, name) ((type)dlsym(RTLD_NEXT, name))
static ssize_t part(const char *name, int fd, const void *b, size_t n, off_t at) {
    ssize_t (*real)(int, const void *, size_t, off_t) = REAL(ssize_t(*)(int, const void *, size_t, off_t), name);
    if (!fails("pwrite")) return real(fd, b, n, at);
    int e = errno;
    if (n > 8) real(fd, b, n / 2, at); // half of it arrives
    errno = e;
    return -1;
}
ssize_t pwrite(int fd, const void *b, size_t n, off_t at) { return part("pwrite", fd, b, n, at); }
ssize_t pwrite64(int fd, const void *b, size_t n, off_t at) { return part("pwrite64", fd, b, n, at); }
int fsync(int fd) { return fails("fsync") ? -1 : REAL(int (*)(int), "fsync")(fd); }
int fdatasync(int fd) { return fails("fdatasync") ? -1 : REAL(int (*)(int), "fdatasync")(fd); }
int rename(const char *a, const char *b) { return fails("rename") ? -1 : REAL(int (*)(const char *, const char *), "rename")(a, b); }
int fallocate(int fd, int m, off_t a, off_t n) { return fails("fallocate") ? -1 : REAL(int (*)(int, int, off_t, off_t), "fallocate")(fd, m, a, n); }
int ftruncate64(int fd, off_t n) { return fails("ftruncate") ? -1 : REAL(int (*)(int, off_t), "ftruncate64")(fd, n); }
void *mmap(void *at, size_t n, int prot, int flags, int fd, off_t off) {
    if (at && fails("mmap")) return MAP_FAILED; // only maps laid over the log's own reservation
    return REAL(void *(*)(void *, size_t, int, int, int, off_t), "mmap")(at, n, prot, flags, fd, off);
}
