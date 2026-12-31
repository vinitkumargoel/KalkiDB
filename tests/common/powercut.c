// Preloaded into the server by crash.py. Keeps, in $SHADOW, only what a disk holds after a power cut: the content files
// had when they were last flushed. With $SLOWFLUSH each flush takes so many microseconds longer, as on a hard disk.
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

// Where the shadow of a path is. Below $SHADOWED, the data directory, it has the same place; without that it lies in the shadow itself.
// Returns 1 for what is in a directory of the data directory: a new file there is only found once that directory was flushed.
static int place(const char *path, char *to, size_t n) {
    const char *top = getenv("SHADOWED");
    size_t l = top ? strlen(top) : 0;
    if (l && !strncmp(path, top, l) && (path[l] == '/' || !path[l])) {
        snprintf(to, n, "%s%s", shadow(), path + l);
        return path[l] && strchr(path + l + 1, '/') != NULL;
    }
    snprintf(to, n, "%s/%s", shadow(), strrchr(path, '/') + 1);
    return 0;
}
static void names(const char *dir) { // the directory was flushed: files gone from it are gone from the disk, and new ones are there
    char p[600], in[600], from[900], to[900];
    struct stat s;
    const char *top = getenv("SHADOWED");
    if (top) place(dir, in, sizeof in);
    else snprintf(in, sizeof in, "%s", shadow());
    DIR *d = opendir(in);
    for (struct dirent *e; d && (e = readdir(d));) {
        const char *name = strncmp(e->d_name, ".new-", 5) ? e->d_name : e->d_name + 5;
        if (*name == '.') continue;
        snprintf(p, sizeof p, "%s/%s", dir, name);
        snprintf(from, sizeof from, "%s/%s", in, e->d_name);
        snprintf(to, sizeof to, "%s/%s", in, name);
        if (access(p, F_OK)) unlink(from);
        else if (name != e->d_name) rename(from, to);
    }
    if (d) closedir(d);
    d = top ? opendir(dir) : NULL;
    for (struct dirent *e; d && (e = readdir(d));) {
        snprintf(p, sizeof p, "%s/%s", dir, e->d_name);
        snprintf(to, sizeof to, "%s/%s", in, e->d_name);
        if (e->d_name[0] != '.' && !stat(p, &s) && S_ISDIR(s.st_mode)) mkdir(to, 0700);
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
    if (!s.st_nlink) return; // it was deleted meanwhile
    if (place(path, to, sizeof to) && access(to, F_OK)) {
        char *name = strrchr(to, '/') + 1, was[300];
        snprintf(was, sizeof was, "%s", name);
        snprintf(name, to + sizeof to - name, ".new-%s", was);
    }
    // The server renames the catalog into place, so a kill during this copy must not leave half of it either.
    int renamed = !strcmp(strrchr(path, '/'), "/catalog") || !strcmp(strrchr(path, '/'), "/list");
    if (renamed) { strcpy(whole, to); snprintf(to, sizeof to, "%s.new", shadow()); }
    int o = open(to, O_RDWR | O_CREAT, 0600);
    if (o < 0) return; // its directory was never flushed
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
