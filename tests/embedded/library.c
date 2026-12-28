// Tests what a program does with the library besides commands: opening and closing at any time, several databases at once, threads with
// little room, forks, and other processes on the same directory. The commands themselves are tested through bridge.c.
// build: cc -O2 -g -pthread -Ilibrary/include -o target/library-test tests/embedded/library.c -Ltarget/release -lkalkidb -Wl,-rpath,'$ORIGIN/release'
// usage: library-test <empty directory> [seconds]
#define _GNU_SOURCE
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include "kalkidb.h"
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "line %d: %s\n", __LINE__, #x); abort(); } } while (0)
static char root[400], why[500];
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static const char *at(const char *name) { static __thread char p[500]; snprintf(p, sizeof p, "%s/%s", root, name); return p; }
static kalkidb *opened(const char *name, int flags) { kalkidb *d; char e[500]; if (kalkidb_open(at(name), flags, &d, e, sizeof e)) { fprintf(stderr, "%s: %s\n", name, e); abort(); } return d; }
/* Runs a command and tells whether the reply has this text. */
static int says(kalkidb *d, const char *command, const char *text) {
  static __thread kalkidb_reply r; CHECK(!kalkidb_run_json(d, command, &r)); int yes = strstr((char *)r.data, text) != NULL;
  if (!yes) fprintf(stderr, "%s\n  gives %.600s\n  without %s\n", command, r.data, text);
  kalkidb_reply_free(&r); memset(&r, 0, sizeof r); return yes;
}
#define OK(d, c) CHECK(says(d, c, "\"ok\":1"))
static int lines; static void hear(void *n, const char *line) { CHECK(line[0]); ++*(int *)n; }

static kalkidb *shared; static volatile int stop; static int added[8];
static void *adds(void *arg) { // until the database is closed under it
  long me = (long)arg; char c[200]; kalkidb_reply r = {0};
  for (int i = 0;; i++) {
    snprintf(c, sizeof c, "{\"insert\":\"c\",\"documents\":[{\"_id\":\"%ld-%d\"}],\"$db\":\"t\"}", me, i); CHECK(!kalkidb_run_json(shared, c, &r));
    if (strstr((char *)r.data, "\"code\":91")) break; CHECK(strstr((char *)r.data, "\"n\":1")); added[me] = i + 1;
  }
  kalkidb_reply_free(&r); return NULL;
}
static void *waits(void *_) { CHECK(says(shared, "{\"aggregate\":1,\"pipeline\":[{\"$currentOp\":{}},{\"$match\":{\"$expr\":{\"$function\":{\"body\":\"function(){while(true){}}\",\"args\":[],\"lang\":\"js\"}}}}],\"cursor\":{},\"$db\":\"admin\"}", "\"ok\":0")); return NULL; }
static const uint8_t plain[] = "\34\0\0\0\2find\0\2\0\0\0c\0\2$db\0\2\0\0\0t\0\0", endless[] = "C\0\0\0\2find\0\2\0\0\0c\0\3filter\0\37\0\0\0\2$where\0\16\0\0\0while(true){}\0\0\2$db\0\2\0\0\0t\0\0"; // {find: "c", filter: {$where: "while(true){}"}, $db: "t"}
static void *turns(void *_) { kalkidb_reply r = {0}; CHECK(!kalkidb_call(shared, endless, sizeof endless - 1, NULL, NULL, 0, KALKIDB_TURNS, &r)); CHECK(r.length > 30); kalkidb_reply_free(&r); return NULL; }
static void *opens(void *arg) { // the same few directories, by many threads
  unsigned seed = (long)arg; char name[20], c[200];
  while (!stop) {
    int n = rand_r(&seed) % 3; snprintf(name, sizeof name, "many%d", n); kalkidb *d = opened(name, n == 2 ? KALKIDB_TRANSACTIONS : 0);
    snprintf(c, sizeof c, "{\"update\":\"c\",\"updates\":[{\"q\":{\"_id\":%d},\"u\":{\"$inc\":{\"n\":1}},\"upsert\":true}],\"$db\":\"t\"}", n); OK(d, c);
    if (rand_r(&seed) % 2) kalkidb_close(d); kalkidb_free(d); __atomic_fetch_add(&added[n], 1, __ATOMIC_SEQ_CST);
  }
  return NULL;
}
static void *deep(void *_) { // 60 levels in a thread with 32 KB
  char c[2000] = "{\"aggregate\":1,\"pipeline\":[{\"$documents\":[{\"a\":1}]},{\"$project\":{\"x\":"; for (int i = 0; i < 60; i++) strcat(c, "{\"$add\":[1,"); strcat(c, "0"); for (int i = 0; i < 60; i++) strcat(c, "]}");
  strcat(c, "}}],\"cursor\":{},\"$db\":\"t\"}"); CHECK(says(shared, c, "\"x\":60")); return NULL;
}
int main(int n, char **v) {
  CHECK(n > 1); snprintf(root, sizeof root, "%s", v[1]); double secs = n > 2 ? atof(v[2]) : 10; kalkidb *a, *b; kalkidb_reply r = {0}; int s;
  CHECK(!strcmp(kalkidb_version(), KALKIDB_VERSION)); kalkidb_log(hear, &lines);

  // two databases do not see each other, and a directory that is open twice is one
  a = opened("a", 0); b = opened("b", KALKIDB_TRANSACTIONS); OK(a, "{\"insert\":\"c\",\"documents\":[{\"_id\":1,\"in\":\"a\"}],\"$db\":\"t\"}"); OK(b, "{\"insert\":\"c\",\"documents\":[{\"_id\":1,\"in\":\"b\"}],\"$db\":\"t\"}");
  const char *find = "{\"find\":\"c\",\"$db\":\"t\"}"; CHECK(says(a, find, "\"in\":\"a\"")); CHECK(says(b, find, "\"in\":\"b\""));
  kalkidb *again = opened("a", 0); CHECK(says(again, find, "\"in\":\"a\"")); kalkidb_free(again); CHECK(says(a, find, "\"in\":\"a\""));
  CHECK(kalkidb_open(at("a"), KALKIDB_TRANSACTIONS, &again, why, sizeof why) == KALKIDB_ERROR && !again && strstr(why, "without transactions"));
  CHECK(says(a, "{\"shutdown\":1,\"$db\":\"admin\"}", "\"ok\":0")); CHECK(says(a, "{\"find\":", "\"ok\":0")); CHECK(says(a, "[]", "\"ok\":0")); CHECK(says(a, "{}", "\"ok\":0"));

  // documents that are none
  static const uint8_t broken[][8] = {{0}, {5, 0, 0, 0, 0}, {8, 0, 0, 0, 1, 1, 1, 0}, {255, 255, 255, 127, 0}};
  for (int i = 0; i < 4; i++) for (size_t l = 0; l <= 8; l++) { CHECK(kalkidb_run(a, broken[i], l, &r) == KALKIDB_OK); CHECK(r.length > 20); }
  static const uint8_t ping[] = "\x1a\0\0\0\x10ping\0\1\0\0\0\x02$db\0\2\0\0\0t\0"; CHECK(kalkidb_call(a, ping, 26, "documents", ping, 7, 0, &r) == KALKIDB_OK); CHECK(r.length > 30);
  CHECK(kalkidb_call(a, ping, 26, NULL, NULL, 0, KALKIDB_QUICK, &r) == KALKIDB_OK); CHECK(r.length == 17); // {ok: 1}

  // who cannot wait does not: while others hear the log, for more than one change, and while writes are locked
  static const uint8_t give[] = "\x1e\0\0\0\x02insert\0\2\0\0\0c\0\x02$db\0\2\0\0\0t\0", none[] = "\5\0\0\0\0\5\0\0\0";
  #define ADD(size, flags) kalkidb_call(a, give, sizeof give, "documents", none, size, flags, &r)
  CHECK(ADD(5, KALKIDB_BRIEF) == KALKIDB_LATER); CHECK(ADD(5, KALKIDB_QUICK) == KALKIDB_OK); kalkidb_log(NULL, NULL); CHECK(ADD(5, KALKIDB_BRIEF) == KALKIDB_OK);
  CHECK(ADD(10, KALKIDB_BRIEF) == KALKIDB_LATER); CHECK(ADD(10, KALKIDB_QUICK) == KALKIDB_OK);
  OK(a, "{\"fsync\":1,\"lock\":true,\"$db\":\"admin\"}"); CHECK(ADD(5, KALKIDB_BRIEF) == KALKIDB_LATER); CHECK(ADD(5, KALKIDB_QUICK) == KALKIDB_LATER); OK(a, "{\"fsyncUnlock\":1,\"$db\":\"admin\"}");
  kalkidb_log(hear, &lines); CHECK(says(a, "{\"count\":\"c\",\"$db\":\"t\"}", "\"n\":5")); OK(a, "{\"delete\":\"c\",\"deletes\":[{\"q\":{\"in\":{\"$exists\":false}},\"limit\":0}],\"$db\":\"t\"}");

  // another process cannot have the directory, and a child cannot use what its parent opened
  pid_t p = fork(); if (!p) { alarm(20); kalkidb *d; if (kalkidb_open(at("a"), 0, &d, why, sizeof why) != KALKIDB_ERROR || !strstr(why, "using this directory")) _exit(fprintf(stderr, "child opened: %s\n", why)); if (!says(a, find, "forked")) _exit(2); kalkidb_free(a); d = opened("child", 0); if (!says(d, find, "\"ok\":1")) _exit(3); kalkidb_free(d); _exit(0); }
  waitpid(p, &s, 0); CHECK(!s); CHECK(says(a, find, "\"in\":\"a\"")); OK(a, "{\"insert\":\"c\",\"documents\":[{\"_id\":2}],\"writeConcern\":{\"j\":true},\"$db\":\"t\"}");
  // once the parent has closed it, the child can open it, and gives it back
  int go[2]; CHECK(!pipe(go)); if (!(p = fork())) { alarm(20); char x; close(go[1]); if (read(go[0], &x, 1) != 1) _exit(1); kalkidb *d = opened("a", 0); if (!says(d, find, "\"in\":\"a\"")) _exit(2); kalkidb_free(d); _exit(0); }
  kalkidb_free(a); CHECK(write(go[1], "x", 1) == 1); waitpid(p, &s, 0); CHECK(!s); a = opened("a", 0);
  // the lock goes with the last handle, and with a process that is killed
  kalkidb_free(a); if (!(p = fork())) { alarm(20); kalkidb *d = opened("a", 0); if (!says(d, "{\"insert\":\"c\",\"documents\":[{\"_id\":3}],\"$db\":\"t\"}", "\"n\":1")) _exit(1); kill(getpid(), SIGKILL); }
  waitpid(p, &s, 0); CHECK(WIFSIGNALED(s)); a = opened("a", 0); CHECK(says(a, "{\"count\":\"c\",\"$db\":\"t\"}", "\"n\":3")); kalkidb_free(a); kalkidb_free(b);

  // a change stream tells of all that was written before it was asked, also if only a part is on disk by then
  a = opened("b", KALKIDB_TRANSACTIONS); const char *watch = "{\"aggregate\":\"c\",\"pipeline\":[{\"$changeStream\":{}}],\"cursor\":{},\"$db\":\"t\"}"; CHECK(!kalkidb_run_json(a, watch, &r));
  char *id = strstr((char *)r.data, "\"id\":"), more[200], add[200], last[40]; CHECK(id); long long cursor = atoll(id + 5); CHECK(cursor); snprintf(more, sizeof more, "{\"getMore\":{\"$numberLong\":\"%lld\"},\"collection\":\"c\",\"$db\":\"t\"}", cursor);
  for (int i = 0; i < 30; i++) {
    for (int j = 0; j < 3; j++) { snprintf(add, sizeof add, "{\"insert\":\"c\",\"documents\":[{\"_id\":\"%d-%d\"}],\"writeConcern\":{\"j\":%s},\"$db\":\"t\"}", i, j, j ? "false" : "true"); OK(a, add); }
    snprintf(last, sizeof last, "\"%d-2\"", i); CHECK(says(a, more, last));
  }
  kalkidb_free(a);

  // whoever has all the turns doesn't have them in a child, nor keep others waiting for good
  shared = opened("turns", 0); OK(shared, "{\"insert\":\"c\",\"documents\":[{\"_id\":1}],\"$db\":\"t\"}"); pthread_t crowd[80]; for (int i = 0; i < 80; i++) pthread_create(&crowd[i], NULL, turns, NULL);
  usleep(300000); if (!(p = fork())) { alarm(20); kalkidb *d = opened("child", 0); for (int i = 0; i < 40; i++) if (kalkidb_call(d, plain, sizeof plain - 1, NULL, NULL, 0, KALKIDB_TURNS, &r) || r.length < 60) _exit(1); kalkidb_free(d); _exit(0); }
  waitpid(p, &s, 0); CHECK(!s); for (int i = 0; i < 3; i++) CHECK(!kalkidb_call(shared, plain, sizeof plain - 1, NULL, NULL, 0, KALKIDB_TURNS, &r) && r.length > 60);
  kalkidb_close(shared); for (int i = 0; i < 80; i++) pthread_join(crowd[i], NULL); kalkidb_free(shared);

  // closing while others write, wait and compute
  for (double end = now() + secs / 2; now() < end;) {
    shared = opened("busy", 0); OK(shared, "{\"dropDatabase\":1,\"$db\":\"t\"}"); memset(added, 0, sizeof added); pthread_t t[9]; for (long i = 0; i < 8; i++) pthread_create(&t[i], NULL, adds, (void *)i); pthread_create(&t[8], NULL, waits, NULL);
    usleep(50000); double from = now(); kalkidb_close(shared); CHECK(now() - from < 5); int all = 0; for (int i = 0; i < 9; i++) pthread_join(t[i], NULL); for (int i = 0; i < 8; i++) all += added[i];
    CHECK(kalkidb_flush(shared) == KALKIDB_ERROR); kalkidb_free(shared); shared = opened("busy", 0); char want[40]; snprintf(want, sizeof want, "\"n\":%d,", all); CHECK(all && says(shared, "{\"count\":\"c\",\"$db\":\"t\"}", want)); kalkidb_free(shared);
  }
  // opening and closing by many threads
  memset(added, 0, sizeof added); pthread_t t[8]; for (long i = 0; i < 8; i++) pthread_create(&t[i], NULL, opens, (void *)i); usleep(secs / 2 * 1e6); stop = 1; for (int i = 0; i < 8; i++) pthread_join(t[i], NULL);
  for (int i = 0; i < 3; i++) { char name[20], want[40]; snprintf(name, sizeof name, "many%d", i); snprintf(want, sizeof want, "\"n\":%d}", added[i]); a = opened(name, 0); CHECK(added[i] > 5 && says(a, find, want)); kalkidb_free(a); }

  pthread_attr_t little; pthread_attr_init(&little); pthread_attr_setstacksize(&little, 32 << 10); shared = opened("a", 0); CHECK(!pthread_create(&t[0], &little, deep, NULL)); pthread_join(t[0], NULL); kalkidb_free(shared);
  kalkidb_reply_free(&r); printf("OK, %d databases opened by many threads at once\n", added[0] + added[1] + added[2]); return 0;
}
