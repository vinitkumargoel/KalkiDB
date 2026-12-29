// A simulated hard disk, for machines that have none. It serves one file through FUSE; a loop device on that file is the disk.
// build: g++ -O2 -std=c++17 -pthread -o hdd hdd.cpp      run (as root): hdd <7200|15000> <mount point: an empty file> <backing file>
// What a request costs comes from where the head is and how far the platter has turned, not from a fixed delay:
//   seek by distance, wait for the sector to come round, transfer at the speed of that track (outer tracks hold more), a queue of 32 that
//   the drive reorders for the shortest way, read-ahead while idle, and a volatile write cache that FLUSH has to empty.
// Time is kept by the model, so that a late wake-up of this program does not cost a turn of the platter.
#include <fcntl.h>
#include <linux/fuse.h>
#include <signal.h>
#include <sys/mman.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>
#include <algorithm>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cerrno>
#include <deque>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include <list>
#include <atomic>
typedef uint64_t u64; typedef int64_t i64; typedef double D; // times are in seconds
struct Drive { D rpm, settle, avg, full, outer, inner; i64 size; int heads; D sw; i64 cache; };
//                          rpm    track  average full     outer  inner  bytes          heads switch write cache
static const Drive D7200  = {7200,    .0010, .0080, .0160,  249e6, 120e6, 8000000000000,  12, .0010, 96 << 20};
static const Drive D15000 = {15000, .0004, .0027, .0051,  300e6, 210e6,  900000000000,   6, .0004, 96 << 20};
static Drive dr; static D rev, k1, k2; static i64 LIMIT;
static D now() { timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec * 1e-9; }

// Geometry: 1,000 zones by capacity; within one the tracks are equally long. Track t starts at an angle that a switch of heads has time for.
struct Zone { i64 lba, track; i64 len; }; static std::vector<Zone> zones; static i64 tracks;
static void geometry() {
  rev = 60 / dr.rpm; D r3 = (dr.avg - dr.settle - (dr.full - dr.settle) / 3) / (8. / 15 - 1. / 3); k1 = r3; k2 = dr.full - dr.settle - k1;
  i64 at = 0, tr = 0; const int Z = 1000;
  for (int z = 0; z < Z; z++) { // speed falls linearly with the radius, and so with the number of the track
    D f = (z + .5) / Z, a = dr.outer, b = dr.inner, s = sqrt(a * a - f * (a * a - b * b));
    i64 len = (i64)(s * (rev + dr.sw) / 4096) * 4096, n = std::max<i64>(1, dr.size / Z / len);
    zones.push_back({at, tr, len}); at += n * len; tr += n;
  }
  dr.size = at; tracks = tr;
}
struct Pos { i64 track; D angle; D per; i64 left; }; // per: seconds for a byte; left: bytes to the end of the track
static Pos where(i64 lba) {
  auto z = std::upper_bound(zones.begin(), zones.end(), lba, [](i64 l, const Zone &z) { return l < z.lba; }) - 1;
  i64 in = lba - z->lba, t = in / z->len, off = in % z->len; Pos p; p.track = z->track + t; p.per = rev / z->len; p.left = z->len - off;
  D skew = fmod(p.track * (dr.sw / rev), 1.0); p.angle = fmod(skew + (D)off / z->len, 1.0); return p;
}
static D seek(i64 a, i64 b) { // between tracks; those of one cylinder only switch heads
  i64 d = llabs(a / dr.heads - b / dr.heads); if (a == b) return 0; if (d <= 1) return dr.sw;
  D f = (D)d * dr.heads / tracks; return std::max(dr.sw, dr.settle + k1 * sqrt(f) + k2 * f);
}
static i64 head = 0; // the track it is on
static D reach(i64 lba, D t) { // when the head stands before lba, if it leaves at t
  Pos p = where(lba); D a = t + seek(head, p.track), turn = fmod(a / rev, 1.0), w = p.angle - turn; if (w < 0) w += 1; if (w > 1 - 1e-5) w = 0;
  return a + w * rev;
}
static D transfer(i64 lba, i64 n, D t) { // reads or writes from there on
  while (n > 0) { Pos p = where(lba); i64 m = std::min(n, p.left); t += m * p.per; lba += m; n -= m; head = p.track; if (n && m == p.left) t += dr.sw; }
  return t;
}

struct Req { u64 unique; int kind; i64 lba, n; D at; std::vector<char> data; u64 upto = 0; }; // kind 0 read, 1 write, 2 flush
struct Dirty { i64 n; u64 seq; D at; };
static std::mutex mu; static std::condition_variable cv; static std::deque<Req *> in; static std::vector<Req *> active;
static std::map<i64, Dirty> dirty; static i64 dirtyBytes; static u64 seqno;
static int fd, back; static bool stop_;
static u64 nread, nwrite, nflush, media, mediaw, hits;
static D aStart = 0; static i64 aLba = -1; // read-ahead goes on from aLba since aStart

// Answers wait here until their time has come; the real reading is done before that by the same threads.
struct Done { D t; Req *r; }; static std::mutex dm; static std::condition_variable dc; static std::multimap<D, Req *> done;
static void answer(u64 unique, int err, const void *p, size_t n) {
  fuse_out_header h = {(uint32_t)(sizeof h + n), err, unique}; iovec v[2] = {{&h, sizeof h}, {(void *)p, n}};
  if (writev(fd, v, n ? 2 : 1) < 0 && errno != ENOENT) perror("answer");
}
static void finish(Req *r, D t) { std::lock_guard<std::mutex> l(dm); done.emplace(t, r); dc.notify_one(); }
static void answers() {
  prctl(PR_SET_TIMERSLACK, 1000); char *buf = (char *)aligned_alloc(4096, 1 << 20);
  for (;;) {
    Req *r; D t;
    { std::unique_lock<std::mutex> l(dm);
      for (;;) { if (done.empty()) { dc.wait(l); continue; } t = done.begin()->first; D w = t - now(); 
        if (w <= .003) { r = done.begin()->second; done.erase(done.begin()); break; } // read it 3 ms ahead
        dc.wait_for(l, std::chrono::duration<D>(w - .0029)); } }
    if (r->kind == 0) { ssize_t g = pread(back, buf, r->n, r->lba); if (g != r->n) { perror("backing file"); r->kind = 3; } }
    timespec ts; ts.tv_sec = (time_t)t; ts.tv_nsec = (long)((t - ts.tv_sec) * 1e9); clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &ts, 0);
    if (r->kind == 0) answer(r->unique, 0, buf, r->n); else if (r->kind == 3) answer(r->unique, -EIO, 0, 0);
    else if (r->kind == 1) { fuse_write_out o = {}; o.size = r->n; answer(r->unique, 0, &o, sizeof o); }
    else answer(r->unique, 0, 0, 0);
    delete r;
  }
}

// What the drive has read, to answer from: pieces of its cache, the latest first.
struct Seg { i64 a, b; }; static std::list<Seg> segs;
static void drop(i64 a, i64 b) { segs.remove_if([&](Seg &s) { return s.a < b && a < s.b; }); }
static void keep(i64 a, i64 b) { if (!segs.empty() && segs.front().b == a) segs.front().b = b; else segs.push_front({a, b}); if (segs.front().b - segs.front().a > (4 << 20)) segs.front().a = segs.front().b - (4 << 20); if (segs.size() > 24) segs.pop_back(); }
static const D BUS = 1 / 550e6, CMD = 50e-6; static const i64 AHEAD = 2 << 20; static const size_t PIECES = 64; // separate places that the write cache can hold

static void addDirty(i64 a, i64 n) { // a later write to the same place takes the earlier one's slot
  i64 b = a + n; auto i = dirty.lower_bound(a); if (i != dirty.begin()) { auto p = std::prev(i); if (p->first + p->second.n > a) i = p; }
  D at = now();
  while (i != dirty.end() && i->first < b) { i64 x = i->first, y = x + i->second.n; Dirty d = i->second; i = dirty.erase(i); dirtyBytes -= d.n;
    if (x < a) { dirty[x] = {a - x, d.seq, d.at}; dirtyBytes += a - x; } if (y > b) { dirty[b] = {y - b, d.seq, d.at}; dirtyBytes += y - b; } }
  dirtyBytes += n; ++seqno; // what follows on an earlier write joins it
  i = dirty.lower_bound(a); if (i != dirty.begin()) { auto p = std::prev(i); if (p->first + p->second.n == a && p->second.n + n <= (2 << 20)) { p->second.n += n; return; } }
  dirty[a] = {n, seqno, at};
}
static bool cached(i64 a, i64 b) { // all of it, in what was read or is still to be written
  for (int g = 0; a < b && g < 64; g++) { i64 was = a;
    for (auto &s : segs) if (s.a <= a && a < s.b) { a = s.b; break; }
    if (a < b) { auto i = dirty.upper_bound(a); if (i != dirty.begin()) { --i; if (i->first + i->second.n > a) a = i->first + i->second.n; } }
    if (a == was) return false; }
  return a >= b;
}
static i64 ahead(D n) { return aLba < 0 ? 0 : std::min<i64>(AHEAD, std::max<D>(0, n - aStart) / where(aLba).per) & ~4095ll; }
static void arm() { // the mechanism: one thing at a time
  prctl(PR_SET_TIMERSLACK, 1000); D t = now();
  std::unique_lock<std::mutex> l(mu); std::vector<Req *> flushes;
  for (;;) {
    // the mechanism is busy until t; wait for that moment, so that what arrives meanwhile is seen
    while (now() < t - 20e-6) cv.wait_for(l, std::chrono::duration<D>(t - now()));
    D n = now();
    // take in what has arrived: at most 32 commands are in the drive
    while (!in.empty() && active.size() + flushes.size() < 32) {
      Req *r = in.front();
      if (r->kind == 1) { if (dirtyBytes && (dirtyBytes + r->n > LIMIT || dirty.size() >= PIECES)) break; addDirty(r->lba, r->n); drop(r->lba, r->lba + r->n); in.pop_front(); nwrite++; finish(r, std::max(n, r->at) + CMD + r->n * BUS); continue; }
      in.pop_front(); if (r->kind == 2) { nflush++; r->upto = seqno; flushes.push_back(r); } else { nread++; active.push_back(r); }
    }
    bool full = !in.empty() && in.front()->kind == 1 && (dirtyBytes + in.front()->n > LIMIT || dirty.size() >= PIECES);
    // what the head has read ahead by now
    if (aLba >= 0) { i64 got = std::min<i64>(AHEAD, std::max<D>(0, n - aStart) / where(aLba).per); 
      bool fresh = true; for (auto r : active) if (n - r->at > .15) fresh = false; // it is the shortest way, but others must get their turn
      for (size_t i = 0; i < active.size();) { Req *r = active[i]; // the stream goes on: it comes as fast as the platter turns
        if (r->lba >= aLba && r->lba <= aLba + got && fresh && r->lba + r->n > aLba + got) { i64 e = r->lba + r->n; D f = transfer(aLba, e - aLba, aStart); f = std::max(f, n);
          keep(aLba, e); finish(r, f + CMD); media++; active.erase(active.begin() + i); aLba = e; aStart = f; t = f; got = 0; goto next; }
        i++; }
      if (got) { segs.push_front({aLba, aLba + (got & ~4095ll)}); if (segs.size() > 24) segs.pop_back(); }
    }
    for (size_t i = 0; i < active.size();) { Req *r = active[i]; if (cached(r->lba, r->lba + r->n)) { hits++; finish(r, std::max(n, r->at) + CMD + r->n * BUS); active.erase(active.begin() + i); } else i++; }
    { // flushes that have nothing left to wait for
      u64 oldest = ~0ull; if (!flushes.empty()) for (auto &d : dirty) oldest = std::min(oldest, d.second.seq);
      for (size_t i = 0; i < flushes.size();) if (flushes[i]->upto < oldest) { finish(flushes[i], std::max(t, flushes[i]->at) + CMD); flushes.erase(flushes.begin() + i); } else i++;
    }
    if (active.empty() && dirty.empty()) { if (stop_) return; if (in.empty()) { if (aLba >= 0 && n - aStart > .1) { segs.push_front({aLba, aLba + AHEAD}); aLba = -1; } cv.wait_for(l, std::chrono::duration<D>(aLba >= 0 ? .1 : 1)); } continue; }
    {
      D from = std::max(t, std::min(n, [&] { D x = 1e18; for (auto r : active) x = std::min(x, r->at); if (!dirty.empty()) x = std::min(x, dirty.begin()->second.at); return x; }()));
      if (n - from > .002) from = n; // it stood idle
      // the shortest way first, but nothing waits for ever
      D best = 1e18; Req *pick = 0; i64 w = -1; bool writes = !flushes.empty() || full || active.empty() || dirtyBytes > LIMIT / 2 || dirty.size() > PIECES / 2;
      for (auto r : active) { D c = reach(r->lba, from) - from - std::max(0., n - r->at - .15) * .05; if (c < best) best = c, pick = r; }
      if (writes && !dirty.empty()) {
        // candidates: those near the head, on both sides
        const Zone *z = &*(std::upper_bound(zones.begin(), zones.end(), head, [](i64 h, const Zone &z) { return h < z.track; }) - 1); i64 here = z->lba + (head - z->track) * z->len;
        auto i = dirty.lower_bound(here), j = i; bool mix = !active.empty() && flushes.empty() && !full; 
        for (int g = 0; g < 48 && i != dirty.end(); g++, ++i) { D c = reach(i->first, from) - from + (mix ? .002 : 0); if (c < best) best = c, w = i->first; }
        for (int g = 0; g < 48 && j != dirty.begin(); g++) { --j; D c = reach(j->first, from) - from + (mix ? .002 : 0); if (c < best) best = c, w = j->first; }
      }
      aLba = -1; media++;
      if (w >= 0) { // neighbours go along in one stroke, up to 2 MB
        mediaw++; i64 a = w, b = w; auto i = dirty.find(w); while (i != dirty.end() && i->first == b && b - a < (2 << 20)) { b += i->second.n; dirtyBytes -= i->second.n; i = dirty.erase(i); }
        t = transfer(a, b - a, reach(a, from)); keep(a, b); 
        // a flush answered only once this stroke has ended: t is what it is answered with
      } else { active.erase(std::find(active.begin(), active.end(), pick)); i64 e = pick->lba + pick->n; t = transfer(pick->lba, pick->n, reach(pick->lba, from)); keep(pick->lba, e); finish(pick, t + CMD); aLba = e; aStart = t; if (aLba + AHEAD >= dr.size) aLba = -1; }
    }
  next:;
  }
}

static void attr(fuse_attr &a) { memset(&a, 0, sizeof a); a.ino = 1; a.size = dr.size; a.blocks = dr.size / 512; a.mode = S_IFREG | 0600; a.nlink = 1; a.blksize = 4096; }
static std::atomic<u64> writes_{0};
static void serve() {
  char *near = (char *)aligned_alloc(4096, 256 << 10); i64 na = -1; u64 nv = 0; // small reads one after the other don't each go to the backing file
  const size_t cap = (1 << 20) + 65536; char *b = (char *)aligned_alloc(4096, cap), *w = (char *)aligned_alloc(4096, 1 << 20);
  for (;;) {
    ssize_t g = read(fd, b, cap); if (g < 0) { if (errno == EINTR || errno == ENOENT || errno == EAGAIN) continue; if (errno != ENODEV) perror("read"); fprintf(stderr, "reads %lu writes %lu flushes %lu strokes %lu of them writes %lu, read hits %lu\n", nread, nwrite, nflush, media, mediaw, hits); exit(0); }
    auto *h = (fuse_in_header *)b; void *p = b + sizeof *h;
    switch (h->opcode) {
    case FUSE_INIT: { auto *i = (fuse_init_in *)p; fuse_init_out o = {}; o.major = 7; o.minor = std::min<unsigned>(i->minor, 38); o.max_readahead = 0; o.flags = i->flags & (FUSE_ASYNC_READ | FUSE_BIG_WRITES | FUSE_ASYNC_DIO | FUSE_MAX_PAGES);
      o.max_background = 512; o.congestion_threshold = 512; o.max_write = 1 << 20; o.max_pages = 256; o.time_gran = 1; answer(h->unique, 0, &o, sizeof o); break; }
    case FUSE_GETATTR: case FUSE_SETATTR: { fuse_attr_out o = {}; o.attr_valid = 1000000; attr(o.attr); answer(h->unique, 0, &o, sizeof o); break; }
    case FUSE_OPEN: { fuse_open_out o = {}; o.open_flags = FOPEN_DIRECT_IO | FOPEN_PARALLEL_DIRECT_WRITES; answer(h->unique, 0, &o, sizeof o); break; }
    case FUSE_STATFS: { fuse_statfs_out o = {}; o.st.bsize = 4096; o.st.namelen = 255; answer(h->unique, 0, &o, sizeof o); break; }
    case FUSE_FORGET: case FUSE_BATCH_FORGET: case FUSE_INTERRUPT: break;
    case FUSE_RELEASE: case FUSE_FLUSH: case FUSE_ACCESS: case FUSE_DESTROY: answer(h->unique, 0, 0, 0); break;
    case FUSE_READ: case FUSE_WRITE: case FUSE_FSYNC: {
      Req *r = new Req; r->unique = h->unique; r->at = now(); r->kind = h->opcode == FUSE_READ ? 0 : h->opcode == FUSE_WRITE ? 1 : 2; r->lba = r->n = 0;
      if (r->kind == 0) { auto *i = (fuse_read_in *)p; r->lba = i->offset; r->n = std::min<i64>(i->size, std::max<i64>(0, dr.size - (i64)i->offset)); }
      if (r->kind == 1) { auto *i = (fuse_write_in *)p; r->lba = i->offset; r->n = i->size; // the bytes themselves go to the backing file at once, past the system's cache
        memcpy(w, i + 1, i->size); ssize_t done_ = pwrite(back, w, i->size, i->offset); writes_++;
        if (done_ != (ssize_t)i->size) { perror("backing file"); answer(h->unique, -EIO, 0, 0); delete r; break; } }
      std::unique_lock<std::mutex> l(mu);
      if (r->kind == 0 && in.empty()) { // what the drive has in its cache comes at once; the way through FUSE already takes as long as a command to a real one
        i64 a = r->lba, e = a + r->n; if (aLba >= 0 && a >= aLba && e <= aLba + ahead(r->at) || cached(a, e)) { nread++; hits++; l.unlock();
          char *from = w; bool ok = true; u64 v = writes_; i64 c = a & ~((256ll << 10) - 1);
          if (r->n <= 65536 && e <= c + (256 << 10) && c + (256 << 10) <= dr.size) { if (na != c || nv != v) { ok = pread(back, near, 256 << 10, c) == 256 << 10; na = ok ? c : -1; nv = v; } from = near + (a - c); }
          else ok = pread(back, w, r->n, a) == r->n;
          if (!ok) { perror("backing file"); answer(r->unique, -EIO, 0, 0); } else { D end = r->at + r->n * BUS; while (now() < end) ; answer(r->unique, 0, from, r->n); } delete r; break; } }
      in.push_back(r); cv.notify_one(); break; }
    default: answer(h->unique, -ENOSYS, 0, 0);
    }
  }
}
int main(int c, char **v) {
  if (c < 4) { fprintf(stderr, "usage: hdd <7200|15000> <mount point> <backing file>\n"); return 1; }
  dr = atoi(v[1]) == 15000 ? D15000 : D7200; geometry(); LIMIT = dr.cache;
  back = open(v[3], O_RDWR | O_CREAT | O_DIRECT, 0600); if (back < 0 || ftruncate(back, dr.size)) { perror(v[3]); return 1; }
  fd = open("/dev/fuse", O_RDWR); char o[200]; snprintf(o, sizeof o, "fd=%d,rootmode=100600,user_id=0,group_id=0,max_read=1048576", fd);
  if (mount("hdd", v[2], "fuse.hdd", MS_NOSUID | MS_NODEV, o)) { perror("mount"); return 1; }
  mlockall(MCL_CURRENT); signal(SIGPIPE, SIG_IGN);
  std::vector<std::thread> ts; ts.emplace_back(arm); for (int i = 0; i < 40; i++) ts.emplace_back(answers); for (int i = 0; i < 4; i++) ts.emplace_back(serve);
  fprintf(stderr, "ready: %lld bytes\n", (long long)dr.size); for (auto &t : ts) t.join();
}
