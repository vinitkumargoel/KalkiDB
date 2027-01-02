/* Notes in the file PIPES when the process itself lets a closed connection end it again. Programs that it starts may. */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <signal.h>
#include <stdlib.h>
#include <unistd.h>

static pid_t own;
__attribute__((constructor)) static void begin(void) { own = getpid(); }

void (*signal(int s, void (*to)(int)))(int) {
    static void (*(*real)(int, void (*)(int)))(int);
    if (!real) real = dlsym(RTLD_NEXT, "signal");
    const char *p = getenv("PIPES");
    if (s == SIGPIPE && to == SIG_DFL && getpid() == own && p) {
        int f = open(p, O_WRONLY | O_CREAT | O_APPEND, 0600);
        if (f >= 0) { write(f, "x", 1); close(f); }
    }
    return real(s, to);
}
