// The workloads of load.c on SQLite, inside this process, as an application would use it. Prints the same kind of JSON line, with this process's memory.
// build: cc -O2 -pthread -DSQLITE_THREADSAFE=2 -DSQLITE_DEFAULT_MEMSTATUS=0 -DSQLITE_DQS=0 -I <folder of sqlite3.c> -o sqlite sqlite.c <folder>/sqlite3.c -lm
// usage: sqlite <database file> <integer | columns | json> <workload> <threads> <seconds> <ndocs> [journal]
// PRAGMAS in the environment: more settings for each connection, such as "pragma cache_size = -65536"
// workloads: open load read insert update mixed scan index drop query group
// "integer" is a table with one column per field and whole numbers counting up as ids, which is what SQLite is best at. "columns" has the ids
// that the other databases get, 12 random bytes, and "json" those ids and a document in SQLite's binary JSON,
// read back as text.
// Write-ahead log, a connection for each thread, and one writer at a time by a lock of our own, which is faster than waiting for SQLite's.
#define _GNU_SOURCE
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "sqlite3.h"
typedef uint8_t u8; typedef uint32_t u32; typedef uint64_t u64;
enum { OPEN, LOAD, READ, INSERT, UPDATE, MIXED, SCAN, INDEX, DROP, QUERY, GROUP };
static const char *names[] = {"open", "load", "read", "insert", "update", "mixed", "scan", "index", "drop", "query", "group"};
static int wl, threads, journal, json, integer; static double secs; static u64 ndocs, t_end; static const char *file; static _Atomic u64 next_id;
static pthread_mutex_t writer = PTHREAD_MUTEX_INITIALIZER; static pthread_barrier_t ready;
static u64 now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000000ull + t.tv_nsec; }
static u64 mix(u64 x) { x ^= x >> 30; x *= 0xbf58476d1ce4e5b9ull; x ^= x >> 27; x *= 0x94d049bb133111ebull; return x ^ x >> 31; }
#define HB 200000 // 1 us buckets up to 200 ms, then 1 overflow bucket
#define BATCH 500
typedef struct { pthread_t th; u64 ops, seed; u32 *hist; sqlite3 *db; sqlite3_stmt *begin, *commit, *read, *insert, *update, *query, *group, *scan; volatile u64 sink; } T;
static void ok(sqlite3 *db, int r) { if (r != SQLITE_OK && r != SQLITE_DONE && r != SQLITE_ROW) { fprintf(stderr, "%s\n", sqlite3_errmsg(db)); exit(1); } }
static void sql(sqlite3 *db, const char *q) { ok(db, sqlite3_exec(db, q, 0, 0, 0)); }
static sqlite3_stmt *prep(sqlite3 *db, const char *q) { sqlite3_stmt *s; ok(db, sqlite3_prepare_v3(db, q, -1, SQLITE_PREPARE_PERSISTENT, &s, 0)); return s; }
static void open_db(T *t) {
  ok(t->db, sqlite3_open_v2(file, &t->db, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOMUTEX, 0));
  sqlite3_busy_timeout(t->db, 60000); sql(t->db, "pragma journal_mode = wal"); sql(t->db, journal ? "pragma synchronous = full" : "pragma synchronous = normal");
  if (getenv("PRAGMAS")) sql(t->db, getenv("PRAGMAS"));
}
static void prepare(T *t) {
  sqlite3 *d = t->db; t->begin = prep(d, "begin immediate"); t->commit = prep(d, "commit");
  if (json) {
    t->read = prep(d, "select json(doc) from docs where id = ?1");
    t->insert = prep(d, "insert into docs values (?1, jsonb_object('username', ?2, 'email', ?3, 'age', ?4, 'grp', ?5, 'balance', ?6, 'created', ?7, 'active', ?8, 'address', jsonb_object('city', ?9, 'zip', ?10), 'bio', ?11))");
    t->update = prep(d, "update docs set doc = jsonb_set(doc, '$.age', doc ->> '$.age' + 1, '$.balance', ?2) where id = ?1");
    t->query = prep(d, "select id, json(doc) from docs where doc ->> '$.grp' = ?1 order by doc ->> '$.created' desc limit 20");
    t->group = prep(d, "select doc ->> '$.age', sum(doc ->> '$.balance') from docs where doc ->> '$.grp' = ?1 group by 1");
    t->scan = prep(d, "select id, json(doc) from docs where doc ->> '$.username' = 'nobody'");
  } else {
    t->read = prep(d, "select * from docs where id = ?1");
    t->insert = prep(d, "insert into docs values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)");
    t->update = prep(d, "update docs set age = age + 1, balance = ?2 where id = ?1");
    t->query = prep(d, "select * from docs where grp = ?1 order by created desc limit 20");
    t->group = prep(d, "select age, sum(balance) from docs where grp = ?1 group by age");
    t->scan = prep(d, "select * from docs where username = 'nobody'");
  }
}
static void oid(sqlite3_stmt *s, u64 i) { if (integer) { sqlite3_bind_int64(s, 1, i); return; } u8 o[12]; u64 h = mix(i + 1); memcpy(o, &h, 8); u32 c = i; memcpy(o + 8, &c, 4); sqlite3_bind_blob(s, 1, o, 12, SQLITE_TRANSIENT); }
// Runs a statement, looks at every value it gives, and returns the number of rows.
static int run(T *t, sqlite3_stmt *s) {
  int r, n = 0; u64 x = 0;
  while ((r = sqlite3_step(s)) == SQLITE_ROW) {
    n++;
    for (int i = sqlite3_column_count(s) - 1; i >= 0; i--) switch (sqlite3_column_type(s, i)) {
      case SQLITE_INTEGER: x += sqlite3_column_int64(s, i); break;
      case SQLITE_FLOAT: x += sqlite3_column_double(s, i); break;
      default: { const u8 *p = sqlite3_column_blob(s, i); int l = sqlite3_column_bytes(s, i); x += l ? p[0] + p[l - 1] : 0; }
    }
  }
  ok(t->db, r); sqlite3_reset(s); t->sink += x; return n;
}
static void insert(T *t, u64 i) { // the same document as in load.c
  sqlite3_stmt *s = t->insert; char a[40], b[40], bio[81]; oid(s, i);
  sqlite3_bind_text(s, 2, a, snprintf(a, sizeof a, "user%012llu", (unsigned long long)i), 0); sqlite3_bind_text(s, 3, b, snprintf(b, sizeof b, "user%llu@example.com", (unsigned long long)i), 0);
  sqlite3_bind_int(s, 4, 18 + mix(i) % 60); sqlite3_bind_int(s, 5, mix(i ^ 7) % 1000); sqlite3_bind_double(s, 6, (mix(i ^ 9) % 100000) / 100.0); sqlite3_bind_int64(s, 7, 1700000000000ll + i); sqlite3_bind_int(s, 8, i & 1);
  sqlite3_bind_text(s, 9, "Bengaluru", 9, 0); sqlite3_bind_text(s, 10, "560001", 6, 0);
  for (int j = 0; j < 80; j++) bio[j] = 'a' + mix(i * 131 + j) % 26;
  sqlite3_bind_text(s, 11, bio, 80, 0); run(t, s);
}
static void need(int yes) { if (!yes) { fprintf(stderr, "a wrong answer\n"); exit(1); } }
static void *work(void *arg) {
  T *t = arg; open_db(t); prepare(t); pthread_barrier_wait(&ready); pthread_barrier_wait(&ready);
  for (;;) {
    u64 t0 = now(), r = mix(t->seed++), id = r % ndocs; int k = wl == MIXED ? (r >> 40 & 1 ? READ : UPDATE) : wl;
    if (wl == LOAD) { if ((id = atomic_fetch_add(&next_id, BATCH)) >= ndocs) break; } else if (t0 >= t_end) break;
    switch (k) {
    case LOAD: pthread_mutex_lock(&writer); run(t, t->begin); for (int i = 0; i < BATCH; i++) insert(t, id + i); run(t, t->commit); pthread_mutex_unlock(&writer); t->ops += BATCH - 1; break;
    case READ: oid(t->read, id); need(run(t, t->read) == 1); break;
    case INSERT: pthread_mutex_lock(&writer); insert(t, next_id++); pthread_mutex_unlock(&writer); break;
    case UPDATE: oid(t->update, id); sqlite3_bind_double(t->update, 2, r % 1000 / 7.0); pthread_mutex_lock(&writer); run(t, t->update); need(sqlite3_changes(t->db) == 1); pthread_mutex_unlock(&writer); break;
    case QUERY: sqlite3_bind_int(t->query, 1, r % 1000); need(run(t, t->query) == 20); break;
    case GROUP: sqlite3_bind_int(t->group, 1, r % 1000); need(run(t, t->group) > 30); break;
    case SCAN: need(run(t, t->scan) == 0); break;
    }
    u64 us = (now() - t0) / 1000; t->hist[us < HB ? us : HB]++; t->ops++;
  }
  return 0;
}
static long memory(const char *key) { char l[200]; long v = 0; FILE *f = fopen("/proc/self/status", "r"); while (fgets(l, sizeof l, f)) if (!strncmp(l, key, strlen(key))) v = atol(l + strlen(key) + 1); fclose(f); return v; }
int main(int c, char **v) {
  if (c < 7) return 1;
  file = v[1]; json = !strcmp(v[2], "json"); integer = !strcmp(v[2], "integer"); for (wl = 0; strcmp(names[wl], v[3]); wl++) ; threads = atoi(v[4]); secs = atof(v[5]); ndocs = strtoull(v[6], 0, 10); journal = c > 7 && atoi(v[7]);
  u64 t0 = now(); T m = {0}; open_db(&m);
  if (wl == LOAD) sql(m.db, json ? "create table docs (id blob primary key, doc blob)" : integer ? "create table docs (id integer primary key, username text, email text, age integer, grp integer, balance real, created integer, active integer, city text, zip text, bio text)" : "create table docs (id blob primary key, username text, email text, age integer, grp integer, balance real, created integer, active integer, city text, zip text, bio text)");
  if (wl == INDEX) sql(m.db, json ? "create index i on docs (doc ->> '$.grp', doc ->> '$.created' desc)" : "create index i on docs (grp, created desc)");
  if (wl == DROP) sql(m.db, "drop index i");
  if (wl == OPEN) { prepare(&m); oid(m.read, 1); need(run(&m, m.read) == 1); }
  if (wl == INDEX || wl == DROP || wl == OPEN) { printf("{\"secs\":%.5f,\"own\":%ld,\"rss\":%ld,\"version\":\"%s\"}\n", (now() - t0) / 1e9, memory("RssAnon:"), memory("VmRSS:"), sqlite3_libversion()); return 0; }
  sqlite3_close(m.db); next_id = wl == LOAD ? 0 : ndocs + (now() & 0xffffffffull) * 64; pthread_barrier_init(&ready, 0, threads + 1);
  T *ts = calloc(threads, sizeof *ts); for (int i = 0; i < threads; i++) { ts[i].seed = mix(t0 + i); ts[i].hist = calloc(HB + 1, 4); pthread_create(&ts[i].th, 0, work, &ts[i]); }
  pthread_barrier_wait(&ready); t0 = now(); t_end = t0 + secs * 1e9; pthread_barrier_wait(&ready);
  u64 ops = 0, tot = 0; for (int i = 0; i < threads; i++) { pthread_join(ts[i].th, 0); ops += ts[i].ops; if (i) for (int j = 0; j <= HB; j++) ts[0].hist[j] += ts[i].hist[j]; }
  double el = (now() - t0) / 1e9; for (int j = 0; j <= HB; j++) tot += ts[0].hist[j];
  u64 q[3] = {tot / 2, tot * 99 / 100, tot * 999 / 1000}, acc = 0; int pv[3] = {0}, k = 0;
  for (int j = 0; j <= HB && k < 3; j++) { acc += ts[0].hist[j]; while (k < 3 && acc > q[k]) pv[k++] = j; }
  printf("{\"ops\":%llu,\"errs\":0,\"secs\":%.3f,\"ops_s\":%.1f,\"p50_us\":%d,\"p99_us\":%d,\"p999_us\":%d,\"own\":%ld,\"rss\":%ld}\n", (unsigned long long)ops, el, ops / el, pv[0], pv[1], pv[2], memory("RssAnon:"), memory("VmRSS:"));
}
