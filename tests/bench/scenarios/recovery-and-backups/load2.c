// Closed-loop load generator for any MongoDB-compatible server.
// usage: load port workload conns threads seconds ndocs [journal]
// workloads: load ping read insert update mixed scan query group page many bulkup (query, group and page want an index on group, created)
// page is query from a random date on, many reads 100 documents by _id in one command, bulkup updates 100 in one; both count documents.
// ORDERED=1 in the environment: ascending _ids as drivers make them, instead of random ones. It must be the same for load and what follows.
// SOCKETS=3,4,... in the environment: connections to use that the caller has opened and signed in, for servers that need a user.
// Built with -DINSIDE, the commands go to the library in this process instead, a thread for each connection, and "port" is the directory of the
// data. It then also has the workloads open, index and drop, as sqlite.c has, and prints this process's memory:
//   cc -O2 -pthread -DINSIDE -I../../library/include -o load-inside load.c -L../../target/release -lkalkidb -Wl,-rpath,../../target/release
// Prints one JSON line. Every reply is checked for ok:1 and the expected n.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/tcp.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <signal.h>
#ifdef INSIDE
#include "kalkidb.h"
static kalkidb *db;
#endif
typedef uint8_t u8; typedef uint32_t u32; typedef uint64_t u64;
enum { LOAD, PING, READ, INSERT, UPDATE, MIXED, SCAN, QUERY, GROUP, PAGE, MANY, BULKUP, WRITE };
static const char *names[] = {"load", "ping", "read", "insert", "update", "mixed", "scan", "query", "group", "page", "many", "bulkup", "write"};
static _Atomic unsigned long long confirmed, confirmed_ins, max_us, max_wus; static unsigned long long killat; static int killpid;
static int port, wl, conns, threads, journal; static double secs; static u64 ndocs;
static u64 now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec; }
static u64 mix(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ull; x ^= x >> 27; x *= 0x94d049bb133111ebull; return x ^ x >> 31; }

typedef struct { u8 *p; size_t n, cap; } B;
static void put(B *b, const void *d, size_t n) { if (b->n + n > b->cap) { b->cap = (b->n + n) * 2; b->p = realloc(b->p, b->cap); } memcpy(b->p + b->n, d, n); b->n += n; }
static void key(B *b, u8 t, const char *k) { put(b, &t, 1); put(b, k, strlen(k) + 1); }
static void i32(B *b, const char *k, int v) { key(b, 16, k); put(b, &v, 4); }
static void bol(B *b, const char *k, u8 v) { key(b, 8, k); put(b, &v, 1); }
static void str(B *b, const char *k, const char *s) { key(b, 2, k); int n = strlen(s) + 1; put(b, &n, 4); put(b, s, n); }
static size_t beg(B *b) { put(b, "\0\0\0\0", 4); return b->n - 4; }
static size_t sub(B *b, u8 t, const char *k) { key(b, t, k); return beg(b); }
static void end(B *b, size_t a) { put(b, "", 1); int n = b->n - a; memcpy(b->p + a, &n, 4); }
static int ordered;
static void idof(u64 i, u8 *o) {
  if (!ordered) { u64 h = mix(i + 1); memcpy(o, &h, 8); u32 c = i; memcpy(o + 8, &c, 4); return; }
  u32 t = htonl(0x65000000u + i / 1000), c = htonl(i << 8); memcpy(o, &t, 4); memcpy(o + 4, "\x7a\x11\xc3\x5e\x09", 5); memcpy(o + 9, &c, 3);
}
static void oid(B *b, const char *k, u64 i) { u8 o[12]; idof(i, o); key(b, 7, k); put(b, o, 12); }
// ~290 byte document with 10 fields
static void doc(B *b, u64 i) {
  size_t d = beg(b); char s[120];
  oid(b, "_id", i);
  snprintf(s, sizeof s, "user%012llu", (unsigned long long)i); str(b, "username", s);
  snprintf(s, sizeof s, "user%llu@example.com", (unsigned long long)i); str(b, "email", s);
  i32(b, "age", 18 + mix(i) % 60); i32(b, "group", mix(i ^ 7) % 1000);
  double v = (mix(i ^ 9) % 100000) / 100.0; key(b, 1, "balance"); put(b, &v, 8);
  long long ts = 1700000000000ll + i; key(b, 9, "created"); put(b, &ts, 8);
  bol(b, "active", i & 1);
  size_t a = sub(b, 3, "address"); str(b, "city", "Bengaluru"); str(b, "zip", "560001"); end(b, a);
  for (int j = 0; j < 80; j++) s[j] = 'a' + mix(i * 131 + j) % 26;
  s[80] = 0; str(b, "bio", s);
  end(b, d);
}
static size_t msg(B *b, const char *cmd, size_t *body) {
  b->n = 0; u32 h[5] = {0, 1, 0, 2013, 0}; put(b, h, 20); put(b, "", 1); *body = beg(b); str(b, cmd, "docs"); return 0;
}
static void fin(B *b, size_t body) { str(b, "$db", "bench"); end(b, body); }
static void wc(B *b) { size_t w = sub(b, 3, "writeConcern"); i32(b, "w", 1); bol(b, "j", journal); end(b, w); }
static void len(B *b) { u32 n = b->n; memcpy(b->p, &n, 4); }
static size_t seq(B *b, const char *k) { put(b, "\1", 1); size_t a = b->n; put(b, "\0\0\0\0", 4); put(b, k, strlen(k) + 1); return a; }
static void seqend(B *b, size_t a) { u32 n = b->n - a; memcpy(b->p + a, &n, 4); }

typedef struct { int fd; B out, in; size_t sent; u64 t0; int kind; u64 id; } C;
typedef struct { pthread_t th; int idx, nc, first; u64 ops, errs, seed; u32 *hist; } T;
static int *sockets, nsockets; static _Atomic u64 next_id; static u64 t_end; static int batch = 500;
#define HB 200000 // 1 us buckets up to 200 ms, then 1 overflow bucket
static void build(T *t, C *c) {
  size_t b, a, s; u64 r = mix(t->seed++);
  c->kind = wl == MIXED ? (r >> 40 & 1 ? READ : UPDATE) : wl == WRITE ? (r >> 40 & 1 ? INSERT : UPDATE) : wl;
  if (wl != LOAD) c->id = r % ndocs; // load's ids are handed out by start_op
  switch (c->kind) {
  case PING: msg(&c->out, "ping", &b); fin(&c->out, b); break;
  case LOAD: msg(&c->out, "insert", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "documents");
    for (int i = 0; i < batch; i++) doc(&c->out, c->id + i); seqend(&c->out, s); break;
  case INSERT: msg(&c->out, "insert", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "documents"); doc(&c->out, next_id++); seqend(&c->out, s); break;
  case READ: msg(&c->out, "find", &b); a = sub(&c->out, 3, "filter"); oid(&c->out, "_id", c->id); end(&c->out, a); i32(&c->out, "limit", 1); bol(&c->out, "singleBatch", 1); fin(&c->out, b); break;
  case UPDATE: { msg(&c->out, "update", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "updates"); size_t d = beg(&c->out);
    a = sub(&c->out, 3, "q"); oid(&c->out, "_id", c->id); end(&c->out, a);
    a = sub(&c->out, 3, "u"); size_t i = sub(&c->out, 3, "$inc"); i32(&c->out, "age", 1); end(&c->out, i);
    i = sub(&c->out, 3, "$set"); double v = r % 1000 / 7.0; key(&c->out, 1, "balance"); put(&c->out, &v, 8); end(&c->out, i); end(&c->out, a);
    end(&c->out, d); seqend(&c->out, s); break; }
  case QUERY: msg(&c->out, "find", &b); a = sub(&c->out, 3, "filter"); i32(&c->out, "group", r % 1000); end(&c->out, a);
    a = sub(&c->out, 3, "sort"); i32(&c->out, "created", -1); end(&c->out, a); i32(&c->out, "limit", 20); bol(&c->out, "singleBatch", 1); fin(&c->out, b); break;
  case GROUP: { msg(&c->out, "aggregate", &b); size_t p = sub(&c->out, 4, "pipeline"), m = sub(&c->out, 3, "0");
    a = sub(&c->out, 3, "$match"); i32(&c->out, "group", r % 1000); end(&c->out, a); end(&c->out, m);
    m = sub(&c->out, 3, "1"); a = sub(&c->out, 3, "$group"); str(&c->out, "_id", "$age"); size_t i = sub(&c->out, 3, "total"); str(&c->out, "$sum", "$balance"); end(&c->out, i); end(&c->out, a); end(&c->out, m);
    end(&c->out, p); a = sub(&c->out, 3, "cursor"); end(&c->out, a); fin(&c->out, b); break; }
  case PAGE: { msg(&c->out, "find", &b); a = sub(&c->out, 3, "filter"); i32(&c->out, "group", r % 1000); size_t x = sub(&c->out, 3, "created");
    long long ts = 1700000000000ll + ndocs / 20 + mix(r) % (ndocs - ndocs / 20); key(&c->out, 9, "$lt"); put(&c->out, &ts, 8); end(&c->out, x); end(&c->out, a);
    a = sub(&c->out, 3, "sort"); i32(&c->out, "created", -1); end(&c->out, a); i32(&c->out, "limit", 20); bol(&c->out, "singleBatch", 1); fin(&c->out, b); break; }
  case MANY: { msg(&c->out, "find", &b); a = sub(&c->out, 3, "filter"); size_t x = sub(&c->out, 3, "_id"), y = sub(&c->out, 4, "$in");
    for (int i = 0; i < 100; i++) { char k[8]; sprintf(k, "%d", i); oid(&c->out, k, mix(r + i) % ndocs); }
    end(&c->out, y); end(&c->out, x); end(&c->out, a); i32(&c->out, "batchSize", 200); fin(&c->out, b); break; }
  case BULKUP: msg(&c->out, "update", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "updates");
    for (int i = 0; i < 100; i++) { size_t d = beg(&c->out); a = sub(&c->out, 3, "q"); oid(&c->out, "_id", mix(r + i) % ndocs); end(&c->out, a);
      a = sub(&c->out, 3, "u"); size_t z = sub(&c->out, 3, "$inc"); i32(&c->out, "age", 1); end(&c->out, z); end(&c->out, a); end(&c->out, d); }
    seqend(&c->out, s); break;
  case SCAN: msg(&c->out, "find", &b); a = sub(&c->out, 3, "filter"); str(&c->out, "username", "nobody"); end(&c->out, a); fin(&c->out, b); break;
  }
  len(&c->out); c->sent = 0;
}
static int check(C *c, const u8 *p, size_t n) { // reply body starts at 21
  static const u8 ok[] = {1, 'o', 'k', 0, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F};
  if (n < 33 || !memmem(p + 21, n - 21, ok, 12) || memmem(p + 21, n - 21, "writeErrors", 11)) return 0;
  if (c->kind == READ) { u8 o[12]; idof(c->id, o); return memmem(p, n, o, 12) != 0; }
  if (c->kind == LOAD || c->kind == INSERT || c->kind == UPDATE || c->kind == BULKUP) { u8 k[7] = {16, 'n', 0}; int want = c->kind == LOAD ? batch : c->kind == BULKUP ? 100 : 1; memcpy(k + 3, &want, 4); return memmem(p + 21, n - 21, k, 7) != 0; }
  return 1;
}
static void step_send(C *c) {
  while (c->sent < c->out.n) { ssize_t w = send(c->fd, c->out.p + c->sent, c->out.n - c->sent, MSG_NOSIGNAL); if (w < 0) { if (killat && confirmed >= killat) return; if (errno == EAGAIN) { usleep(50); continue; } perror("send"); exit(1); } c->sent += w; }
}
#ifdef INSIDE
static int start_op(T *t, C *c);
static size_t call(C *c, kalkidb_reply *r) { // the message without what the network needs; the reply is where check expects it
  const u8 *body = c->out.p + 21, *more = body + *(u32 *)body, *end = c->out.p + c->out.n; const char *list = more < end ? (char *)more + 5 : 0; const u8 *items = list ? (u8 *)list + strlen(list) + 1 : 0;
  if (kalkidb_call(db, body, more - body, list, items, list ? end - items : 0, 0, r)) { fprintf(stderr, "failed\n"); exit(1); }
  return r->length;
}
static void *inside(void *arg) {
  T *t = arg; C c = {0}; kalkidb_reply r = {0};
  while (start_op(t, &c)) {
    size_t n = call(&c, &r); u64 us = (now() - c.t0) / 1000; t->hist[us < HB ? us : HB]++;
    if (check(&c, r.data - 21, n + 21)) t->ops++; else t->errs++;
  }
  kalkidb_reply_free(&r); return 0;
}
static long memory(const char *key) { char l[200]; long v = 0; FILE *f = fopen("/proc/self/status", "r"); while (fgets(l, sizeof l, f)) if (!strncmp(l, key, strlen(key))) v = atol(l + strlen(key) + 1); fclose(f); return v; }
static int once(const char *dir, const char *w) { // open, index and drop
  char e[300], c[300]; kalkidb_reply r = {0}; u64 t0 = now(); if (kalkidb_open(dir, getenv("TRANSACTIONS") ? KALKIDB_TRANSACTIONS : 0, &db, e, sizeof e)) { fprintf(stderr, "%s\n", e); exit(1); }
  if (!w) return 0;
  snprintf(c, sizeof c, "%s", !strcmp(w, "open") ? "{\"find\":\"docs\",\"limit\":1,\"$db\":\"bench\"}" : !strcmp(w, "index") ? "{\"createIndexes\":\"docs\",\"indexes\":[{\"key\":{\"group\":1,\"created\":-1},\"name\":\"i\"}],\"$db\":\"bench\"}" : "{\"dropIndexes\":\"docs\",\"index\":\"i\",\"$db\":\"bench\"}");
  kalkidb_run_json(db, c, &r); if (!strstr((char *)r.data, "\"ok\":1")) { fprintf(stderr, "%s\n", r.data); exit(1); }
  printf("{\"secs\":%.5f,\"own\":%ld,\"rss\":%ld}\n", (now() - t0) / 1e9, memory("RssAnon:"), memory("VmRSS:")); kalkidb_free(db); return 1;
}
#define step_send(c)
#define run inside
#endif
static int start_op(T *t, C *c) {
  if (wl == LOAD) { u64 id = atomic_fetch_add(&next_id, batch); if (id >= ndocs) return 0; c->id = id; }
  else if (now() >= t_end) return 0;
  build(t, c);
  c->t0 = now(); step_send(c); return 1;
}
#ifndef INSIDE
static void *run(void *arg) {
  T *t = arg; int ep = epoll_create1(0), live = 0; C *cs = calloc(t->nc, sizeof(C)); static __thread u8 rb[1 << 18];
  for (int i = 0; i < t->nc; i++) {
    C *c = &cs[i]; int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    c->fd = nsockets ? sockets[t->first + i] : socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4);
    if (!nsockets && connect(c->fd, (void *)&a, sizeof a)) { perror("connect"); exit(1); }
    struct epoll_event e = {.events = EPOLLIN, .data.ptr = c}; epoll_ctl(ep, EPOLL_CTL_ADD, c->fd, &e);
  }
  for (int i = 0; i < t->nc; i++) live += start_op(t, &cs[i]);
  while (live) {
    struct epoll_event ev[128]; int n = epoll_wait(ep, ev, 128, 60000);
    if (n == 0) { fprintf(stderr, "stalled\n"); exit(1); }
    for (int i = 0; i < n; i++) {
      C *c = ev[i].data.ptr; ssize_t r = recv(c->fd, rb, sizeof rb, 0);
      if (r <= 0 && killat && confirmed >= killat) { return 0; }
      if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      const u8 *p = rb; size_t have = r;
      if (c->in.n || have < 4 || *(u32 *)rb > have) { put(&c->in, rb, r); p = c->in.p; have = c->in.n; }
      if (have < 4 || *(u32 *)p > have) continue;
      u64 us = (now() - c->t0) / 1000; t->hist[us < HB ? us : HB]++;
      if (check(c, p, have)) { t->ops++; if (us > max_us) max_us = us; if (c->kind != READ && us > max_wus) max_wus = us;
        if (c->kind == INSERT) atomic_fetch_add(&confirmed_ins, 1);
        if (atomic_fetch_add(&confirmed, 1) + 1 == killat) kill(killpid, SIGKILL); } else t->errs++;
      c->in.n = 0; if (!start_op(t, c)) live--;
    }
  }
  return 0;
}
#endif
int main(int c, char **v) {
  if (c < 7) return 1;
#ifdef INSIDE
  if (once(v[1], !strcmp(v[2], "open") || !strcmp(v[2], "index") || !strcmp(v[2], "drop") ? v[2] : 0)) return 0;
#endif
  if (getenv("KILLAT")) { killat = atoll(getenv("KILLAT")); killpid = atoi(getenv("KILLPID")); }
  ordered = getenv("ORDERED") != 0; port = atoi(v[1]); for (wl = 0; strcmp(names[wl], v[2]); wl++) ; conns = atoi(v[3]); threads = atoi(v[4]); secs = atof(v[5]); ndocs = strtoull(v[6], 0, 10); journal = c > 7 && atoi(v[7]);
  next_id = wl == LOAD ? 0 : ndocs + (now() & 0xffffffffull) * 64;
  char *env = getenv("SOCKETS"); if (env) { sockets = calloc(conns, sizeof(int)); for (char *x = strtok(env, ","); x && nsockets < conns; x = strtok(0, ",")) sockets[nsockets++] = atoi(x); if (nsockets < conns) return 1; }
  T *ts = calloc(threads, sizeof *ts); u64 t0 = now(); t_end = t0 + secs * 1e9;
  for (int i = 0, first = 0; i < threads; first += ts[i++].nc) { ts[i] = (T){.idx = i, .first = first, .nc = conns / threads + (i < conns % threads), .seed = mix(t0 + i), .hist = calloc(HB + 1, 4)}; pthread_create(&ts[i].th, 0, run, &ts[i]); }
  u64 ops = 0, errs = 0, tot = 0;
  for (int i = 0; i < threads; i++) { pthread_join(ts[i].th, 0); ops += ts[i].ops; errs += ts[i].errs; if (i) for (int j = 0; j <= HB; j++) ts[0].hist[j] += ts[i].hist[j]; }
  double el = (now() - t0) / 1e9; for (int j = 0; j <= HB; j++) tot += ts[0].hist[j];
  u64 q[3] = {tot / 2, tot * 99 / 100, tot * 999 / 1000}, acc = 0; int pv[3] = {0}, k = 0;
  for (int j = 0; j <= HB && k < 3; j++) { acc += ts[0].hist[j]; while (k < 3 && acc > q[k]) pv[k++] = j; }
  if (wl == LOAD) ops *= batch;
  if (wl == MANY || wl == BULKUP) ops *= 100;
#ifdef INSIDE
  printf("{\"own\":%ld,\"rss\":%ld,", memory("RssAnon:"), memory("VmRSS:")); kalkidb_free(db);
#else
  printf("{");
#endif
  printf("\"ops\":%llu,\"errs\":%llu,\"secs\":%.3f,\"ops_s\":%.0f,\"p50_us\":%d,\"p99_us\":%d,\"p999_us\":%d,\"max_us\":%llu,\"max_write_us\":%llu,\"inserts\":%llu}\n", (unsigned long long)ops, (unsigned long long)errs, el, ops / el, pv[0], pv[1], pv[2], max_us, max_wus, confirmed_ins);
}
