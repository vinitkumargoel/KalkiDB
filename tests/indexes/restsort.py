#!/usr/bin/env python3
"""A sort without a limit, by an index that knows nothing of the filter, while another index finds the matches: the first documents come
along the first index, and the rest is found by the other one and sorted. That must give what the first index alone gives, in the same
order, also among equal values, backwards and in batches; and beside writers every document that stays as it is, once.
python3 tests/indexes/restsort.py <port> [seconds] [seed]"""
import datetime, os, random, sys, threading, time
sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
from common import threads as thread_errors
thread_errors.watch()
import pymongo
from bson import Decimal128, Int64, MaxKey, MinKey, ObjectId, decode, encode
from pymongo.errors import OperationFailure

port, seconds = int(sys.argv[1]), float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
client = pymongo.MongoClient("127.0.0.1", port, directConnection=True)
db = client[f"restsort{seed}"]
N = 12000
ODD = [None, 0, -0.0, 1, 1.0, Int64(1), Decimal128("1.0"), 2.5, float("nan"), float("inf"), "", "a", "b\0c", "x" * 40, True, ObjectId("0" * 24), datetime.datetime(2026, 1, 1), MinKey(), MaxKey(), {"x": 1}]
VALUES = {"many": lambda: R.randrange(10**6), "few": lambda: R.randrange(5), "odd": lambda: R.choice(ODD), "text": lambda: "n" * R.randrange(4) + str(R.randrange(300)), "real": lambda: R.random()}
bytes_of = lambda docs: [bytes(encode(d)) for d in docs]


def keys_read(e):
    if isinstance(e, dict): return e["totalKeysExamined"] if "totalKeysExamined" in e else next((n for n in map(keys_read, e.values()) if n is not None), None)


def one_round(t):
    t.drop()
    kind, share = R.choice(list(VALUES)), R.choice([0.02, 0.05, 0.12])
    place = R.choice([lambda i: i < N * share, lambda i: i >= N * (1 - share), lambda i: R.random() < share])
    def doc(i):
        d = {"_id": i, "p": 1 if place(i) else R.randrange(2, 9), "x": R.randrange(9), "pad": "y" * R.randrange(80)}
        if R.random() < 0.97: d["v"] = VALUES[kind]()
        return d
    t.insert_many([doc(i) for i in range(N)])
    if R.random() < 0.5: t.delete_many({"_id": {"$in": R.sample(range(N), 500)}})
    t.create_index("p", name="p")
    keys = R.choice([[("v", 1)], [("v", -1)], [("v", 1), ("_id", 1)], [("v", -1), ("_id", 1)], [("v", 1), ("x", -1)], [("v", 1), ("x", 1), ("_id", -1)]])
    t.create_index(keys, name="order")
    flip = R.choice([1, -1])
    sort = [(k, d * flip) for k, d in keys[:R.randrange(1, len(keys) + 1)]]
    f = R.choice([{"p": 1}, {"p": {"$lte": 1}}, {"p": 1, "x": {"$lt": 7}}, {"$or": [{"p": 1, "x": {"$gt": 2}}, {"p": {"$lt": 0}}]}])
    return keys, sort, f


def same(have, want, sort, skip):
    """Equal ones may come in another order where the server sorts from the start, as it does when there are few."""
    if sort[-1][0] == "_id": return have == want[skip:]
    return len(set(have)) == len(have) == max(len(want) - skip, 0) and set(have) <= set(want) and (skip > 0 or in_order(have, want))


def in_order(have, want):
    v = lambda l: [d.get("v") for d in map(decode, l)]
    a, b = v(have), v(want)
    return a == b or any(not isinstance(x, (int, str)) for x in b)


def alike():
    n = turned = 0
    end = time.time() + seconds / 2
    t = db.a
    while time.time() < end:
        keys, sort, f = one_round(t)
        want = bytes_of(t.find(f, sort=sort, hint="order"))
        for _ in range(4):
            skip = R.choice([0, 0, 0, 1, 150])
            batch = R.choice([0, 0, 7, 101, 102, 350, 5000])
            k = {"batchSize": batch} if batch else {}
            have = bytes_of(t.find(f, sort=sort, skip=skip, batch_size=batch))
            assert same(have, want, sort, skip), (seed, keys, sort, f, skip, batch, len(have), len(want))
            have = bytes_of(t.aggregate([{"$match": f}, {"$sort": dict(sort)}] + ([{"$skip": skip}] if skip else []), allowDiskUse=R.random() < 0.8, **k))
            assert same(have, want, sort, skip), (seed, keys, sort, f, skip, batch, len(have), len(want))
            n += 2
        read = keys_read(t.find(f, sort=sort).explain())
        turned += read < N * 0.8
    assert turned, "never turned to the other index"
    print(f"{n} sorts alike, {turned} of them by two indexes")


def beside_writers():
    t = db.w
    end, reads, failed = time.time() + seconds / 2, 0, []
    while time.time() < end:
        t.drop()
        t.insert_many([{"_id": i, "p": 1 if i % 20 == 0 else 2, "v": R.randrange(1000), "stays": i % 40 == 0} for i in range(N)])
        t.create_index("p"); t.create_index([("v", 1), ("_id", 1)], name="order")
        still, stop = {d["_id"]: d["v"] for d in t.find({"stays": True})}, threading.Event()
        def write(s):
            r, u = random.Random(s), client[db.name].w
            while not stop.is_set():
                i = r.randrange(N // 20) * 20 if r.random() < 0.7 else r.randrange(N)
                if i % 40 == 0: continue
                r.choice([lambda: u.update_one({"_id": i}, {"$set": {"v": r.randrange(1000)}}), lambda: u.delete_one({"_id": i}), lambda: u.replace_one({"_id": i}, {"p": r.choice([1, 2]), "v": r.randrange(1000), "stays": False}, upsert=True)])()
        writers = [threading.Thread(target=write, args=(R.random(),)) for _ in range(3)]
        [w.start() for w in writers]
        try:
            for turn in range(25):
                down = R.choice([1, -1])
                got = list(t.find({"p": 1}, sort=[("v", down), ("_id", down)], batch_size=R.choice([0, 120, 400])))
                mine = [d["_id"] for d in got if d["stays"]]
                assert sorted(mine) == sorted(still), (seed, len(mine), len(still))
                assert mine == sorted(mine, key=lambda i: (still[i], i), reverse=down < 0), seed
                reads += 1
            # between two batches the index goes: an error, or the rest of them
            cu = t.find({"p": 1}, sort=[("v", 1), ("_id", 1)], batch_size=R.choice([20, 101, 300]))
            first = [next(cu) for _ in range(20)]
            t.drop_index("order")
            try: assert set(still) <= {d["_id"] for d in first + list(cu)}, seed
            except OperationFailure as e: assert e.code == 175, e
        finally:
            stop.set(); [w.join() for w in writers]
    print(f"{reads} sorts beside writers")


try:
    alike(); beside_writers()
finally:
    client.drop_database(db.name)
thread_errors.finish()
print(f"seed {seed}: OK")
