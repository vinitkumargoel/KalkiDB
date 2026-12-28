#!/usr/bin/env python3
"""Pages asked for with skip and limit, $in on an index, and lists of changes to documents by _id: what an index is passed over by must be
exactly the documents that come before the page, and what is read ahead must change no answer. With a build with `tiny-segments`, one
document in 16 counts as not in memory. With the port of a second server, of an older version, both must also give the same in the same
order.

Usage: skips.py <port> [seconds] [seed] [<port of another server>]
"""
import random
import sys
import threading
import time

from pymongo import DeleteOne, MongoClient, UpdateOne
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True)
db = client[f"skips{seed}"]
other = MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True)[db.name] if len(sys.argv) > 4 else None
member = "setName" in client.admin.command("hello")
wrong = tried = 0


def check(ok, *what):
    global wrong, tried
    tried += 1
    if not ok:
        wrong += 1
        if wrong < 6: print("WRONG", *[str(w)[:500] for w in what], "index", key, more, "collation", rule, flush=True)


def value():
    if not mixed: return R.randrange(wide)
    return R.choice([lambda: R.randrange(wide), lambda: R.randrange(wide) / 2, lambda: R.choice(["a", "A", "b", None, True, float("nan")]), lambda: "long" * R.choice([1, 600])])()
def document(i):
    d = {"_id": i, "a": value(), "b": R.randrange(5), "n": 0, "pad": "x" * R.choice([10, 10, 3000])}
    if R.random() < holes: del d["a"]
    if R.random() < arrays: d["a"] = [value() for _ in range(R.randrange(4))]
    return d


def query():
    x = value() if mixed else R.randrange(wide)
    q = R.choice([lambda: {}, lambda: {}, lambda: {"a": x}, lambda: {"a": {"$gte": x}}, lambda: {"a": {"$lt": x}}, lambda: {"a": {"$in": [value() for _ in range(R.choice([2, 6, 100]))]}},
                  lambda: {"a": {"$ne": x}}, lambda: {"_id": {"$gt": R.randrange(n)}}, lambda: {"a": {"$exists": True}}, lambda: {"$or": [{"a": x}, {"b": 2}]}])()
    if R.random() < .3: q["b"] = R.choice([1, {"$gt": 1}, {"$in": [0, 3]}])
    return q


def ids(c, q, **o): return [d["_id"] for d in c.find(q, **o)]


def beside(c, stop):
    r = random.Random(R.random())
    while not stop.is_set():
        i = r.randrange(n, 2 * n)
        if r.random() < .5: c.update_one({"_id": i}, {"$set": {"a": wide + r.randrange(9)}}, upsert=True)
        else: c.delete_one({"_id": i})


end = time.time() + seconds
while time.time() < end:
    rule = R.choice([None] * 4 + [{"locale": "en", "strength": 1}])
    wide, mixed, holes, arrays = R.choice([3, 50, 100_000]), R.random() < .3, R.choice([0, 0, .1]), R.choice([0, 0, 0, .002, .2])
    key, more = R.choice([[("a", 1)], [("a", -1)], [("a", 1), ("b", 1)], [("a", 1), ("b", -1)], [("b", 1), ("a", 1)]]), R.choice([{}, {}, {}, {"sparse": True}, {"partialFilterExpression": {"b": {"$gt": 1}}}])
    n = R.choice([5, 300, 6000])
    docs = [document(i) for i in range(n)]
    R.shuffle(docs)
    every = [x for x in (db, other) if x is not None]
    for x in every:
        x.drop_collection("c")
        x.create_collection("c", **({"collation": rule} if rule else {})).insert_many(docs)
        x.c.create_index(key, name="i", **more)
    c = db.c
    for _ in range(12):
        q, by = query(), R.choice([None, key, [(k, -w) for k, w in key], key + [("_id", 1)], [("_id", 1)], [("_id", -1)]])
        o = {**({"sort": by} if by else {}), **({"hint": "i"} if R.random() < .5 else {}), **({"projection": {"_id": 1, key[0][0]: 1}} if R.random() < .2 else {})}
        try:
            all_ = ids(c, q, **o)
        except OperationFailure as e: # a sparse or partial index that can't be used
            if e.code != 2: raise
            continue
        skip, most = R.choice([1, 7, len(all_) // 2, max(len(all_) - 3, 0), len(all_), len(all_) + 5, 4096, 4097]), R.choice([0, 1, 10, 600])
        page, size = all_[skip:][:most or None], {"batch_size": R.choice([2, 101, 5000])}
        if not o.get("hint"): o["hint"] = c.find(q, **o).explain()["queryPlanner"]["winningPlan"].get("inputStage", {}).get("indexName") or [("$natural", 1)]
        try: all_ = ids(c, q, **o)
        except OperationFailure as e:
            if e.code != 2: raise
            continue
        page = all_[skip:][:most or None]
        got = ids(c, q, skip=skip, limit=most, **size, **o)
        # documents that are equal in the order asked for may come in another one when they have to be sorted
        check(got == page or len(got) == len(page) == len(set(got)) and set(got) <= set(all_) and by is not None and [d.get(by[0][0]) for d in map({d["_id"]: d for d in docs}.get, got)] == [d.get(by[0][0]) for d in map({d["_id"]: d for d in docs}.get, page)] or mixed and sorted(map(str, got)) == sorted(map(str, page)), "page", q, o, skip, most, got[:9], page[:9])
        check(c.count_documents(q, skip=skip, hint=o["hint"], **({"limit": most} if most else {})) == len(page), "count", q, skip, most)
        got = [d["_id"] for d in c.aggregate([{"$match": q}, *([{"$sort": dict(by)}] if by else []), {"$skip": skip}, {"$limit": most or 9999}], hint="i" if o["hint"] == "i" else {"$natural": 1} if o["hint"] != "_id_" else "_id_")]
        check(len(got) == len(set(got)) == len(all_[skip:][:most or 9999]), "pipeline", q, o, skip, most)
        if other is not None:
            a, b = [ids(x.c, q, skip=skip, limit=most, **o) for x in every]
            check(a == b, "the other server", q, o, skip, most, a[:9], b[:9])
        if q == {} and not arrays and not more and by in (key, [(k, -w) for k, w in key]) and not (mixed or holes) and skip and most and "projection" not in o:
            e = c.database.command({"explain": {"find": "c", "sort": dict(by), "skip": skip, "limit": most}, "verbosity": "executionStats"})["executionStats"]
            check(e["totalDocsExamined"] == len(page) and e["totalKeysExamined"] <= skip + most, "documents read", e["totalDocsExamined"], e["totalKeysExamined"], skip, most)
        if member and R.random() < .2:
            with client.start_session(snapshot=True) as s:
                a = ids(c, q, session=s, **o)
                c.update_many({"b": 3}, {"$inc": {"n": 1}})
                b = ids(c, q, session=s, skip=skip, limit=most, **o)
                check(sorted(b) == sorted(a[skip:][:most or None]) or by and len(b) == len(a[skip:][:most or None]), "snapshot", q, o, skip, most, a[:9], b[:9])
    # beside writers that change only what sorts behind all others, the first pages stay as they are
    if not (mixed or holes or arrays or more) and key[0] == ("a", 1):
        first = ids(c, {}, sort=key + [("_id", 1)])
        stop = threading.Event()
        t = threading.Thread(target=beside, args=(c, stop))
        t.start()
        for _ in range(10):
            skip = R.randrange(n)
            a, b = [[d["a"] for d in c.find({}, sort=key, skip=skip, limit=20)] for _ in range(2)]
            check(a[:max(n - skip, 0)] == b[:max(n - skip, 0)] and len(a) >= min(20, n - skip), "beside writers", skip, a, b)
        stop.set()
        t.join()
        c.delete_many({"_id": {"$gte": n}})
    # changes by _id, some of the same document, some of none, in every way to send them
    now = {d["_id"]: d["n"] for d in c.find()}
    for _ in range(3):
        ops, hits, gone = [], 0, 0
        for _ in range(R.choice([1, 2, 64, 65, 300])):
            i = R.randrange(n + 5)
            if R.random() < .1:
                ops.append(DeleteOne({"_id": i}))
                gone += now.pop(i, None) is not None
            else:
                ops.append(UpdateOne({"_id": i, **({"b": {"$gte": 0}} if R.random() < .1 else {})}, {"$inc": {"n": 1}}))
                if i in now:
                    now[i] += 1
                    hits += 1
        if R.random() < .5:
            r = c.bulk_write(ops, ordered=True)
            check((r.matched_count, r.modified_count, r.deleted_count) == (hits, hits, gone), "bulk", r)
        else:
            r = client.admin.command({"bulkWrite": 1, "ops": [{"delete": 0, "filter": x._filter} if isinstance(x, DeleteOne) else {"update": 0, "filter": x._filter, "updateMods": x._doc} for x in ops], "nsInfo": [{"ns": f"{db.name}.c"}]})
            check((r["nMatched"], r["nModified"], r["nDeleted"], r["nErrors"]) == (hits, hits, gone, 0), "bulkWrite", r)
        check({d["_id"]: d["n"] for d in c.find()} == now, "after changes")
for x in (db, other):
    if x is not None: x.client.drop_database(db.name)
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers")
sys.exit(wrong > 0)
