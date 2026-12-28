#!/usr/bin/env python3
"""Ranges on indexed arrays, where many keys lead to each document: it is read and compared for the first of them only, and what is found
must be what a scan finds, each document once. With $or, compound and sparse indexes, sorts, returnKey, collations, batches, snapshots
and transactions beside writers. With the port of a second server, of an older version, both must also give the same in the same order,
and this one may not read more.

Usage: arrayscan.py <port> [seconds] [seed] [<port of another server>]
"""
import random
import sys
import threading
import time

from bson import encode
from pymongo import MongoClient
from pymongo.errors import OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port, directConnection=True)
db = client[f"arrayscan{seed}"]
other = MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True)[db.name] if len(sys.argv) > 4 else None
member = "setName" in client.admin.command("hello")
NATURAL = [("$natural", 1)]
wrong = tried = 0


def check(ok, *what):
    global wrong
    if not ok:
        wrong += 1
        if wrong < 6: print("WRONG", *[str(w)[:600] for w in what], "index", key, more, "collation", rule, flush=True)


def item(): return R.choice([lambda: R.randrange(wide), lambda: R.randrange(wide), lambda: R.choice(["a", "B", "b", None, 1.5])])() if mixed else R.randrange(wide)
def document(i):
    n = R.choice([0, 1, 3, 40, 400] + [3000] * (R.random() < .05))
    d = {"_id": i, "n": i % 7, "m": R.randrange(5), "v": [item() for _ in range(n)]}
    if R.random() < .1: d["v"] = item()
    if R.random() < .05: del d["v"]
    if nested: d["v"] = [{"x": item(), "y": R.randrange(9)} for _ in range(n)]
    return d


def condition():
    x = R.randrange(wide)
    return R.choice([lambda: {"$gte": x}, lambda: {"$lt": x}, lambda: {"$gte": x, "$lt": x + wide // 3 + 1}, lambda: {"$in": [R.randrange(wide) for _ in range(R.choice([2, 60]))]}, lambda: {"$gt": "A"}, lambda: {"$exists": True}, lambda: {"$ne": x}, lambda: x,
                     lambda: {"$elemMatch": {"$gte": x, "$lt": x + wide // 3 + 1}}, lambda: {"$not": {"$gt": x}}])()


def query():
    path = "v.x" if nested else "v"
    q = {path: condition()}
    if nested and R.random() < .3: q = {"v": {"$elemMatch": {"x": condition(), "y": {"$lt": R.randrange(9)}}}}
    if R.random() < .5: q["n"] = R.choice([3, 9, {"$gt": 2}, {"$in": [1, 5]}])
    if R.random() < .2: q["m"] = R.randrange(6)
    if R.random() < .25: q = {**({"n": q.pop("n")} if "n" in q else {}), "$or": [q, {path: condition()}, *([{"_id": R.randrange(n)}] if R.random() < .3 else [])]}
    if R.random() < .1: q["$expr"] = {"$gt": ["$n", R.randrange(5)]}
    return q


def ids(c, q, **o): return [d["_id"] for d in c.find(q, {"_id": 1}, **o)]
def read(x, q, **o):
    e = x.command({"explain": {"find": "c", "filter": q, **o}, "verbosity": "executionStats"})["executionStats"]
    return e["totalDocsExamined"], e["totalKeysExamined"]


def beside(c, n, stop):
    """Changes documents from n / 2 on, and others that come and go."""
    r, at = random.Random(R.random()), n
    try:
        while not stop.is_set():
            if r.random() < .5: c.update_one({"_id": r.randrange(n // 2, n)}, {"$set": {"n": r.randrange(9)}} if r.random() < .5 else {"$push": {"v": {"x": r.randrange(wide), "y": 1} if nested else r.randrange(wide)}})
            elif r.random() < .5: c.insert_one({"_id": (at := at + 1), "n": 3, "v": [r.randrange(wide) for _ in range(30)]})
            else: c.delete_one({"_id": r.randrange(n, at + 1)})
    except OperationFailure: pass


end = time.time() + seconds
while time.time() < end:
    rule = R.choice([None, None, None, {"locale": "en", "strength": 1}])
    wide, mixed, nested = R.choice([10, 1000, 100_000]), R.random() < .3, R.random() < .25
    p = "v.x" if nested else "v"
    key, more = R.choice([[(p, 1)], [(p, 1)], [(p, -1)], [("m", 1), (p, 1)], [(p, 1), ("n", 1)], [(p, 1), ("m", -1), ("n", 1)]]), R.choice([{}, {}, {}, {"sparse": True}])
    n = R.choice([5, 60, 300])
    docs = [document(i) for i in range(n)]
    for x in (db, other) if other is not None else (db,):
        x.drop_collection("c")
        x.create_collection("c", **({"collation": rule} if rule else {})).insert_many(docs)
        name = x.c.create_index(key, **more)
    # small documents may be read for each of their keys
    few = sum(1 if len(encode(d)) >= 512 else 41 for d in docs)
    c = db.c
    for _ in range(15):
        q, by, most = query(), R.choice([None, None, key, [(k, -w) for k, w in key], [("n", 1), ("_id", 1)]]), R.choice([0, 0, 1, 4])
        full = set(want := ids(c, q, hint=NATURAL))
        hint = {"hint": name} if not more and "$or" not in q and R.random() < .6 else {}
        o = {**hint, **({"sort": by} if by else {}), **({"limit": most} if most else {})}
        got = ids(c, q, batch_size=R.choice([2, 7, 1000]), **o)
        check(len(got) == min(most or n, len(full)) == len(set(got)) and set(got) <= full, "find", q, o, len(got), len(full), list(full ^ set(got))[:5])
        check(c.count_documents(q, **hint) == len(full), "count", q, hint)
        if by:
            a, b = [[d["k"] for d in c.find(q, {"_id": 0, "k": {"$meta": "sortKey"}}, sort=by, limit=most, **h)] for h in (hint, {"hint": NATURAL})]
            f = lambda ks: [[str(v).lower() if isinstance(v, str) else v for v in k] for k in ks]
            check(f(a) == f(b), "order", q, o, a[:3], b[:3])
        tried += 3
        if "$or" not in q:
            k = read(db, q, hint=name) if not more else (0, 0)
            check(k[0] <= few, "documents read", q, k)
        if other is not None:
            a, b = [ids(x.c, q, **o) for x in (db, other)]
            check(a == b, "the other server", q, o, a[:9], b[:9])
            a, b = [list(x.c.find(q, return_key=True, **o)) for x in (db, other)]
            check(repr(a) == repr(b), "returnKey", q, o, a[:3], b[:3])
            a, b = [read(x, q, **{**o, **({"sort": dict(by)} if by else {})}) for x in (db, other)]
            check(a[0] <= b[0] and a[1] <= b[1] * 1.1 + 10, "reads more than the other server", q, o, a, b)
        if R.random() < .15:
            # documents that nobody touches have to be found once, whatever changes beside
            quiet = {i for i in full if i < n // 2}
            stop = threading.Event()
            t = threading.Thread(target=beside, args=(c, n, stop))
            t.start()
            try:
                for _ in range(3):
                    got = [i for i in ids(c, q, batch_size=3, **{**o, "limit": 0}) if i < n // 2]
                    check(len(got) == len(set(got)) and set(got) == quiet, "beside writers", q, o, len(got), len(quiet))
                if member:
                    for kind in "snapshot", "transaction":
                        with client.start_session(snapshot=kind == "snapshot") as s:
                            if kind == "transaction": s.start_transaction()
                            try:
                                if kind == "transaction": c.update_one({"_id": 0}, {"$set": {"n": 3}}, session=s)
                                a = ids(c, q, session=s, batch_size=3, **{**o, "limit": 0})
                                b = ids(c, q, session=s, hint=NATURAL)
                                check(len(a) == len(set(a)) and set(a) == set(b), kind, q, o, len(a), len(b))
                            except OperationFailure as e:
                                if e.code not in (246, 112, 251, 239): raise
                            if kind == "transaction": s.abort_transaction()
            finally:
                stop.set()
                t.join()
            c.delete_many({})
            c.insert_many(docs)
# long arrays, of which the matching items are the last: a document must not be read for each of its keys
rule, key, more = None, [("v", 1)], {}
db.drop_collection("c")
db.c.insert_many([{"_id": i, "n": 0, "v": [i + 10 * j for j in range(5000)]} for i in range(10)])
db.c.create_index(key)
for q, some in ({"v": {"$gte": 25_000}}, 10), ({"v": {"$gte": 25_000}, "n": 9}, 0), ({"v": {"$elemMatch": {"$gte": 25_000, "$lt": 60_000}}}, 10):
    k = read(db, q, hint="v_1")
    check(k[0] == 10 and len(ids(db.c, q, hint="v_1")) == some, "documents read for long arrays", q, k)
client.drop_database(db.name)
if other is not None: other.client.drop_database(db.name)
print(f"seed {seed}: {'OK' if not wrong else f'{wrong} WRONG'}, {tried} answers")
sys.exit(wrong > 0)
