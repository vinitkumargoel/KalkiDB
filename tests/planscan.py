#!/usr/bin/env python3
"""Where the documents lie that a filter finds must change how much is read, never the answer. Matches that are few or many,
spread out or all at one end of the order asked for; each query is answered with and without its indexes, and explain has to
say that no plan reads far more than the best one. Then sorts by more fields than an index has, over values of all types.

Usage: planscan.py <port> [seconds] [seed]; with transactions too when the server is in a replica set
"""
import datetime
import random
import re
import sys
import threading
import time

from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId
from pymongo import MongoClient

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = MongoClient("127.0.0.1", port)
db = client[f"planscan{seed}"]
member = "setName" in client.admin.command("hello")
N = 30_000
FIELDS = {
    "few": lambda i: i % (N // 40) == 0, "part": lambda i: i % 25 == 0, "half": lambda i: i % 2, "first": lambda i: i < 1500, "last": lambda i: i >= N - 1500,
    "ends": lambda i: i < 5 or i >= N - 2000, "early": lambda i: 4000 <= i < 5200,
}


def doc(i):
    d = {"_id": i, "ts": i, "mix": i * 7919 % N, "any": R.randrange(10), "st": "new" if i >= N - 1300 else "done", "list": [i % 40, i % 7]}
    d.update({k: int(f(i)) for k, f in FIELDS.items() if f(i) or i % 3})  # some lack the field
    return d


def condition():
    k = R.choice(list(FIELDS))
    return R.choice([{k: 1}, {k: 1}, {k: {"$gte": 1}}, {k: {"$nin": [0, None]}}, {"st": {"$ne": "done"}}, {k: 1, "any": R.randrange(10)}, {k: 1, R.choice(list(FIELDS)): 1}, {k: 1, "ts": {"$gte": R.randrange(N)}}, {"list": R.randrange(40)},
                     {"$or": [{k: 1}, {R.choice(list(FIELDS)): 1}]}, {"$or": [{k: 1}, {"st": "new", "any": 3}]}])


def find(c, f, sort, skip, limit, **kw):
    return list(c.find(f, sort=sort, skip=skip, limit=limit, **kw))


def stats(c, f, sort, limit):
    e = db.command("explain", {"find": c.name, "filter": f, "sort": dict(sort), "limit": limit}, verbosity="executionStats")
    return e["executionStats"]["totalDocsExamined"], e["queryPlanner"]["winningPlan"]


def stages(p):
    return [p.get("stage")] + [s for x in [p.get("inputStage")] + p.get("inputStages", []) if x for s in stages(x)]


t, plain = db.t, db.plain
docs = [doc(i) for i in range(N)]
for c in (t, plain):
    c.insert_many(docs)
for k in [*FIELDS, "ts", "mix", "st", "list"]:
    t.create_index(k)
t.create_index([("part", 1), ("mix", -1)])

# what is read must depend on the matches, not on the collection
for f, sort, limit, most in [
    ({"few": 1}, [("_id", -1)], 10, 40), ({"few": 1}, [("mix", 1)], 1, 40), ({"last": 1}, [("ts", 1)], 10, 1500), ({"last": 1}, [("ts", -1)], 10, 10), ({"st": "new"}, [("_id", 1)], 1, 1300),
    ({"st": {"$ne": "done"}}, [("_id", 1)], 1, 1300), ({"early": 1}, [("ts", 1)], 5, 1200), ({"$or": [{"part": 1}, {"few": 1}]}, [("ts", -1)], 10, 300), ({"$or": [{"last": 1}, {"few": 1}]}, [("ts", 1)], 100, 1540),
]:
    read, plan = stats(t, f, sort, limit)
    assert read <= most * 1.1 + 5, (f, sort, limit, read, plan)
    # a plan that sorts has to say so, one that needn't must not
    found = stages(plan)
    assert ("SORT" in found) == (read >= 40 and "last" in str(f) or read in (40, 1200, 1300)), (f, sort, limit, read, plan)
for f, most in [({"st": {"$ne": "done"}}, 10), ({"st": {"$nin": ["done", None]}}, 10)]:
    read, plan = stats(t, f, [], 10)
    assert read <= most, (f, read, plan)
read = db.command("explain", {"count": "t", "query": {"half": 1, "early": 1}}, verbosity="executionStats")["executionStats"]["totalDocsExamined"]
assert read <= 1200, read

n, end = 0, time.time() + seconds
while time.time() < end:
    f, k = condition(), R.choice(["_id", "ts", "mix", "list"])
    sort, skip, limit = [(k, R.choice([1, -1]))], R.choice([0, 0, 0, 3, 200]), R.choice([0, 1, 10, 150, 1000, 5000])
    way = R.randrange(5)
    said = f"seed {seed}: {f} {sort} skip {skip} limit {limit} way {way}"
    if way == 0:  # index keys alone may answer, and nothing shows for a missing field unless it did before
        keep = {k: 1, "_id": 0}
        a, b = find(t, f, sort, skip, limit, projection=keep), find(plain, f, sort, skip, limit, projection=keep)
    elif way == 1 and member:  # a snapshot, and one in which a document differs from what others see
        with client.start_session() as s, s.start_transaction():
            if R.random() < .5:
                t.update_one({"_id": R.randrange(N)}, {"$inc": {"seen": 1}}, session=s)
            a = list(t.aggregate([{"$match": f}, {"$sort": dict(sort)}, {"$skip": skip}, *([{"$limit": limit}] if limit else [])], session=s, batchSize=R.choice([1, 7, 1000])))
            s.abort_transaction()
        a, b = [[{x: v for x, v in d.items() if x != "seen"} for d in y] for y in (a, find(plain, f, sort, skip, limit))]
    elif way == 2:  # the keys that were met, which hold the field of the order or not
        a, b = find(t, f, sort, skip, limit, return_key=True), find(plain, f, sort, skip, limit)
        assert len(a) == len(b) and (k == "list" or all(x.get(k, y[k]) == y[k] for x, y in zip(a, b))), said
        a = b
    elif way == 3 and k != "list":
        a, b = [[c.find_one_and_update(f, {"$inc": {"turn": 1}}, sort=sort, projection=["_id"])] for c in (t, plain)]
    else:
        a, b = find(t, f, sort, skip, limit, batch_size=R.choice([0, 2, 30])), find(plain, f, sort, skip, limit)
    if k == "list" and way != 2:  # many are equal in this order, and any of them may come first
        assert len(a) == len(b) and [min(d["list"]) if sort[0][1] > 0 else max(d["list"]) for d in a] == [min(d["list"]) if sort[0][1] > 0 else max(d["list"]) for d in b], said
        if not limit and not skip and way != 0:
            assert sorted(d["_id"] for d in a) == sorted(d["_id"] for d in b), said
    else:
        assert a == b, f"{said}: {len(a)} and {len(b)}, {a[:3]} and {b[:3]}"
    n += 1

# a queue: every job goes to one worker, the oldest first, although the finished ones stay
db.jobs.insert_many([{"_id": i, "st": "done" if i < 20_000 else "new"} for i in range(22_000)])
db.jobs.create_index("st")
got, lock = [], threading.Lock()


def work():
    while (j := db.jobs.find_one_and_update({"st": "new"}, {"$set": {"st": "done"}}, sort=[("_id", 1)])):
        with lock:
            got.append(j["_id"])


th = [threading.Thread(target=work) for _ in range(8)]
[x.start() for x in th]
[x.join() for x in th]
assert sorted(got) == list(range(20_000, 22_000)), f"{len(got)} jobs, {len(set(got))} different"

# An index on the first field of a sort is read until that field changes, with no filter too, and one list of very many values is
# looked up one by one. Values of all types, missing ones, ties, arrays, and indexes that leave documents out or go by a collation.
ODD = [None, 0, 1, 1.0, -1, 2.5, Int64(7), 2**60, float("nan"), "", "a", "ab", "Ab", "a\0b", "é", "E", True, False, ObjectId("0" * 24), "x" * 300, Decimal128("0.1"), {"x": 1}, b"bin", MinKey(), MaxKey(), datetime.datetime(2026, 1, 1)]
ENGLISH = {"locale": "en", "strength": 2}


def compare(c, bare, size):
    count = wide = 0
    for _ in range(25):
        by = R.choice([["ts", "_id"], ["ts", "_id"], ["ts", "x", "_id"], ["o.t", "_id"]])
        sort = [(k, R.choice([1, -1])) for k in by]
        o = {"sort": sort, "skip": R.choice([0, 0, 0, 5, 700]), "limit": R.choice([1, 10, 10, 100, 1000, 1001]), "collation": R.choice([None, None, ENGLISH]), "projection": R.choice([None, None, {"ts": 1, "_id": 0}, {"o": 1}])}
        f = R.choice([{}, {}, {}, {"ts": {"$gte": 0}}, {"x": 3}])
        way = R.randrange(4)
        if way == 0:
            stages = [*([{"$match": f}] if f else []), {"$sort": dict(sort)}, {"$skip": o["skip"]}, {"$limit": o["limit"]}]
            a, b = [list(x.aggregate(stages, collation=o["collation"])) for x in (c, bare)]
        elif way == 1 and member:
            with client.start_session() as s, s.start_transaction():
                a = list(c.find(f, session=s, **o))
                s.abort_transaction()
            b = list(bare.find(f, **o))
        elif way == 2:
            a, b = [x.find_one_and_update(f, {"$inc": {"turn": 1}}, sort=sort, collation=o["collation"]) for x in (c, bare)]
        else:
            a, b = [list(x.find(f, **o)) for x in (c, bare)]
        assert repr(a) == repr(b), f"seed {seed}: {f} {o} way {way}, indexes {c.index_information()}: {repr(a)[:300]} and {repr(b)[:300]}"
        if not f and way == 3 and o["collation"] is None:
            wide += stats(c, f, sort, o["limit"])[0] < size / 2
        count += 1
    return count, wide


both = few = 0
end = time.time() + seconds
while time.time() < end:
    size, kind = R.choice([500, 1000, 3000, 6000]), R.randrange(6)
    pool = R.choice([ODD, [None, 1, "a"], range(size), range(size // 20), [*ODD, *range(size // 3)]])
    value = lambda: [R.choice(pool) for _ in range(R.randrange(3))] if kind == 0 and R.random() < .01 else R.choice(pool)
    lot = []
    for i in R.sample(range(size * 2), size):
        d = {"_id": i, "x": R.randrange(5), "o": {}}
        if R.random() < .95: d["ts"] = value()
        if R.random() < .95: d["o"]["t"] = value()
        lot.append(d)
    db.a.drop(), db.b.drop()
    for c in (db.a, db.b): c.insert_many(lot)
    o = [{}, {}, {}, {"sparse": True}, {"partialFilterExpression": {"ts": {"$gte": 0}}}, {"collation": ENGLISH}][kind]
    for keys in ([("ts", R.choice([1, -1]))], [("ts", 1), ("x", R.choice([1, -1]))], [("o.t", R.choice([1, -1]))]):
        if R.random() < .7: db.a.create_index(keys, **o)
    for c in (db.a, db.b): c.delete_many({"_id": {"$mod": [9, 4]}})
    x, y = compare(db.a, db.b, size)
    both, few = both + x, few + y
assert few or seconds < 10, "no index was read in part"
db.a.drop(), db.b.drop()
lot = [{"_id": i, "u": R.choice([R.randrange(400_000), R.randrange(400_000), str(R.randrange(400_000)), None]), "w": [R.randrange(400_000), i % 7], "g": i % 3} for i in range(150_000)]
for c in (db.a, db.b): c.insert_many(lot)
for k in ("u", "w", [("g", 1), ("u", -1)]): db.a.create_index(k)
for most in (5000, 5001, 9000, 12_000):
    for f in range(8):
        values = [R.choice([R.randrange(450_000), str(R.randrange(450_000)), float(R.randrange(450_000))]) for _ in range(most)] + R.choice([[], [None], ["1", re.compile("^12")]])
        k = R.choice(["u", "u", "w"])
        f = R.choice([{k: {"$in": values}}, {k: {"$in": values}, "g": 1}, {"$or": [{k: {"$in": values}}, {"u": 7}, {"u": 9}]}])
        o = R.choice([{}, {"sort": [("u", 1), ("_id", 1)], "limit": 50}, {"sort": [("_id", -1)]}])
        a, b = [list(x.find(f, **o)) for x in (db.a, db.b)]
        if not o: a, b = [sorted(x, key=lambda d: d["_id"]) for x in (a, b)]
        assert a == b, f"seed {seed}: {len(values)} values of {k}, {o}: {len(a)} and {len(b)}"
        assert db.a.count_documents(f) == len(b) or "limit" in o, f"seed {seed}: count of {len(values)} values"
read = db.command("explain", {"find": "a", "filter": {"u": {"$in": list(range(0, 400_000, 67))}}}, verbosity="executionStats")["executionStats"]
assert read["totalDocsExamined"] == read["nReturned"], (read["totalDocsExamined"], read["nReturned"])
# branches of an $or whose keys others read anyway are left out, which must not leave out documents
def branches():
    v = lambda: R.choice([R.randrange(400_000), str(R.randrange(400_000)), None])
    near = lambda: {"u": R.choice([{"$gte": (a := R.randrange(400_000)), "$lt": a + R.choice([10, 3000])}, {"$in": [v() for _ in range(3)]}, v(), {"$gt": 399_000}, {"$gt": str(99_900)}]), **R.choice([{}, {"g": R.randrange(3)}, {"w": R.randrange(5)}])}
    lot = [near() for _ in range(R.choice([3, 9, 30]))]
    return R.choices(lot, k=len(lot) + 5)
for _ in range(100):
    f = {"$or": branches(), **R.choice([{}, {"g": {"$lt": 2}}])}
    a, b = [sorted(d["_id"] for d in x.find(f, {"_id": 1})) for x in (db.a, db.b)]
    assert a == b, f"seed {seed}: {f}: {len(a)} and {len(b)}"
f = {"$or": [{"g": i % 3, "u": {"$gte": 390_000 + i}} for i in range(1000)]}
read = db.command("explain", {"find": "a", "filter": f}, verbosity="executionStats")["executionStats"]
assert read["totalKeysExamined"] < 1.5 * read["nReturned"] + 1000, (read["totalKeysExamined"], read["nReturned"])
client.drop_database(db)
print(f"{n} queries, {len(got)} jobs, and {both} orders with ties right ({few} read in part), seed {seed}")
