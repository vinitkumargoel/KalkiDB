#!/usr/bin/env python3
"""Random counts, with count and in pipelines: an index must say what a scan says, and MongoDB, if its port is given. Also in
transactions and snapshots, and while others write, where what nobody changes must be counted exactly.

Usage: countscan.py <port> [seconds] [seed] [port of a MongoDB]
Transactions and snapshots are left out where a server isn't a replica set and refuses them.
"""
import datetime
import random
import sys
import threading
import time

from bson import Decimal128, Int64, ObjectId, Timestamp
from pymongo import MongoClient
from pymongo.errors import BulkWriteError, OperationFailure

port = int(sys.argv[1])
seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 20
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
R = random.Random(seed)
ours = MongoClient("127.0.0.1", port, directConnection=True)
real = MongoClient("127.0.0.1", int(sys.argv[4]), directConnection=True) if len(sys.argv) > 4 else None
DAY = datetime.datetime(2024, 1, 1)
# those of one kind can be told by their keys, the odd ones only partly or not at all
KINDS = [
    [0, 1, 2, 3, 4], ["done", "new", "", "a", "ab", "a\0b", "é"], [True, False], [DAY, DAY + datetime.timedelta(1), datetime.datetime(1960, 1, 1)], [ObjectId("0" * 24), ObjectId("f" * 24)],
    [0.5, 1.0, 2.5, float("inf"), float("-inf")], [2**53 - 1, 2**53, 2**53 + 1, -2**63, 2**63 - 1], [Int64(1), Int64(2), 2, 2.0], [1, "a", True, DAY],
]
ODD = [None, None, float("nan"), -0.0, Decimal128("2.5"), Decimal128("1"), "x" * 1500, [], [1, 2], [2, "a"], [[1]], [None], {}, {"x": 1}, Timestamp(1, 1)]
FIELDS = ["a", "b", "d.x"]
problems = 0


def note(*what):
    global problems
    problems += 1
    print("WRONG", *what)


def document(i, pools, missing, odd):
    d = {"_id": i}
    for f in FIELDS:
        if R.random() < missing: continue
        v = R.choice(ODD) if R.random() < odd else R.choice(pools[f])
        if f == "d.x":
            d["d"] = {"x": v}
        else: d[f] = v
    return d


def condition(pool, odd):
    v = lambda: R.choice(ODD if R.random() < odd else pool)
    k = R.random()
    if k < .35: return v()
    if k < .55: return {R.choice(["$gt", "$gte", "$lt", "$lte"]): v()}
    if k < .7: return {R.choice(["$gt", "$gte"]): v(), R.choice(["$lt", "$lte"]): v()}
    if k < .85: return {"$in": [v() for _ in range(R.choice([1, 2, 3, 12]))]}
    if k < .9: return {"$ne": v()}
    if k < .95: return {"$not": {R.choice(["$gt", "$lte"]): v()}}
    return R.choice([{"$exists": True}, {"$exists": False}, {"$eq": None}])


def query(pools, odd):
    q = {f: condition(pools[f], odd) for f in R.sample(FIELDS, R.choice([1, 1, 1, 2, 2, 3]))}
    if R.random() < .15: q["_id"] = {R.choice(["$gt", "$lte"]): R.randrange(1000)}
    return q


def index():
    key = [(f, R.choice([1, 1, -1])) for f in R.sample(FIELDS, R.choice([1, 1, 2, 3]))]
    if R.random() < .2: key.append(("_id", 1))
    o = {}
    k = R.random()
    if k < .1: o["sparse"] = True
    elif k < .2: o["partialFilterExpression"] = {key[0][0]: R.choice([{"$exists": True}, {"$gte": 1}, {"$gt": "a"}])}
    elif k < .27: o["collation"] = {"locale": "en", "strength": 2}
    return key, o


def ways(q, skip, limit):
    """The same count as commands, each with what reads the number."""
    cut = ([{"$skip": skip}] if skip else []) + ([{"$limit": limit}] if limit else [])
    agg = lambda *s: {"aggregate": "c", "pipeline": [{"$match": q}, *cut, *s], "cursor": {}}
    first = lambda f: lambda r: (r["cursor"]["firstBatch"] or [{f: 0}])[0][f]
    k = R.choice([Int64(3), 5, -2, 2**31 - 1])
    return [
        ({"count": "c", "query": q, "skip": skip, "limit": limit}, lambda r: r["n"]),
        (agg({"$count": "n"}), first("n")),
        (agg({"$group": {"_id": R.choice([None, 1, "x"]), "n": {"$sum": 1}}}), first("n")),
        (agg({"$group": {"_id": None, "n": {"$sum": 1}, "m": {"$sum": k}}}, {"$project": {"r": {"$divide": ["$m", k]}}}), first("r")),
        (agg({"$count": "n"}, {"$match": {"n": {"$gt": 0}}}, {"$limit": 1}), first("n")),
    ]


def ask(client, cmd, **o):
    try: return client.t.command(cmd, **o)
    except OperationFailure as e: return e.code


def round_():
    pools = {f: R.choice(KINDS) for f in FIELDS}
    odd, missing = R.choice([0, 0, 0, .002, .1]), R.choice([0, 0, .1])
    n = R.choice([0, 5, 300, 3000])
    docs = [document(i, pools, missing, odd) for i in range(n)]
    clients = [ours] + ([real] if real else [])
    specs = [index() for _ in range(R.choice([1, 2, 3]))]
    late = R.random() < .5
    for c in clients:
        t = c.t.c
        t.drop()
        c.t.create_collection("c")
    def make(key, o):
        for c in clients:
            try: c.t.c.create_index(key, **o)
            except OperationFailure: pass
    if not late: [make(*s) for s in specs]
    for c in clients:
        try: c.t.c.insert_many(docs or [{"_id": 0}], ordered=False)
        except BulkWriteError: pass  # two arrays in one index
    if late: [make(*s) for s in specs]
    for turn in range(3):
        for _ in range(25):
            q = query(pools, .1 if odd or R.random() < .1 else 0) if R.random() < .9 else {}
            skip, limit = R.choice([(0, 0), (0, 0), (0, 7), (3, 0), (200, 100), (5000, 0)])
            extra = {"hint": R.choice(specs)[0]} if R.random() < .15 else {}
            if extra: extra = {"hint": dict(extra["hint"])}
            elif not q and R.random() < .5: extra = {"hint": R.choice(["_id_", {"_id": 1}])}
            if R.random() < .05: extra["collation"] = {"locale": "en", "strength": 2}
            # a hint may name an index that has only some of the documents: then find with it says how many
            slow = {"find": "c", "filter": q, "projection": {"zz": 1, "a": 1, "b": 1}, "batchSize": 10000, **extra}
            if "hint" not in extra: slow["hint"] = {"$natural": 1}
            r = ask(ours, slow)
            want = r if isinstance(r, int) else ("n", max(0, min(len(r["cursor"]["firstBatch"]) - skip, limit or 1 << 30)))
            for cmd, read in ways(q, skip, limit):
                for c in clients:
                    r = ask(c, {**cmd, **extra})
                    got = r if isinstance(r, int) else ("n", read(r))
                    if got != want and not (isinstance(got, int) and isinstance(want, int)):
                        note(f"{'ours' if c is ours else 'MongoDB'}: {got}, a scan: {want}", {**cmd, **extra}, specs)
        # some change
        for i in range(R.choice([1, 20, n // 3 + 1])):
            i = R.randrange(n + 50)
            d = document(i, pools, missing, odd)
            gone = R.random() < .3
            for c in clients:
                try: c.t.c.delete_one({"_id": i}) if gone else c.t.c.replace_one({"_id": i}, d, upsert=True)
                except OperationFailure: pass  # the same
    seen(pools)


def seen(pools):
    """In a transaction, with its own changes and those of others since."""
    q = query(pools, 0)
    count = lambda s, **hint: next(iter(ours.t.c.aggregate([{"$match": q}, {"$count": "n"}], session=s, **hint)), {"n": 0})["n"]
    try:
        with ours.start_session() as s:
            s.start_transaction()
            before = count(s)
            for i in range(5): ours.t.c.insert_one({"_id": f"other{i}", "a": R.choice(pools["a"]), "b": R.choice(pools["b"])})
            if count(s) != before: note("a transaction sees what others wrote", q)
            for i in range(5): ours.t.c.insert_one({"_id": f"own{i}", "a": R.choice(pools["a"]), "b": R.choice(pools["b"])}, session=s)
            ours.t.c.delete_many({"_id": {"$lt": 20}}, session=s)
            got, want = count(s), count(s, hint={"$natural": 1})
            if got != want: note(f"in a transaction: {got}, a scan: {want}", q)
            s.abort_transaction()
        with ours.start_session(snapshot=True) as s:
            before = count(s)
            ours.t.c.delete_many({"_id": {"$gte": 20, "$lt": 60}})
            if count(s) != before: note("a snapshot changes", q)
            if count(s, hint={"$natural": 1}) != before: note("a snapshot by index and by scan", q)
    except OperationFailure as e:
        if e.code not in (20, 246, 263): raise


def busy(length):
    """Counts of what nobody changes, amid writers of the values around and between."""
    t = ours.t.busy
    t.drop()
    t.create_index([("s", 1), ("n", 1)], name="i0")
    t.create_index([("n", -1)])
    KEPT = 6000
    t.insert_many([{"s": ["done", "new"][i % 2], "n": i % 10} for i in range(KEPT)])
    stop = time.time() + length
    faults = []

    def write(k):
        r, turns = random.Random(seed + k), 0
        w = MongoClient("127.0.0.1", port, directConnection=True).t.busy
        try:
            while time.time() < stop:
                ids = w.insert_many([{"s": r.choice(["dona", "donf", "e", "nex"]), "n": r.choice([-1, 10, 4.5]), "w": k} for _ in range(100)]).inserted_ids
                w.update_many({"w": k, "_id": {"$in": ids[:30]}}, {"$set": {"s": "dona", "n": 11}})
                if r.random() < .02: w.insert_one({"s": ["dona", "e"], "n": -5, "w": k})  # from now on it has arrays
                if r.random() < .3: w.delete_many({"w": k})
                if k == 0 and r.random() < .1:
                    turns += 1
                    w.drop_index(f"i{turns - 1}")
                    w.create_index([("s", 1), ("n", 1)], name=f"i{turns}")
        except Exception as e: faults.append(repr(e))

    threads = [threading.Thread(target=write, args=(k,)) for k in range(3)]
    [x.start() for x in threads]
    exact = [({"s": "done"}, KEPT // 2), ({"s": {"$in": ["done", "new"]}}, KEPT), ({"s": "done", "n": {"$gte": 2}}, KEPT * 2 // 5), ({"n": 3}, KEPT // 10), ({"n": {"$gte": 5, "$lt": 9}}, KEPT * 2 // 5)]
    asked = 0
    while time.time() < stop:
        q, want = R.choice(exact)
        q2 = {"s": {"$gte": "done"}}  # has some of the others too
        cmd, read = R.choice(ways(q, 0, 0))
        r = ask(ours, {**cmd, next(iter(cmd)): "busy"})
        if isinstance(r, int):
            if r != 175: note(f"error {r}", cmd)
        elif read(r) != want: note(f"beside writers: {read(r)}, not {want}", cmd)
        r = ask(ours, {"count": "busy", "query": q2})
        if not isinstance(r, int) and r["n"] < KEPT: note(f"beside writers: {r['n']}, less than {KEPT}", q2)
        asked += 1
    [x.join() for x in threads]
    for f in faults: note("a writer failed", f)
    for q, want in exact:
        if (got := t.count_documents(q)) != want: note(f"after the writers: {got}, not {want}", q)
    return asked


end, rounds, asked = time.time() + seconds, 0, 0
while time.time() < end and problems < 10:
    round_()
    rounds += 1
    if rounds % 8 == 0: asked += busy(1.5)
print(f"seed {seed}: {rounds} rounds, {asked} counts beside writers, {problems} problems")
sys.exit(problems > 0)
