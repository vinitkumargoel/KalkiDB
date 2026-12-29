// Open-loop load: requests go out on a fixed schedule, evenly spaced, whether or not earlier ones were answered. A response time counts from the
// moment the request was DUE, so waiting behind a stall counts too. When all connections are busy, requests queue here, with the clock running.
// usage: open port workload(ping|read|write|mixed) conns threads rate warm_s secs ndocs journal timeline(0|1)
// read: find by _id. write: half inserts, half updates by _id. mixed: half reads, a quarter each inserts and updates. Messages are load.c's.
// Requests with no answer 5 s after the schedule's end count with the time they had waited by then, and are reported as "unanswered".
#include "load_part.c"
typedef struct { u64 due; u32 lat; u8 w; } S; // lat in 100 ns
typedef struct { pthread_t th; int idx, nc; T t; S *s; u64 n, errs, unans, q_max, gap_max, gaps1ms; u32 *lag; u64 nlag; } O;
static double rate, warm; static int mode, timeline, nth; static u64 T0, T1, T2; // start, measured from, end of the schedule
static u64 total; // requests in the whole schedule
static inline u64 due(int i, u64 k) { return T0 + (u64)((k * nth + i) * (1e9 / rate)); }
static void add(O *o, u64 d, u64 done, int w) { if (d < T1) return; u64 l = (done - d) / 100; o->s[o->n++] = (S){d, l > 0xffffffffu ? 0xffffffffu : l, w}; }
static void *orun(void *arg) {
  O *o = arg; int ep = epoll_create1(0); C *cs = calloc(o->nc, sizeof(C)); int *freeq = malloc(o->nc * sizeof(int)); u64 fh = 0, ft = 0; static __thread u8 rb[1 << 18];
  u64 *freed = calloc(o->nc, 8);
  for (int i = 0; i < o->nc; i++) {
    int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    cs[i].fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(cs[i].fd, IPPROTO_TCP, TCP_NODELAY, &one, 4);
    if (connect(cs[i].fd, (void *)&a, sizeof a)) { perror("connect"); exit(1); }
    struct epoll_event e = {.events = EPOLLIN, .data.u32 = i}; epoll_ctl(ep, EPOLL_CTL_ADD, cs[i].fd, &e); freeq[ft++ % o->nc] = i;
  }
  while (now() < T0) ;
  u64 k = 0, mine = total / nth + ((u64)o->idx < total % nth), busy = 0, last = now(), stop = T2 + 5000000000ull;
  while (k < mine || busy) {
    u64 t = now(); if (t - last > o->gap_max && t > T1) o->gap_max = t - last; if (t - last > 1000000 && t > T1) o->gaps1ms++; last = t;
    if (t > stop) break;
    if (k < mine && due(o->idx, k) <= t) { u64 behind = (u64)((t - due(o->idx, k)) * rate / 1e9 / nth); if (behind > o->q_max && t > T1) o->q_max = behind; }
    for (int burst = 0; burst < 8 && k < mine && fh < ft && due(o->idx, k) <= t; burst++, k++) {
      int i = freeq[fh++ % o->nc]; C *c = &cs[i]; u64 r = mix(o->t.seed ^ (k * 0x9e3779b97f4a7c15ull));
      wl = mode == READ || mode == PING ? mode : mode == MIXED && (r >> 33 & 1) ? READ : (r >> 21 & 1) ? INSERT : UPDATE;
      build(&o->t, c); c->t0 = due(o->idx, k); u64 s = now(); u64 since = freed[i] > c->t0 ? freed[i] : c->t0; if (c->t0 >= T1) o->lag[o->nlag++] = (s - since) / 100;
      step_send(c); busy++;
    }
    struct epoll_event ev[64]; int n = busy ? epoll_wait(ep, ev, 64, 0) : 0;
    for (int e = 0; e < n; e++) {
      int i = ev[e].data.u32; C *c = &cs[i]; ssize_t r = recv(c->fd, rb, sizeof rb, 0); if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      const u8 *p = rb; size_t have = r; if (c->in.n || have < 4 || *(u32 *)rb > have) { put(&c->in, rb, r); p = c->in.p; have = c->in.n; }
      if (have < 4 || *(u32 *)p > have) continue;
      u64 d = now(); add(o, c->t0, d, c->kind != READ && c->kind != PING); if (!check(c, p, have)) o->errs++;
      c->in.n = 0; freed[i] = d; freeq[ft++ % o->nc] = i; busy--; c->t0 = 0;
    }
  }
  u64 t = now(); for (int i = 0; i < o->nc; i++) if (cs[i].t0) { o->unans += cs[i].t0 >= T1; add(o, cs[i].t0, t, cs[i].kind != READ); }
  for (; k < mine; k++) { u64 d = due(o->idx, k); u64 r = mix(o->t.seed ^ (k * 0x9e3779b97f4a7c15ull)); o->unans += d >= T1; add(o, d, t, mode == MIXED ? !(r >> 33 & 1) : mode != READ); }
  return 0;
}
static int cmp(const void *a, const void *b) { u32 x = *(u32 *)a, y = *(u32 *)b; return x < y ? -1 : x > y; }
static void pct(const char *name, u32 *v, u64 n) {
  if (!n) return; qsort(v, n, 4, cmp); static const double q[] = {.5, .95, .99, .999, .9999}; static const char *l[] = {"p50", "p95", "p99", "p999", "p9999"};
  printf(",\"%s\":{\"n\":%llu", name, (unsigned long long)n); for (int i = 0; i < 5; i++) { u64 k = (u64)(q[i] * n); printf(",\"%s\":%.1f", l[i], v[k < n ? k : n - 1] / 10.0); } printf(",\"max\":%.1f}", v[n - 1] / 10.0);
}
int main(int c, char **v) {
  if (c < 11) return 1;
  port = atoi(v[1]); mode = !strcmp(v[2], "ping") ? PING : !strcmp(v[2], "read") ? READ : !strcmp(v[2], "mixed") ? MIXED : INSERT; conns = atoi(v[3]); nth = atoi(v[4]); rate = atof(v[5]); warm = atof(v[6]); secs = atof(v[7]); ndocs = strtoull(v[8], 0, 10); journal = atoi(v[9]); timeline = atoi(v[10]);
  ordered = getenv("ORDERED") != 0; next_id = ndocs + (now() & 0xffffffffull) * 64;
  total = (u64)(rate * (warm + secs)); T0 = now() + 200000000ull; T1 = T0 + warm * 1e9; T2 = T0 + (warm + secs) * 1e9;
  struct timespec w; clock_gettime(CLOCK_REALTIME, &w); double wall = w.tv_sec + w.tv_nsec / 1e9 + (T1 - (double)now()) / 1e9;
  O *os = calloc(nth, sizeof *os); u64 cap = total / nth + 10;
  for (int i = 0; i < nth; i++) { O *o = &os[i]; o->idx = i; o->nc = conns / nth; o->t.seed = mix(now() + i); o->s = malloc(cap * sizeof(S)); o->lag = malloc(cap * 4); memset(o->s, 1, cap * sizeof(S)); memset(o->lag, 1, cap * 4); }
  T0 = now() + 200000000ull; T1 = T0 + warm * 1e9; T2 = T0 + (warm + secs) * 1e9; clock_gettime(CLOCK_REALTIME, &w); wall = w.tv_sec + w.tv_nsec / 1e9 + (T1 - (double)now()) / 1e9;
  for (int i = 0; i < nth; i++) pthread_create(&os[i].th, 0, orun, &os[i]);
  u64 n = 0, errs = 0, un = 0, q = 0, gap = 0, g1 = 0, nl = 0; for (int i = 0; i < nth; i++) { O *o = &os[i]; pthread_join(o->th, 0); n += o->n; errs += o->errs; un += o->unans; q += o->q_max; g1 += o->gaps1ms; nl += o->nlag; if (o->gap_max > gap) gap = o->gap_max; }
  u32 *a = malloc(n * 4 + 4); u64 k = 0, intime = 0;
  for (int i = 0; i < nth; i++) for (u64 j = 0; j < os[i].n; j++) { S *s = &os[i].s[j]; a[k++] = s->lat; intime += s->due + s->lat * 100ull <= T2; }
  printf("{\"rate\":%.0f,\"wall\":%.3f,\"served_in_time_s\":%.0f,\"errs\":%llu,\"unanswered\":%llu,\"queue_max\":%llu,\"client_gap_max_us\":%.0f,\"client_gaps_over_1ms\":%llu", rate, wall, intime / secs, (unsigned long long)errs, (unsigned long long)un, (unsigned long long)q, gap / 1e3, (unsigned long long)g1);
  pct("all", a, n);
  if (mode == MIXED) for (int cl = 0; cl < 2; cl++) { k = 0; for (int i = 0; i < nth; i++) for (u64 j = 0; j < os[i].n; j++) if (os[i].s[j].w == cl) a[k++] = os[i].s[j].lat; pct(cl ? "writes" : "reads", a, k); }
  u32 *l = malloc(nl * 4 + 4); k = 0; for (int i = 0; i < nth; i++) for (u64 j = 0; j < os[i].nlag; j++) l[k++] = os[i].lag[j]; pct("client_lag", l, nl);
  if (timeline) {
    int B = (int)(secs * 2); u32 **b = calloc(B, sizeof *b); u64 *bn = calloc(B, 8); u64 per = (u64)(rate / 2) + 100;
    for (int x = 0; x < B; x++) b[x] = malloc(per * 8);
    for (int i = 0; i < nth; i++) for (u64 j = 0; j < os[i].n; j++) { S *s = &os[i].s[j]; int x = (s->due - T1) / 500000000ull; if (x < B && bn[x] < per * 2) b[x][bn[x]++] = s->lat; }
    printf(",\"timeline_step_s\":0.5,\"timeline\":["); for (int x = 0; x < B; x++) { qsort(b[x], bn[x], 4, cmp); printf("%s[%.0f,%.0f,%.0f]", x ? "," : "", b[x][bn[x] / 2] / 10., b[x][bn[x] * 99 / 100] / 10., b[x][bn[x] - 1] / 10.); } printf("]");
  }
  printf("}\n");
}
