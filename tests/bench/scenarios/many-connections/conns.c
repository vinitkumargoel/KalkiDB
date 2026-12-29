// Load over many connections. Reuses the documents, commands, reply checks and sender of KalkiDB's tests/bench/load.c, but opens every connection
// first (hello as a driver sends it, one at a time per thread), then warms up, and only then starts the clock.
// usage: conns port workload conns active threads warm_s secs ndocs rate
//   conns   connections opened; active of them send requests, the rest stay idle after their hello and one read
//   rate 0  closed loop: each active connection sends its next request when it has the answer
//   rate R  R requests a second in total at fixed moments, each on the connection that has rested longest;
//           latency counts from the moment it was due, so waiting for a free connection is included
// workload idle: opens, says hello, prints a line, waits for a line on stdin, does a read on each, prints, waits again, ends.
// Prints one JSON line, with the CPU time that this program used within the measured time. Its threads never sleep in rate mode.
//   cc -O2 -pthread -o conns conns.c -I<folder of load.c>
#define main load_main
#define run load_run
#include "load.c"
#undef main
#undef run
#include <sys/resource.h>
#include <sys/time.h>
#define NB (64 * 40)                       // buckets 1/64 of a power of two wide, so within 1.6%
static int bucket(u64 ns) { if (ns < 64) return ns; int e = 63 - __builtin_clzll(ns); int b = (e - 5) * 64 + (int)(ns >> (e - 6) & 63); return b < NB ? b : NB - 1; }
static double upper(int b) { if (b < 64) return b; int e = b / 64 + 5; return (double)((64ull + b % 64 + 1) << (e - 6)); }
typedef struct { T t; pthread_t th; C *cs; int n, act; u64 *h, ops, errs, max, late; double open_s; } W;
static int total, active, idle; static double warm, rate; static pthread_barrier_t bar; static u64 t_go, t_stop; static struct rusage ru[2];
static u64 cpu_ns(struct rusage *r) { return (r->ru_utime.tv_sec + r->ru_stime.tv_sec) * 1000000000ull + (r->ru_utime.tv_usec + r->ru_stime.tv_usec) * 1000ull; }
static __thread u8 rbuf[1 << 18];
static size_t reply(C *c, const u8 **p) { // whole reply, blocking
  c->in.n = 0; while (c->in.n < 4 || c->in.n < *(u32 *)c->in.p) { ssize_t r = recv(c->fd, rbuf, sizeof rbuf, 0); if (r <= 0) { fprintf(stderr, "closed or silent during setup\n"); exit(1); } put(&c->in, rbuf, r); }
  *p = c->in.p; size_t n = c->in.n; c->in.n = 0; return n;
}
static void hello(C *c) {
  size_t b, a, d; msg(&c->out, "ping", &b); c->out.n = 21; b = beg(&c->out); i32(&c->out, "hello", 1); bol(&c->out, "helloOk", 1);
  a = sub(&c->out, 3, "client"); d = sub(&c->out, 3, "driver"); str(&c->out, "name", "conns"); str(&c->out, "version", "1.0"); end(&c->out, d);
  d = sub(&c->out, 3, "os"); str(&c->out, "type", "Linux"); str(&c->out, "architecture", "x86_64"); end(&c->out, d); str(&c->out, "platform", "C"); end(&c->out, a);
  str(&c->out, "$db", "admin"); end(&c->out, b); len(&c->out); c->sent = 0; step_send(c); const u8 *p; size_t n = reply(c, &p); c->kind = PING; if (!check(c, p, n)) { fprintf(stderr, "hello failed\n"); exit(1); }
}
static void one_read(W *w, C *c) { build(&w->t, c); step_send(c); const u8 *p; size_t n = reply(c, &p); if (!check(c, p, n)) { fprintf(stderr, "first read failed\n"); exit(1); } }
static void opens(W *w) {
  struct timeval tv = {60, 0}; int one = 1; struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
  for (int i = 0; i < w->n; i++) { C *c = &w->cs[i]; c->fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4); setsockopt(c->fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    if (connect(c->fd, (void *)&a, sizeof a)) { perror("connect"); exit(1); } hello(c); }
}
static void note(W *w, C *c, const u8 *p, size_t n, u64 t) {
  int good = check(c, p, n); if (t < t_go || t >= t_stop) { if (!good) w->errs++; return; }
  if (!good) { w->errs++; return; } w->ops++; u64 l = t - c->t0; w->h[bucket(l)]++; if (l > w->max) w->max = l;
}
static void *work(void *arg) {
  W *w = arg; u64 o0 = now(); opens(w); w->open_s = (now() - o0) / 1e9;
  if (!idle) for (int i = 0; i < w->n; i++) one_read(w, &w->cs[i]);
  pthread_barrier_wait(&bar); if (idle) { pthread_barrier_wait(&bar); for (int i = 0; i < w->n; i++) one_read(w, &w->cs[i]); pthread_barrier_wait(&bar); return 0; }
  pthread_barrier_wait(&bar);              // main has set the times
  int ep = epoll_create1(0), live = 0; for (int i = 0; i < w->act; i++) { struct epoll_event e = {.events = EPOLLIN, .data.ptr = &w->cs[i]}; epoll_ctl(ep, EPOLL_CTL_ADD, w->cs[i].fd, &e); }
  C **q = 0; u64 qh = 0, qt = 0, due = 0; double gap = 0, next = 0;
  if (rate > 0) { q = malloc(sizeof(C *) * w->act); for (int i = 0; i < w->act; i++) q[qt++ % w->act] = &w->cs[i]; gap = 1e9 * threads / rate; next = now() + gap * w->t.idx / threads; }
  else for (int i = 0; i < w->act; i++) { build(&w->t, &w->cs[i]); w->cs[i].t0 = now(); step_send(&w->cs[i]); live++; }
  for (;;) {
    u64 t = now();
    if (rate > 0) {
      while (t < t_stop && (due = (u64)next) <= t && qh < qt) { C *c = q[qh++ % w->act]; build(&w->t, c); c->t0 = due; step_send(c); live++; next += gap; t = now(); }
      if (t >= t_stop) { if (!live) break; if (t > t_stop + 60000000000ull) { fprintf(stderr, "stalled\n"); exit(1); } }
    } else if (!live) break;
    struct epoll_event ev[256]; int n = epoll_wait(ep, ev, 256, rate > 0 ? 0 : 60000); if (!n && !rate) { fprintf(stderr, "stalled\n"); exit(1); }
    for (int i = 0; i < n; i++) {
      C *c = ev[i].data.ptr; ssize_t r = recv(c->fd, rbuf, sizeof rbuf, 0); if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      const u8 *p = rbuf; size_t have = r; if (c->in.n || have < 4 || *(u32 *)rbuf > have) { put(&c->in, rbuf, r); p = c->in.p; have = c->in.n; }
      if (have < 4 || *(u32 *)p > have) continue;
      u64 u = now(); note(w, c, p, have, u); c->in.n = 0; live--;
      if (rate > 0) q[qt++ % w->act] = c; else if (u < t_stop) { build(&w->t, c); c->t0 = now(); step_send(c); live++; }
    }
  }
  if (rate > 0 && next < t_stop) w->late = (t_stop - next) / gap;  // due but never sent
  return 0;
}
static void line(const char *s) { char b[100]; printf("%s\n", s); fflush(stdout); if (!fgets(b, sizeof b, stdin)) exit(1); }
int main(int c, char **v) {
  if (c < 10) return 1;
  port = atoi(v[1]); int job = READ; if (!strcmp(v[2], "idle")) idle = 1; else for (job = 0; strcmp(names[job], v[2]); job++) ; wl = READ; // the first read on each
  total = atoi(v[3]); active = atoi(v[4]); threads = atoi(v[5]); warm = atof(v[6]); secs = atof(v[7]); ndocs = strtoull(v[8], 0, 10); rate = atof(v[9]);
  next_id = ndocs + (now() & 0xffffffffull) * 64; struct rlimit rl; getrlimit(RLIMIT_NOFILE, &rl); rl.rlim_cur = rl.rlim_max; setrlimit(RLIMIT_NOFILE, &rl);
  if (threads > active && active) threads = active;
  W *ws = calloc(threads, sizeof *ws); pthread_barrier_init(&bar, 0, threads + 1); u64 t0 = now();
  for (int i = 0; i < threads; i++) { W *w = &ws[i]; w->n = total / threads + (i < total % threads); w->act = active / threads + (i < active % threads); w->cs = calloc(w->n, sizeof(C)); w->h = calloc(NB, 8); w->t = (T){.idx = i, .seed = mix(t0 + i)}; pthread_create(&w->th, 0, work, w); }
  pthread_barrier_wait(&bar); double open_s = 0; for (int i = 0; i < threads; i++) if (ws[i].open_s > open_s) open_s = ws[i].open_s;
  if (idle) { char b[100]; snprintf(b, sizeof b, "{\"open_s\":%.3f}", open_s); line(b); pthread_barrier_wait(&bar); pthread_barrier_wait(&bar); line("{\"read\":1}"); return 0; }
  wl = job; t_go = now() + warm * 1e9; t_stop = t_go + secs * 1e9; pthread_barrier_wait(&bar);
  struct timespec s; u64 x = t_go; s = (struct timespec){x / 1000000000, x % 1000000000}; clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &s, 0); getrusage(RUSAGE_SELF, &ru[0]); printf("go\n"); fflush(stdout);
  x = t_stop; s = (struct timespec){x / 1000000000, x % 1000000000}; clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &s, 0); getrusage(RUSAGE_SELF, &ru[1]); printf("stop\n"); fflush(stdout);
  u64 *h = calloc(NB, 8), ops = 0, errs = 0, max = 0, late = 0; for (int i = 0; i < threads; i++) { W *w = &ws[i]; pthread_join(w->th, 0); ops += w->ops; errs += w->errs; late += w->late; if (w->max > max) max = w->max; for (int j = 0; j < NB; j++) h[j] += w->h[j]; }
  double qs[4] = {.5, .95, .99, .999}, o[4] = {0}; u64 acc = 0; int k = 0; for (int j = 0; j < NB && k < 4; j++) { acc += h[j]; while (k < 4 && ops && acc >= qs[k] * ops) o[k++] = upper(j) / 1000; }
  printf("{\"ops\":%llu,\"errs\":%llu,\"ops_s\":%.0f,\"p50_us\":%.1f,\"p95_us\":%.1f,\"p99_us\":%.1f,\"p999_us\":%.1f,\"max_us\":%.1f,\"unsent\":%llu,\"client_cpu\":%.3f,\"open_s\":%.3f}\n",
    (unsigned long long)ops, (unsigned long long)errs, ops / secs, o[0], o[1], o[2], o[3], max / 1e3, (unsigned long long)late, (cpu_ns(&ru[1]) - cpu_ns(&ru[0])) / 1e9 / secs, open_s);
}
