// Closed-loop replay of ready OP_MSG messages. usage: replay port file conns threads seconds   (seconds 0: each message once)
// Every reply must have ok:1 and no writeErrors. Prints one JSON line. After tests/bench/load.c of KalkiDB.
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
typedef uint64_t u64; typedef uint32_t u32; typedef uint8_t u8;
#define HB 2000000
static u64 now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec; }
static u8 *base; static u64 *off, n; static _Atomic u64 next; static u64 tend; static double secs; static int port, conns, threads;
typedef struct { int fd; u8 *in; size_t have, cap; u64 t0; } C; typedef struct { pthread_t th; int nc; u64 ops, errs, bytes; u32 *h; } T;
static int start(C *c) {
  u64 i = atomic_fetch_add(&next, 1); if (secs > 0) { if (now() >= tend) return 0; i %= n; } else if (i >= n) return 0;
  u8 *p = base + off[i]; size_t l = off[i + 1] - off[i], s = 0; c->t0 = now(); c->have = 0;
  while (s < l) { ssize_t w = send(c->fd, p + s, l - s, MSG_NOSIGNAL); if (w < 0) { if (errno == EINTR) continue; perror("send"); exit(1); } s += w; }
  return 1;
}
static void *run(void *a) {
  T *t = a; int ep = epoll_create1(0), live = 0; C *cs = calloc(t->nc, sizeof(C));
  for (int i = 0; i < t->nc; i++) { C *c = cs + i; int one = 1; struct sockaddr_in s = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    c->cap = 1 << 18; c->in = malloc(c->cap); c->fd = socket(AF_INET, SOCK_STREAM, 0); setsockopt(c->fd, IPPROTO_TCP, TCP_NODELAY, &one, 4); if (connect(c->fd, (void *)&s, sizeof s)) { perror("connect"); exit(1); }
    struct epoll_event e = {.events = EPOLLIN, .data.ptr = c}; epoll_ctl(ep, EPOLL_CTL_ADD, c->fd, &e); }
  for (int i = 0; i < t->nc; i++) live += start(cs + i);
  static const u8 ok[] = {1, 'o', 'k', 0, 0, 0, 0, 0, 0, 0, 0xF0, 0x3F};
  while (live) { struct epoll_event ev[128]; int m = epoll_wait(ep, ev, 128, 120000); if (m == 0) { fprintf(stderr, "stalled\n"); exit(1); }
    for (int i = 0; i < m; i++) { C *c = ev[i].data.ptr; if (c->cap - c->have < 65536) c->in = realloc(c->in, c->cap *= 2);
      ssize_t r = recv(c->fd, c->in + c->have, c->cap - c->have, 0); if (r <= 0) { fprintf(stderr, "server closed connection\n"); exit(1); }
      c->have += r; if (c->have < 4 || *(u32 *)c->in > c->have) continue;
      u64 us = (now() - c->t0) / 1000; t->h[us < HB ? us : HB]++; t->bytes += c->have;
      size_t z = c->have, k = z > 400 ? z - 400 : 0; // ok comes near the end
      if (memmem(c->in + k, z - k, ok, 12) && !memmem(c->in, z < 400 ? z : 400, "writeErrors", 11)) t->ops++; else { if (!t->errs++) fwrite(c->in, 1, z < 300 ? z : 300, stderr); }
      if (!start(c)) live--; } }
  return 0;
}
int main(int ac, char **v) {
  port = atoi(v[1]); int f = open(v[2], O_RDONLY); struct stat st; fstat(f, &st); base = mmap(0, st.st_size, PROT_READ, MAP_PRIVATE | MAP_POPULATE, f, 0);
  conns = atoi(v[3]); threads = atoi(v[4]); secs = atof(v[5]); u64 cap = 1024; off = malloc(cap * 8);
  for (u64 p = 0;;) { if (n + 1 >= cap) off = realloc(off, (cap *= 2) * 8); off[n] = p; if (p >= (u64)st.st_size) break; p += *(u32 *)(base + p); n++; }
  T *t = calloc(threads, sizeof *t); u64 t0 = now(); tend = t0 + secs * 1e9;
  for (int i = 0; i < threads; i++) { t[i].nc = conns / threads + (i < conns % threads); t[i].h = calloc(HB + 1, 4); pthread_create(&t[i].th, 0, run, t + i); }
  for (int i = 0; i < threads; i++) { pthread_join(t[i].th, 0); if (i) { t->ops += t[i].ops; t->errs += t[i].errs; t->bytes += t[i].bytes; for (int j = 0; j <= HB; j++) t->h[j] += t[i].h[j]; } }
  double el = (now() - t0) / 1e9; u64 tot = t->ops + t->errs, acc = 0; int pv[2] = {0}, k = 0; double q[2] = {.5, .99};
  for (int j = 0; j <= HB && k < 2; j++) { acc += t->h[j]; while (k < 2 && acc > tot * q[k]) pv[k++] = j; }
  printf("{\"ops\":%lu,\"errs\":%lu,\"secs\":%.4f,\"ops_s\":%.2f,\"p50_us\":%d,\"p99_us\":%d,\"reply_bytes\":%lu}\n", t->ops, t->errs, el, t->ops / el, pv[0], pv[1], tot ? t->bytes / tot : 0);
}
