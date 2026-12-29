// Preloaded into the server by stall.py: its writes to files and its flushes stand still for as long as the file that STALL names exists.
// Build: cc -shared -fPIC -O2 -o stall.so stall.c -ldl
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stdlib.h>
#include <sys/types.h>
#include <unistd.h>
static void stall(void) { const char *f = getenv("STALL"); while (f && !access(f, F_OK)) usleep(1000); }
#define REAL(type, name) ((type)dlsym(RTLD_NEXT, name))
ssize_t pwrite64(int fd, const void *b, size_t n, off_t at) { stall(); return REAL(ssize_t (*)(int, const void *, size_t, off_t), "pwrite64")(fd, b, n, at); }
int fdatasync(int fd) { stall(); return REAL(int (*)(int), "fdatasync")(fd); }
int fsync(int fd) { stall(); return REAL(int (*)(int), "fsync")(fd); }
