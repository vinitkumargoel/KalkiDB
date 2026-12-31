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
// The real rename(): the one below takes the lock.
static int move(const char *from, const char *to) { return ((int (*)(const char *, const char *))dlsym(RTLD_NEXT, "rename"))(from, to); }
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
        else if (name != e->d_name) move(from, to);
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
    int in = open(path, O_RDONLY); // (fd may be for writing alone)
    for (off_t at = 0; (n = pread(in < 0 ? fd : in, a, sizeof a, at)) > 0; at += n)
        if (pread(o, b, n, at) != n || memcmp(a, b, n)) pwrite(o, a, n, at);
    fstat(fd, &s);
    ftruncate(o, s.st_size);
    if (in >= 0) close(in);
    close(o);
    if (renamed) move(to, whole);
}
static int flush(const char *name, int fd) {
    if (getenv("SLOWFLUSH")) usleep(atoi(getenv("SLOWFLUSH")));
    int r = ((int (*)(int))dlsym(RTLD_NEXT, name))(fd);
    pthread_mutex_lock(&lock);
    keep(fd);
    pthread_mutex_unlock(&lock);
    return r;
}
// What takes another file's place beside it, as the parts of volumes on several drives and the list of the drives do ("x.new" becomes "x"), is there under the new name
// with what was flushed of it, once the directory is flushed too. Until then it is as with new files: `.new-` stands before its name.
int rename(const char *was, const char *is) {
    int r = move(was, is);
    size_t n = strlen(was);
    if (r || !shadow() || !getenv("SHADOWED") || n < 4 || strcmp(was + n - 4, ".new")) return r;
    char from[600], to[600], old[600];
    pthread_mutex_lock(&lock);
    // (the shadow of "/list" and "/catalog" is kept when their directory is flushed)
    if (place(was, from, sizeof from) && place(is, to, sizeof to) && !strstr(is, "/list") && !strstr(is, "/catalog") && (strstr(is, "/files/") || strstr(is, "/drive"))) {
        char *f = strrchr(from, '/') + 1, *t = strrchr(to, '/') + 1, name[300];
        snprintf(name, sizeof name, "%s", t);
        snprintf(t, to + sizeof to - t, ".new-%s", name);
        snprintf(name, sizeof name, "%s", f);
        snprintf(old, sizeof old, "%.*s.new-%s", (int)(f - from), from, name);
        if (move(old, to)) move(from, to);
    }
    pthread_mutex_unlock(&lock);
    return r;
}
int fsync(int fd) { return flush("fsync", fd); }
int fdatasync(int fd) { return flush("fdatasync", fd); }
