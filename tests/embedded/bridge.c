// Lets programs that talk to a server talk to the library instead, so that the tests of the server can test it as well: a thread for each
// connection takes MongoDB's messages apart and gives the commands to libsandpiperdb.so.
// build: cc -O2 -g -pthread -Ilibrary/include -o target/bridge tests/embedded/bridge.c -Ltarget/release -lsandpiperdb -Wl,-rpath,'$ORIGIN/release'
// usage: bridge --port <n> --dbpath <dir> [--replSet <name>] [--quick | --brief], in the place of the server
// With options that only a server knows, such as --auth, it starts the one that SANDPIPERDB_SERVER names. --quick: tries every command with
// SANDPIPERDB_QUICK first, as an event loop does. --brief: the same with SANDPIPERDB_BRIEF, as the Python package does with some.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
#include "sandpiperdb.h"
typedef uint8_t u8; typedef uint32_t u32;
static sandpiperdb *db; static int quick; static volatile int over;
static u32 rd(const u8 *p) { u32 n; memcpy(&n, p, 4); return n; }
static int get(int s, u8 *p, size_t n) { while (n) { ssize_t r = read(s, p, n); if (r <= 0) return 0; p += r; n -= r; } return 1; }
static int put(int s, const u8 *p, size_t n) { while (n) { ssize_t r = write(s, p, n); if (r <= 0) return 0; p += r; n -= r; } return 1; }
static int is(const u8 *doc, size_t n, const char *name) { size_t l = strlen(name) + 1; return n > 5 + l && !memcmp(doc + 5, name, l); }
static void *serve(void *arg) {
  int s = (long)arg, one = 1; setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
  u8 h[16], *m = NULL, *body2 = NULL; sandpiperdb_reply r = {0}; size_t room = 0; u32 id = 0;
  while (get(s, h, 16)) {
    u32 len = rd(h), op = rd(h + 12), flags = 0; if (len < 26 || len > 48000000 || rd(h + 8)) break;
    if (len > room) { free(m); m = malloc(room = len); } if (!get(s, m, len - 16)) break;
    const u8 *p = m, *end = m + len - 16, *body = NULL, *items = NULL; const char *list = NULL; size_t n = 0, size = 0; int bad = 0;
    if (op == 2013) {
      flags = rd(p); p += 4; if (flags & 0xfffc) break; if (flags & 1) end -= 4;
      while (p < end && !bad) {
        if (*p == 0 && !body && end - p >= 6 && rd(p + 1) <= end - p - 1) { body = p + 1; n = rd(p + 1); p += 1 + n; }
        else if (*p == 1 && !list && end - p >= 6 && rd(p + 1) >= 5 && rd(p + 1) <= end - p - 1) {
          size_t whole = rd(p + 1); list = (const char *)p + 5; size_t l = strnlen(list, whole - 4); if (l == whole - 4) { bad = 1; break; }
          items = p + 5 + l + 1; size = whole - 4 - l - 1; p += 1 + whole;
        } else bad = 1;
      }
      if (!body) bad = 1;
    } else if (op == 2004) { // the old way to say hello, which has no $db
      p += 4; p += strnlen((char *)p, end - p) + 1 + 8; if (end - p < 5 || rd(p) > end - p) break;
      static const u8 more[] = "\x02$db\0\x06\0\0\0admin\0"; size_t was = rd(p); free(body2); body2 = malloc(was + sizeof more);
      memcpy(body2, p, was - 1); memcpy(body2 + was - 1, more, sizeof more); n = was + sizeof more - 1; u32 l = n; memcpy(body2, &l, 4); body = body2;
    } else bad = 1;
    if (bad) break;
    int x;
    if (is(body, n, "shutdown")) { over = 1; sandpiperdb_close(db); _exit(0); }
    static const u8 fine[] = "\x11\0\0\0\x01ok\0\0\0\0\0\0\0\xf0\x3f";
    if (is(body, n, "replSetInitiate")) { sandpiperdb_reply_free(&r); r = (sandpiperdb_reply){0}; x = -1; } // it is a set of its own from the start
    else {
      x = quick ? sandpiperdb_call(db, body, n, list, items, size, quick, &r) : SANDPIPERDB_LATER;
      if (x == SANDPIPERDB_LATER) x = sandpiperdb_call(db, body, n, list, items, size, 0, &r);
      else if (x == SANDPIPERDB_UNFLUSHED) x = sandpiperdb_flush(db);
      if (x || over) break; // a server that stops says nothing more
    }
    if (op == 2013 && flags & 2) continue;
    const u8 *d = x < 0 ? fine : r.data; u32 l = x < 0 ? 17 : r.length, front = op == 2013 ? 21 : 36; u8 o[36] = {0};
    u32 all = front + l, code = op == 2013 ? 2013 : 1; id++; memcpy(o, &all, 4); memcpy(o + 4, &id, 4); memcpy(o + 8, h + 4, 4); memcpy(o + 12, &code, 4); if (op != 2013) { o[16] = 8; o[32] = 1; }
    if (send(s, o, front, MSG_MORE) != front || !put(s, d, l)) break;
  }
  close(s); free(m); free(body2); sandpiperdb_reply_free(&r); return NULL;
}
static void hear(void *_, const char *line) { fprintf(stderr, "%s\n", line); }
static sigset_t ends;
static void *stop(void *_) { int s; sigwait(&ends, &s); over = 1; sandpiperdb_close(db); _exit(0); }
int main(int c, char **v) {
  int port = 27017, set = 0; const char *dir = "data";
  if (c > 1 && !strcmp(v[1], "--help")) { puts("--port --dbpath --replSet --threads"); return 0; } // what the tests may use
  for (int i = 1; i < c; i++) {
    if (!strcmp(v[i], "--port") && i + 1 < c) port = atoi(v[++i]);
    else if (!strcmp(v[i], "--dbpath") && i + 1 < c) dir = v[++i];
    else if (!strcmp(v[i], "--replSet") && i + 1 < c) set = 1, i++;
    else if (!strcmp(v[i], "--quick")) quick = SANDPIPERDB_QUICK;
    else if (!strcmp(v[i], "--brief")) quick = SANDPIPERDB_BRIEF;
    else if ((!strcmp(v[i], "--threads") || !strcmp(v[i], "--oplogSize")) && i + 1 < c) i++;
    else { char *server = getenv("SANDPIPERDB_SERVER"); if (!server) { fprintf(stderr, "%s is for the server; SANDPIPERDB_SERVER can say where that is\n", v[i]); return 1; } execv(server, v); return 1; }
  }
  if (getenv("BRIDGE_QUICK")) quick = SANDPIPERDB_QUICK; if (getenv("BRIDGE_BRIEF")) quick = SANDPIPERDB_BRIEF; // for tests that start it themselves and know no such option
  if (getenv("BRIDGE_SET")) set = 1;
  signal(SIGPIPE, SIG_IGN); sigemptyset(&ends); sigaddset(&ends, SIGTERM); sigaddset(&ends, SIGINT); pthread_sigmask(SIG_BLOCK, &ends, NULL);
  sandpiperdb_log(hear, NULL);
  char why[512]; if (sandpiperdb_open(dir, set ? SANDPIPERDB_TRANSACTIONS : 0, &db, why, sizeof why)) { fprintf(stderr, "%s\n", why); return 1; }
  pthread_t t; pthread_create(&t, NULL, stop, NULL);
  int l = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0), one = 1; setsockopt(l, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
  struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
  if (bind(l, (void *)&a, sizeof a) || listen(l, 1024)) { perror("listen"); return 1; }
  fprintf(stderr, "listening\n");
  pthread_attr_t at; pthread_attr_init(&at); pthread_attr_setstacksize(&at, 128 << 10); pthread_attr_setdetachstate(&at, PTHREAD_CREATE_DETACHED); // small on purpose
  for (;;) { long s = accept4(l, NULL, NULL, SOCK_CLOEXEC); if (s >= 0 && pthread_create(&t, &at, serve, (void *)s)) close(s); }
}
