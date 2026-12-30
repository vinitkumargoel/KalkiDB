/* The receipt service, with MongoDB's C driver as Linux distributions bring it. usage: food feature|types-write|types-read|storm|bench <uri> ... */
#define _GNU_SOURCE
#include <mongoc/mongoc.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#define LANG "c"
#define U(...) BCON_NEW(__VA_ARGS__)

static mongoc_client_pool_t *pool;
static void die(const char *w, const bson_error_t *e) { fprintf(stderr, "%s: %u %s\n", w, e->code, e->message); exit(1); }
static bson_decimal128_t dec(const char *s) { bson_decimal128_t d; if (!bson_decimal128_from_string(s, &d)) abort(); return d; }
static bson_decimal128_t money(long c) { char b[40]; snprintf(b, 40, "%s%ld.%02ld", c < 0 ? "-" : "", labs(c) / 100, labs(c) % 100); return dec(b); }
static void add_money(bson_t *b, const char *k, long c) { bson_decimal128_t d = money(c); BSON_APPEND_DECIMAL128(b, k, &d); }

static void show_doc(const char *name, bool ok, const bson_t *r, const bson_error_t *e, const bson_t *reply) {
    if (!ok) {
        printf("%s: error %u%s%s\n", name, e->code, reply && mongoc_error_has_label(reply, "TransientTransactionError") ? " TransientTransactionError" : "", reply && mongoc_error_has_label(reply, "RetryableWriteError") ? " RetryableWriteError" : "");
        return;
    }
    char *s = bson_as_canonical_extended_json(r, NULL);
    printf("%s: %s\n", name, s);
    bson_free(s);
}
static void show_cursor(const char *name, mongoc_cursor_t *c) {
    const bson_t *d, *rep = NULL; bson_error_t e;
    printf("%s:", name);
    while (mongoc_cursor_next(c, &d)) { char *s = bson_as_canonical_extended_json(d, NULL); printf(" %s", s); bson_free(s); }
    if (mongoc_cursor_error_document(c, &e, &rep)) printf(" error %u", e.code);
    puts("");
    mongoc_cursor_destroy(c);
}

static void values(bson_t *b) {
    bson_decimal128_t d; bson_oid_t o; bson_oid_init_from_string(&o, "65a1b2c3d4e5f60718293a4b");
    BSON_APPEND_INT32(b, "i32", 42); BSON_APPEND_INT64(b, "i64", 9007199254740993LL); BSON_APPEND_DOUBLE(b, "dbl", 0.1); BSON_APPEND_DOUBLE(b, "whole", 42.0); BSON_APPEND_DOUBLE(b, "negzero", -0.0); BSON_APPEND_DOUBLE(b, "nan", NAN); BSON_APPEND_DOUBLE(b, "inf", INFINITY);
    d = dec("12.50"); BSON_APPEND_DECIMAL128(b, "dec", &d); d = dec("9.999999999999999999999999999999999E+6144"); BSON_APPEND_DECIMAL128(b, "decbig", &d); d = dec("NaN"); BSON_APPEND_DECIMAL128(b, "decnan", &d);
    BSON_APPEND_DATE_TIME(b, "date", 1709210096789LL); BSON_APPEND_DATE_TIME(b, "olddate", -62135596800000LL); BSON_APPEND_OID(b, "oid", &o);
    BSON_APPEND_BINARY(b, "uuid", BSON_SUBTYPE_UUID, (const uint8_t *) "\x00\x11\x22\x33\x44\x55\x66\x77\x88\x99\xaa\xbb\xcc\xdd\xee\xff", 16); BSON_APPEND_BINARY(b, "olduuid", BSON_SUBTYPE_UUID_DEPRECATED, (const uint8_t *) "\x77\x66\x55\x44\x33\x22\x11\x00\xff\xee\xdd\xcc\xbb\xaa\x99\x88", 16); BSON_APPEND_BINARY(b, "bin", BSON_SUBTYPE_BINARY, (const uint8_t *) "\0\1\2\xff", 4);
    static const char str[] = "Crème brûlée 🍮\0x"; bson_append_utf8(b, "str", -1, str, sizeof str - 1);
    BSON_APPEND_REGEX(b, "re", "^spicy", "i"); BSON_APPEND_TIMESTAMP(b, "ts", 1700000000, 7); BSON_APPEND_NULL(b, "nil"); BSON_APPEND_BOOL(b, "yes", true);
    BCON_APPEND(b, "arr", "[", BCON_INT32(1), "[", BCON_INT32(2), "x", "]", "{", "a", BCON_NULL, "}", "]", "obj", "{", "b", BCON_INT32(1), "a", "{", "z", BCON_INT32(2), "}", "}");
    BSON_APPEND_MINKEY(b, "min"); BSON_APPEND_MAXKEY(b, "max"); BSON_APPEND_CODE(b, "js", "function() {}");
}

/* ---- the rush hour ---- */
typedef struct { char k[40]; int cust, rest, n, items[2][2]; long total; bool sold; mongoc_collection_t *restaurants, *stock, *orders, *accounts; } job_t;
static long price(int i) { return (i % 17 + 1) * 125; }
static bool update(mongoc_collection_t *c, const bson_t *q, const bson_t *u, const mongoc_client_session_t *s, bson_t *reply, bson_error_t *e) {
    bson_t o = BSON_INITIALIZER; if (s) mongoc_client_session_append(s, &o, e);
    bool ok = mongoc_collection_update_one(c, q, u, &o, reply, e); bson_destroy(&o); return ok;
}
static bool add(mongoc_collection_t *c, const char *id, long m, const mongoc_client_session_t *s, bson_error_t *e, bson_t *rep) {
    bson_t *q = U("_id", id), u = BSON_INITIALIZER, i; BSON_APPEND_DOCUMENT_BEGIN(&u, "$inc", &i); add_money(&i, "balance", m); bson_append_document_end(&u, &i);
    bool ok = update(c, q, &u, s, rep, e); bson_destroy(q); bson_destroy(&u); return ok;
}
static bool place(mongoc_client_session_t *s, void *ctx, bson_t **out, bson_error_t *e) {
    job_t *j = ctx; bson_iter_t it, v; int no = 0; bool ok; *out = NULL; j->sold = false;
    bson_t *q = U("_id", BCON_INT32(j->rest)), *u = U("$inc", "{", "seq", BCON_INT32(1), "}"), rep, x = BSON_INITIALIZER;
    mongoc_find_and_modify_opts_t *o = mongoc_find_and_modify_opts_new(); mongoc_find_and_modify_opts_set_update(o, u); mongoc_find_and_modify_opts_set_flags(o, MONGOC_FIND_AND_MODIFY_RETURN_NEW);
    mongoc_client_session_append(s, &x, e); mongoc_find_and_modify_opts_append(o, &x);
    ok = mongoc_collection_find_and_modify_with_opts(j->restaurants, q, o, &rep, e);
    if (ok && bson_iter_init(&it, &rep) && bson_iter_find_descendant(&it, "value.seq", &v)) no = bson_iter_as_int64(&v);
    mongoc_find_and_modify_opts_destroy(o); bson_destroy(q); bson_destroy(u); bson_destroy(&x);
    if (!ok) { *out = bson_copy(&rep); bson_destroy(&rep); return false; }
    bson_destroy(&rep);
    bson_t d = BSON_INITIALIZER, ls, l;
    BCON_APPEND(&d, "_id", j->k, "restaurant", BCON_INT32(j->rest), "number", BCON_INT32(no), "customer", BCON_INT32(j->cust), "status", "placed", "lang", LANG, "placedAt", BCON_DATE_TIME(time(NULL) * 1000LL));
    BSON_APPEND_ARRAY_BEGIN(&d, "lines", &ls);
    for (int i = 0; i < j->n; i++) { BSON_APPEND_DOCUMENT_BEGIN(&ls, i ? "1" : "0", &l); BSON_APPEND_INT32(&l, "item", j->items[i][0]); BSON_APPEND_INT32(&l, "qty", j->items[i][1]); add_money(&l, "price", price(j->items[i][0])); bson_append_document_end(&ls, &l); }
    bson_append_array_end(&d, &ls); add_money(&d, "total", j->total); BCON_APPEND(&d, "history", "[", "]");
    for (int i = 0; ok && i < j->n; i++) {
        q = U("_id", BCON_INT32(j->items[i][0]), "qty", "{", "$gte", BCON_INT32(j->items[i][1]), "}"); u = U("$inc", "{", "qty", BCON_INT32(-j->items[i][1]), "}");
        ok = update(j->stock, q, u, s, &rep, e); bson_destroy(q); bson_destroy(u);
        if (!ok) *out = bson_copy(&rep);
        else if (bson_iter_init_find(&it, &rep, "matchedCount") && bson_iter_as_int64(&it) == 0) { j->sold = true; bson_destroy(&rep); bson_destroy(&d); return mongoc_client_session_abort_transaction(s, e); }
        bson_destroy(&rep);
    }
    if (ok) { bson_t so = BSON_INITIALIZER; mongoc_client_session_append(s, &so, e); ok = mongoc_collection_insert_one(j->orders, &d, &so, &rep, e); if (!ok) *out = bson_copy(&rep); bson_destroy(&rep); bson_destroy(&so); }
    char id[20];
    if (ok) { sprintf(id, "c%d", j->cust); ok = add(j->accounts, id, -j->total, s, e, &rep); if (!ok) *out = bson_copy(&rep); bson_destroy(&rep); }
    if (ok) { sprintf(id, "r%d", j->rest); ok = add(j->accounts, id, j->total, s, e, &rep); if (!ok) *out = bson_copy(&rep); bson_destroy(&rep); }
    bson_destroy(&d); return ok;
}
static FILE *out; static double until;
static double now(void) { return bson_get_monotonic_time() / 1e6; }
static void *storm(void *arg) {
    int w = (int) (intptr_t) arg; mongoc_client_t *cl = mongoc_client_pool_pop(pool); bson_error_t e; job_t j;
    j.restaurants = mongoc_client_get_collection(cl, "food", "restaurants"); j.stock = mongoc_client_get_collection(cl, "food", "stock"); j.orders = mongoc_client_get_collection(cl, "food", "orders"); j.accounts = mongoc_client_get_collection(cl, "food", "accounts");
    mongoc_collection_t *pings = mongoc_client_get_collection(cl, "food", "pings");
    for (int n = 1; now() < until; n++) {
        sprintf(j.k, LANG "-%d-%d", w, n); j.cust = (w * 31 + n) % 200; j.rest = (w * 7 + n) % 20; j.n = 1; j.items[0][0] = j.rest * 10 + n % 10; j.items[0][1] = 1 + n % 3;
        int other = j.rest * 10 + (n * 3 + 1) % 10; if (other != j.items[0][0]) { j.items[1][0] = other; j.items[1][1] = 1; j.n = 2; }
        j.total = 0; for (int i = 0; i < j.n; i++) j.total += price(j.items[i][0]) * j.items[i][1];
        memset(&e, 0, sizeof e);
        mongoc_client_session_t *s = mongoc_client_start_session(cl, NULL, &e); bool ok = s != NULL; bson_t rep;
        if (ok) { ok = mongoc_client_session_with_transaction(s, place, NULL, &j, &rep, &e); bson_destroy(&rep); mongoc_client_session_destroy(s); }
        if (ok) {
            fprintf(out, "%s %s\n", j.sold ? "sold" : "ok", j.k);
            if (!j.sold) { bson_t *q = U("_id", j.k), *u = U("$set", "{", "status", "cooking", "}", "$push", "{", "history", "{", "s", "cooking", "by", LANG, "}", "}"); ok = update(j.orders, q, u, NULL, NULL, &e); bson_destroy(q); bson_destroy(u); if (ok) fprintf(out, "cook %s\n", j.k); }
        }
        if (ok) {
            bson_t *q = U("status", "cooking"), *u = U("$set", "{", "status", "delivered", "courier", j.k, "}"), *so = U("placedAt", BCON_INT32(1)), *f = U("_id", BCON_INT32(1)); bson_iter_t it, v;
            mongoc_find_and_modify_opts_t *o = mongoc_find_and_modify_opts_new(); mongoc_find_and_modify_opts_set_update(o, u); mongoc_find_and_modify_opts_set_sort(o, so); mongoc_find_and_modify_opts_set_fields(o, f);
            ok = mongoc_collection_find_and_modify_with_opts(j.orders, q, o, &rep, &e);
            if (ok && bson_iter_init(&it, &rep) && bson_iter_find_descendant(&it, "value._id", &v)) fprintf(out, "dlv %s %s\n", bson_iter_utf8(&v, NULL), j.k);
            bson_destroy(&rep); mongoc_find_and_modify_opts_destroy(o); bson_destroy(q); bson_destroy(u); bson_destroy(so); bson_destroy(f);
        }
        if (ok && n % 5 == 0) {
            bson_t *o = U("ordered", BCON_BOOL(false)); mongoc_bulk_operation_t *b = mongoc_collection_create_bulk_operation_with_opts(pings, o);
            for (int i = 0; i < 5; i++) { char id[60]; sprintf(id, "%s-%d", j.k, i); bson_t *d = U("_id", id, "of", j.k); mongoc_bulk_operation_insert(b, d); bson_destroy(d); }
            ok = mongoc_bulk_operation_execute(b, &rep, &e) != 0; bson_destroy(&rep); mongoc_bulk_operation_destroy(b); bson_destroy(o); if (ok) fprintf(out, "ping %s\n", j.k);
        }
        if (!ok) { for (char *p = e.message; *p; p++) if (*p == '\n') *p = ' '; fprintf(out, "err %s %u %.150s\n", j.k, e.code, e.message); usleep(100000); }
    }
    mongoc_collection_destroy(j.restaurants); mongoc_collection_destroy(j.stock); mongoc_collection_destroy(j.orders); mongoc_collection_destroy(j.accounts); mongoc_collection_destroy(pings);
    mongoc_client_pool_push(pool, cl); return NULL;
}

/* ---- the benchmark ---- */
typedef struct { mongoc_client_t *cl; mongoc_collection_t *orders, *counters, *accounts, *imports; } db_t;
static const char *run;
static bson_t *order(const char *k, int i) {
    char note[101]; memset(note, 'n', 100); note[100] = 0; bson_decimal128_t a = money(1000 + i % 5000), b = money(995), c = money(450);
    return U("_id", k, "restaurant", BCON_INT32(i % 200), "customer", BCON_INT32(i % 5000), "status", "placed", "placedAt", BCON_DATE_TIME(1767225600000LL + i * 1000LL), "total", BCON_DECIMAL128(&a), "lines", "[", "{", "item", BCON_INT32(i % 977), "qty", BCON_INT32(1 + i % 3), "price", BCON_DECIMAL128(&b), "}", "{", "item", BCON_INT32(i % 499), "qty", BCON_INT32(1), "price", BCON_DECIMAL128(&c), "}", "]", "note", note, "history", "[", "]");
}
static void must(bool ok, bson_error_t *e) { if (!ok) die("bench", e); }
static int drain(mongoc_cursor_t *c) { const bson_t *d; int n = 0; bson_error_t e; while (mongoc_cursor_next(c, &d)) n++; if (mongoc_cursor_error(c, &e)) die("cursor", &e); mongoc_cursor_destroy(c); return n; }
typedef struct { db_t *d; int i; const char *t; } tx_t;
static bool tx(mongoc_client_session_t *s, void *ctx, bson_t **r, bson_error_t *e) {
    tx_t *x = ctx; int i = x->i; char k[80]; bson_t rep, o = BSON_INITIALIZER; *r = NULL; bool ok;
    bson_t *q = U("_id", BCON_INT32(i * 3 % 1000)), *u = U("$inc", "{", "n", BCON_INT32(1), "}"); ok = update(x->d->counters, q, u, s, &rep, e); bson_destroy(q); bson_destroy(u);
    if (!ok) { *r = bson_copy(&rep); bson_destroy(&rep); return false; } bson_destroy(&rep);
    sprintf(k, "t-" LANG "-%s-%s-%d", run, x->t, i); bson_t *d = order(k, i); mongoc_client_session_append(s, &o, e); ok = mongoc_collection_insert_one(x->d->orders, d, &o, &rep, e); bson_destroy(d); bson_destroy(&o);
    if (!ok) { *r = bson_copy(&rep); bson_destroy(&rep); return false; } bson_destroy(&rep);
    sprintf(k, "c%d", i % 5000); ok = add(x->d->accounts, k, 100, s, e, &rep); if (!ok) { *r = bson_copy(&rep); bson_destroy(&rep); return false; } bson_destroy(&rep);
    sprintf(k, "r%d", i % 1000); ok = add(x->d->accounts, k, 100, s, e, &rep); if (!ok) *r = bson_copy(&rep); bson_destroy(&rep); return ok;
}
static void op(int o, db_t *d, int i, const char *t) {
    char k[80]; bson_error_t e; bson_t *q, *u, *x, rep; static const char *st[] = {"placed", "cooking", "sent", "done"};
    switch (o) {
    case 0: sprintf(k, "b-" LANG "-%s-%s-%d", run, t, i); x = order(k, i); must(mongoc_collection_insert_one(d->orders, x, NULL, NULL, &e), &e); bson_destroy(x); break;
    case 1: sprintf(k, "o%lld", i * 7919LL % 200000); q = U("_id", k); x = U("limit", BCON_INT64(1), "singleBatch", BCON_BOOL(true)); if (drain(mongoc_collection_find_with_opts(d->orders, q, x, NULL)) != 1) abort(); bson_destroy(q); bson_destroy(x); break;
    case 2: q = U("customer", BCON_INT32(i * 31 % 5000)); x = U("sort", "{", "placedAt", BCON_INT32(-1), "}", "limit", BCON_INT64(20)); drain(mongoc_collection_find_with_opts(d->orders, q, x, NULL)); bson_destroy(q); bson_destroy(x); break;
    case 3: sprintf(k, "o%lld", i * 104729LL % 200000); q = U("_id", k); u = U("$set", "{", "status", st[i % 4], "}", "$push", "{", "history", "{", "s", BCON_INT32(i % 4), "at", BCON_DATE_TIME(1767225600000LL), "}", "}"); must(update(d->orders, q, u, NULL, NULL, &e), &e); bson_destroy(q); bson_destroy(u); break;
    case 4: { q = U("_id", BCON_INT32(i % 1000)); u = U("$inc", "{", "n", BCON_INT32(1), "}"); must(mongoc_collection_find_and_modify(d->counters, q, NULL, u, NULL, false, false, true, &rep, &e), &e); bson_destroy(&rep); bson_destroy(q); bson_destroy(u); break; }
    case 5: { mongoc_client_session_t *s = mongoc_client_start_session(d->cl, NULL, &e); tx_t c = {d, i, t}; must(mongoc_client_session_with_transaction(s, tx, NULL, &c, &rep, &e), &e); bson_destroy(&rep); mongoc_client_session_destroy(s); break; }
    case 6: { bson_t *ds[500]; for (int j = 0; j < 500; j++) { sprintf(k, "i-" LANG "-%s-%s-%d-%d", run, t, i, j); ds[j] = order(k, j); } x = U("ordered", BCON_BOOL(false)); must(mongoc_collection_insert_many(d->imports, (const bson_t **) ds, 500, x, NULL, &e), &e); bson_destroy(x); for (int j = 0; j < 500; j++) bson_destroy(ds[j]); break; }
    default: q = U("pipeline", "[", "{", "$match", "{", "restaurant", BCON_INT32(i % 200), "}", "}", "{", "$group", "{", "_id", "$status", "n", "{", "$sum", BCON_INT32(1), "}", "total", "{", "$sum", "$total", "}", "}", "}", "{", "$sort", "{", "_id", BCON_INT32(1), "}", "}", "]"); drain(mongoc_collection_aggregate(d->orders, 0, q, NULL, NULL)); bson_destroy(q);
    }
}
static atomic_int next_i; static int total_n, cur_op; static const char *cur_tag; static double *lat;
static void *worker(void *a) {
    db_t d; (void) a; d.cl = mongoc_client_pool_pop(pool); d.orders = mongoc_client_get_collection(d.cl, "bench", "orders"); d.counters = mongoc_client_get_collection(d.cl, "bench", "counters"); d.accounts = mongoc_client_get_collection(d.cl, "bench", "accounts"); d.imports = mongoc_client_get_collection(d.cl, "bench", "imports");
    for (int i; (i = atomic_fetch_add(&next_i, 1)) < total_n;) { double t = now(); op(cur_op, &d, i, cur_tag); lat[i] = (now() - t) * 1000; }
    mongoc_collection_destroy(d.orders); mongoc_collection_destroy(d.counters); mongoc_collection_destroy(d.accounts); mongoc_collection_destroy(d.imports); mongoc_client_pool_push(pool, d.cl); return NULL;
}
static double par(int workers, int n, int o, const char *tag) { pthread_t t[256]; total_n = n; cur_op = o; cur_tag = tag; atomic_store(&next_i, 0); double t0 = now(); for (int w = 0; w < workers; w++) pthread_create(&t[w], NULL, worker, NULL); for (int w = 0; w < workers; w++) pthread_join(t[w], NULL); return now() - t0; }
static int by(const void *a, const void *b) { double x = *(double *) a, y = *(double *) b; return (x > y) - (x < y); }

/* ---- receipts ---- */
static void feature(mongoc_client_t *cl, const char *uri) {
    mongoc_database_t *db = mongoc_client_get_database(cl, "food_c"); bson_error_t e = {0}; bson_t rep, *q, *u, *o; mongoc_database_drop(db, NULL);
    mongoc_collection_t *c = mongoc_client_get_collection(cl, "food_c", "receipts"); mongoc_bulk_operation_t *b = mongoc_collection_create_bulk_operation_with_opts(c, NULL);
    for (int i = 0; i < 300; i++) { bson_t *d = U("_id", BCON_INT32(i), "shop", BCON_INT32(i % 7), "sum", BCON_DOUBLE(i * 1.1), "text", i % 2 ? "paid by card" : "paid in cash", "at", BCON_DATE_TIME(1767225600000LL + i * 3600000LL)); mongoc_bulk_operation_insert(b, d); bson_destroy(d); }
    show_doc("bulk insert", mongoc_bulk_operation_execute(b, &rep, &e) != 0, &rep, &e, &rep); bson_destroy(&rep); mongoc_bulk_operation_destroy(b);
    o = U("ordered", BCON_BOOL(false)); b = mongoc_collection_create_bulk_operation_with_opts(c, o);
    q = U("shop", BCON_INT32(3)); u = U("$mul", "{", "sum", BCON_INT32(2), "}"); mongoc_bulk_operation_update_many_with_opts(b, q, u, NULL, &e); mongoc_bulk_operation_insert(b, q); bson_t *dup = U("_id", BCON_INT32(5)); mongoc_bulk_operation_insert(b, dup); mongoc_bulk_operation_insert(b, dup); bson_t *up = U("upsert", BCON_BOOL(true)), *q2 = U("_id", "u"); mongoc_bulk_operation_replace_one_with_opts(b, q2, q2, up, &e); mongoc_bulk_operation_remove_many_with_opts(b, dup, NULL, &e);
    mongoc_bulk_operation_execute(b, &rep, &e); show_doc("mixed bulk", true, &rep, &e, &rep); bson_destroy(&rep); mongoc_bulk_operation_destroy(b); bson_destroy(q); bson_destroy(u); bson_destroy(dup); bson_destroy(up); bson_destroy(q2); bson_destroy(o);
    q = U("createIndexes", "receipts", "indexes", "[", "{", "key", "{", "shop", BCON_INT32(1), "at", BCON_INT32(-1), "}", "name", "sa", "}", "{", "key", "{", "text", "text", "}", "name", "t", "}", "]"); show_doc("indexes", mongoc_client_write_command_with_opts(cl, "food_c", q, NULL, &rep, &e), &rep, &e, &rep); bson_destroy(q);
    q = U("$text", "{", "$search", "card -cash", "}", "shop", BCON_INT32(2)); o = U("projection", "{", "s", "{", "$meta", "textScore", "}", "at", BCON_INT32(1), "}", "sort", "{", "at", BCON_INT32(-1), "}", "limit", BCON_INT64(3), "batchSize", BCON_INT64(2)); show_cursor("text", mongoc_collection_find_with_opts(c, q, o, NULL)); bson_destroy(q); bson_destroy(o);
    q = U("pipeline", "[", "{", "$group", "{", "_id", "{", "$dayOfWeek", "$at", "}", "sum", "{", "$sum", "$sum", "}", "p", "{", "$percentile", "{", "input", "$sum", "p", "[", BCON_DOUBLE(.5), "]", "method", "approximate", "}", "}", "}", "}", "{", "$sort", "{", "_id", BCON_INT32(1), "}", "}", "]"); show_cursor("aggregate", mongoc_collection_aggregate(c, 0, q, NULL, NULL)); bson_destroy(q);
    q = U("shop", BCON_INT32(1)); o = U("collation", "{", "locale", "fr", "backwards", BCON_BOOL(true), "}", "maxTimeMS", BCON_INT64(5000)); printf("count: %lld\n", (long long) mongoc_collection_count_documents(c, q, o, NULL, NULL, &e)); bson_destroy(q); bson_destroy(o);
    { mongoc_gridfs_bucket_t *g = mongoc_gridfs_bucket_new(db, NULL, NULL, &e); mongoc_stream_t *s = mongoc_gridfs_bucket_open_upload_stream(g, "r.pdf", NULL, NULL, &e); char z[7000] = {1}; size_t n = 0; for (int i = 0; i < 90; i++) mongoc_stream_write(s, z, 7000, 0); mongoc_stream_destroy(s); q = U("filename", "r.pdf"); o = U("projection", "{", "length", BCON_INT32(1), "chunkSize", BCON_INT32(1), "_id", BCON_INT32(0), "}"); show_cursor("GridFS", mongoc_gridfs_bucket_find(g, q, o)); (void) n; bson_destroy(q); bson_destroy(o); mongoc_gridfs_bucket_destroy(g); }
    { bson_t p = BSON_INITIALIZER; o = U("fullDocument", "updateLookup", "maxAwaitTimeMS", BCON_INT64(200)); mongoc_change_stream_t *s = mongoc_collection_watch(c, &p, o); const bson_t *d; mongoc_change_stream_next(s, &d); q = U("_id", BCON_INT32(9)); u = U("$rename", "{", "text", "words", "}", "$currentDate", "{", "x.y", BCON_BOOL(false), "}"); u = u; bson_t *u2 = U("$set", "{", "x.y", BCON_INT32(1), "}", "$rename", "{", "text", "words", "}"); update(c, q, u2, NULL, NULL, &e); for (int i = 0, k = 0; k < 1 && i < 20; i++) if (mongoc_change_stream_next(s, &d)) { bson_t x = BSON_INITIALIZER; bson_copy_to_excluding_noinit(d, &x, "_id", "clusterTime", "wallTime", "collectionUUID", NULL); show_doc("change stream", true, &x, NULL, NULL); k++; } mongoc_change_stream_destroy(s); bson_destroy(q); bson_destroy(u); bson_destroy(u2); bson_destroy(o); }
    static const char *z[] = {"zlib", "snappy", "zstd"};
    for (int i = 0; i < 3; i++) { char s[500]; snprintf(s, 500, "%s&compressors=%s", uri, z[i]); mongoc_client_t *k = mongoc_client_new(s); mongoc_collection_t *x = mongoc_client_get_collection(k, "food_c", "receipts"); bson_t all = BSON_INITIALIZER; printf("compression %s: %lld\n", z[i], (long long) mongoc_collection_count_documents(x, &all, NULL, NULL, NULL, &e)); mongoc_collection_destroy(x); mongoc_client_destroy(k); }
    { /* two transactions that clash */ mongoc_client_session_t *a = mongoc_client_start_session(cl, NULL, &e), *s2 = mongoc_client_start_session(cl, NULL, &e); q = U("_id", BCON_INT32(20)); u = U("$inc", "{", "sum", BCON_INT32(1), "}"); mongoc_client_session_start_transaction(a, NULL, &e); mongoc_client_session_start_transaction(s2, NULL, &e); bool x = update(c, q, u, a, &rep, &e); show_doc("first", x, &rep, &e, &rep); x = update(c, q, u, s2, &rep, &e); show_doc("second", x, &rep, &e, &rep); x = mongoc_client_session_commit_transaction(a, &rep, &e); printf("commit: %d\n", x); x = mongoc_client_session_commit_transaction(s2, &rep, &e); show_doc("commit of the second", x, &rep, &e, &rep); mongoc_client_session_destroy(a); mongoc_client_session_destroy(s2); }
    { char **n = mongoc_database_get_collection_names_with_opts(db, U("nameOnly", BCON_BOOL(true)), &e); int k = 0; while (n[k]) k++; printf("collections: %d\n", k); bson_strfreev(n); }
}

int main(int argc, char **a) {
    mongoc_init(); bson_error_t e; (void) argc; setvbuf(stdout, NULL, _IOLBF, 0); mongoc_uri_t *uri = mongoc_uri_new_with_error(a[2], &e); if (!uri) die("uri", &e);
    pool = mongoc_client_pool_new(uri); mongoc_client_pool_set_error_api(pool, 2); run = getenv("RUN") ? getenv("RUN") : "0";
    mongoc_client_t *cl = mongoc_client_pool_pop(pool); mongoc_collection_t *types = mongoc_client_get_collection(cl, "food", "types");
    if (!strcmp(a[1], "feature")) feature(cl, a[2]);
    if (!strcmp(a[1], "types-write")) { bson_t *q = U("_id", LANG), d = BSON_INITIALIZER; mongoc_collection_delete_one(types, q, NULL, NULL, &e); BSON_APPEND_UTF8(&d, "_id", LANG); values(&d); if (!mongoc_collection_insert_one(types, &d, NULL, NULL, &e)) die("insert", &e); }
    if (!strcmp(a[1], "types-read")) {
        bson_t v = BSON_INITIALIZER; bson_iter_t it; values(&v); bson_iter_init(&it, &v); bson_t *o = U("sort", "{", "_id", BCON_INT32(1), "}", "projection", "{", "_id", BCON_INT32(1), "}");
        while (bson_iter_next(&it)) { char n[60]; sprintf(n, "find %s", bson_iter_key(&it)); bson_t q = BSON_INITIALIZER, x; BSON_APPEND_DOCUMENT_BEGIN(&q, bson_iter_key(&it), &x); BSON_APPEND_VALUE(&x, "$eq", bson_iter_value(&it)); bson_append_document_end(&q, &x); show_cursor(n, mongoc_collection_find_with_opts(types, &q, o, NULL)); }
        bson_t *p = bson_new_from_json((const uint8_t *) "{\"pipeline\": [{\"$sort\": {\"_id\": 1}}, {\"$project\": {\"n\": {\"$add\": [\"$i32\", \"$i64\"]}, \"d\": {\"$add\": [\"$dec\", \"$dbl\"]}, \"t\": {\"$map\": {\"input\": {\"$objectToArray\": \"$$ROOT\"}, \"in\": {\"$type\": \"$$this.v\"}}}}}]}", -1, &e); show_cursor("sum", mongoc_collection_aggregate(types, 0, p, NULL, NULL));
    }
    if (!strcmp(a[1], "storm")) { pthread_t t[256]; int w = atoi(a[4]); until = now() + atof(a[3]); out = fopen(a[5], "a"); setvbuf(out, NULL, _IOLBF, 0); for (int i = 0; i < w; i++) pthread_create(&t[i], NULL, storm, (void *) (intptr_t) i); for (int i = 0; i < w; i++) pthread_join(t[i], NULL); }
    if (!strcmp(a[1], "bench")) {
        static const struct { const char *name; int n; } ops[] = {{"insert", 4000}, {"find by id", 8000}, {"recent orders", 4000}, {"update", 4000}, {"find and modify", 4000}, {"transaction", 1500}, {"bulk insert 500", 40}, {"report", 160}};
        int w = atoi(a[3]); lat = malloc(sizeof(double) * 1000000);
        for (int i = 0; i < 8; i++) { int n = BSON_MAX(w, (int) (ops[i].n * atof(a[4]))); par(w, BSON_MAX(w, n / 10), i, "w"); double s = par(w, n, i, "m"); qsort(lat, n, sizeof *lat, by); printf("{\"op\": \"%s\", \"n\": %d, \"secs\": %f, \"p50\": %f, \"p99\": %f}\n", ops[i].name, n, s, lat[n / 2], lat[BSON_MIN(n - 1, (int) (n * 99L / 100))]); }
    }
    return 0;
}
