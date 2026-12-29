// Sustained inserts, updates and deletes against one server; the messages are made as in tests/bench/load.c, which this includes.
// usage: churn port conns threads interval      build: cc -O2 -pthread -I<repo>/tests/bench -o churn churn.c
// Commands on standard input, one per line: "load N" (batches of 500), "mix SECS RATE", "delete N" (one by one, random documents).
// mix: each connection goes insert, update, delete, update, so that the number of documents stays. RATE 0 is as fast as possible;
// otherwise operations are due at fixed moments and their latency counts from then, whether or not the connection was free.
// Each connection owns its documents, so every update and delete must find exactly one. Any other answer is an error.
#define main load_main
#include "load.c"
#undef main
#define NB 3500
enum { INS, UPD, DEL, NK };
static int bk(u64 us) { if (us < 2048) return us; if (us >> 32) us = 0xffffffffu; int e = 63 - __builtin_clzll(us); return 2048 + (e - 11) * 64 + (us >> (e - 6) & 63); }
static double unbk(int b) { if (b < 2048) return b; int e = 11 + (b - 2048) / 64; return (double)((64ull + (b - 2048) % 64) << (e - 6)); }
typedef struct { int fd; B out, in; u64 t0, due, *pool; size_t n, cap; int kind, busy, turn; u64 r; } K;
typedef struct { pthread_t th; K *c; int nc; u64 seed; _Atomic u64 h[NK][NB], max[NK], docs; } W;
enum { P_LOAD, P_MIX, P_DEL };
static W *ws; static int phase, interval; static u64 period, pt0, goal; static _Atomic u64 ids, left, errs; static _Atomic int running;
static void add(K *c, u64 id) { if (c->n == c->cap) c->pool = realloc(c->pool, (c->cap = c->cap * 2 + 64) * 8); c->pool[c->n++] = id; }
static void bio(B *b, u64 r) { char s[401]; int n = 20 + r % 381; for (int j = 0; j < n; j++) { if (!(j & 7)) r = mix(r + 0x9e3779b97f4a7c15ull); s[j] = 'a' + (r >> (j & 7) * 8 & 255) % 26; } s[n] = 0; str(b, "bio", s); }
static void cdoc(B *b, u64 i) {
  size_t d = beg(b); char s[60]; oid(b, "_id", i);
  snprintf(s, sizeof s, "user%012llu", (unsigned long long)i); str(b, "username", s); snprintf(s, sizeof s, "user%llu@example.com", (unsigned long long)i); str(b, "email", s);
  i32(b, "age", 18 + mix(i) % 60); i32(b, "group", mix(i ^ 7) % 1000); double v = (mix(i ^ 9) % 100000) / 100.0; key(b, 1, "balance"); put(b, &v, 8);
  long long ts = 1700000000000ll + i; key(b, 9, "created"); put(b, &ts, 8); bol(b, "active", i & 1);
  size_t a = sub(b, 3, "address"); str(b, "city", "Bengaluru"); str(b, "zip", "560001"); end(b, a); bio(b, mix(i * 131)); end(b, d);
}
static int go(W *w, K *c, u64 t) {
  size_t b, a, s; u64 r = c->r = mix(w->seed++);
  if (phase == P_LOAD) { u64 l = atomic_load(&left); do if (!l) return 0; while (!atomic_compare_exchange_weak(&left, &l, l - 1)); c->kind = INS; u64 id = atomic_fetch_add(&ids, 500);
    msg(&c->out, "insert", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "documents"); for (int i = 0; i < 500; i++) { cdoc(&c->out, id + i); add(c, id + i); } seqend(&c->out, s); }
  else {
    if (phase == P_DEL) { u64 l = atomic_load(&left); do if (!l || !c->n) return 0; while (!atomic_compare_exchange_weak(&left, &l, l - 1)); c->kind = DEL; }
    else c->kind = (int[]){INS, UPD, DEL, UPD}[c->turn++ & 3];
    if (c->kind == INS) { u64 id = atomic_fetch_add(&ids, 1); msg(&c->out, "insert", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, "documents"); cdoc(&c->out, id); seqend(&c->out, s); add(c, id); }
    else { size_t at = r % c->n; u64 id = c->pool[at]; msg(&c->out, c->kind == UPD ? "update" : "delete", &b); wc(&c->out); fin(&c->out, b); s = seq(&c->out, c->kind == UPD ? "updates" : "deletes");
      size_t d = beg(&c->out); a = sub(&c->out, 3, "q"); oid(&c->out, "_id", id); end(&c->out, a);
      if (c->kind == UPD) { a = sub(&c->out, 3, "u"); size_t i = sub(&c->out, 3, "$inc"); i32(&c->out, "age", 1); end(&c->out, i); i = sub(&c->out, 3, "$set"); double v = r % 1000 / 7.0; key(&c->out, 1, "balance"); put(&c->out, &v, 8); bio(&c->out, mix(r)); end(&c->out, i); end(&c->out, a); }
      else { i32(&c->out, "limit", 1); c->pool[at] = c->pool[--c->n]; }
      end(&c->out, d); seqend(&c->out, s); }
  }
  len(&c->out); c->t0 = t; c->busy = 1; c->in.n = 0; size_t sent = 0;
  while (sent < c->out.n) { ssize_t x = send(c->fd, c->out.p + sent, c->out.n - sent, MSG_NOSIGNAL); if (x < 0) { perror("send"); exit(1); } sent += x; }
  return 1;
}
static void got(W *w, K *c, const u8 *p, size_t n) {
  static const u8 ok[] = {1, 'o', 'k', 0, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F}; u8 k[7] = {16, 'n', 0}; int want = phase == P_LOAD ? 500 : 1; memcpy(k + 3, &want, 4);
  if (!memmem(p, n, ok, 12) || memmem(p, n, "writeErrors", 11) || !memmem(p, n, k, 7)) { if (!atomic_fetch_add(&errs, 1)) { fprintf(stderr, "first error, kind %d: ", c->kind); fwrite(p, 1, n < 600 ? n : 600, stderr); fputc('\n', stderr); } }
  u64 us = (now() - c->t0) / 1000; w->h[c->kind][bk(us)]++; if (us > w->max[c->kind]) w->max[c->kind] = us;
  c->busy = 0;
}
static void *work(void *arg) {
  W *w = arg; int ep = epoll_create1(0), live = 0; static __thread u8 rb[1 << 16];
  for (int i = 0; i < w->nc; i++) { K *c = &w->c[i]; struct epoll_event e = {.events = EPOLLIN, .data.ptr = c}; epoll_ctl(ep, EPOLL_CTL_ADD, c->fd, &e); }
  u64 stop = pt0 + goal;
  if (!period) for (int i = 0; i < w->nc; i++) live += go(w, &w->c[i], now());
  for (;;) {
    if (period) { u64 t = now(); int more = 0; live = 0;
      for (int i = 0; i < w->nc; i++) { K *c = &w->c[i]; if (!c->busy && c->due <= t && c->due < stop) { go(w, c, c->due); c->due += period; } live += c->busy; more |= c->due < stop; }
      if (!live && !more) break; }
    else if (!live) break;
    struct epoll_event ev[64]; int n = epoll_wait(ep, ev, 64, period ? 0 : 120000);
    if (!n && !period) { fprintf(stderr, "stalled for 120 s\n"); exit(1); }
    for (int i = 0; i < n; i++) {
      K *c = ev[i].data.ptr; ssize_t r = recv(c->fd, rb, sizeof rb, 0); if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      put(&c->in, rb, r); if (c->in.n < 4 || *(u32 *)c->in.p > c->in.n) continue;
      got(w, c, c->in.p, c->in.n);
      if (!period) { u64 t = now(); if (phase == P_MIX && t >= stop || !go(w, c, t)) live--; }
    }
  }
  close(ep); running--; return 0;
}
static u64 prev[NK][NB];
static void show(double from, double el, int nw) {
  static u64 cur[NB], all[NB]; const char *nm[] = {"insert", "update", "delete", "all"}; memset(all, 0, sizeof all); u64 mx = 0; printf("{\"t\":%.2f,\"secs\":%.3f", from, el);
  for (int k = 0; k <= NK; k++) {
    u64 tot = 0, m = 0, *h = cur;
    if (k < NK) { for (int b = 0; b < NB; b++) { u64 v = 0; for (int i = 0; i < nw; i++) v += ws[i].h[k][b]; cur[b] = v - prev[k][b]; prev[k][b] = v; all[b] += cur[b]; tot += cur[b]; } for (int i = 0; i < nw; i++) { u64 x = atomic_exchange(&ws[i].max[k], 0); if (x > m) m = x; } if (m > mx) mx = m; }
    else { h = all; for (int b = 0; b < NB; b++) tot += all[b]; m = mx; }
    if (!tot) continue;
    u64 q[3] = {tot / 2, tot * 99 / 100, tot * 999 / 1000}, acc = 0; double pv[3]; int j = 0; for (int b = 0; b < NB && j < 3; b++) { acc += h[b]; while (j < 3 && acc > q[j]) pv[j++] = unbk(b); }
    printf(",\"%s\":{\"ops\":%llu,\"p50\":%.0f,\"p99\":%.0f,\"p999\":%.0f,\"max\":%llu}", nm[k], (unsigned long long)tot, pv[0], pv[1], pv[2], (unsigned long long)m);
    if (k == NK) { printf(",\"hist\":["); int f = 1; for (int b = 0; b < NB; b++) if (all[b]) { printf("%s[%.0f,%llu]", f ? "" : ",", unbk(b), (unsigned long long)all[b]); f = 0; } printf("]"); }
  }
  printf(",\"errs\":%llu}\n", (unsigned long long)errs); fflush(stdout);
}
int main(int ac, char **v) {
  ordered = 1; port = atoi(v[1]); int nc = atoi(v[2]), nw = atoi(v[3]); interval = atoi(v[4]); ws = calloc(nw, sizeof *ws); ids = 1;
  for (int i = 0; i < nw; i++) { ws[i].nc = nc / nw; ws[i].c = calloc(ws[i].nc, sizeof(K)); ws[i].seed = 12345 + (u64)i * 1000000007ull * 64;
    for (int j = 0; j < ws[i].nc; j++) { K *c = &ws[i].c[j]; int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
      c->turn = j; c->fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4); if (connect(c->fd, (void *)&a, sizeof a)) { perror("connect"); return 1; } } }
  char l[200], cmd[20]; unsigned long long x, y;
  while (fgets(l, sizeof l, stdin)) {
    y = 0; if (sscanf(l, "%19s %llu %llu", cmd, &x, &y) < 2) continue;
    phase = *cmd == 'l' ? P_LOAD : *cmd == 'm' ? P_MIX : P_DEL; left = phase == P_LOAD ? x / 500 : x; goal = x * 1000000000ull; period = phase == P_MIX && y ? 1000000000ull * nc / y : 0; running = nw; pt0 = now();
    for (int i = 0; i < nw; i++) { for (int j = 0; j < ws[i].nc; j++) ws[i].c[j].due = pt0 + period * (j * nw + i) / nc; pthread_create(&ws[i].th, 0, work, &ws[i]); }
    u64 last = pt0, next = pt0 + interval * 1000000000ull;
    while (running) { usleep(2000); u64 t = now(); if (t >= next) { show((last - pt0) / 1e9, (t - last) / 1e9, nw); last = t; next += interval * 1000000000ull; } }
    for (int i = 0; i < nw; i++) pthread_join(ws[i].th, 0);
    u64 t = now(); show((last - pt0) / 1e9, (t - last) / 1e9, nw); u64 have = 0; for (int i = 0; i < nw; i++) for (int j = 0; j < ws[i].nc; j++) have += ws[i].c[j].n;
    printf("{\"done\":\"%s\",\"secs\":%.3f,\"documents\":%llu,\"errs\":%llu}\n", cmd, (t - pt0) / 1e9, (unsigned long long)have, (unsigned long long)errs); fflush(stdout);
  }
}
