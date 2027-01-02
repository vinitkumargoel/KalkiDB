// Preloaded into the server by sweep.py. Counts the calls that touch the database directory, for each kind of call and file apart ("fsync
// catalog.new"), and makes those that $SWEEP names fail: SWEEP=<call> <file>:<which one>:<errno>:<how many>. $SWEEP_DIR is the directory, and
// $SWEEP_SEEN a file that gets a line for every call.
#define _GNU_SOURCE
#include <ctype.h>
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdarg.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define REAL(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))
static atomic_long calls;
static void tell(int fd, const char *s) { syscall(SYS_write, fd, s, strlen(s)); } // not through the write() below

// What a path is to the database: a segment, a volume of files, the directory itself, or the name of another file with its numbers left out. NULL: none of its files.
static const char *kind(const char *path, char *out, size_t n) {
    const char *dir = getenv("SWEEP_DIR");
    size_t l = dir ? strlen(dir) : 0, o = 0;
    if (!l || strncmp(path, dir, l) || (path[l] && path[l] != '/')) return NULL;
    path += l;
    while (*path == '/') path++;
    if (!*path) return "directory";
    size_t end = strlen(path);
    if (end > 10 && !strcmp(path + end - 10, " (deleted)")) end -= 10;
    if (path[0] == '#') return "nameless"; // O_TMPFILE
    if (end > 4 && !strncmp(path + end - 4, ".seg", 4)) return "segment";
    if (end > 4 && !strncmp(path + end - 4, ".vol", 4)) return "volume";
    if (!strncmp(path, "catalog-", 8)) return "catalog-N";
    for (size_t i = 0; i < end && o + 2 < n; i++) {
        if (!isdigit((unsigned char)path[i])) out[o++] = path[i];
        else if (!o || out[o - 1] != 'N') out[o++] = 'N';
    }
    out[o] = 0;
    return out;
}
static int fails(const char *call, const char *path) {
    char name[NAME_MAX + 2], what[NAME_MAX + 40], line[NAME_MAX + 80];
    int before = errno, e = EIO;
    const char *k = path ? kind(path, name, sizeof name) : NULL, *f = getenv("SWEEP"), *seen = getenv("SWEEP_SEEN");
    if (!k) return 0;
    size_t n = snprintf(what, sizeof what, "%s %s", call, k);
    if (seen) {
        int fd = syscall(SYS_openat, AT_FDCWD, seen, O_WRONLY | O_CREAT | O_APPEND, 0600);
        snprintf(line, sizeof line, "%s\n", what);
        tell(fd, line);
        syscall(SYS_close, fd);
    }
    errno = before;
    if (!f || strncmp(f, what, n) || f[n] != ':') return 0;
    long which = 0, many = 1, c = atomic_fetch_add(&calls, 1);
    sscanf(f + n, ":%ld:%d:%ld", &which, &e, &many);
    if (c < which || c - which >= many) return 0;
    snprintf(line, sizeof line, "sweep.so: %s, call %ld, fails\n", what, c);
    tell(2, line);
    errno = e;
    return 1;
}
static int fails_fd(const char *call, int fd) {
    char link[64];
    static __thread char path[PATH_MAX];   // not on the stack: a handler of a signal that ends the server has little of it, and writes its last line
    int before = errno;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = syscall(SYS_readlinkat, AT_FDCWD, link, path, sizeof path - 1);
    errno = before;
    if (n < 0) return 0;
    path[n] = 0;
    return fails(call, path);
}

static int with_mode(int flags) { return flags & O_CREAT || (flags & O_TMPFILE) == O_TMPFILE; }
#define OPEN(name) \
    int name(const char *p, int flags, ...) { \
        va_list a; \
        va_start(a, flags); \
        int mode = with_mode(flags) ? va_arg(a, int) : 0; \
        va_end(a); \
        return fails((flags & O_TMPFILE) == O_TMPFILE ? "tmpfile" : flags & O_CREAT ? "create" : "open", p) ? -1 : REAL(name)(p, flags, mode); \
    }
OPEN(open)
OPEN(open64)
DIR *opendir(const char *p) { return fails("opendir", p) ? NULL : REAL(opendir)(p); }
struct dirent64 *readdir64(DIR *d) { return fails_fd("readdir", dirfd(d)) ? NULL : REAL(readdir64)(d); }
int mkdir(const char *p, mode_t m) { return fails("mkdir", p) ? -1 : REAL(mkdir)(p, m); }
int flock(int fd, int op) { return fails_fd("flock", fd) ? -1 : REAL(flock)(fd, op); }
int statx(int fd, const char *restrict p, int flags, unsigned mask, struct statx *restrict s) {
    return (*p ? fails("stat", p) : fails_fd("stat", fd)) ? -1 : REAL(statx)(fd, p, flags, mask, s);
}

ssize_t read(int fd, void *b, size_t n) { return fails_fd("read", fd) ? -1 : REAL(read)(fd, b, n); }
ssize_t pread64(int fd, void *b, size_t n, off64_t at) { return fails_fd("pread", fd) ? -1 : REAL(pread64)(fd, b, n, at); }
// half of what a failing write was given arrives
ssize_t write(int fd, const void *b, size_t n) {
    if (!fails_fd("write", fd)) return REAL(write)(fd, b, n);
    int e = errno;
    syscall(SYS_write, fd, b, n / 2);
    errno = e;
    return -1;
}
ssize_t pwrite64(int fd, const void *b, size_t n, off64_t at) {
    if (!fails_fd("pwrite", fd)) return REAL(pwrite64)(fd, b, n, at);
    int e = errno;
    syscall(SYS_pwrite64, fd, b, n / 2, at);
    errno = e;
    return -1;
}
int fsync(int fd) { return fails_fd("fsync", fd) ? -1 : REAL(fsync)(fd); }
int fdatasync(int fd) { return fails_fd("fdatasync", fd) ? -1 : REAL(fdatasync)(fd); }
int fallocate(int fd, int m, off_t at, off_t n) { return fails_fd("fallocate", fd) ? -1 : REAL(fallocate)(fd, m, at, n); }
int ftruncate64(int fd, off64_t n) { return fails_fd("ftruncate", fd) ? -1 : REAL(ftruncate64)(fd, n); }

int rename(const char *a, const char *b) { return fails("rename", a) ? -1 : REAL(rename)(a, b); }
int unlink(const char *p) { return fails("unlink", p) ? -1 : REAL(unlink)(p); }
int linkat(int a, const char *from, int b, const char *to, int flags) { return fails("link", from) ? -1 : REAL(linkat)(a, from, b, to, flags); }

#define MAP(name) \
    void *name(void *at, size_t n, int prot, int flags, int fd, off_t off) { \
        if (fd >= 0 && fails_fd("mmap", fd)) return MAP_FAILED; \
        if (fd < 0 && at && flags & MAP_FIXED && fails("mmap", getenv("SWEEP_DIR"))) return MAP_FAILED; /* memory inside the log's reservation */ \
        return REAL(name)(at, n, prot, flags, fd, off); \
    }
MAP(mmap)
MAP(mmap64)
