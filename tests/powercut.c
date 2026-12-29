// Preloaded into the server by crash.py. Keeps, in $SHADOW, only what a disk holds after a power cut: the content files
// had when they were last flushed. With $SLOWFLUSH each flush takes so many microseconds longer, as on a hard disk. Build: cc -shared -fPIC -O2 -o powercut.so powercut.c -ldl
#define _GNU_SOURCE
#include <dirent.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static const char *shadow(void) { return getenv("SHADOW"); }

static void names(const char *dir) { // the directory was flushed: files gone from it are gone from the disk
    char p[600];
    DIR *d = opendir(shadow());
    for (struct dirent *e; d && (e = readdir(d));) {
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        if (e->d_name[0] != '.' && access(p, F_OK)) { snprintf(p, sizeof p, "%s/%s", shadow(), e->d_name); unlink(p); }
    }
    if (d) closedir(d);
}
static void keep(int fd) {
    static char a[1 << 16], b[1 << 16];
    char link[64], path[512], to[600], whole[600];
    struct stat s;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t n = readlink(link, path, sizeof path - 1);
    if (!shadow() || n < 0 || fstat(fd, &s)) return;
    path[n] = 0;
    if (S_ISDIR(s.st_mode)) {
        names(path);
        static const char *const whole[] = {"/catalog", "/list"}; // renamed into place just before
        for (int i = 0; i < 2; i++) {
            strcpy(path + n, whole[i]);
            if ((fd = open(path, O_RDONLY)) < 0) continue;
            keep(fd);
            close(fd);
        }
        return;
    }
    snprintf(to, sizeof to, "%s/%s", shadow(), strrchr(path, '/') + 1);
    // The server renames the catalog into place, so a kill during this copy must not leave half of it either.
    int renamed = !strcmp(strrchr(path, '/'), "/catalog") || !strcmp(strrchr(path, '/'), "/list");
    if (renamed) { strcpy(whole, to); snprintf(to, sizeof to, "%s.new", shadow()); }
    int o = open(to, O_RDWR | O_CREAT, 0600);
    for (off_t at = 0; (n = pread(fd, a, sizeof a, at)) > 0; at += n)
        if (pread(o, b, n, at) != n || memcmp(a, b, n)) pwrite(o, a, n, at);
    fstat(fd, &s);
    ftruncate(o, s.st_size);
    close(o);
    if (renamed) rename(to, whole);
}
static int flush(const char *name, int fd) {
    if (getenv("SLOWFLUSH")) usleep(atoi(getenv("SLOWFLUSH")));
    int r = ((int (*)(int))dlsym(RTLD_NEXT, name))(fd);
    pthread_mutex_lock(&lock);
    keep(fd);
    pthread_mutex_unlock(&lock);
    return r;
}
int fsync(int fd) { return flush("fsync", fd); }
int fdatasync(int fd) { return flush("fdatasync", fd); }
