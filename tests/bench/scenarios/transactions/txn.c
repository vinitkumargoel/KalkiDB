// Closed-loop load generator for multi-document transactions, for any MongoDB-compatible server. Own BSON over OP_MSG, after tests/bench/load.c.
// usage: txn port kind size conns threads seconds naccounts hot majority|w1 now|driver
//   kind   updates: `size` commands that each update one account ($inc, the amounts of one transaction add up to 0), then commitTransaction
//          batch:   the same updates in one command
//          transfer: find the payer, update both accounts, insert a ledger entry, commit
//   hot    0: every client has accounts of its own, so no conflicts. n: all clients draw from the same n accounts
//   retry  after a TransientTransactionError the client sends abortTransaction, as drivers do, and starts the transaction again:
//          at once, or after the pause of the drivers' withTransaction (random part of 5 ms x 1.5^(n-1), at most 500 ms)
// Latency is from the start of the first attempt to the answer of the commit. A transaction that conflicts after the time is up is given up.
// The first 0.5 s warm up and are not in speed or latency; "all" counts every commit there was, for checking totals. Any unexpected answer ends the run.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
typedef uint8_t u8; typedef uint32_t u32; typedef uint64_t u64;
enum { UPDATES, BATCH, TRANSFER };
static int port, kind, size, conns, threads, majority, driver; static u64 nacc, hot, t_warm, t_end; static double secs;
static u64 now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec; }
static u64 mix(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ull; x ^= x >> 27; x *= 0x94d049bb133111ebull; return x ^ x >> 31; }
typedef struct { u8 *p; size_t n, cap; } B;
static void put(B *b, const void *d, size_t n) { if (b->n + n > b->cap) { b->cap = (b->n + n) * 2; b->p = realloc(b->p, b->cap); } memcpy(b->p + b->n, d, n); b->n += n; }
static void key(B *b, u8 t, const char *k) { put(b, &t, 1); put(b, k, strlen(k) + 1); }
static void i32(B *b, const char *k, int v) { key(b, 16, k); put(b, &v, 4); }
static void i64(B *b, const char *k, long long v) { key(b, 18, k); put(b, &v, 8); }
static void bol(B *b, const char *k, u8 v) { key(b, 8, k); put(b, &v, 1); }
static void str(B *b, const char *k, const char *s) { key(b, 2, k); int n = strlen(s) + 1; put(b, &n, 4); put(b, s, n); }
static size_t beg(B *b) { put(b, "\0\0\0\0", 4); return b->n - 4; }
static size_t sub(B *b, u8 t, const char *k) { key(b, t, k); return beg(b); }
static void end(B *b, size_t a) { put(b, "", 1); int n = b->n - a; memcpy(b->p + a, &n, 4); }

typedef struct {
  int fd; B out, in; u8 uuid[16]; long long txn; u64 t0, wake, seed; int step, tries, aborting, fresh, idx; u64 *acc; int *amt; long long entry;
} C;
typedef struct { pthread_t th; int first, nc; u64 commits, all, conflicts, conflicts_all, gaveup, *lat, nlat, caplat; int most; u64 at_commit; } T;

static size_t open_msg(B *b, const char *cmd, const char *coll) { b->n = 0; u32 h[5] = {0, 1, 0, 2013, 0}; put(b, h, 20); put(b, "", 1); size_t a = beg(b); if (coll) str(b, cmd, coll); else i32(b, cmd, 1); return a; }
static void close_msg(C *c, size_t body, const char *db, int first) {
  B *b = &c->out; size_t l = sub(b, 3, "lsid"); key(b, 5, "id"); int n = 16; put(b, &n, 4); put(b, "\4", 1); put(b, c->uuid, 16); end(b, l);
  i64(b, "txnNumber", c->txn); if (first) bol(b, "startTransaction", 1); bol(b, "autocommit", 0); str(b, "$db", db); end(b, body);
}
static void upd(B *b, const char *k, u64 id, int amt) {
  size_t d = k ? sub(b, 3, k) : beg(b), q = sub(b, 3, "q"); i32(b, "_id", id); end(b, q);
  size_t u = sub(b, 3, "u"), i = sub(b, 3, "$inc"); i64(b, "balance", amt); i64(b, "changes", 1); end(b, i); end(b, u); end(b, d);
}
static int steps(void) { return kind == UPDATES ? size : kind == BATCH ? 1 : 4; }
static void send_all(C *c) {
  u32 n = c->out.n; memcpy(c->out.p, &n, 4); size_t s = 0;
  while (s < c->out.n) { ssize_t w = send(c->fd, c->out.p + s, c->out.n - s, MSG_NOSIGNAL); if (w < 0) { if (errno == EINTR) continue; perror("send"); exit(1); } s += w; }
}
static void one_update(C *c, int i, int first) {
  size_t b = open_msg(&c->out, "update", "accounts"), a = sub(&c->out, 4, "updates"); upd(&c->out, "0", c->acc[i], c->amt[i]); end(&c->out, a); close_msg(c, b, "bench", first);
}
static void next_cmd(C *c) {
  B *o = &c->out; size_t b, a; int first = c->step == 0;
  if (c->aborting) { b = open_msg(o, "abortTransaction", 0); close_msg(c, b, "admin", 0); }
  else if (c->step == steps()) {
    b = open_msg(o, "commitTransaction", 0); a = sub(o, 3, "writeConcern"); if (majority) str(o, "w", "majority"); else { i32(o, "w", 1); bol(o, "j", 0); } end(o, a); close_msg(c, b, "admin", 0);
  } else if (kind == UPDATES) one_update(c, c->step, first);
  else if (kind == BATCH) { b = open_msg(o, "update", "accounts"); close_msg(c, b, "bench", 1); put(o, "\1", 1); size_t s = o->n; put(o, "\0\0\0\0", 4); put(o, "updates", 8); for (int i = 0; i < size; i++) upd(o, 0, c->acc[i], c->amt[i]); u32 n = o->n - s; memcpy(o->p + s, &n, 4); }
  else if (c->step == 0) { b = open_msg(o, "find", "accounts"); a = sub(o, 3, "filter"); i32(o, "_id", c->acc[0]); end(o, a); i32(o, "limit", 1); bol(o, "singleBatch", 1); close_msg(c, b, "bench", 1); }
  else if (c->step < 3) one_update(c, c->step - 1, 0);
  else {
    b = open_msg(o, "insert", "ledger"); a = sub(o, 4, "documents"); size_t d = sub(o, 3, "0"); i64(o, "_id", c->entry); i32(o, "from", c->acc[0]); i32(o, "to", c->acc[1]); i64(o, "amount", c->amt[1]); end(o, d); end(o, a); close_msg(c, b, "bench", 0);
  }
  send_all(c);
}
static u64 rnd(C *c) { return mix(c->seed += 0x9e3779b97f4a7c15ull); }
static void begin(C *c) { c->txn++; c->step = 0; c->aborting = 0; next_cmd(c); }
static void start(C *c) { // a new transaction: other accounts, amounts that add up to 0
  u64 lo = 0, n = hot; if (!hot) { n = nacc / conns; lo = n * c->idx; }
  for (int i = 0; i < size; i++) { again:; u64 a = lo + rnd(c) % n; for (int j = 0; j < i; j++) if (c->acc[j] == a) goto again; c->acc[i] = a; }
  for (int i = 0; i + 1 < size; i += 2) { int m = 1 + rnd(c) % 100; c->amt[i] = -m; c->amt[i + 1] = m; }
  c->entry = rnd(c) >> 1; c->tries = 0; c->t0 = now(); begin(c);
}
static const u8 *field(const u8 *d, const char *name, int *type) { // a top-level field of a reply
  const u8 *p = d + 4, *e = d + *(int *)d - 1;
  while (p < e) {
    int t = *p++; const char *k = (char *)p; p += strlen(k) + 1; if (!strcmp(k, name)) { *type = t; return p; }
    switch (t) { case 1: case 9: case 17: case 18: p += 8; break; case 2: p += 4 + *(int *)p; break; case 3: case 4: p += *(int *)p; break; case 5: p += 5 + *(int *)p; break;
      case 7: p += 12; break; case 8: p++; break; case 10: break; case 16: p += 4; break; default: fprintf(stderr, "type %d in a reply\n", t); exit(1); }
  }
  return 0;
}
static double num(const u8 *d, const char *k) { int t; const u8 *p = field(d, k, &t); if (!p) return -1; return t == 1 ? *(double *)p : t == 16 ? *(int *)p : t == 18 ? (double)*(long long *)p : -1; }
static void bad(C *c, const u8 *d) { int t; const u8 *m = field(d, "errmsg", &t); fprintf(stderr, "unexpected answer at step %d, try %d, code %g: %s\n", c->step, c->tries, num(d, "code"), m ? (char *)m + 4 : "(no message)"); exit(1); }
// returns 0 when the client has nothing more to do
static int reply(T *t, C *c, const u8 *d) {
  u64 n = now(); int ok = num(d, "ok") == 1, ty;
  if (c->aborting) { // its answer does not matter: the server may have ended the transaction already
    c->aborting = 0; if (n >= t_end) { t->gaveup++; return 0; }
    if (driver) { double m = 5e6; for (int i = 1; i < c->tries && m < 500e6; i++) m *= 1.5; if (m > 500e6) m = 500e6; c->wake = n + (u64)(m * (rnd(c) % 1000000) / 1e6); return 1; }
    begin(c); return 1;
  }
  if (!ok) {
    const u8 *l = field(d, "errorLabels", &ty); if (!l || !memmem(l, *(int *)l, "TransientTransactionError", 25)) bad(c, d);
    if (n >= t_warm && n < t_end) t->conflicts++;
    t->conflicts_all++; c->tries++; if (c->tries > t->most) t->most = c->tries;
    c->aborting = 1; next_cmd(c); return 1;
  }
  if (c->step == steps()) {
    t->all++;
    if (n >= t_warm && n < t_end) { t->commits++; if (t->nlat == t->caplat) t->lat = realloc(t->lat, (t->caplat = t->caplat * 2 + 4096) * 8); t->lat[t->nlat++] = n - c->t0; }
    if (n >= t_end) return 0;
    start(c); return 1;
  }
  if (field(d, "writeErrors", &ty)) bad(c, d);
  if (kind == TRANSFER && c->step == 0) { const u8 *q = field(d, "cursor", &ty); const u8 *b = q ? field(q, "firstBatch", &ty) : 0; if (!b || *(int *)b < 20) bad(c, d); }
  else { int want = kind == BATCH ? size : 1; if (num(d, "n") != want) bad(c, d); }
  c->step++; next_cmd(c); return 1;
}
static void *run(void *arg) {
  T *t = arg; int ep = epoll_create1(0), live = t->nc; C *cs = calloc(t->nc, sizeof(C)); u8 *rb = malloc(1 << 18);
  for (int i = 0; i < t->nc; i++) {
    C *c = &cs[i]; int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    c->idx = t->first + i; c->seed = mix(now() ^ (u64)(c->idx + 1) << 40); for (int j = 0; j < 2; j++) { u64 r = rnd(c); memcpy(c->uuid + 8 * j, &r, 8); }
    c->uuid[6] = (c->uuid[6] & 15) | 64; c->uuid[8] = (c->uuid[8] & 63) | 128; c->acc = calloc(size, 8); c->amt = calloc(size, 4);
    c->fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4); if (connect(c->fd, (void *)&a, sizeof a)) { perror("connect"); exit(1); }
    struct epoll_event e = {.events = EPOLLIN, .data.ptr = c}; epoll_ctl(ep, EPOLL_CTL_ADD, c->fd, &e);
  }
  for (int i = 0; i < t->nc; i++) start(&cs[i]);
  while (live) {
    u64 n = now(), first = 0; struct epoll_event ev[128]; struct timespec ts = {60, 0};
    if (driver) {
      for (int i = 0; i < t->nc; i++) if (cs[i].wake) { if (n >= t_end) { cs[i].wake = 0; t->gaveup++; live--; } else if (cs[i].wake <= n) { cs[i].wake = 0; begin(&cs[i]); } else if (!first || cs[i].wake < first) first = cs[i].wake; }
      if (!live) break;
      if (first) { u64 w = first - n; ts = (struct timespec){w / 1000000000, w % 1000000000}; }
    }
    int k = epoll_pwait2(ep, ev, 128, &ts, 0); if (k < 0 && errno != EINTR) { perror("epoll"); exit(1); }
    if (k == 0 && !first) { fprintf(stderr, "stalled for 60 s\n"); exit(1); }
    for (int i = 0; i < k; i++) {
      C *c = ev[i].data.ptr; ssize_t r = recv(c->fd, rb, 1 << 18, 0); if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      const u8 *p = rb; size_t have = r; if (c->in.n || have < 4 || *(u32 *)rb > have) { put(&c->in, rb, r); p = c->in.p; have = c->in.n; }
      if (have < 4 || *(u32 *)p > have) continue;
      c->in.n = 0; if (!reply(t, c, p + 21)) live--;
    }
  }
  return 0;
}
static int cmp(const void *a, const void *b) { u64 x = *(u64 *)a, y = *(u64 *)b; return x < y ? -1 : x > y; }
int main(int n, char **v) {
  if (n < 11) return 1;
  port = atoi(v[1]); kind = !strcmp(v[2], "updates") ? UPDATES : !strcmp(v[2], "batch") ? BATCH : TRANSFER; size = atoi(v[3]); conns = atoi(v[4]); threads = atoi(v[5]); secs = atof(v[6]); nacc = atoll(v[7]); hot = atoll(v[8]);
  majority = !strcmp(v[9], "majority"); driver = !strcmp(v[10], "driver"); if (threads > conns) threads = conns;
  if (size % 2 || (hot ? hot : nacc / conns) < (u64)size) return 1;
  T *ts = calloc(threads, sizeof *ts); u64 t0 = now(); t_warm = t0 + 500000000; t_end = t_warm + secs * 1e9;
  for (int i = 0, f = 0; i < threads; f += ts[i++].nc) { ts[i].first = f; ts[i].nc = conns / threads + (i < conns % threads); pthread_create(&ts[i].th, 0, run, &ts[i]); }
  u64 commits = 0, all = 0, conf = 0, conf_all = 0, gave = 0; int most = 0;
  for (int i = 0; i < threads; i++) { pthread_join(ts[i].th, 0); commits += ts[i].commits; all += ts[i].all; conf += ts[i].conflicts; conf_all += ts[i].conflicts_all; gave += ts[i].gaveup; if (ts[i].most > most) most = ts[i].most; }
  u64 *l = malloc(8 * (commits + 1)), k = 0; for (int i = 0; i < threads; i++) { memcpy(l + k, ts[i].lat, ts[i].nlat * 8); k += ts[i].nlat; } qsort(l, k, 8, cmp); double sum = 0; for (u64 i = 0; i < k; i++) sum += l[i];
#define P(q) (k ? l[(u64)(k * q)] / 1e3 : 0)
  printf("{\"commits_s\":%.1f,\"commits\":%llu,\"all\":%llu,\"conflicts\":%llu,\"conflicts_all\":%llu,\"gaveup\":%llu,\"most_retries\":%d,\"mean_us\":%.1f,\"p50_us\":%.1f,\"p95_us\":%.1f,\"p99_us\":%.1f,\"max_us\":%.1f}\n",
    commits / secs, (unsigned long long)commits, (unsigned long long)all, (unsigned long long)conf, (unsigned long long)conf_all, (unsigned long long)gave, most, k ? sum / k / 1e3 : 0, P(.5), P(.95), P(.99), k ? l[k - 1] / 1e3 : 0);
}
