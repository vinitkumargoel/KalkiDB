// Closed-loop client for documents of any size: every connection sends one request and waits for the whole answer.
// usage: client port kind conns threads secs ndocs docs.bin template.bin batch idpath_offset firstnew
// kind: load (all documents once, in batches), insert (one new document each), read, field, update (template with the _id put in)
// docs.bin: u32 count, u32 lengths[count], documents, each starting with an ObjectId _id. Prints one JSON line.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
typedef uint8_t u8; typedef uint32_t u32; typedef uint64_t u64;
enum { LOAD, INSERT, READ, FIELD, UPDATE };
static const char *names[] = {"load", "insert", "read", "field", "update"};
static int port, kind, conns, threads, batch; static double secs; static u64 ndocs, t_end, firstnew; static u32 *lens; static u64 *offs; static u8 *docs, *tpl; static u32 tlen, idoff, minread; static atomic_ullong nextid;
static u64 now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec; }
static u64 mix(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ull; x ^= x >> 27; x *= 0x94d049bb133111ebull; return x ^ x >> 31; }
static void idof(u64 i, u8 *o) { u32 t = htonl(0x65000000u + i / 1000), c = htonl((u32)i << 8); memcpy(o, &t, 4); memcpy(o + 4, "\x7a\x11\xc3\x5e\x09", 5); memcpy(o + 9, &c, 3); }
typedef struct { int fd, n; u8 *out, *in; size_t olen, sent, got, ocap, icap; u64 t0, id; int docat; } C;
typedef struct { pthread_t th; int nc, first; u64 ops, errs, seed, in, out; u32 *lat; size_t nl, cl; } T;
static void room(C *c, size_t n) { if (n > c->ocap) { c->ocap = n * 5 / 4; c->out = realloc(c->out, c->ocap); } }
// an insert command for documents k, k+1.. with the ids id, id+1..
static void ins(C *c, u64 k, u64 id, int n) {
  static const char head[] = "\2insert\0\5\0\0\0docs\0\3writeConcern\0\x10\0\0\0\x10w\0\1\0\0\0\x08j\0\0\0\2$db\0\6\0\0\0bench";
  size_t want = 200; for (int i = 0; i < n; i++) want += lens[(k + i) % ndocs]; room(c, want);
  u8 *p = c->out + 16; u32 z = 0; memcpy(p, &z, 4); p += 4; *p++ = 0; u32 bl = 4 + sizeof head + 1; memcpy(p, &bl, 4); p += 4; memcpy(p, head, sizeof head); p += sizeof head; *p++ = 0;
  *p++ = 1; u8 *s = p; p += 4; memcpy(p, "documents", 10); p += 10;
  for (int i = 0; i < n; i++) { u64 d = (k + i) % ndocs; memcpy(p, docs + offs[d], lens[d]); idof(id + i, p + 9); c->docat = p + 9 - c->out; p += lens[d]; }
  u32 sl = p - s; memcpy(s, &sl, 4); c->olen = p - c->out; u32 h[4] = {c->olen, 1, 0, 2013}; memcpy(c->out, h, 16);
}
static int next(T *t, C *c) {
  if (kind == LOAD) { u64 i = atomic_fetch_add(&nextid, batch); if (i >= ndocs) return 0; c->n = i + batch > ndocs ? ndocs - i : batch; ins(c, i, i, c->n); }
  else {
    if (now() >= t_end) return 0;
    c->n = 1;
    if (kind == INSERT) {
      u64 i = atomic_fetch_add(&nextid, 1);
      if (c->olen > 65536) idof(firstnew + i, c->out + c->docat);  // large documents: only the _id is new, so that the client does not spend its time copying
      else ins(c, i % ndocs, firstnew + i, 1);
    } else { c->id = mix(t->seed++) % ndocs; if (!c->olen) { room(c, tlen); memcpy(c->out, tpl, tlen); c->olen = tlen; } idof(c->id, c->out + idoff); }
  }
  c->sent = c->got = 0; c->t0 = now(); return 1;
}
static int has(const u8 *p, size_t n, const void *k, size_t m) { return memmem(p, n, k, m) != 0; }
static int good(C *c, size_t n) {
  static const u8 ok[] = {1, 'o', 'k', 0, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F}; const u8 *p = c->in; size_t tail = n < 100 ? n : 100;
  if (!has(p + n - tail, tail, ok, 12)) return 0;
  if (kind == READ) { u8 o[12]; idof(c->id, o); return n >= minread && has(p, n < 300 ? n : 300, o, 12); }
  if (kind == FIELD) return n < 2000 && has(p, n, "status\0\5\0\0\0live", 16);
  u8 k[7] = {16, 'n', 0}; memcpy(k + 3, &c->n, 4); if (!has(p, n, k, 7) || has(p, n, "writeErrors", 11)) return 0;
  return kind != UPDATE || has(p, n, "nModified\0\1\0\0\0", 14);
}
static void *run(void *arg) {
  T *t = arg; int ep = epoll_create1(0), live = 0; C *cs = calloc(t->nc, sizeof(C));
  for (int i = 0; i < t->nc; i++) {
    C *c = &cs[i]; int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    c->fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4); if (connect(c->fd, (void *)&a, sizeof a)) { perror("connect"); exit(1); }
    fcntl(c->fd, F_SETFL, O_NONBLOCK); c->icap = 65536; c->in = malloc(c->icap); if (kind == INSERT) ins(c, t->first + i, 0, 1);
    struct epoll_event e = {.events = EPOLLIN | EPOLLOUT | EPOLLET, .data.ptr = c}; epoll_ctl(ep, EPOLL_CTL_ADD, c->fd, &e);
  }
  for (int i = 0; i < t->nc; i++) if (next(t, &cs[i])) live++; else cs[i].t0 = 0;
  // every connection is moved on as far as it goes whenever its socket has news
  for (int first = 1; live;) {
    struct epoll_event ev[64]; int n;
    if (first) { n = t->nc; first = 0; for (int i = 0; i < n; i++) ev[i].data.ptr = &cs[i]; } else n = epoll_wait(ep, ev, 64, 120000);
    if (n == 0) { fprintf(stderr, "stalled\n"); exit(1); }
    for (int i = 0; i < n; i++) {
      C *c = ev[i].data.ptr; if (!c->t0) continue;
      for (;;) {
        int wait = 0;
        while (c->sent < c->olen) { ssize_t w = send(c->fd, c->out + c->sent, c->olen - c->sent, MSG_NOSIGNAL); if (w < 0) { if (errno == EAGAIN) { wait = 1; break; } perror("send"); exit(1); } c->sent += w; }
        if (wait) break;
        size_t need = 0;
        for (;;) {
          need = c->got >= 4 ? *(u32 *)c->in : 0; if (need && c->got >= need) break;
          if (need > c->icap) { c->icap = need + 65536; c->in = realloc(c->in, c->icap); }
          ssize_t r = recv(c->fd, c->in + c->got, c->icap - c->got, 0);
          if (r < 0 && errno == EAGAIN) { wait = 1; break; } if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); } c->got += r;
        }
        if (wait) break;
        if (t->nl == t->cl) { t->cl = t->cl ? t->cl * 2 : 65536; t->lat = realloc(t->lat, t->cl * 4); } t->lat[t->nl++] = (now() - c->t0) / 1000;
        if (good(c, need)) t->ops += c->n; else { if (!t->errs) fprintf(stderr, "bad reply, %zu bytes: %.200s\n", need, c->in + 26); t->errs++; }
        t->in += need; t->out += c->olen; if (!next(t, c)) { c->t0 = 0; live--; break; }
      }
    }
  }
  return 0;
}
static int cmp(const void *a, const void *b) { u32 x = *(u32 *)a, y = *(u32 *)b; return x < y ? -1 : x > y; }
int main(int n, char **v) {
  if (n < 12) return 1;
  port = atoi(v[1]); while (strcmp(names[kind], v[2])) kind++; conns = atoi(v[3]); threads = atoi(v[4]); secs = atof(v[5]); batch = atoi(v[9]); idoff = atoi(v[10]); firstnew = strtoull(v[11], 0, 10);
  int f = open(v[7], O_RDONLY); struct stat st; fstat(f, &st); u8 *m = mmap(0, st.st_size, PROT_READ, MAP_PRIVATE | (kind == LOAD || kind == INSERT ? MAP_POPULATE : 0), f, 0); ndocs = *(u32 *)m; lens = (u32 *)(m + 4); docs = m + 4 + 4 * ndocs;
  offs = malloc(8 * ndocs); u64 o = 0; minread = -1; for (u64 i = 0; i < ndocs; i++) { offs[i] = o; o += lens[i]; if (lens[i] < minread) minread = lens[i]; }
  f = open(v[8], O_RDONLY); fstat(f, &st); tlen = st.st_size; tpl = malloc(tlen); if (read(f, tpl, tlen) != tlen) return 1;
  T *ts = calloc(threads, sizeof *ts); u64 t0 = now(); t_end = t0 + secs * 1e9;
  for (int i = 0, a = 0; i < threads; a += ts[i++].nc) { ts[i].first = a; ts[i].nc = conns / threads + (i < conns % threads); ts[i].seed = mix(t0 + i); pthread_create(&ts[i].th, 0, run, &ts[i]); }
  T s = {0}; for (int i = 0; i < threads; i++) { T *t = &ts[i]; pthread_join(t->th, 0); s.ops += t->ops; s.errs += t->errs; s.in += t->in; s.out += t->out; s.lat = realloc(s.lat, (s.nl + t->nl + 1) * 4); memcpy(s.lat + s.nl, t->lat, t->nl * 4); s.nl += t->nl; }
  double el = (now() - t0) / 1e9; qsort(s.lat, s.nl, 4, cmp);
  printf("{\"ops\":%llu,\"errs\":%llu,\"secs\":%.3f,\"ops_s\":%.2f,\"p50_us\":%u,\"p99_us\":%u,\"max_us\":%u,\"in_mb\":%.1f,\"out_mb\":%.1f}\n", (unsigned long long)s.ops, (unsigned long long)s.errs, el, s.ops / el, s.lat[s.nl / 2], s.lat[s.nl * 99 / 100], s.lat[s.nl - 1], s.in / 1e6, s.out / 1e6);
}
