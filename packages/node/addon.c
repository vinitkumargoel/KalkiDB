// The functions of kalkidb.h for Node.js. A command first tries its luck on the thread that gives it: most take a few microseconds, less than
// it takes to hand them to another thread. Those that would take longer, wait, or have to reach the disk go to threads of our own, because Node.js
// has only four for all files, and a change stream may wait for hours.
#define NAPI_VERSION 8
#include <node_api.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include "kalkidb.h"

#define MOST_THREADS 128 // that work at the same time
#define MOST_WAITS 512   // threads that wait for the next change of a stream or a capped collection
#define LARGE (256 << 10) // more bytes than this are not written by the thread of the program
enum { OPEN, CALL, FLUSH, CLOSE };

typedef struct { kalkidb *db; atomic_int users; } Handle;
typedef struct Job {
  struct Job *next;
  int kind, result, flags;
  Handle *h;
  napi_deferred promise;
  struct Env *env;
  kalkidb_reply reply;
  char error[1024], list[64];
  size_t length, size; int has_list;
  uint8_t data[]; // the command and then the items, or the directory
} Job;
// One for each thread of JavaScript. Such a thread can end while our threads still work for it, and Node.js frees `back` then, even when it was
// acquired: `ended` says so, and `lock` keeps it from happening during a call.
typedef struct Env { napi_threadsafe_function back; int running; kalkidb_reply reply; pthread_mutex_t lock; int ended; atomic_int users; } Env;

static void leave(Handle *h) { if (h && atomic_fetch_sub(&h->users, 1) == 1) { kalkidb_free(h->db); free(h); } }
static void drop(Env *e) { if (e && atomic_fetch_sub(&e->users, 1) == 1) { kalkidb_reply_free(&e->reply); pthread_mutex_destroy(&e->lock); free(e); } }
static void done(Job *j) { leave(j->h); drop(j->env); kalkidb_reply_free(&j->reply); free(j); }

// ---- threads ----

static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t more = PTHREAD_COND_INITIALIZER;
// The jobs in [1] may wait for hours, so they never have the threads that the others need.
typedef struct { Job *first, **last; int running, most; } Line;
static Line lines[2] = {{NULL, &lines[0].first, 0, MOST_THREADS}, {NULL, &lines[1].first, 0, MOST_WAITS}};
static int threads, idle, waiting;
// Does this command wait for something to come?
static int waits(Job *j) { return j->kind == CALL && j->length > 13 && !memcmp(j->data + 4, "\x12getMore", 9); }
static Line *next(void) {
  for (Line *l = lines; l < lines + 2; l++) if (l->first && l->running < l->most) return l;
  return NULL;
}

static const uint8_t ping[] = "\x1e\0\0\0\x10ping\0\1\0\0\0\x02$db\0\6\0\0\0admin\0"; // the last zero is that of the string

static void work(Job *j) {
  switch (j->kind) {
  case OPEN: j->result = kalkidb_open((char *)j->data, j->flags, &j->h->db, j->error, sizeof j->error); break;
  case CALL: j->result = kalkidb_call(j->h->db, j->data, j->length, j->has_list ? j->list : NULL, j->data + j->length, j->size, 0, &j->reply); break;
  case FLUSH:
    j->result = kalkidb_flush(j->h->db);
    // what the reply of a command promises is not true then; the next one says why
    if (j->result != KALKIDB_OK && j->reply.length) j->result = kalkidb_run(j->h->db, ping, sizeof ping, &j->reply);
    break;
  case CLOSE: kalkidb_close(j->h->db); break;
  }
  Env *e = j->env; atomic_fetch_add(&e->users, 1); // the job may be gone once it is handed over
  pthread_mutex_lock(&e->lock);
  int told = !e->ended && napi_call_threadsafe_function(e->back, j, napi_tsfn_nonblocking) == napi_ok;
  pthread_mutex_unlock(&e->lock);
  if (!told) done(j); // the thread is ending, so nobody waits for the answer any more
  drop(e);
}
static void *worker(void *_) {
  pthread_mutex_lock(&lock);
  for (;;) {
    struct timespec t; clock_gettime(CLOCK_REALTIME, &t); t.tv_sec += 10;
    int late = 0;
    idle++;
    Line *l;
    while (!(l = next()) && !late) late = pthread_cond_timedwait(&more, &lock, &t);
    idle--;
    if (!l) break;
    Job *j = l->first; if (!(l->first = j->next)) l->last = &l->first;
    waiting--; l->running++;
    pthread_mutex_unlock(&lock); work(j); pthread_mutex_lock(&lock);
    l->running--;
  }
  threads--;
  pthread_mutex_unlock(&lock);
  return NULL;
}
static void give(Job *j) {
  pthread_mutex_lock(&lock);
  Line *l = &lines[waits(j)];
  j->next = NULL; *l->last = j; l->last = &j->next; waiting++;
  if (waiting > idle && l->running < l->most && threads < MOST_THREADS + MOST_WAITS) {
    // the application's signals are for its own threads. Not those a thread brings upon itself: where the one for a file that can't
    // be read is blocked, it ends the process, whatever handles it (see src/base/fail.rs).
    sigset_t most, was; sigfillset(&most); sigdelset(&most, SIGBUS); sigdelset(&most, SIGSEGV); sigdelset(&most, SIGILL); sigdelset(&most, SIGFPE);
    pthread_sigmask(SIG_SETMASK, &most, &was);
    pthread_attr_t a; pthread_attr_init(&a); pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED); pthread_attr_setstacksize(&a, 512 << 10);
    pthread_t t; if (!pthread_create(&t, &a, worker, NULL)) threads++;
    pthread_attr_destroy(&a); pthread_sigmask(SIG_SETMASK, &was, NULL);
  }
  pthread_cond_signal(&more);
  pthread_mutex_unlock(&lock);
}

// ---- JavaScript ----

static napi_value fail(napi_env env, const char *why) { napi_throw_error(env, NULL, why); return NULL; }
static napi_value bytes(napi_env env, kalkidb_reply *r) { napi_value v = NULL; napi_create_buffer_copy(env, r->length, r->data, NULL, &v); return v; }
static void free_handle(napi_env env, void *h, void *_) { leave(h); }

// A job is over: settles its promise. The thread of the program does this.
static void settle(napi_env env, napi_value _f, void *_c, void *data) {
  Job *j = data;
  if (!env) { done(j); return; }
  Env *e; napi_get_instance_data(env, (void **)&e);
  if (--e->running == 0) napi_unref_threadsafe_function(env, e->back);
  napi_value v = NULL;
  if (j->result != KALKIDB_OK) {
    napi_value text = NULL; napi_create_string_utf8(env, j->kind == OPEN ? j->error : "the database is closed", NAPI_AUTO_LENGTH, &text);
    napi_create_error(env, NULL, text, &v); napi_reject_deferred(env, j->promise, v);
  } else {
    if (j->kind == OPEN) { atomic_fetch_add(&j->h->users, 1); napi_create_external(env, j->h, free_handle, NULL, &v); }
    else if (j->reply.length) v = bytes(env, &j->reply);
    else napi_get_undefined(env, &v);
    napi_resolve_deferred(env, j->promise, v);
  }
  done(j);
}
static Job *job(int kind, Handle *h, size_t room) {
  Job *j = calloc(1, sizeof *j + room + 1);
  if (j) { j->kind = kind; j->h = h; atomic_fetch_add(&h->users, 1); }
  return j;
}
static napi_value start(napi_env env, Job *j) {
  if (!j) return fail(env, "out of memory");
  Env *e = NULL; napi_get_instance_data(env, (void **)&e);
  napi_value promise = NULL;
  if (!e || napi_create_promise(env, &j->promise, &promise) != napi_ok) { done(j); return NULL; } // a thread that is being ended gets nothing any more
  if (e->running++ == 0) napi_ref_threadsafe_function(env, e->back); // the program must not end before the answer
  atomic_fetch_add(&e->users, 1); j->env = e;
  give(j);
  return promise;
}
// open(directory, flags): a promise of a handle
static napi_value js_open(napi_env env, napi_callback_info info) {
  size_t n = 2, length; napi_value a[2]; napi_get_cb_info(env, info, &n, a, NULL, NULL);
  int flags = 0; if (napi_get_value_string_utf8(env, a[0], NULL, 0, &length) != napi_ok || napi_get_value_int32(env, a[1], &flags) != napi_ok) return fail(env, "a directory and flags are needed");
  Handle *h = calloc(1, sizeof *h); if (!h) return fail(env, "out of memory");
  Job *j = job(OPEN, h, length); if (!j) { free(h); return fail(env, "out of memory"); }
  napi_get_value_string_utf8(env, a[0], (char *)j->data, length + 1, &length); j->flags = flags;
  return start(env, j);
}
static Handle *handle(napi_env env, napi_value v) { void *h = NULL; napi_valuetype t; return napi_typeof(env, v, &t) == napi_ok && t == napi_external && napi_get_value_external(env, v, &h) == napi_ok ? h : NULL; }
// call(handle, command, list, items): the reply, or a promise of it
static napi_value js_call(napi_env env, napi_callback_info info) {
  size_t n = 4, length, size = 0, named = 0; napi_value a[4]; napi_get_cb_info(env, info, &n, a, NULL, NULL);
  Handle *h = handle(env, a[0]); void *command, *items = NULL; char list[64]; napi_valuetype t = napi_undefined;
  if (!h || napi_get_buffer_info(env, a[1], &command, &length) != napi_ok) return fail(env, "a database and a command are needed");
  napi_typeof(env, a[2], &t);
  if (t == napi_string && (napi_get_value_string_utf8(env, a[2], list, sizeof list, &named) != napi_ok || napi_get_buffer_info(env, a[3], &items, &size) != napi_ok)) return fail(env, "a list needs its documents");
  Env *e; napi_get_instance_data(env, (void **)&e);
  int r = length + size > LARGE ? KALKIDB_LATER : kalkidb_call(h->db, command, length, named ? list : NULL, items, size, KALKIDB_QUICK, &e->reply);
  if (r == KALKIDB_OK) return bytes(env, &e->reply);
  if (r == KALKIDB_ERROR) return fail(env, "the library failed; this is a bug in KalkiDB");
  if (r == KALKIDB_UNFLUSHED) {
    Job *j = job(FLUSH, h, 0);
    if (j) { j->reply = e->reply; e->reply = (kalkidb_reply){0}; }
    return start(env, j);
  }
  Job *j = job(CALL, h, length + size);
  if (j) { memcpy(j->data, command, length); if (size) memcpy(j->data + length, items, size); j->length = length; j->size = size; j->has_list = named > 0; memcpy(j->list, list, named ? named + 1 : 0); }
  return start(env, j);
}
static napi_value simple(napi_env env, napi_callback_info info, int kind) {
  size_t n = 1; napi_value a[1]; napi_get_cb_info(env, info, &n, a, NULL, NULL);
  Handle *h = handle(env, a[0]);
  return h ? start(env, job(kind, h, 0)) : fail(env, "a database is needed");
}
static napi_value js_flush(napi_env env, napi_callback_info info) { return simple(env, info, FLUSH); }
static napi_value js_close(napi_env env, napi_callback_info info) { return simple(env, info, CLOSE); }

static void ends(void *data) { Env *e = data; pthread_mutex_lock(&e->lock); e->ended = 1; pthread_mutex_unlock(&e->lock); }
static void gone(napi_env env, void *data, void *_) { ends(data); drop(data); }

NAPI_MODULE_INIT() {
  Env *e = calloc(1, sizeof *e); if (!e) return fail(env, "out of memory");
  napi_value name; napi_create_string_utf8(env, "kalkidb", NAPI_AUTO_LENGTH, &name);
  if (napi_create_threadsafe_function(env, NULL, NULL, name, 0, 1, NULL, NULL, NULL, settle, &e->back) != napi_ok) { free(e); return fail(env, "cannot reach this thread from others"); }
  napi_unref_threadsafe_function(env, e->back);
  pthread_mutex_init(&e->lock, NULL); atomic_init(&e->users, 1);
  napi_set_instance_data(env, e, gone, NULL);
  napi_add_env_cleanup_hook(env, ends, e); // the newest hook runs first, so before Node.js frees `back`
  napi_property_descriptor all[] = {{"open", 0, js_open, 0, 0, 0, napi_enumerable, 0}, {"call", 0, js_call, 0, 0, 0, napi_enumerable, 0}, {"flush", 0, js_flush, 0, 0, 0, napi_enumerable, 0}, {"close", 0, js_close, 0, 0, 0, napi_enumerable, 0}};
  napi_define_properties(env, exports, 4, all);
  return exports;
}
