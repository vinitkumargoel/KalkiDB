// Preloaded into the server by ahead.py, disk.py, faults.py, catalog.py and repair.py: makes one kind of system call fail. FAIL=<call>:<which one>:<errno>:<how many>.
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
// BADPAGE=<file with its path>:<offset>: a block of 4096 bytes there that the disk cannot read, for repair.py.
ssize_t pread64(int fd, void *b, size_t n, off_t at) {
    const char *f = getenv("BADPAGE"), *colon = f ? strrchr(f, ':') : 0;
    char link[64], path[4096] = "";
    if (colon) {
        snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
        ssize_t len = readlink(link, path, sizeof path - 1);
        off_t bad = atoll(colon + 1);
        if (len == colon - f && !strncmp(path, f, len) && at < bad + 4096 && at + (off_t)n > bad) {
            errno = EIO;
            return -1;
        }
    }
    return REAL(ssize_t (*)(int, void *, size_t, off_t), "pread64")(fd, b, n, at);
}
// SLOW=<milliseconds>: a disk that takes so much longer for each flush, for catalog.py.
static void slow(void) { if (getenv("SLOW")) usleep(atoi(getenv("SLOW")) * 1000); }
int fsync(int fd) { slow(); return fails("fsync") ? -1 : REAL(int (*)(int), "fsync")(fd); }
int fdatasync(int fd) { slow(); return fails("fdatasync") ? -1 : REAL(int (*)(int), "fdatasync")(fd); }
int rename(const char *a, const char *b) { return fails("rename") ? -1 : REAL(int (*)(const char *, const char *), "rename")(a, b); }
int fallocate(int fd, int m, off_t a, off_t n) { return fails("fallocate") ? -1 : REAL(int (*)(int, int, off_t, off_t), "fallocate")(fd, m, a, n); }
int ftruncate64(int fd, off_t n) { return fails("ftruncate") ? -1 : REAL(int (*)(int, off_t), "ftruncate64")(fd, n); }
void *mmap(void *at, size_t n, int prot, int flags, int fd, off_t off) {
    if (at && fails("mmap")) return MAP_FAILED; // only maps laid over the log's own reservation
    return REAL(void *(*)(void *, size_t, int, int, int, off_t), "mmap")(at, n, prot, flags, fd, off);
}
// COLD=<n>: every n-th time the server asks whether some bytes of a file are in memory, the first page is not, for ahead.py.
int mincore(void *at, size_t n, unsigned char *v) {
    static atomic_long asked;
    int r = REAL(int (*)(void *, size_t, unsigned char *), "mincore")(at, n, v);
    if (!r && getenv("COLD") && atomic_fetch_add(&asked, 1) % atoi(getenv("COLD")) == 0) v[0] &= ~1;
    return r;
}
